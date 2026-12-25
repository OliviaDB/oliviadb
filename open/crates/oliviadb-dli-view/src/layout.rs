// SPDX-License-Identifier: Apache-2.0
//! Field layouts of segments: where each field is, how its bytes encode a value, and how
//! a value is shown as text. The default layout of a segment comes from its DBD FIELD
//! statements (TYPE= C, P, Z, X, H, F); a semantic catalog built from COBOL copybooks
//! (`crate::catalog`) gives richer ones (scales, signs, REDEFINES variants, 88-level
//! meanings).
//!
//! Encodings, as the IBM Enterprise COBOL Programming Guide describes the storage of
//! USAGE DISPLAY, PACKED-DECIMAL (COMP-3) and BINARY (COMP, COMP-4, COMP-5) items:
//! packed decimal has two digits per byte and the sign in the last half byte (C or F
//! positive, D negative); zoned decimal one digit per byte, the sign in the zone of the
//! last byte (of the first with SIGN IS LEADING, Language Reference, "SIGN clause"); binary is
//! two's complement (big-endian on the source system).

use oliviadb_dli::Runtime;
use oliviadb_dli::dbd::Segment;
use oliviadb_dli::ebcdic::Charset;
use oliviadb_memory::operational::ValueKind;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Enc {
    /// Characters in the runtime's character set.
    Char,
    /// Packed decimal; `signed`: written with sign C/D (else F).
    Packed { scale: u8, signed: bool },
    /// Zoned decimal; `leading`: the sign is in the zone of the first byte (SIGN IS LEADING
    /// without SEPARATE), else of the last. `separate` (SIGN ... SEPARATE CHARACTER): the sign
    /// is a `+` or `-` of its own, the first byte when `leading`, else the last.
    Zoned { scale: u8, signed: bool, leading: bool, separate: bool },
    /// Two's complement binary of the field's length; `native` (COMP-5): in the machine's byte
    /// order, little-endian in the ASCII runtimes, whatever the order of COMP.
    Binary { scale: u8, signed: bool, native: bool },
    /// Bytes shown in hexadecimal.
    Hex,
}

impl Enc {
    pub fn kind(&self) -> ValueKind {
        match self {
            Enc::Char => ValueKind::Text,
            Enc::Packed { .. } | Enc::Zoned { .. } | Enc::Binary { .. } => ValueKind::Number,
            Enc::Hex => ValueKind::Bytes,
        }
    }
}

/// A condition under which a field applies (a REDEFINES variant): the field `field` has
/// one of `values` (as decoded text).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cond {
    pub field: String,
    pub values: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FieldLayout {
    pub name: String,
    /// Offset in the segment data (0-based) and length in bytes.
    pub offset: usize,
    pub len: usize,
    pub enc: Enc,
    pub description: Option<String>,
    /// Value meanings (88-level condition names): (value as decoded text, name).
    pub labels: Vec<(String, String)>,
    pub cond: Option<Cond>,
}

/// A value computed from another field: the name of the 88-level condition its value
/// satisfies.
#[derive(Debug, Clone, PartialEq)]
pub struct Derived {
    pub name: String,
    pub from: String,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct SegLayout {
    pub fields: Vec<FieldLayout>,
    pub derived: Vec<Derived>,
    pub description: Option<String>,
}

impl SegLayout {
    /// The layout given by the DBD's FIELD statements.
    pub fn from_dbd(seg: &Segment) -> SegLayout {
        let fields = seg
            .fields
            .iter()
            .filter(|f| !f.name.starts_with('/'))
            .map(|f| FieldLayout {
                name: f.name.clone(),
                offset: f.start,
                len: f.len,
                enc: match f.ftype {
                    b'P' => Enc::Packed { scale: 0, signed: true },
                    b'Z' => Enc::Zoned { scale: 0, signed: true, leading: false, separate: false },
                    b'H' | b'F' => Enc::Binary { scale: 0, signed: true, native: false },
                    b'X' => Enc::Hex,
                    _ => Enc::Char,
                },
                description: None,
                labels: vec![],
                cond: None,
            })
            .collect();
        SegLayout { fields, derived: vec![], description: None }
    }

    pub fn field(&self, name: &str) -> Option<&FieldLayout> {
        self.fields.iter().find(|f| f.name == name)
    }

    /// The fields of `data` that apply, decoded, then the derived values.
    pub fn decode(&self, data: &[u8], rt: Runtime) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = vec![];
        let raw: Vec<(String, String)> =
            self.fields.iter().filter_map(|f| Some((f.name.clone(), decode(f, data.get(f.offset..f.offset + f.len)?, rt)))).collect();
        let val = |n: &str| raw.iter().find(|(k, _)| k == n).map(|(_, v)| v.as_str());
        for f in &self.fields {
            if let Some(c) = &f.cond
                && !val(&c.field).is_some_and(|v| c.values.iter().any(|x| x == v))
            {
                continue;
            }
            if let Some(v) = val(&f.name) {
                out.push((f.name.clone(), v.to_string()));
            }
        }
        for d in &self.derived {
            let Some(src) = self.field(&d.from) else { continue };
            let Some(v) = out.iter().find(|(k, _)| *k == d.from).map(|(_, v)| v.clone()) else { continue };
            if let Some((_, label)) = src.labels.iter().find(|(lv, _)| *lv == v) {
                out.push((d.name.clone(), label.clone()));
            }
        }
        out
    }
}

fn latin1(b: &[u8]) -> String {
    b.iter().map(|&c| c as char).collect()
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect()
}

fn with_scale(digits: &str, scale: u8, neg: bool) -> String {
    let d = digits.trim_start_matches('0');
    let s = scale as usize;
    let d = if d.len() <= s { format!("{}{d}", "0".repeat(s + 1 - d.len())) } else { d.to_string() };
    let (i, f) = d.split_at(d.len() - s);
    let body = if s == 0 { i.to_string() } else { format!("{i}.{f}") };
    if neg && body.chars().any(|c| c.is_ascii_digit() && c != '0') { format!("-{body}") } else { body }
}

/// The byte order of a binary field: the runtime's, except that a `native` (COMP-5) field
/// of an ASCII runtime is in the machine's order, little-endian on x86-64 and Arm, as GnuCOBOL
/// stores it also when COMP is big-endian. EBCDIC data is big-endian.
fn big_endian(rt: Runtime, native: bool) -> bool {
    rt.big_endian && !(native && rt.charset == Charset::Ascii)
}

/// A field's bytes as text; bytes that are not valid for the encoding are shown in
/// hexadecimal (`x:` prefix).
pub fn decode(f: &FieldLayout, b: &[u8], rt: Runtime) -> String {
    let fallback = || format!("x:{}", hex(b));
    match f.enc {
        Enc::Char => {
            let s = latin1(&rt.charset.decode(b));
            let t = s.trim_end_matches(' ');
            if t.chars().any(|c| (c as u32) < 0x20 || (0x7F..0xA0).contains(&(c as u32))) { fallback() } else { t.to_string() }
        }
        Enc::Hex => fallback(),
        Enc::Packed { scale, .. } => {
            let mut digits = String::new();
            for (i, &x) in b.iter().enumerate() {
                let (h, l) = (x >> 4, x & 15);
                if h > 9 {
                    return fallback();
                }
                digits.push((b'0' + h) as char);
                if i + 1 < b.len() {
                    if l > 9 {
                        return fallback();
                    }
                    digits.push((b'0' + l) as char);
                } else if l < 10 {
                    return fallback();
                }
            }
            let neg = matches!(b.last().map(|x| x & 15), Some(0xD | 0xB));
            with_scale(&digits, scale, neg)
        }
        Enc::Zoned { scale, leading, separate: true, .. } => {
            let Some((&sign, digits)) = (if leading { b.split_first() } else { b.split_last() }) else { return fallback() };
            // "SIGN clause": the characters + and - (Enterprise COBOL Language Reference).
            let [plus, minus] = (*b"+-").map(|c| rt.charset.encode_byte(c));
            let digits: Option<String> = digits
                .iter()
                .map(|&x| {
                    let zone = if rt.charset == Charset::Ebcdic { 0xF } else { 3 };
                    (x >> 4 == zone && x & 15 <= 9).then(|| (b'0' + (x & 15)) as char)
                })
                .collect();
            match digits {
                Some(d) if !d.is_empty() && (sign == plus || sign == minus) => with_scale(&d, scale, sign == minus),
                _ => fallback(),
            }
        }
        Enc::Zoned { scale, leading, .. } => {
            let at = if leading { 0 } else { b.len().saturating_sub(1) };
            let mut digits = String::new();
            let mut neg = false;
            for (i, &x) in b.iter().enumerate() {
                let (zone, d) = match rt.charset {
                    Charset::Ebcdic => (x >> 4, x & 15),
                    Charset::Ascii => (if x >> 4 == 3 { 0xF } else { x >> 4 }, x & 15),
                };
                if d > 9 || (i != at && zone != 0xF) {
                    return fallback();
                }
                if i == at {
                    match zone {
                        0xF | 0xC => {}
                        0xD => neg = true,
                        // GnuCOBOL's negative sign in ASCII: X'7n'.
                        7 if rt.charset == Charset::Ascii => neg = true,
                        _ => return fallback(),
                    }
                }
                digits.push((b'0' + d) as char);
            }
            with_scale(&digits, scale, neg)
        }
        Enc::Binary { scale, signed, native } => {
            if b.is_empty() || b.len() > 8 {
                return fallback();
            }
            let bytes: Vec<u8> = if big_endian(rt, native) { b.to_vec() } else { b.iter().rev().copied().collect() };
            let mut v: i128 = 0;
            for x in &bytes {
                v = (v << 8) | *x as i128;
            }
            if signed && bytes[0] & 0x80 != 0 {
                v -= 1i128 << (8 * bytes.len());
            }
            with_scale(&v.unsigned_abs().to_string(), scale, v < 0)
        }
    }
}

/// Text to a field's bytes (the inverse of [`decode`]); `None` when the text is not a
/// value of the field.
pub fn encode(f: &FieldLayout, text: &str, rt: Runtime) -> Option<Vec<u8>> {
    if let Some(h) = text.strip_prefix("x:") {
        let b: Option<Vec<u8>> = (0..h.len()).step_by(2).map(|i| h.get(i..i + 2).and_then(|x| u8::from_str_radix(x, 16).ok())).collect();
        return b.filter(|b| b.len() == f.len);
    }
    let digits = |scale: u8| -> Option<(String, bool)> {
        let (neg, t) = match text.strip_prefix('-') {
            Some(t) => (true, t),
            None => (false, text),
        };
        let (i, fr) = t.split_once('.').unwrap_or((t, ""));
        if fr.len() > scale as usize || !i.chars().chain(fr.chars()).all(|c| c.is_ascii_digit()) || (i.is_empty() && fr.is_empty()) {
            return None;
        }
        Some((format!("{i}{fr}{}", "0".repeat(scale as usize - fr.len())), neg))
    };
    match f.enc {
        Enc::Char => {
            if text.chars().any(|c| c as u32 > 255) {
                return None;
            }
            let mut b = rt.charset.encode(&text.chars().map(|c| c as u8).collect::<Vec<u8>>());
            if b.len() > f.len {
                return None;
            }
            b.resize(f.len, rt.charset.space());
            Some(b)
        }
        Enc::Hex => None,
        Enc::Packed { scale, signed } => {
            let (d, neg) = digits(scale)?;
            let n = f.len * 2 - 1;
            if d.trim_start_matches('0').len() > n || (neg && !signed) {
                return None;
            }
            let mut nib: Vec<u8> = format!("{d:0>n$}").bytes().map(|c| c - b'0').collect();
            nib.push(if neg {
                0xD
            } else if signed {
                0xC
            } else {
                0xF
            });
            Some(nib.chunks(2).map(|p| p[0] << 4 | p[1]).collect())
        }
        Enc::Zoned { scale, leading, separate: true, .. } => {
            let (d, neg) = digits(scale)?;
            let n = f.len.checked_sub(1)?;
            if d.trim_start_matches('0').len() > n {
                return None;
            }
            let d = &d[d.len().saturating_sub(n)..];
            let mut b: Vec<u8> = format!("{d:0>n$}").bytes().map(|c| rt.charset.encode_byte(c)).collect();
            let sign = rt.charset.encode_byte(if neg { b'-' } else { b'+' });
            if leading {
                b.insert(0, sign);
            } else {
                b.push(sign);
            }
            Some(b)
        }
        Enc::Zoned { scale, signed, leading, .. } => {
            let (d, neg) = digits(scale)?;
            if d.trim_start_matches('0').len() > f.len || (neg && !signed) {
                return None;
            }
            let n = f.len;
            let mut b: Vec<u8> = format!("{d:0>n$}").bytes().map(|c| rt.charset.encode_byte(c)).collect();
            let sign = if leading { b.first_mut()? } else { b.last_mut()? };
            if rt.charset == Charset::Ebcdic {
                *sign = (*sign & 15)
                    | if neg {
                        0xD0
                    } else if signed {
                        0xC0
                    } else {
                        0xF0
                    };
            } else if neg {
                *sign = 0x70 | (*sign & 15);
            }
            Some(b)
        }
        Enc::Binary { scale, signed, native } => {
            let (d, neg) = digits(scale)?;
            let mut v: i128 = d.parse().ok()?;
            if neg {
                v = -v;
            }
            let bits = 8 * f.len as u32;
            let (lo, hi) = if signed { (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1) } else { (0, (1i128 << bits) - 1) };
            if v < lo || v > hi {
                return None;
            }
            let u = (v as u128) & ((1u128 << bits) - 1);
            let mut b: Vec<u8> = (0..f.len).rev().map(|i| (u >> (8 * i)) as u8).collect();
            if !big_endian(rt, native) {
                b.reverse();
            }
            Some(b)
        }
    }
}

/// A key's text: the decoded value when it encodes back to the same bytes, else the
/// bytes in hexadecimal.
pub fn key_text(f: &FieldLayout, b: &[u8], rt: Runtime) -> String {
    let t = decode(f, b, rt);
    if !t.starts_with("x:") && encode(f, &t, rt).as_deref() == Some(b) { t } else { format!("x:{}", hex(b)) }
}

impl SegLayout {
    /// A layout of the registry as the agent's: encodings as the agent decodes them, a
    /// variant's fields conditional on its discriminator, or, when the writer recorded the
    /// variant (`variant`, 1-based), that variant's fields only and unconditionally.
    pub fn from_registry(l: &oliviadb_core::layout::Layout, variant: Option<u32>) -> SegLayout {
        use oliviadb_core::layout::Encoding as E;
        let conv = |f: &oliviadb_core::layout::Field, cond: Option<Cond>| FieldLayout {
            name: f.name.clone(),
            offset: f.offset,
            len: f.length,
            enc: match f.encoding {
                E::Char(_) => Enc::Char,
                E::Packed => Enc::Packed { scale: f.scale as u8, signed: f.signed },
                E::Zoned => Enc::Zoned { scale: f.scale as u8, signed: f.signed, leading: false, separate: false },
                E::BinaryBe | E::BinaryLe => Enc::Binary { scale: f.scale as u8, signed: f.signed, native: false },
                _ => Enc::Hex,
            },
            description: None,
            labels: vec![],
            cond,
        };
        let mut fields: Vec<FieldLayout> = l.fields.iter().map(|f| conv(f, None)).collect();
        for (i, v) in l.variants.iter().enumerate() {
            let disc = l.fields.iter().find(|f| f.number == v.discriminator).map(|f| f.name.clone()).unwrap_or_default();
            match variant {
                Some(n) if n as usize == i + 1 => fields.extend(v.fields.iter().map(|f| conv(f, None))),
                Some(_) => {}
                None => fields.extend(v.fields.iter().map(|f| conv(f, Some(Cond { field: disc.clone(), values: v.values.clone() })))),
            }
        }
        SegLayout { fields, derived: vec![], description: None }
    }

    /// The layout in the registry's form (`spec/schema.md` 4.1) for segment `seg` of `dbd`,
    /// `length` bytes long: fields numbered in offset order, encodings in the runtime's
    /// character set and byte order, conditional fields as variants of their discriminator
    /// (a condition on a field that is itself conditional is refused); derived fields and
    /// labels are not part of a layout.
    pub fn to_registry_json(&self, dbd: &str, seg: &str, length: usize, rt: Runtime, source: Option<(&str, &str, Option<&str>)>) -> Result<String, String> {
        use serde_json::{Value, json};
        let mut fs: Vec<&FieldLayout> = self.fields.iter().collect();
        fs.sort_by(|a, b| (a.offset, &a.name).cmp(&(b.offset, &b.name)));
        let ccsid = match rt.charset {
            Charset::Ebcdic => 37,
            Charset::Ascii => 819,
        };
        let field = |n: usize, f: &FieldLayout| -> Value {
            let (enc, num) = match f.enc {
                Enc::Char => (format!("char({ccsid})"), None),
                Enc::Packed { scale, signed } => ("packed".into(), Some((scale, signed))),
                // The layout encodings (spec schema.md 4.1) have none for a leading sign: bytes, shown
                // as they are, never as another number. COMP-5 in ASCII is little-endian binary.
                // A separate sign has none either: its characters, as the language lays them out.
                Enc::Zoned { separate: true, .. } => (format!("char({ccsid})"), None),
                Enc::Zoned { leading: true, .. } => ("bytes".into(), None),
                Enc::Zoned { scale, signed, .. } => ("zoned".into(), Some((scale, signed))),
                Enc::Binary { scale, signed, native } => ((if big_endian(rt, native) { "binary-be" } else { "binary-le" }).into(), Some((scale, signed))),
                Enc::Hex => ("bytes".into(), None),
            };
            let mut v = json!({"encoding": enc, "length": f.len, "name": f.name, "number": n, "offset": f.offset});
            if let Some((scale, signed)) = num {
                v["scale"] = json!(scale);
                v["signed"] = json!(signed);
            }
            v
        };
        let number = |name: &str| fs.iter().position(|f| f.name == name).map(|i| i + 1);
        let mut common = vec![];
        let mut groups: std::collections::BTreeMap<(usize, Vec<String>), Vec<Value>> = Default::default();
        for (i, f) in fs.iter().enumerate() {
            match &f.cond {
                None => common.push(field(i + 1, f)),
                Some(c) => {
                    let d = number(&c.field).ok_or_else(|| format!("{seg}.{}: its condition names no field {}", f.name, c.field))?;
                    if fs[d - 1].cond.is_some() {
                        return Err(format!("{seg}.{}: its discriminator {} is itself conditional", f.name, c.field));
                    }
                    let mut vals = c.values.clone();
                    vals.sort();
                    groups.entry((d, vals)).or_default().push(field(i + 1, f));
                }
            }
        }
        let variants: Vec<Value> = groups.into_iter().map(|((d, vals), fs)| json!({"discriminator": d, "fields": fs, "values": vals})).collect();
        let mut l = json!({"fields": common, "ims": {"dbd": dbd}, "length": length, "node_type": seg, "variants": variants});
        if let Some((kind, name, text)) = source {
            l["source"] = json!({"kind": kind, "name": name});
            if let Some(t) = text {
                l["source"]["text"] = json!(t);
            }
        }
        Ok(l.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(enc: Enc, len: usize) -> FieldLayout {
        FieldLayout { name: "F".into(), offset: 0, len, enc, description: None, labels: vec![], cond: None }
    }

    #[test]
    fn decimal_encodings_round_trip() {
        let rt = Runtime::EBCDIC;
        let p = f(Enc::Packed { scale: 2, signed: true }, 4);
        assert_eq!(decode(&p, &[0x00, 0x12, 0x34, 0x5D], rt), "-123.45");
        assert_eq!(encode(&p, "-123.45", rt).unwrap(), vec![0x00, 0x12, 0x34, 0x5D]);
        assert_eq!(decode(&p, &[0x00, 0x00, 0x00, 0x5C], rt), "0.05");
        assert_eq!(decode(&p, &[0x00, 0x00, 0x00, 0x0F], rt), "0.00");
        let z = f(Enc::Zoned { scale: 0, signed: true, leading: false, separate: false }, 3);
        assert_eq!(decode(&z, &[0xF1, 0xF2, 0xD3], rt), "-123");
        assert_eq!(encode(&z, "-123", rt).unwrap(), vec![0xF1, 0xF2, 0xD3]);
        let b = f(Enc::Binary { scale: 0, signed: true, native: false }, 2);
        assert_eq!(decode(&b, &[0xFF, 0xFE], rt), "-2");
        assert_eq!(encode(&b, "-2", rt).unwrap(), vec![0xFF, 0xFE]);
        let c = f(Enc::Char, 4);
        assert_eq!(key_text(&c, &oliviadb_dli::ebcdic::to_ebcdic(b"AB  "), rt), "AB");
        // Not a valid packed value: shown as bytes, and those bytes are accepted back.
        assert_eq!(key_text(&p, &[1, 2, 3, 4], rt), "x:01020304");
        assert_eq!(encode(&p, "x:01020304", rt).unwrap(), vec![1, 2, 3, 4]);
        // ASCII zoned as GnuCOBOL 3.2 stores PIC S9(3): a negative sign is X'7n' in the last byte.
        let rt = Runtime::ASCII_BE;
        for (text, data) in [("-120", b"12p"), ("120", b"120"), ("-129", b"12y")] {
            assert_eq!(decode(&z, data, rt), text);
            assert_eq!(encode(&z, text, rt).unwrap(), data.to_vec());
        }
    }
    /// Every numeric PICTURE case in every runtime, against the bytes GnuCOBOL 3.2 stores (ASCII:
    /// `-std=ibm`, and `-fbinary-byteorder=native` for little-endian) and, for EBCDIC, the
    /// representation of the Principles of Operation.
    #[test]
    fn numbers_in_every_runtime() {
        use Enc::{Binary, Packed, Zoned};
        let z = Zoned { scale: 0, signed: true, leading: false, separate: false };
        let (p, b) = (Packed { scale: 0, signed: true }, Binary { scale: 0, signed: true, native: false });
        let cases: [(Enc, Runtime, &str, &[u8]); 22] = [
            (Zoned { scale: 0, signed: false, leading: false, separate: false }, Runtime::EBCDIC, "120", &[0xF1, 0xF2, 0xF0]),
            (Zoned { scale: 0, signed: false, leading: false, separate: false }, Runtime::ASCII_BE, "120", b"120"),
            (z, Runtime::EBCDIC, "120", &[0xF1, 0xF2, 0xC0]),
            (z, Runtime::EBCDIC, "-129", &[0xF1, 0xF2, 0xD9]),
            (z, Runtime::ASCII_BE, "120", b"120"),
            (z, Runtime::ASCII_BE, "-129", b"12y"),
            (z, Runtime::ASCII_LE, "-129", b"12y"),
            (p, Runtime::EBCDIC, "-129", &[0x12, 0x9D]),
            (p, Runtime::ASCII_BE, "120", &[0x12, 0x0C]),
            (p, Runtime::ASCII_BE, "-129", &[0x12, 0x9D]),
            (p, Runtime::ASCII_LE, "-129", &[0x12, 0x9D]),
            (b, Runtime::EBCDIC, "120", &[0x00, 0x78]),
            (b, Runtime::EBCDIC, "-129", &[0xFF, 0x7F]),
            (b, Runtime::ASCII_BE, "120", &[0x00, 0x78]),
            (b, Runtime::ASCII_BE, "-129", &[0xFF, 0x7F]),
            (b, Runtime::ASCII_LE, "120", &[0x78, 0x00]),
            (b, Runtime::ASCII_LE, "-129", &[0x7F, 0xFF]),
            (b, Runtime::ASCII_LE, "-129", &[0x7F, 0xFF, 0xFF, 0xFF]),
            (b, Runtime::ASCII_BE, "-129", &[0xFF, 0xFF, 0xFF, 0x7F]),
            (b, Runtime::EBCDIC, "-129", &[0xFF, 0xFF, 0xFF, 0x7F]),
            (Packed { scale: 0, signed: false }, Runtime::ASCII_BE, "120", &[0x12, 0x0F]),
            (Packed { scale: 0, signed: false }, Runtime::EBCDIC, "120", &[0x12, 0x0F]),
        ];
        for (enc, rt, text, data) in cases {
            let field = f(enc, data.len());
            assert_eq!(decode(&field, data, rt), text, "{data:02X?}");
            assert_eq!(encode(&field, text, rt).unwrap(), data, "{data:02X?}");
        }
        // Releases up to 0.6.5 of the Java mapping wrote EBCDIC zones in the ASCII runtimes too:
        // those values read the same, never as another number.
        for rt in [Runtime::ASCII_BE, Runtime::ASCII_LE] {
            for (data, text) in [([0xF1, 0xF2, 0xF0], "120"), ([0xF1, 0xF2, 0xC0], "120"), ([0xF1, 0xF2, 0xD9], "-129")] {
                assert_eq!(decode(&f(z, 3), &data, rt), text);
            }
        }
    }
}
