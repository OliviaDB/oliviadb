// SPDX-License-Identifier: Apache-2.0
//! Streaming converter between OliviaDB's portable DL/I segment unload format
//! (`spec/unload-format.md`: `HDBUNL01` and `HDBUNL02`) and the bulk NDJSON record stream
//! (`spec/operational-utilities.md`: `{"path":..., "fields":{...}}`), for data described
//! by a DBD.
//!
//! Field typing follows the DBD `FIELD` `TYPE=` rules used by the server's DL/I view
//! (IMS 15 System Utilities, SC27-6798-00, chapter 2, FIELD statement, TYPE=, PDF p. 131:
//! `C` characters, `P` packed decimal, `H` binary halfword, `F` binary fullword, `X`
//! hexadecimal). Any other `TYPE=`, and `H`/`F`/`P` outside their byte widths, are treated
//! as raw bytes (lower-case hexadecimal). Bytes that are not valid for their declared type
//! round-trip as `x:<UPPERHEX>`.
//!
//! What is text follows the `FIELD` statement, never the value. A `TYPE=C` field is written as
//! characters when every byte of it is a character of its code page (X'00' included) and no
//! field of another type lies in it. Otherwise it is written as its bytes under a mark of the
//! runtime they come from (`x037:`, `x819:`, `x819le:`), so that writing it for another runtime
//! converts it position by position instead of copying bytes of the wrong code page.

use crate::layout::{Enc, FieldLayout, SegLayout, decode, encode, key_text};
use oliviadb_dli::Runtime;
use oliviadb_dli::dbd::{Dbd, Segment};
use oliviadb_dli::ebcdic::{A2E, Charset};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{BufRead, BufWriter, Read, Write};

pub const MAGIC1: &[u8; 8] = b"HDBUNL01";
pub const MAGIC2: &[u8; 8] = b"HDBUNL02";
const MAX_NDJSON_LINE: u64 = 1024 * 1024;
const MAX_LAYOUT_JSON: usize = 4 * 1024 * 1024;
const MAX_SEGMENT_DATA: usize = 16 * 1024 * 1024;

/// Twin counters keyed by `(parent path steps, segment index, raw key bytes)`.
pub type TwinState = HashMap<(Vec<String>, usize, Vec<u8>), u32>;

/// One decoded bulk record `(path, fields)`.
pub type UnloadRecord = (String, Map<String, Value>);

/// Field encoding of a DBD `FIELD` statement, matching `oliviadb-server`'s DL/I view.
pub fn dbd_field_enc(ftype: u8, len: usize) -> Enc {
    match ftype {
        b'C' => Enc::Char,
        b'P' if (1..=19).contains(&len) => Enc::Packed { scale: 0, signed: true },
        b'H' if len == 2 => Enc::Binary { scale: 0, signed: true, native: false },
        b'F' if len == 4 => Enc::Binary { scale: 0, signed: true, native: false },
        _ => Enc::Hex,
    }
}

/// Segment field layout derived from a DBD's `FIELD` statements (excluding `/`-prefixed
/// system fields), matching `oliviadb-server`'s DL/I view.
pub fn dbd_seg_layout(seg: &Segment) -> SegLayout {
    let fields = seg
        .fields
        .iter()
        .filter(|f| !f.name.starts_with('/'))
        .map(|f| FieldLayout {
            name: f.name.clone(),
            offset: f.start,
            len: f.len,
            enc: dbd_field_enc(f.ftype, f.len),
            description: None,
            labels: vec![],
            cond: None,
        })
        .collect();
    SegLayout { fields, derived: vec![], description: None }
}

/// The mark in front of a field's bytes that says which runtime they are of.
fn tag(rt: Runtime) -> &'static str {
    match (rt.charset, rt.big_endian) {
        (Charset::Ebcdic, _) => "x037:",
        (Charset::Ascii, true) => "x819:",
        (Charset::Ascii, false) => "x819le:",
    }
}

fn tagged(s: &str) -> Option<(Runtime, Vec<u8>)> {
    [Runtime::EBCDIC, Runtime::ASCII_BE, Runtime::ASCII_LE].into_iter().find_map(|rt| Some((rt, unhex(s.strip_prefix(tag(rt))?)?)))
}

/// Which `TYPE=C` fields that consist of X'FF' only keep their bytes when the character set
/// changes (`--high-values`). X'FF' is no character of code page 037, so without this such a
/// field is refused: the operator says that it means HIGH-VALUES.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum HighValues {
    #[default]
    Refuse,
    Keep,
    /// Only the fields named `SEGMENT.FIELD`.
    KeepOnly(BTreeSet<String>),
}

impl HighValues {
    /// `refuse`, `keep`, or `keep:SEGMENT.FIELD[,SEGMENT.FIELD...]`.
    pub fn parse(s: &str) -> Result<HighValues, String> {
        match s {
            "refuse" => Ok(HighValues::Refuse),
            "keep" => Ok(HighValues::Keep),
            _ => match s.strip_prefix("keep:") {
                Some(list) if list.split(',').all(|f| f.split_once('.').is_some_and(|(a, b)| !a.is_empty() && !b.is_empty())) => {
                    Ok(HighValues::KeepOnly(list.split(',').map(str::to_ascii_uppercase).collect()))
                }
                _ => Err(format!("--high-values {s:?}: must be refuse, keep or keep:SEGMENT.FIELD[,...]")),
            },
        }
    }

    /// The named fields that the database does not have.
    pub fn unknown(&self, dbd: &Dbd) -> Vec<String> {
        let HighValues::KeepOnly(names) = self else { return vec![] };
        let has = |n: &str| {
            n.split_once('.').is_some_and(|(s, f)| dbd.segment(s).is_some_and(|i| dbd.segments[i].fields.iter().any(|x| x.name == f && x.ftype == b'C')))
        };
        names.iter().filter(|n| !has(n)).cloned().collect()
    }

    fn keeps(&self, name: &str) -> bool {
        match self {
            HighValues::Refuse => false,
            HighValues::Keep => true,
            HighValues::KeepOnly(n) => n.contains(name),
        }
    }
}

/// Why a field cannot be written for another character set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Why {
    NotCharacters,
    HighValues,
    PartHighValues,
    LooksLikeHighValues,
}

impl Why {
    pub fn text(self) -> &'static str {
        match self {
            Why::NotCharacters => {
                "bytes that are not characters in a TYPE=C field: declare the part that holds them with a FIELD statement (TYPE=P, X, H or F)"
            }
            Why::HighValues => "the field is X'FF' throughout (HIGH-VALUES), which is no character: say --high-values keep to keep these bytes",
            Why::PartHighValues => "X'FF' (HIGH-VALUES) in a part of the field: declare that part with a FIELD statement of its own",
            Why::LooksLikeHighValues => {
                "the field is the letter U+00FF throughout, which would become the same bytes as the HIGH-VALUES that --high-values keeps"
            }
        }
    }
}

/// A field that cannot be converted. `bytes` are data: shown only with `--show-keys`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    /// `SEGMENT.FIELD`
    pub field: String,
    pub why: Why,
    pub bytes: Vec<u8>,
}

/// Why a record was not encoded.
#[derive(Debug)]
pub enum Refused {
    Record(String),
    /// Fields that cannot be converted to the target's character set.
    Fields(Vec<Refusal>),
}

impl From<String> for Refused {
    fn from(s: String) -> Refused {
        Refused::Record(s)
    }
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refused::Record(s) => f.write_str(s),
            Refused::Fields(r) => {
                for (i, r) in r.iter().enumerate() {
                    write!(f, "{}{}: {}", if i > 0 { "; " } else { "" }, r.field, r.why.text())?;
                }
                Ok(())
            }
        }
    }
}

/// U+0000 is COBOL's LOW-VALUES and the same byte in both code pages; the other control codes
/// are not text.
fn is_character(c: u8) -> bool {
    c == 0 || !(c < 0x20 || (0x7F..0xA0).contains(&c))
}

fn high_values(b: &[u8]) -> bool {
    !b.is_empty() && b.iter().all(|&x| x == 0xFF)
}

fn range(f: &FieldLayout) -> std::ops::Range<usize> {
    f.offset..f.offset + f.len
}

/// Whether the `TYPE=C` field `fl` of the segment `data` can be written as characters.
fn is_text(layout: &SegLayout, fl: &FieldLayout, data: &[u8], rt: Runtime) -> bool {
    range(fl).all(|i| {
        data.get(i).is_some_and(|&b| is_character(rt.charset.decode_byte(b)))
            && !layout
                .fields
                .iter()
                .any(|g| range(g).contains(&i) && (g.enc != Enc::Char || (rt.charset == Charset::Ascii && data.get(range(g)).is_some_and(high_values))))
    })
}

/// The bytes of the `TYPE=C` field `fl`, taken from a segment of runtime `from`, for runtime
/// `to`: positions of fields of other types keep their bytes (binary ones in the target's byte
/// order), the others are recoded. The names of the fields kept as HIGH-VALUES go to `kept`.
fn convert_bytes(
    seg: &str,
    layout: &SegLayout,
    fl: &FieldLayout,
    b: &[u8],
    (from, to): (Runtime, Runtime),
    keep: &HighValues,
    kept: &mut BTreeSet<String>,
) -> Result<Vec<u8>, Refusal> {
    let mut out = b.to_vec();
    if from == to {
        return Ok(out);
    }
    let refusal = |name: &str, why| Refusal { field: format!("{seg}.{name}"), why, bytes: b.to_vec() };
    let inside = |g: &FieldLayout| g.offset >= fl.offset && g.offset + g.len <= fl.offset + fl.len;
    for i in range(fl) {
        let at = i - fl.offset;
        if let Some(g) = layout.fields.iter().find(|g| g.enc != Enc::Char && range(g).contains(&i)) {
            if matches!(g.enc, Enc::Binary { .. }) && from.big_endian != to.big_endian && inside(g) {
                out[at] = b[g.offset + g.len - 1 - (i - g.offset) - fl.offset];
            }
            continue;
        }
        if from.charset == to.charset {
            continue;
        }
        // The declared parts that hold this position (the field itself among them).
        let parts = || layout.fields.iter().filter(|g| g.enc == Enc::Char && inside(g) && range(g).contains(&i));
        let bytes_of = |g: &FieldLayout| &b[g.offset - fl.offset..g.offset - fl.offset + g.len];
        if let Some(g) = parts().find(|g| high_values(bytes_of(g))) {
            let name = format!("{seg}.{}", g.name);
            if !keep.keeps(&name) {
                return Err(refusal(&g.name, Why::HighValues));
            }
            kept.insert(name);
            continue;
        }
        if from.charset == Charset::Ebcdic
            && let Some(g) = parts().find(|g| keep.keeps(&format!("{seg}.{}", g.name)) && bytes_of(g).iter().all(|&x| x == A2E[0xFF]))
        {
            return Err(refusal(&g.name, Why::LooksLikeHighValues));
        }
        let c = from.charset.decode_byte(b[at]);
        if !is_character(c) {
            return Err(refusal(&fl.name, if b[at] == 0xFF { Why::PartHighValues } else { Why::NotCharacters }));
        }
        out[at] = to.charset.encode_byte(c);
    }
    Ok(out)
}

/// The value of the field `fl` of the segment `data`, as records carry it.
pub fn field_value(seg: &Segment, fl: &FieldLayout, data: &[u8], rt: Runtime) -> Value {
    let Some(b) = data.get(fl.offset..fl.offset + fl.len) else {
        return Value::String(x_text(data.get(fl.offset.min(data.len())..).unwrap_or(&[])));
    };
    match fl.enc {
        Enc::Char => {
            if is_text(&dbd_seg_layout(seg), fl, data, rt) {
                let s: String = rt.charset.decode(b).iter().map(|&c| c as char).collect();
                Value::String(s.trim_end_matches(' ').to_string())
            } else {
                Value::String(format!("{}{}", tag(rt), b.iter().map(|x| format!("{x:02X}")).collect::<String>()))
            }
        }
        Enc::Hex => Value::String(hex_lower(b)),
        Enc::Binary { .. } => {
            let t = decode(fl, b, rt);
            match t.parse::<i64>() {
                Ok(n) => json!(n),
                Err(_) => Value::String(x_text(b)),
            }
        }
        // A number only when it gives the same bytes back (the sign of a packed value may be
        // written in several ways).
        Enc::Packed { .. } | Enc::Zoned { .. } => {
            let t = decode(fl, b, rt);
            Value::String(if encode(fl, &t, rt).as_deref() == Some(b) { t } else { x_text(b) })
        }
    }
}

/// The text of the sequence field `sf` in a record's path.
pub fn path_key(seg: &Segment, sf: &FieldLayout, data: &[u8], rt: Runtime) -> String {
    match sf.enc {
        Enc::Char => field_value(seg, sf, data, rt).as_str().unwrap_or_default().to_string(),
        _ => key_text(sf, data.get(sf.offset..sf.offset + sf.len).unwrap_or(&[]), rt),
    }
}

/// Sequence-field layout of `seg`, if it defines a sequence field.
pub fn seq_field_layout(seg: &Segment) -> Option<FieldLayout> {
    let f = seg.seq_field()?;
    Some(FieldLayout { name: f.name.clone(), offset: f.start, len: f.len, enc: dbd_field_enc(f.ftype, f.len), description: None, labels: vec![], cond: None })
}

/// Percent-encode a path key (every byte but ASCII letters, digits and `-._:`).
pub fn pct_encode(s: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(s.len());
    for &c in s.as_bytes() {
        if c.is_ascii_alphanumeric() || b"-._:".contains(&c) {
            out.push(c as char);
        } else {
            out.push('%');
            out.push(HEX[(c >> 4) as usize] as char);
            out.push(HEX[(c & 15) as usize] as char);
        }
    }
    out
}

/// Percent-decode a path key (keeps `+` literal).
pub fn pct_decode(s: &str) -> Result<String, String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let h = s.get(i + 1..i + 3).ok_or_else(|| format!("invalid percent escape in {s:?}"))?;
            let v = u8::from_str_radix(h, 16).map_err(|_| format!("invalid percent escape %{h} in {s:?}"))?;
            out.push(v);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| format!("non-UTF-8 percent escape in {s:?}"))
}

/// Bijective base-255 ordinal digits (`0x01..=0xFF`) for twin `n` (1-based).
pub fn ordinal(mut n: u32) -> Vec<u8> {
    let mut v = vec![];
    while n > 0 {
        let r = (n - 1) % 255;
        v.push(r as u8 + 1);
        n = (n - 1) / 255;
    }
    v.reverse();
    v
}

/// Decode bijective base-255 ordinal digits back to a 1-based twin ordinal.
pub fn ordinal_of(digits: &[u8]) -> Option<u32> {
    if digits.is_empty() || digits.len() > 4 || digits.contains(&0) {
        return None;
    }
    digits.iter().try_fold(0u32, |n, &d| n.checked_mul(255)?.checked_add(d as u32))
}

fn hex_lower(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn x_text(b: &[u8]) -> String {
    format!("x:{}", b.iter().map(|x| format!("{x:02X}")).collect::<String>())
}

fn unhex(h: &str) -> Option<Vec<u8>> {
    if !h.len().is_multiple_of(2) {
        return None;
    }
    (0..h.len()).step_by(2).map(|i| u8::from_str_radix(h.get(i..i + 2)?, 16).ok()).collect()
}

/// One parsed step of a DL/I bulk record path (`SEG/key[~ord]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathStep {
    pub seg_idx: usize,
    pub key: Option<String>,
    pub nth: u32,
    /// Exact `SEG/raw` text for ancestor matching.
    pub raw: String,
}

/// Parse a bulk record path (`DBD/SEG/key[/SEG/key...]`) against `dbd`.
/// Requires exact node paths (no listings, no positional `[n]` syntax, explicit `~ord` on
/// non-unique or unkeyed segments).
pub fn parse_bulk_path(dbd: &Dbd, path: &str) -> Result<Vec<PathStep>, String> {
    let parts: Vec<&str> = path.split('/').collect();
    if parts.iter().any(|x| x.is_empty()) || parts.len() < 3 || parts.len().is_multiple_of(2) {
        return Err(format!("{path:?}: expected exact DL/I path DBD/SEG/key[/...]"));
    }
    let dbd_name = pct_decode(parts[0])?;
    if dbd_name != dbd.name {
        return Err(format!("{path:?}: path names database {dbd_name}, expected {}", dbd.name));
    }
    let mut steps = Vec::with_capacity((parts.len() - 1) / 2);
    let mut parent: Option<usize> = None;
    let mut i = 1;
    while i < parts.len() {
        let sname = pct_decode(parts[i])?;
        let raw_key = parts[i + 1];
        let seg_idx = dbd.segment(&sname).ok_or_else(|| format!("{path:?}: segment {sname} is not in {}", dbd.name))?;
        let seg = &dbd.segments[seg_idx];
        if seg.parent != parent {
            return Err(format!("{path:?}: segment {sname} does not follow its parent in {}", dbd.name));
        }
        if raw_key.starts_with('[') && raw_key.ends_with(']') {
            return Err(format!("{path:?}: positional twin syntax {raw_key:?} is not allowed; use ~ordinal"));
        }
        let needs_ord = !seg.unique_key();
        let (kpart, nth) = match raw_key.rfind('~') {
            Some(pos) if needs_ord => {
                let ord_bytes = unhex(&raw_key[pos + 1..]).ok_or_else(|| format!("{path:?}: invalid twin ordinal in {raw_key:?}"))?;
                let nth = ordinal_of(&ord_bytes).ok_or_else(|| format!("{path:?}: invalid twin ordinal in {raw_key:?}"))?;
                (&raw_key[..pos], nth)
            }
            Some(_) => return Err(format!("{path:?}: unique-key segment {sname} must not carry a twin ordinal")),
            None if needs_ord => return Err(format!("{path:?}: segment {sname} requires a twin ordinal (~xx)")),
            None => (raw_key, 1),
        };
        let key = match seg.seq_field() {
            Some(_) => Some(pct_decode(kpart)?),
            None if kpart.is_empty() => None,
            None => return Err(format!("{path:?}: unkeyed segment {sname} must not carry key text before ~")),
        };
        steps.push(PathStep { seg_idx, key, nth, raw: format!("{sname}/{raw_key}") });
        parent = Some(seg_idx);
        i += 2;
    }
    Ok(steps)
}

/// Decode one stored segment's bytes into a JSON `fields` object using `seg`'s DBD layout.
pub fn decode_segment(seg: &Segment, data: &[u8], rt: Runtime) -> Result<Map<String, Value>, String> {
    if seg.is_variable() {
        if data.len() < 2 {
            return Err(format!("{}: variable-length segment data shorter than 2-byte LL field", seg.name));
        }
        let ll = if rt.big_endian { u16::from_be_bytes([data[0], data[1]]) } else { u16::from_le_bytes([data[0], data[1]]) } as usize;
        let seq_end = seg.seq_field().map_or(2, |f| (f.start + f.len).max(2));
        if ll != data.len() {
            return Err(format!("{}: variable-length segment LL={ll} does not match record data length {}", seg.name, data.len()));
        }
        if ll > seg.bytes || ll < seq_end {
            return Err(format!("{}: variable-length segment LL={ll} outside allowed range {seq_end}..={}", seg.name, seg.bytes));
        }
    } else if data.len() != seg.bytes {
        return Err(format!("{}: segment data length {} differs from DBD BYTES={}", seg.name, data.len(), seg.bytes));
    }

    let layout = dbd_seg_layout(seg);
    // Bytes no FIELD covers cannot travel in the field records; refuse rather than
    // let a reload fill them with spaces.
    let mut covered = vec![false; data.len()];
    for fl in &layout.fields {
        for c in covered.iter_mut().skip(fl.offset).take(fl.len) {
            *c = true;
        }
    }
    if let Some(pos) = (0..data.len()).find(|&i| !covered[i] && data[i] != rt.charset.space()) {
        return Err(format!("{}: byte offset {pos} is covered by no FIELD of the DBD and is not a space; it cannot be written as bulk fields", seg.name));
    }
    let mut fields = Map::new();
    for fl in &layout.fields {
        fields.insert(fl.name.clone(), field_value(seg, fl, data, rt));
    }
    Ok(fields)
}

/// Encode one JSON field value to its exact stored bytes according to `fl`, a field of `seg`.
/// The names of the fields kept as HIGH-VALUES go to `kept`.
pub fn encode_field(seg: &Segment, fl: &FieldLayout, val: &Value, rt: Runtime, keep: &HighValues, kept: &mut BTreeSet<String>) -> Result<Vec<u8>, Refused> {
    let seg_name = &seg.name;
    let err = |msg: &str| Refused::Record(format!("{seg_name}.{}: {msg}", fl.name));
    match fl.enc {
        Enc::Char => {
            let s = val.as_str().ok_or_else(|| err("expected a string for TYPE=C field"))?;
            if let Some((from, raw)) = tagged(s) {
                if raw.len() != fl.len {
                    return Err(err(&format!("expected {} bytes after {:?}, got {}", fl.len, tag(from), raw.len())));
                }
                return convert_bytes(seg_name, &dbd_seg_layout(seg), fl, &raw, (from, rt), keep, kept).map_err(|r| Refused::Fields(vec![r]));
            }
            if let Some(h) = s.strip_prefix("x:")
                && h.len() == fl.len * 2
                && let Some(raw) = unhex(h)
            {
                return Ok(raw);
            }
            if let Some(why) = oliviadb_dli::ebcdic::outside_code_page(s, rt.charset) {
                return Err(err(&why));
            }
            let mut b = rt.charset.encode(&s.chars().map(|c| c as u8).collect::<Vec<u8>>());
            if b.len() > fl.len {
                return Err(err(&format!("value of {} bytes exceeds {}-byte TYPE=C field", b.len(), fl.len)));
            }
            b.resize(fl.len, rt.charset.space());
            let name = format!("{seg_name}.{}", fl.name);
            if rt.charset == Charset::Ascii && high_values(&b) && keep.keeps(&name) {
                return Err(Refused::Fields(vec![Refusal { field: name, why: Why::LooksLikeHighValues, bytes: b }]));
            }
            Ok(b)
        }
        Enc::Hex => {
            let s = val.as_str().ok_or_else(|| err("expected a hex string for TYPE=X/bytes field"))?;
            let h = s.strip_prefix("x:").unwrap_or(s);
            let raw = unhex(h).ok_or_else(|| err(&format!("invalid hex value {s:?}")))?;
            if raw.len() != fl.len {
                return Err(err(&format!("expected {} bytes ({} hex chars), got {} bytes", fl.len, fl.len * 2, raw.len())));
            }
            Ok(raw)
        }
        Enc::Packed { .. } => {
            let text = match val {
                Value::String(s) => s.clone(),
                Value::Number(n) => {
                    if let Some(i) = n.as_i64() {
                        i.to_string()
                    } else if let Some(u) = n.as_u64() {
                        u.to_string()
                    } else {
                        return Err(err("expected an integer or decimal string for TYPE=P field"));
                    }
                }
                _ => return Err(err("expected a decimal string for TYPE=P field")),
            };
            encode(fl, &text, rt).ok_or_else(|| err(&format!("value {text:?} does not fit {}-byte TYPE=P packed decimal field", fl.len)))
        }
        Enc::Binary { .. } => match val {
            Value::Number(n) => {
                let i = n.as_i64().ok_or_else(|| err("expected an integer for binary field"))?;
                let s = i.to_string();
                encode(fl, &s, rt).ok_or_else(|| err(&format!("integer {i} does not fit {}-byte binary field", fl.len)))
            }
            Value::String(s) if s.starts_with("x:") => {
                encode(fl, s, rt).ok_or_else(|| err(&format!("hex value {s:?} does not fit {}-byte binary field", fl.len)))
            }
            _ => Err(err(&format!("expected an integer for {}-byte binary field", fl.len))),
        },
        Enc::Zoned { .. } => {
            let s = val.as_str().ok_or_else(|| err("expected a string for zoned decimal field"))?;
            encode(fl, s, rt).ok_or_else(|| err(&format!("value {s:?} does not fit {}-byte zoned decimal field", fl.len)))
        }
    }
}

/// The quoted parts of a refusal of a record (its path, key and field values) are shown only
/// with `--show-keys`; the line number says which record it is.
fn without_keys(e: String) -> String {
    if oliviadb_core::db::show_keys() {
        return e;
    }
    let (mut out, mut quoted, mut escaped, mut hid) = (String::new(), false, false, false);
    for c in e.chars() {
        match c {
            _ if escaped => escaped = false,
            '\\' if quoted => escaped = true,
            '"' => {
                if !quoted {
                    out.push_str("\"...\"");
                    hid = true;
                }
                quoted = !quoted;
            }
            c if !quoted => out.push(c),
            _ => {}
        }
    }
    if hid {
        out.push_str(" (--show-keys shows the quoted text)");
    }
    out
}

/// Encode a JSON `fields` object into a stored segment byte vector using `seg`'s DBD layout.
///
/// * `path_key`: when `Some`, checked against the sequence field (and used to populate it if
///   absent from `fields`).
/// * `require_all`: when `true` (bulk load), every non-key DBD field must be present in
///   `fields`. When `false` (export conversion under a view that may hide fields via SENFLD),
///   absent fields remain blank-filled with `rt.charset.space()`.
pub fn encode_segment(seg: &Segment, fields: &Map<String, Value>, path_key: Option<&str>, require_all: bool, rt: Runtime) -> Result<Vec<u8>, String> {
    encode_segment_with(seg, fields, path_key, require_all, rt, &HighValues::Refuse, &mut BTreeSet::new()).map_err(|e| e.to_string())
}

/// [`encode_segment`] with the choice about HIGH-VALUES; every field that cannot be converted
/// is named, not only the first.
pub fn encode_segment_with(
    seg: &Segment,
    fields: &Map<String, Value>,
    path_key: Option<&str>,
    require_all: bool,
    rt: Runtime,
    keep: &HighValues,
    kept: &mut BTreeSet<String>,
) -> Result<Vec<u8>, Refused> {
    let layout = dbd_seg_layout(seg);
    for k in fields.keys() {
        if layout.field(k).is_none() {
            return Err(format!("{}: unknown field {k:?} (not in DBD)", seg.name).into());
        }
    }

    let seg_len = if let Some(min) = seg.min_bytes {
        let ll_field =
            layout.fields.iter().find(|f| f.offset == 0 && f.len == 2 && matches!(f.enc, Enc::Binary { .. })).ok_or_else(|| {
                format!("{}: variable-length segment (BYTES=({},{min})) requires a 2-byte TYPE=H length field at START=1", seg.name, seg.bytes)
            })?;
        let val = fields.get(&ll_field.name).ok_or_else(|| format!("{}.{}: length field is required for variable-length segment", seg.name, ll_field.name))?;
        let raw = encode_field(seg, ll_field, val, rt, keep, kept)?;
        let ll = if rt.big_endian { u16::from_be_bytes([raw[0], raw[1]]) } else { u16::from_le_bytes([raw[0], raw[1]]) } as usize;
        let seq_end = seg.seq_field().map_or(2, |f| (f.start + f.len).max(2));
        let lo = min.max(seq_end).max(2);
        if ll < lo || ll > seg.bytes {
            return Err(format!("{}: variable-length LL={ll} outside allowed range {lo}..={}", seg.name, seg.bytes).into());
        }
        ll
    } else {
        seg.bytes
    };

    let mut buf = vec![rt.charset.space(); seg_len];
    let mut written = vec![false; seg_len];
    let seq_name = seg.seq_field().map(|f| f.name.as_str());

    let mut refused: Vec<Refusal> = vec![];
    let path_key_bytes = match (seq_field_layout(seg), path_key) {
        (Some(sf), Some(pk)) => match sf.enc {
            Enc::Char => match encode_field(seg, &sf, &Value::String(pk.to_string()), rt, keep, kept) {
                Ok(b) => Some(b),
                // The field itself is refused below, once.
                Err(Refused::Fields(_)) => None,
                Err(e) => return Err(e),
            },
            _ => Some(encode(&sf, pk, rt).ok_or_else(|| format!("{}.{}: path key {pk:?} does not fit sequence field", seg.name, sf.name))?),
        },
        (None, Some(pk)) => return Err(format!("{}: unkeyed segment cannot carry path key {pk:?}", seg.name).into()),
        _ => None,
    };

    for fl in &layout.fields {
        let is_seq = seq_name == Some(fl.name.as_str());
        let bytes = match fields.get(&fl.name) {
            Some(val) => {
                let b = match encode_field(seg, fl, val, rt, keep, kept) {
                    Ok(b) => b,
                    Err(Refused::Fields(r)) => {
                        refused.extend(r);
                        continue;
                    }
                    Err(e) => return Err(e),
                };
                if is_seq
                    && let Some(ref pkb) = path_key_bytes
                    && b != *pkb
                {
                    return Err(format!("{}.{}: field value differs from path key {:?}", seg.name, fl.name, path_key.unwrap()).into());
                }
                Some(b)
            }
            None if is_seq => {
                if let Some(ref pkb) = path_key_bytes {
                    Some(pkb.clone())
                } else {
                    return Err(format!("{}.{}: sequence field is required", seg.name, fl.name).into());
                }
            }
            None if require_all => {
                return Err(format!("{}.{}: missing field", seg.name, fl.name).into());
            }
            None => None,
        };
        if let Some(b) = bytes {
            if fl.offset + fl.len > seg_len {
                return Err(format!("{}.{}: offset {} + length {} exceeds segment length {seg_len}", seg.name, fl.name, fl.offset, fl.len).into());
            }
            for (i, &byte) in b.iter().enumerate() {
                let pos = fl.offset + i;
                if written[pos] && buf[pos] != byte {
                    return Err(format!("{}.{}: overlapping field conflicts at byte offset {pos}", seg.name, fl.name).into());
                }
                buf[pos] = byte;
                written[pos] = true;
            }
        }
    }
    if !refused.is_empty() {
        return Err(Refused::Fields(refused));
    }
    Ok(buf)
}

/// Streaming reader of an OliviaDB unload file (`HDBUNL01` or `HDBUNL02`,
/// `spec/unload-format.md`) producing `(path, fields)` bulk records.
pub struct UnloadReader<'a, R: Read> {
    dbd: &'a Dbd,
    rt: Runtime,
    inp: R,
    v2: bool,
    layout_count: u32,
    stack: Vec<(usize, String)>,
    seen: TwinState,
    done: bool,
    /// Refuse a key that holds this byte in a character position.
    refuse_in_key: Option<u8>,
    records: u64,
}

fn read_exact_or_eof(r: &mut impl Read, buf: &mut [u8]) -> Result<(), String> {
    r.read_exact(buf).map_err(|e| format!("unload file: {e}"))
}

impl<'a, R: Read> UnloadReader<'a, R> {
    pub fn new(dbd: &'a Dbd, rt: Runtime, inp: R) -> Result<Self, String> {
        Self::with_twin_state(dbd, rt, inp, HashMap::new())
    }

    /// Create a reader seeded with twin counters from earlier part files of the same load.
    pub fn with_twin_state(dbd: &'a Dbd, rt: Runtime, mut inp: R, seen: TwinState) -> Result<Self, String> {
        let mut magic = [0u8; 8];
        read_exact_or_eof(&mut inp, &mut magic)?;
        let v2 = &magic == MAGIC2;
        if &magic != MAGIC1 && !v2 {
            return Err("unload file: bad magic (expected HDBUNL01 or HDBUNL02)".into());
        }
        let mut l2 = [0u8; 2];
        read_exact_or_eof(&mut inp, &mut l2)?;
        let name_len = u16::from_be_bytes(l2) as usize;
        let mut name = vec![0u8; name_len];
        read_exact_or_eof(&mut inp, &mut name)?;
        let name = String::from_utf8(name).map_err(|_| "unload file: database name is not UTF-8".to_string())?;
        if name != dbd.name {
            return Err(format!("unload file holds database {name}, expected {}", dbd.name));
        }
        let mut layout_count = 0u32;
        if v2 {
            let mut c4 = [0u8; 4];
            read_exact_or_eof(&mut inp, &mut c4)?;
            layout_count = u32::from_be_bytes(c4);
            for i in 0..layout_count {
                let mut digest = [0u8; 32];
                read_exact_or_eof(&mut inp, &mut digest)?;
                read_exact_or_eof(&mut inp, &mut c4)?;
                let jlen = u32::from_be_bytes(c4) as usize;
                if jlen > MAX_LAYOUT_JSON {
                    return Err(format!("unload file: layout {i} JSON exceeds {} bytes", MAX_LAYOUT_JSON));
                }
                let mut j = vec![0u8; jlen];
                read_exact_or_eof(&mut inp, &mut j)?;
                if oliviadb_core::sha256::digest(&j) != digest {
                    return Err(format!("unload file: layout {} digest does not match its JSON", i + 1));
                }
                if std::str::from_utf8(&j).is_err() {
                    return Err(format!("unload file: layout {} JSON is not UTF-8", i + 1));
                }
            }
        }
        Ok(Self { dbd, rt, inp, v2, layout_count, stack: vec![], seen, done: false, refuse_in_key: None, records: 0 })
    }

    /// Consume the reader and return its twin counters (for continuing on a subsequent part).
    pub fn into_twin_state(self) -> TwinState {
        self.seen
    }

    /// For a load of EBCDIC data into a database with EBCDIC key order: the letter U+00FF
    /// (X'DF') in a key has no place there and is refused.
    pub fn refuse_u00ff_in_keys(&mut self) {
        self.refuse_in_key = Some(0xDF);
    }

    /// Read the next `(path, fields)` record, or `Ok(None)` at the trailing `0x00` marker.
    pub fn next_record(&mut self) -> Result<Option<UnloadRecord>, String> {
        if self.done {
            return Ok(None);
        }
        let mut lvl = [0u8; 1];
        read_exact_or_eof(&mut self.inp, &mut lvl)?;
        if lvl[0] == 0 {
            // Confirm no unexpected trailing bytes after the end marker.
            let mut extra = [0u8; 1];
            match self.inp.read(&mut extra) {
                Ok(0) => {}
                Ok(_) => return Err("unload file: unexpected trailing bytes after 0x00 end marker".into()),
                Err(e) => return Err(format!("unload file: {e}")),
            }
            self.done = true;
            return Ok(None);
        }
        let level = lvl[0] as usize;
        let mut sl = [0u8; 1];
        read_exact_or_eof(&mut self.inp, &mut sl)?;
        let mut sname = vec![0u8; sl[0] as usize];
        read_exact_or_eof(&mut self.inp, &mut sname)?;
        let sname = String::from_utf8(sname).map_err(|_| "unload file: segment name is not UTF-8".to_string())?;
        let mut l4 = [0u8; 4];
        read_exact_or_eof(&mut self.inp, &mut l4)?;
        let dlen = u32::from_be_bytes(l4) as usize;
        if dlen > MAX_SEGMENT_DATA {
            return Err(format!("unload file: segment {sname} data length {dlen} exceeds limit"));
        }
        let mut data = vec![0u8; dlen];
        read_exact_or_eof(&mut self.inp, &mut data)?;
        if self.v2 {
            read_exact_or_eof(&mut self.inp, &mut l4)?;
            let lix = u32::from_be_bytes(l4);
            if lix > self.layout_count {
                return Err(format!("unload file: layout index {lix} exceeds layout table size {}", self.layout_count));
            }
            read_exact_or_eof(&mut self.inp, &mut l4)?; // variant (ignored when decoding via DBD)
        }

        let seg_idx = self.dbd.segment(&sname).ok_or_else(|| format!("unload file: segment {sname} not in {}", self.dbd.name))?;
        let seg = &self.dbd.segments[seg_idx];
        self.records += 1;
        if let Some(b) = self.refuse_in_key
            && let Some(field) = oliviadb_dli::keyorder::key_holding(self.dbd, seg_idx, &data, b)
        {
            return Err(format!(
                "unload file: record {}, segment {sname}, field {field}: the key holds X'{b:02X}' (the letter U+00FF), which in EBCDIC key order \
                 would sort as HIGH-VALUES and not where it does on the source system",
                self.records
            ));
        }
        if seg.level as usize != level {
            return Err(format!("unload file: {sname} at level {level}, DBD says {}", seg.level));
        }
        if level > self.stack.len() + 1 {
            return Err(format!("unload file: {sname} at level {level} out of hierarchic sequence"));
        }
        self.stack.truncate(level - 1);
        if level > 1 && seg.parent != Some(self.stack[level - 2].0) {
            return Err(format!("unload file: {sname} does not follow its parent segment type"));
        }

        let fields = decode_segment(seg, &data, self.rt)?;
        let raw_key = match seg.seq_field() {
            Some(f) => data.get(f.start..f.start + f.len).ok_or_else(|| format!("unload file: {sname} too short for sequence field"))?.to_vec(),
            None => vec![],
        };
        let mut step_text = String::new();
        if let Some(sf) = seq_field_layout(seg) {
            step_text.push_str(&pct_encode(&path_key(seg, &sf, &data, self.rt)));
        }
        if !seg.unique_key() {
            let parent_steps: Vec<String> = self.stack.iter().map(|(_, s)| s.clone()).collect();
            let nth = self.seen.entry((parent_steps, seg_idx, raw_key)).or_insert(0);
            *nth += 1;
            step_text.push('~');
            step_text.push_str(&hex_lower(&ordinal(*nth)));
        }
        self.stack.push((seg_idx, format!("{}/{}", seg.name, step_text)));
        let mut path = self.dbd.name.clone();
        for (_, s) in &self.stack {
            path.push('/');
            path.push_str(s);
        }
        Ok(Some((path, fields)))
    }
}

impl<R: Read> Iterator for UnloadReader<'_, R> {
    type Item = Result<UnloadRecord, String>;

    fn next(&mut self) -> Option<Self::Item> {
        match self.next_record() {
            Ok(Some(rec)) => Some(Ok(rec)),
            Ok(None) => None,
            Err(e) => {
                self.done = true;
                Some(Err(e))
            }
        }
    }
}

/// Streaming writer of an OliviaDB `HDBUNL01` unload file (`spec/unload-format.md`) from
/// `(path, fields)` bulk records.
pub struct UnloadWriter<'a, W: Write> {
    dbd: &'a Dbd,
    rt: Runtime,
    out: BufWriter<W>,
    stack: Vec<(usize, String)>,
    count: u64,
    keep: HighValues,
    /// Per `SEGMENT.FIELD`: the records in which it was kept as HIGH-VALUES.
    pub kept: BTreeMap<String, u64>,
}

impl<'a, W: Write> UnloadWriter<'a, W> {
    pub fn new(dbd: &'a Dbd, rt: Runtime, out: W) -> Result<Self, String> {
        let mut out = BufWriter::new(out);
        let name_len = u16::try_from(dbd.name.len()).map_err(|_| format!("DBD name {} too long", dbd.name))?;
        let io = |e: std::io::Error| format!("unload write: {e}");
        out.write_all(MAGIC1).map_err(io)?;
        out.write_all(&name_len.to_be_bytes()).map_err(io)?;
        out.write_all(dbd.name.as_bytes()).map_err(io)?;
        Ok(Self { dbd, rt, out, stack: vec![], count: 0, keep: HighValues::Refuse, kept: BTreeMap::new() })
    }

    /// Encode and append one `(path, fields)` record in hierarchic pre-order.
    pub fn write_record(&mut self, path: &str, fields: &Map<String, Value>, require_all: bool) -> Result<(), String> {
        self.try_record(path, fields, require_all).map_err(|e| e.to_string())
    }

    /// [`Self::write_record`]. A record with fields that cannot be converted is left out, and
    /// its children can still be written: the caller collects what is wrong with the whole
    /// input and discards the output.
    fn try_record(&mut self, path: &str, fields: &Map<String, Value>, require_all: bool) -> Result<(), Refused> {
        let steps = parse_bulk_path(self.dbd, path)?;
        let level = steps.len();
        if level > self.stack.len() + 1 {
            return Err(format!("{path:?}: level {level} record without an open parent in hierarchic sequence").into());
        }
        for (i, step) in steps[..level - 1].iter().enumerate() {
            if self.stack[i].0 != step.seg_idx || self.stack[i].1 != step.raw {
                return Err(format!("{path:?}: parent {} does not match open ancestor {}", step.raw, self.stack[i].1).into());
            }
        }
        let leaf = steps.last().unwrap();
        let seg = &self.dbd.segments[leaf.seg_idx];
        let mut kept = BTreeSet::new();
        let data = encode_segment_with(seg, fields, leaf.key.as_deref(), require_all, self.rt, &self.keep, &mut kept);
        self.stack.truncate(level - 1);
        self.stack.push((leaf.seg_idx, leaf.raw.clone()));
        let data = data?;
        for name in kept {
            *self.kept.entry(name).or_insert(0) += 1;
        }
        let sname_len = u8::try_from(seg.name.len()).map_err(|_| format!("segment name {} too long", seg.name))?;
        let dlen = u32::try_from(data.len()).map_err(|_| format!("segment {} data too long", seg.name))?;
        let io = |e: std::io::Error| format!("unload write: {e}");
        self.out.write_all(&[seg.level, sname_len]).map_err(io)?;
        self.out.write_all(seg.name.as_bytes()).map_err(io)?;
        self.out.write_all(&dlen.to_be_bytes()).map_err(io)?;
        self.out.write_all(&data).map_err(io)?;
        self.count += 1;
        Ok(())
    }

    /// Write the trailing `0x00` marker and flush the output; returns the record count.
    pub fn finish(mut self) -> Result<u64, String> {
        let io = |e: std::io::Error| format!("unload write: {e}");
        self.out.write_all(&[0]).map_err(io)?;
        self.out.flush().map_err(io)?;
        Ok(self.count)
    }
}

/// A record decoded from one runtime, made ready for `to`: the fields and path keys that
/// carry bytes of the other runtime are converted here (with the choice about HIGH-VALUES)
/// and sent as bytes to be stored as they are.
pub fn retarget(
    dbd: &Dbd,
    to: Runtime,
    keep: &HighValues,
    path: &str,
    fields: &mut Map<String, Value>,
    counts: &mut BTreeMap<String, u64>,
) -> Result<String, Refused> {
    let steps = parse_bulk_path(dbd, path)?;
    let raw = |b: Vec<u8>| format!("x:{}", b.iter().map(|x| format!("{x:02X}")).collect::<String>());
    let mut of_keys = BTreeSet::new();
    let mut parts: Vec<String> = path.split('/').map(str::to_string).collect();
    let mut refused = vec![];
    for (i, step) in steps.iter().enumerate() {
        let seg = &dbd.segments[step.seg_idx];
        if let (Some(sf), Some(key)) = (seq_field_layout(seg), &step.key)
            && sf.enc == Enc::Char
            && tagged(key).is_some_and(|t| t.0 != to)
        {
            match encode_field(seg, &sf, &Value::String(key.clone()), to, keep, &mut of_keys) {
                Ok(b) => {
                    let part = &mut parts[2 * i + 2];
                    let ordinal = part.rfind('~').filter(|_| !seg.unique_key()).map_or("", |at| &part[at..]).to_string();
                    *part = format!("{}{ordinal}", pct_encode(&raw(b)));
                }
                Err(Refused::Fields(r)) => refused.extend(r),
                Err(e) => return Err(e),
            }
        }
    }
    let seg = &dbd.segments[steps[steps.len() - 1].seg_idx];
    let mut kept = BTreeSet::new();
    for fl in dbd_seg_layout(seg).fields.iter().filter(|f| f.enc == Enc::Char) {
        let Some(v) = fields.get_mut(&fl.name) else { continue };
        let other = v.as_str().and_then(tagged).is_some_and(|t| t.0 != to);
        match encode_field(seg, fl, v, to, keep, &mut kept) {
            Ok(b) if other => *v = Value::String(raw(b)),
            Ok(_) => {}
            Err(Refused::Fields(r)) => refused.extend(r),
            Err(e) => return Err(e),
        }
    }
    if !refused.is_empty() {
        return Err(Refused::Fields(refused));
    }
    for name in kept {
        *counts.entry(name).or_insert(0) += 1;
    }
    Ok(parts.join("/"))
}

/// Stream an `HDBUNL01` / `HDBUNL02` unload file into a bulk NDJSON stream.
pub fn unload_to_ndjson(dbd: &Dbd, rt: Runtime, inp: impl Read, out: impl Write) -> Result<u64, String> {
    let mut reader = UnloadReader::new(dbd, rt, inp)?;
    let mut writer = BufWriter::new(out);
    let mut count = 0u64;
    while let Some((path, fields)) = reader.next_record()? {
        let rec = json!({"path": path, "fields": fields});
        serde_json::to_writer(&mut writer, &rec).map_err(|e| format!("NDJSON write: {e}"))?;
        writer.write_all(b"\n").map_err(|e| format!("NDJSON write: {e}"))?;
        count += 1;
    }
    writer.flush().map_err(|e| format!("NDJSON write: {e}"))?;
    Ok(count)
}

/// What a conversion refused, per field, over the whole input.
#[derive(Debug, Default)]
pub struct Refusals {
    records: u64,
    /// By field and reason.
    by: BTreeMap<(String, Why), Seen>,
}

#[derive(Debug)]
struct Seen {
    records: u64,
    /// The first positions.
    at: Vec<u64>,
    /// The bytes of the first one.
    bytes: Vec<u8>,
}

impl Refusals {
    const SHOWN: usize = 5;

    pub fn add(&mut self, at: u64, refused: Vec<Refusal>) {
        self.records += 1;
        let mut seen = BTreeSet::new();
        for r in refused {
            if seen.insert((r.field.clone(), r.why)) {
                let e = self.by.entry((r.field, r.why)).or_insert(Seen { records: 0, at: vec![], bytes: r.bytes });
                e.records += 1;
                if e.at.len() < Self::SHOWN {
                    e.at.push(at);
                }
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.records == 0
    }

    /// The message: `total` records were read, `positions` are called `unit`. The bytes are
    /// data and are shown only with `--show-keys`.
    pub fn report(&self, total: u64, unit: &str) -> String {
        let show = oliviadb_core::db::show_keys();
        let mut out = format!("{} of {total} records cannot be converted to the target's character set; nothing was written", self.records);
        for ((field, why), Seen { records: n, at, bytes }) in &self.by {
            let list = at.iter().map(u64::to_string).collect::<Vec<_>>().join(", ");
            let more = if *n > at.len() as u64 { ", ..." } else { "" };
            let s = if *n == 1 { "" } else { "s" };
            let plural = if at.len() == 1 && more.is_empty() { "" } else { "s" };
            out.push_str(&format!("\n  {field}: {n} record{s} ({unit}{plural} {list}{more}): {}", why.text()));
            if show {
                out.push_str(&format!(" [{unit} {}: {}]", at[0], x_text(bytes)));
            }
        }
        out
    }
}

/// What a conversion wrote.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Written {
    pub records: u64,
    pub high_values_kept: BTreeMap<String, u64>,
}

/// Stream a bulk NDJSON stream into an `HDBUNL01` unload file.
pub fn ndjson_to_unload(dbd: &Dbd, rt: Runtime, inp: impl BufRead, out: impl Write, require_all: bool) -> Result<u64, String> {
    Ok(ndjson_to_unload_with(dbd, rt, inp, out, require_all, &HighValues::Refuse)?.records)
}

/// [`ndjson_to_unload`] with the choice about HIGH-VALUES. Fields that cannot be converted do
/// not stop the run: all of them are reported at the end, and `out` is then incomplete.
pub fn ndjson_to_unload_with(dbd: &Dbd, rt: Runtime, mut inp: impl BufRead, out: impl Write, require_all: bool, keep: &HighValues) -> Result<Written, String> {
    let mut writer = UnloadWriter::new(dbd, rt, out)?;
    writer.keep = keep.clone();
    let mut refusals = Refusals::default();
    let mut total = 0u64;
    let mut line = Vec::new();
    let mut line_no = 0usize;
    loop {
        line.clear();
        let n = (&mut inp).take(MAX_NDJSON_LINE + 1).read_until(b'\n', &mut line).map_err(|e| format!("NDJSON read: {e}"))?;
        if n == 0 {
            break;
        }
        line_no += 1;
        if n as u64 > MAX_NDJSON_LINE {
            return Err(format!("NDJSON line {line_no}: exceeds 1 MiB"));
        }
        if line.iter().all(|b| b.is_ascii_whitespace()) {
            continue;
        }
        let v: Value = serde_json::from_slice(&line).map_err(|e| format!("NDJSON line {line_no}: {e}"))?;
        let obj = v.as_object().filter(|o| o.len() == 2).ok_or_else(|| format!("NDJSON line {line_no}: expected object with path and fields"))?;
        let path = obj.get("path").and_then(Value::as_str).ok_or_else(|| format!("NDJSON line {line_no}: missing string path"))?;
        let fields = obj.get("fields").and_then(Value::as_object).ok_or_else(|| format!("NDJSON line {line_no}: missing object fields"))?;
        total += 1;
        match writer.try_record(path, fields, require_all) {
            Ok(()) => {}
            Err(Refused::Fields(r)) => refusals.add(line_no as u64, r),
            Err(Refused::Record(e)) => return Err(format!("NDJSON line {line_no}: {}", without_keys(e))),
        }
    }
    if !refusals.is_empty() {
        return Err(refusals.report(total, "line"));
    }
    let high_values_kept = std::mem::take(&mut writer.kept);
    Ok(Written { records: writer.finish()?, high_values_kept })
}

#[cfg(test)]
mod tests {
    use super::*;
    use oliviadb_core::Options;
    use oliviadb_core::sim::SimVfs;
    use oliviadb_dli::ebcdic::to_ebcdic as e;
    use oliviadb_dli::{PcbRef, Status, System};
    use std::io::Cursor;

    const DBD_SRC: &str = "         DBD   NAME=PARTDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=PART,PARENT=0,BYTES=30
         FIELD NAME=(PARTNO,SEQ,U),BYTES=8,START=1,TYPE=C
         FIELD NAME=DESC,BYTES=12,START=9,TYPE=C
         FIELD NAME=PRICE,BYTES=4,START=21,TYPE=P
         FIELD NAME=QTY,BYTES=2,START=25,TYPE=H
         FIELD NAME=FLAGS,BYTES=2,START=27,TYPE=X
         FIELD NAME=BRANCH,BYTES=2,START=29,TYPE=C
         SEGM  NAME=STOCK,PARENT=PART,BYTES=11
         FIELD NAME=(LOC,SEQ,U),BYTES=4,START=1,TYPE=C
         FIELD NAME=ONHAND,BYTES=3,START=5,TYPE=P
         FIELD NAME=COST,BYTES=4,START=8,TYPE=F
         SEGM  NAME=NOTE,PARENT=PART,BYTES=10
         FIELD NAME=TEXT,BYTES=10,START=1,TYPE=C
         SEGM  NAME=TAG,PARENT=NOTE,BYTES=8
         FIELD NAME=(CODE,SEQ,M),BYTES=4,START=1,TYPE=C
         FIELD NAME=VAL,BYTES=4,START=5,TYPE=C
         DBDGEN
         FINISH
         END
";

    const PSB_SRC: &str = "         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=A,KEYLEN=16
         SENSEG NAME=PART,PARENT=0
         SENSEG NAME=STOCK,PARENT=PART
         SENSEG NAME=NOTE,PARENT=PART
         SENSEG NAME=TAG,PARENT=NOTE
         PSBGEN LANG=COBOL,PSBNAME=PARTLOAD
         END
";

    fn part(no: &str, desc: &[u8], price: [u8; 4], qty: i16, flags: [u8; 2], branch: &str) -> Vec<u8> {
        let mut s = e(format!("{no:<8}").as_bytes());
        let mut d = desc.to_vec();
        d.resize(12, 0x40);
        s.extend(d);
        s.extend(price);
        s.extend(qty.to_be_bytes());
        s.extend(flags);
        s.extend(e(format!("{branch:<2}").as_bytes()));
        s
    }

    fn stock(loc: &str, onhand: [u8; 3], cost: i32) -> Vec<u8> {
        let mut s = e(loc.as_bytes());
        s.extend(onhand);
        s.extend(cost.to_be_bytes());
        s
    }

    fn tag(code: &str, val: &str) -> Vec<u8> {
        e(format!("{code:<4}{val:<4}").as_bytes())
    }

    fn seed_system() -> (System, Dbd) {
        let vfs = SimVfs::new(1);
        let mut sys = System::open(vfs, "sys", Options::tiny()).unwrap();
        sys.define_dbd(DBD_SRC).unwrap();
        sys.define_psb(PSB_SRC).unwrap();
        let dbd = (*sys.need_dbd("PARTDB").unwrap()).clone();
        let mut p = sys.schedule("PARTLOAD", Runtime::EBCDIC).unwrap();
        let mut isrt = |sys: &mut System, io: &[u8], ssas: &[&[u8]]| {
            let mut m = vec![0u8; p.mask_len(PcbRef::Db(0))];
            p.init_mask(PcbRef::Db(0), &mut m);
            let mut io = io.to_vec();
            assert_eq!(p.call(sys, &e(b"ISRT"), PcbRef::Db(0), &mut m, &mut io, ssas), Status::OK);
        };
        let p1 = part("P001", &e(b"WIDGET"), [0x00, 0x01, 0x25, 0x0C], 7, [0xAB, 0x01], "N");
        isrt(&mut sys, &p1, &[&e(b"PART     ")]);
        let q1 = [&e(b"PART    (PARTNO  = ")[..], &p1[..8], &e(b")")[..]].concat();
        isrt(&mut sys, &stock("L001", [0x00, 0x04, 0x2C], 900), &[&q1, &e(b"STOCK    ")]);
        isrt(&mut sys, &stock("L002", [0x00, 0x00, 0x3D], -12), &[&q1, &e(b"STOCK    ")]);
        isrt(&mut sys, &e(b"FIRST     "), &[&q1, &e(b"NOTE     ")]);
        // Two duplicate-key TAG twins under the first unkeyed NOTE twin.
        isrt(&mut sys, &tag("T1", "AA"), &[&q1, &e(b"NOTE     "), &e(b"TAG      ")]);
        isrt(&mut sys, &tag("T1", "BB"), &[&q1, &e(b"NOTE     "), &e(b"TAG      ")]);
        isrt(&mut sys, &e(b"SECOND    "), &[&q1, &e(b"NOTE     ")]);
        // Non-packed PRICE and control-char DESC: must round-trip via x: hex.
        let p2 = part("P002", &[0xC1, 0x05, 0xC2], [0xFF, 0xFF, 0xFF, 0xFF], -1, [0x00, 0xFF], "S");
        isrt(&mut sys, &p2, &[&e(b"PART     ")]);
        p.terminate(&mut sys).unwrap();
        (sys, dbd)
    }

    #[test]
    fn bytes_no_field_covers_are_refused() {
        let src = DBD_SRC.replace("BYTES=10\n         FIELD NAME=TEXT,BYTES=10", "BYTES=12\n         FIELD NAME=TEXT,BYTES=10");
        let dbd = Dbd::parse(&src).unwrap();
        let note = dbd.segments.iter().find(|s| s.name == "NOTE").unwrap();
        let mut ok = e(b"HELLO     ");
        ok.extend(e(b"  "));
        assert!(decode_segment(note, &ok, Runtime::EBCDIC).is_ok());
        let mut bad = e(b"HELLO     ");
        bad.extend(e(b" X"));
        let err = decode_segment(note, &bad, Runtime::EBCDIC).unwrap_err();
        assert!(err.contains("NOTE") && err.contains("no FIELD"), "{err}");
    }

    #[test]
    fn round_trip_hdbunl01_and_hdbunl02_through_ndjson() {
        let (mut sys, dbd) = seed_system();
        let mut unl1 = vec![];
        assert_eq!(sys.export_database("PARTDB", &mut unl1).unwrap(), 8);
        let mut unl2 = vec![];
        assert_eq!(sys.export_database_layouts("PARTDB", &mut unl2).unwrap(), 8);

        for unl in [&unl1, &unl2] {
            let mut ndjson = vec![];
            let n = unload_to_ndjson(&dbd, Runtime::EBCDIC, Cursor::new(unl), &mut ndjson).unwrap();
            assert_eq!(n, 8);
            let lines: Vec<Value> = String::from_utf8(ndjson.clone()).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
            assert_eq!(lines[0]["path"], "PARTDB/PART/P001");
            assert_eq!(lines[0]["fields"], json!({"PARTNO":"P001","DESC":"WIDGET","PRICE":"1250","QTY":7,"FLAGS":"ab01","BRANCH":"N"}));
            assert_eq!(lines[1]["path"], "PARTDB/PART/P001/STOCK/L001");
            assert_eq!(lines[2]["path"], "PARTDB/PART/P001/STOCK/L002");
            assert_eq!(lines[2]["fields"], json!({"LOC":"L002","ONHAND":"-3","COST":-12}));
            assert_eq!(lines[3]["path"], "PARTDB/PART/P001/NOTE/~01");
            assert_eq!(lines[4]["path"], "PARTDB/PART/P001/NOTE/~01/TAG/T1~01");
            assert_eq!(lines[5]["path"], "PARTDB/PART/P001/NOTE/~01/TAG/T1~02");
            assert_eq!(lines[6]["path"], "PARTDB/PART/P001/NOTE/~02");
            assert_eq!(lines[7]["path"], "PARTDB/PART/P002");
            assert_eq!(lines[7]["fields"]["PRICE"], "x:FFFFFFFF");
            assert_eq!(lines[7]["fields"]["DESC"], "x037:C105C2404040404040404040");

            // Convert NDJSON back to HDBUNL01: byte-for-byte identical to System::export_database!
            let mut back = vec![];
            let m = ndjson_to_unload(&dbd, Runtime::EBCDIC, Cursor::new(&ndjson), &mut back, true).unwrap();
            assert_eq!(m, 8);
            assert_eq!(back, unl1);

            // And System::import_database reloads it cleanly!
            let vfs2 = SimVfs::new(2);
            let mut sys2 = System::open(vfs2, "sys2", Options::tiny()).unwrap();
            sys2.define_dbd(DBD_SRC).unwrap();
            assert_eq!(sys2.import_database("PARTDB", &mut Cursor::new(&back), Runtime::EBCDIC).unwrap(), 8);
            let mut reexport = vec![];
            assert_eq!(sys2.export_database("PARTDB", &mut reexport).unwrap(), 8);
            assert_eq!(reexport, unl1);
        }
    }

    #[test]
    fn ascii_le_and_masked_char_field_round_trip() {
        let dbd = Dbd::parse(DBD_SRC).unwrap();
        let line = json!({
            "path": "PARTDB/PART/P009",
            "fields": {"PARTNO": "P009", "DESC": "****ET", "PRICE": "99", "QTY": -42, "FLAGS": "01ff", "BRANCH": "N"}
        });
        let input = format!("{line}\n");
        let mut unl = vec![];
        assert_eq!(ndjson_to_unload(&dbd, Runtime::ASCII_LE, Cursor::new(input.as_bytes()), &mut unl, true).unwrap(), 1);
        let mut out = vec![];
        assert_eq!(unload_to_ndjson(&dbd, Runtime::ASCII_LE, Cursor::new(&unl), &mut out).unwrap(), 1);
        let got: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(got, line);
    }

    #[test]
    fn refuses_bad_hierarchy_masked_numeric_and_bad_v2_digest() {
        let dbd = Dbd::parse(DBD_SRC).unwrap();
        // Child without parent.
        let orphan = "{\"path\":\"PARTDB/PART/P001/STOCK/L001\",\"fields\":{\"LOC\":\"L001\",\"ONHAND\":\"1\",\"COST\":2}}\n";
        assert!(ndjson_to_unload(&dbd, Runtime::EBCDIC, Cursor::new(orphan), &mut vec![], true).is_err());
        // Masked text in a packed decimal field must fail naming the field.
        let masked_num = "{\"path\":\"PARTDB/PART/P001\",\"fields\":{\"PARTNO\":\"P001\",\"DESC\":\"OK\",\"PRICE\":\"[masked]\",\"QTY\":1,\"FLAGS\":\"0000\",\"BRANCH\":\"N\"}}\n";
        let err = ndjson_to_unload(&dbd, Runtime::EBCDIC, Cursor::new(masked_num), &mut vec![], true).unwrap_err();
        assert!(err.contains("PART.PRICE"), "{err}");
        // Path key mismatching sequence field.
        let mismatch =
            "{\"path\":\"PARTDB/PART/P001\",\"fields\":{\"PARTNO\":\"P999\",\"DESC\":\"OK\",\"PRICE\":\"1\",\"QTY\":1,\"FLAGS\":\"0000\",\"BRANCH\":\"N\"}}\n";
        assert!(ndjson_to_unload(&dbd, Runtime::EBCDIC, Cursor::new(mismatch), &mut vec![], true).is_err());
        // Corrupted HDBUNL02 layout digest is refused.
        let mut bad_v2 = MAGIC2.to_vec();
        bad_v2.extend_from_slice(&(6u16).to_be_bytes());
        bad_v2.extend_from_slice(b"PARTDB");
        bad_v2.extend_from_slice(&1u32.to_be_bytes());
        bad_v2.extend_from_slice(&[0u8; 32]); // wrong digest
        bad_v2.extend_from_slice(&2u32.to_be_bytes());
        bad_v2.extend_from_slice(b"{}");
        bad_v2.push(0);
        let err = unload_to_ndjson(&dbd, Runtime::EBCDIC, Cursor::new(bad_v2), &mut vec![]).unwrap_err();
        assert!(err.contains("digest"), "{err}");
    }
}
