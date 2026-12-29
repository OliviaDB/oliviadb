// SPDX-License-Identifier: Apache-2.0
//! EBCDIC key order for programs that run in ASCII (docs/mainframe/target.md, "Key order").
//!
//! A database with this option stores the character bytes of its keys translated to code page
//! 037, so that the order of the stored keys is the order of the IBM collating sequence. The
//! segment data stays as the program wrote it; what reads a key back translates it back, and
//! comparisons of character fields compare the translated bytes of both sides. Which bytes are
//! characters follows the `FIELD` statements (`TYPE=C`, less the fields of other types inside
//! it), is stored with the database when the option is set, and is authoritative from then on.
//!
//! The table is code page 037 (`oliviadb_core::cp037`), with one exception: HIGH-VALUES is kept
//! as X'FF' on the ASCII side and must stay the highest, so X'FF' is stored as X'FF', and the
//! character that code page 037 would put there (X'9F') takes the place X'FF' had (X'DF', the
//! code of U+00FF, which therefore sorts as HIGH-VALUES).

use crate::dbd::{Access, Dbd, Segment};
use oliviadb_core::cp037::{A2E, E2A};
use oliviadb_core::layout::{Encoding, Layout};
use std::borrow::Cow;

/// The line a stored description starts with: the code page.
const HEADER: &str = "cp037";

pub fn to_order(b: u8) -> u8 {
    match b {
        0xFF => 0xFF,
        0x9F => A2E[0xFF],
        _ => A2E[b as usize],
    }
}

fn from_order(b: u8) -> u8 {
    if b == 0xFF {
        0xFF
    } else if b == A2E[0xFF] {
        0x9F
    } else {
        E2A[b as usize]
    }
}

/// The character positions of a byte string (a segment's data, a key, an index entry): sorted
/// half-open ranges that neither overlap nor touch.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Mask(Vec<(u32, u32)>);

impl Mask {
    fn from_bits(bits: &[bool]) -> Mask {
        let mut out: Vec<(u32, u32)> = vec![];
        for (i, _) in bits.iter().enumerate().filter(|(_, b)| **b) {
            let i = i as u32;
            match out.last_mut() {
                Some(r) if r.1 == i => r.1 += 1,
                _ => out.push((i, i + 1)),
            }
        }
        Mask(out)
    }

    /// Whether every position of the first `len` is a character position.
    pub fn covers(&self, len: usize) -> bool {
        len == 0 || matches!(self.0.first(), Some(&(0, end)) if end as usize >= len)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The character positions of `[start, start + len)`, counted from `start`.
    pub fn slice(&self, start: usize, len: usize) -> Mask {
        let (start, end) = (start as u32, (start + len) as u32);
        Mask(self.0.iter().filter(|&&(a, b)| a.max(start) < b.min(end)).map(|&(a, b)| (a.max(start) - start, b.min(end) - start)).collect())
    }

    /// `other`, whose position 0 is at `at`, added to this mask; `at` is not before its end.
    pub fn append(&mut self, at: usize, other: &Mask) {
        for &(a, b) in &other.0 {
            let (a, b) = (a + at as u32, b + at as u32);
            match self.0.last_mut() {
                Some(r) if r.1 == a => r.1 = b,
                _ => self.0.push((a, b)),
            }
        }
    }

    fn map(&self, b: &mut [u8], f: fn(u8) -> u8) {
        for &(a, e) in &self.0 {
            let (a, e) = (a as usize, (e as usize).min(b.len()));
            if a >= e {
                break;
            }
            for x in &mut b[a..e] {
                *x = f(*x);
            }
        }
    }

    /// Program bytes to the bytes that are stored and compared.
    pub fn encode<'a>(&self, b: &'a [u8]) -> Cow<'a, [u8]> {
        if self.is_empty() {
            return Cow::Borrowed(b);
        }
        let mut v = b.to_vec();
        self.map(&mut v, to_order);
        Cow::Owned(v)
    }

    /// Stored bytes back to program bytes.
    pub fn decode<'a>(&self, b: &'a [u8]) -> Cow<'a, [u8]> {
        if self.is_empty() {
            return Cow::Borrowed(b);
        }
        let mut v = b.to_vec();
        self.map(&mut v, from_order);
        Cow::Owned(v)
    }

    /// The ranges as the manuals count positions: from 1, both ends included.
    pub fn ranges_text(&self) -> String {
        if self.0.is_empty() {
            return "none".into();
        }
        self.0.iter().map(|&(a, b)| if b == a + 1 { format!("{b}") } else { format!("{}-{b}", a + 1) }).collect::<Vec<_>>().join(",")
    }

    fn parse(s: &str) -> Option<Mask> {
        if s == "none" {
            return Some(Mask::default());
        }
        let mut out = vec![];
        for p in s.split(',') {
            let (a, b) = p.split_once('-').unwrap_or((p, p));
            let (a, b): (u32, u32) = (a.parse().ok()?, b.parse().ok()?);
            let at_or_after = out.last().is_none_or(|&(_, e): &(u32, u32)| a > e);
            if a == 0 || b < a || !at_or_after {
                return None;
            }
            out.push((a - 1, b));
        }
        Some(Mask(out))
    }
}

/// The character positions of one segment type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SegOrder {
    /// Of the segment's data.
    pub data: Mask,
    /// Of its sequence field, counted from the field's start.
    pub key: Mask,
}

/// The character positions of every segment type of a database, by DBD segment number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyOrder {
    pub segs: Vec<SegOrder>,
}

/// The `TYPE=C` positions of a segment, less those of every field of another type.
fn characters(s: &Segment) -> Mask {
    let mut bits = vec![false; s.bytes];
    let fields = || s.fields.iter().filter(|f| !f.name.starts_with('/'));
    for (text, f) in [true, false].into_iter().flat_map(|t| fields().map(move |f| (t, f))) {
        if (f.ftype == b'C') == text {
            let end = (f.start + f.len).min(bits.len());
            bits[f.start.min(end)..end].fill(text);
        }
    }
    Mask::from_bits(&bits)
}

/// Why a database cannot keep EBCDIC key order, or `None`.
pub fn unsupported(dbd: &Dbd) -> Option<String> {
    match dbd.access {
        Access::Hidam | Access::Hdam | Access::Hisam | Access::Shisam => None,
        ref a => Some(format!("{}: EBCDIC key order is for HIDAM, HDAM, HISAM and SHISAM databases, not {}", dbd.name, format!("{a:?}").to_ascii_uppercase())),
    }
}

/// What the report of a new setting names.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    /// `SEGMENT.FIELD: positions ...` of every sequence field.
    pub keys: Vec<String>,
    /// Sequence fields whose characters are known only because `TYPE=C` is the default.
    pub by_default: Vec<String>,
    /// Sequence fields with a field of another type inside or across: that one wins.
    pub overlapped: Vec<String>,
}

impl KeyOrder {
    pub fn from_dbd(dbd: &Dbd) -> KeyOrder {
        let segs = dbd
            .segments
            .iter()
            .map(|s| {
                let data = characters(s);
                let key = s.seq_field().map_or_else(Mask::default, |f| data.slice(f.start, f.len));
                SegOrder { data, key }
            })
            .collect();
        KeyOrder { segs }
    }

    pub fn report(&self, dbd: &Dbd) -> Report {
        let mut r = Report::default();
        for (s, o) in dbd.segments.iter().zip(&self.segs) {
            let Some(f) = s.seq_field() else { continue };
            let name = format!("{}.{}", s.name, f.name);
            r.keys.push(format!("{name}: positions {}", o.key.ranges_text()));
            let same = |g: &&crate::dbd::Field| g.start < f.start + f.len && f.start < g.start + g.len && !g.name.starts_with('/');
            if s.fields.iter().filter(same).any(|g| g.ftype != b'C') && s.fields.iter().filter(same).any(|g| g.ftype == b'C') {
                r.overlapped.push(name.clone());
            }
            if dbd.default_type.iter().any(|(sn, fn_)| *sn == s.name && *fn_ == f.name)
                && s.fields.iter().filter(same).all(|g| dbd.default_type.iter().any(|(sn, fn_)| *sn == s.name && *fn_ == g.name))
            {
                r.by_default.push(name);
            }
        }
        r
    }

    /// The description the database keeps: the code page, then per segment type its name and
    /// the character positions of its data.
    pub fn to_bytes(&self, dbd: &Dbd) -> Vec<u8> {
        let mut t = format!("{HEADER}\n");
        for (s, o) in dbd.segments.iter().zip(&self.segs) {
            t += &format!("{} {}\n", s.name, o.data.ranges_text());
        }
        t.into_bytes()
    }

    /// The stored description, applied to the DBD that opens the database. The ranges are the
    /// stored ones; a DBD with other segment types, or a sequence field whose character
    /// positions cannot be told from them, is refused.
    pub fn from_bytes(dbd: &Dbd, bytes: &[u8]) -> Result<KeyOrder, String> {
        let text = std::str::from_utf8(bytes).ok();
        let mut lines = text.map(str::lines).into_iter().flatten();
        let bad = || format!("{}: the stored key order description cannot be read by this version of OliviaDB", dbd.name);
        if lines.next() != Some(HEADER) {
            return Err(bad());
        }
        let mut stored = std::collections::HashMap::new();
        for l in lines {
            let (name, ranges) = l.split_once(' ').ok_or_else(bad)?;
            stored.insert(name, Mask::parse(ranges).ok_or_else(bad)?);
        }
        let mut segs = vec![];
        for s in &dbd.segments {
            let data = stored.get(s.name.as_str()).cloned().ok_or_else(|| {
                format!("{}: segment type {} is not in the key order stored with the database; a change goes through unload and reload", dbd.name, s.name)
            })?;
            let key = s.seq_field().map_or_else(Mask::default, |f| data.slice(f.start, f.len));
            segs.push(SegOrder { data, key });
        }
        Ok(KeyOrder { segs })
    }

    /// Where the sequence field's character positions of `self` and `other` differ: one line
    /// per segment type, naming the field and both ranges. `of`: whose each side is.
    pub fn differences(&self, dbd: &Dbd, other: &KeyOrder, of: (&str, &str)) -> Vec<String> {
        dbd.segments
            .iter()
            .enumerate()
            .filter_map(|(i, s)| {
                let f = s.seq_field()?;
                let (a, b) = (&self.segs.get(i)?.key, &other.segs.get(i)?.key);
                (a != b).then(|| {
                    format!("segment {}, field {}: character positions {} in {}, {} in {}", s.name, f.name, a.ranges_text(), of.0, b.ranges_text(), of.1)
                })
            })
            .collect()
    }
}

/// The sequence field of segment type `seg` whose character positions, in `data`, hold
/// `byte`.
pub fn key_holding(dbd: &Dbd, seg: usize, data: &[u8], byte: u8) -> Option<String> {
    let s = &dbd.segments[seg];
    let f = s.seq_field()?;
    let mask = characters(s).slice(f.start, f.len);
    let key = data.get(f.start..f.start + f.len)?;
    mask.0.iter().any(|&(a, b)| key[a as usize..(b as usize).min(key.len())].contains(&byte)).then(|| f.name.clone())
}

/// Why programs of runtime `rt` cannot use `store`: EBCDIC key order is for data in ASCII,
/// whose keys it translates; EBCDIC data is in that order as it is.
pub fn admits(store: &crate::store::Store, rt: crate::Runtime) -> Result<(), String> {
    if store.order.get().is_some() && rt.charset == crate::ebcdic::Charset::Ebcdic {
        return Err(format!(
            "{}: the database keeps EBCDIC key order for programs that run in ASCII (runtime ascii-be or ascii-le); a runtime ebcdic is refused",
            store.dbd.name
        ));
    }
    Ok(())
}

/// Why a registered layout contradicts the character positions of a sequence field: it has a
/// packed, binary, floating point or byte field where the key holds characters, or a
/// character field where the key holds none.
pub fn check_layout(dbd: &Dbd, order: &KeyOrder, layout: &Layout) -> Result<(), String> {
    let Some(i) = dbd.segment(&layout.node_type) else { return Ok(()) };
    let (s, o) = (&dbd.segments[i], &order.segs[i]);
    let Some(k) = s.seq_field() else { return Ok(()) };
    let fields = layout.all_fields();
    for f in fields {
        let overlap = (f.offset + f.length).min(k.start + k.len).saturating_sub(f.offset.max(k.start));
        if overlap == 0 {
            continue;
        }
        let at = f.offset.max(k.start) - k.start;
        let here = o.key.slice(at, overlap);
        let says_text = matches!(f.encoding, Encoding::Char(_));
        let wrong = match f.encoding {
            // Zoned decimal is characters in ASCII data and bytes where the DBD says TYPE=Z.
            Encoding::Zoned => false,
            Encoding::Char(_) => here != Mask(vec![(0, overlap as u32)]),
            _ => !here.is_empty(),
        };
        if wrong {
            return Err(format!(
                "layout of {}: its field {} is {} where the key field {} of EBCDIC key order has character positions {}; they contradict: correct the DBD's FIELD statements (before the first record) or the layout",
                s.name,
                f.name,
                if says_text { "characters" } else { "not characters" },
                k.name,
                o.key.ranges_text()
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_is_cp037_with_high_values_kept_highest_and_is_reversible() {
        // Code page 037: digits sort after upper-case letters, those after lower-case ones.
        assert_eq!([to_order(b'a'), to_order(b'A'), to_order(b'1'), to_order(b' ')], [0x81, 0xC1, 0xF1, 0x40]);
        assert_eq!((to_order(0), to_order(0xFF)), (0, 0xFF));
        for b in 0..=255u8 {
            assert_eq!(from_order(to_order(b)), b);
        }
    }

    #[test]
    fn character_positions_are_type_c_less_the_other_types_inside() {
        let d = Dbd::parse(
            "         DBD   NAME=D,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=R,PARENT=0,BYTES=12
         FIELD NAME=(K,SEQ,U),BYTES=10,START=1
         FIELD NAME=NUM,BYTES=3,START=4,TYPE=P
         FIELD NAME=TAIL,BYTES=2,START=5,TYPE=C
         DBDGEN
         FINISH
         END
",
        )
        .unwrap();
        let o = KeyOrder::from_dbd(&d);
        // Positions 4-6 are packed, also where a TYPE=C field lies over them: it loses.
        assert_eq!(o.segs[0].data.ranges_text(), "1-3,7-10");
        assert_eq!(KeyOrder::from_bytes(&d, &o.to_bytes(&d)).unwrap(), o);
        let r = o.report(&d);
        assert_eq!(r.overlapped, ["R.K"]);
        assert!(r.by_default.is_empty(), "a part of the key is declared: {r:?}");
    }
}
