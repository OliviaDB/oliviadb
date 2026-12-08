// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Format-2 path-key parts: typed keys (`spec/path-keys.md`, "Format 2"). A node type of
//! format 2 has one or more key parts, each with a type and a direction; their encodings
//! are self-delimiting and prefix-free, so a component splits unambiguously and byte order
//! is the order of the values (numbers by value, strings by their collation, `desc` parts
//! reversed). Format 1 (raw fixed-length key bytes, the DL/I format) is not affected.

use crate::error::{Error, Result};

/// The collation of a string part.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Collation {
    /// UTF-8 bytes (code point order). Reversible.
    Binary,
    /// The string's bytes in an EBCDIC code page (CCSID 37 is supported). Reversible.
    Ebcdic(u32),
    /// Unicode simple case folding: refused until a folding table is part of OliviaDB (the
    /// standard library's lowercasing is not simple case folding).
    Fold,
}

/// The type of a key part.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PartType {
    Int,
    Uint,
    /// Fixed scale: the part is the unscaled integer.
    Decimal {
        scale: u32,
    },
    /// Days since 1970-01-01.
    Date,
    /// Microseconds since 1970-01-01T00:00:00Z.
    Timestamp,
    Float64,
    Bool,
    Bytes,
    String(Collation),
    /// `n` raw bytes.
    FixedBytes(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyPart {
    pub ty: PartType,
    pub desc: bool,
}

impl KeyPart {
    pub fn asc(ty: PartType) -> KeyPart {
        KeyPart { ty, desc: false }
    }

    pub fn desc(ty: PartType) -> KeyPart {
        KeyPart { ty, desc: true }
    }
}

/// A key part's value. `Int` serves `int`, `decimal` (unscaled), `date` and `timestamp`.
#[derive(Debug, Clone, PartialEq)]
pub enum KeyValue {
    Int(i128),
    Uint(u128),
    Float(f64),
    Bool(bool),
    Bytes(Vec<u8>),
    Str(String),
}

fn bad<T>(what: impl Into<String>) -> Result<T> {
    Err(Error::Invalid(format!("typed key: {}", what.into())))
}

fn corrupt<T>(what: &str) -> Result<T> {
    Err(Error::Corruption(format!("typed key: {what}")))
}

fn minimal(v: u128) -> Vec<u8> {
    let b = v.to_be_bytes();
    let first = b.iter().position(|&x| x != 0).unwrap_or(15);
    b[first..].to_vec()
}

fn put_int(out: &mut Vec<u8>, v: i128) {
    if v == 0 {
        out.push(0x80);
    } else if v > 0 {
        put_uint(out, v as u128);
    } else {
        let m = minimal(v.unsigned_abs());
        out.push(0x80 - m.len() as u8);
        out.extend(m.iter().map(|b| !b));
    }
}

fn put_uint(out: &mut Vec<u8>, v: u128) {
    if v == 0 {
        out.push(0x80);
        return;
    }
    let m = minimal(v);
    out.push(0x80 + m.len() as u8);
    out.extend_from_slice(&m);
}

fn put_escaped(out: &mut Vec<u8>, b: &[u8]) {
    for &x in b {
        out.push(x);
        if x == 0 {
            out.push(0xFF);
        }
    }
    out.extend_from_slice(&[0, 1]);
}

/// Append one part's encoding (ascending, or inverted for `desc`).
pub fn encode(out: &mut Vec<u8>, part: &KeyPart, v: &KeyValue) -> Result<()> {
    let start = out.len();
    match (part.ty, v) {
        (PartType::Int | PartType::Decimal { .. } | PartType::Date | PartType::Timestamp, KeyValue::Int(i)) => put_int(out, *i),
        (PartType::Uint, KeyValue::Uint(u)) => put_uint(out, *u),
        (PartType::Float64, KeyValue::Float(f)) => {
            if f.is_nan() {
                return bad("NaN is not a key");
            }
            let f = if *f == 0.0 { 0.0f64 } else { *f };
            let bits = f.to_bits();
            let k = if bits >> 63 == 0 { bits | (1 << 63) } else { !bits };
            out.extend_from_slice(&k.to_be_bytes());
        }
        (PartType::Bool, KeyValue::Bool(b)) => out.push(*b as u8),
        (PartType::Bytes, KeyValue::Bytes(b)) => put_escaped(out, b),
        (PartType::String(c), KeyValue::Str(s)) => {
            let key = match c {
                Collation::Binary => s.as_bytes().to_vec(),
                Collation::Ebcdic(37) => {
                    let mut k = Vec::with_capacity(s.len());
                    for ch in s.chars() {
                        let cp = ch as u32;
                        if cp > 0xFF {
                            return bad(format!("{ch:?} is not in code page 037"));
                        }
                        k.push(crate::cp037::A2E[cp as usize]);
                    }
                    k
                }
                Collation::Ebcdic(n) => return bad(format!("collation ebcdic({n}) is not supported (37 is)")),
                Collation::Fold => return bad("collation fold is not implemented (no simple case folding table)"),
            };
            put_escaped(out, &key);
        }
        (PartType::FixedBytes(n), KeyValue::Bytes(b)) => {
            if b.len() != n {
                return bad(format!("{} bytes for a part of {n}", b.len()));
            }
            out.extend_from_slice(b);
        }
        (t, v) => return bad(format!("a {v:?} for a part of type {t:?}")),
    }
    if part.desc {
        for b in &mut out[start..] {
            *b = !*b;
        }
    }
    Ok(())
}

/// Reads one part at `pos` (undoing `desc`), returning its ascending bytes and moving
/// `pos` past it.
fn take(b: &[u8], pos: &mut usize, part: &KeyPart) -> Result<Vec<u8>> {
    let byte = |i: usize| -> Result<u8> {
        match b.get(i) {
            Some(&x) => Ok(if part.desc { !x } else { x }),
            None => corrupt("truncated part"),
        }
    };
    let start = *pos;
    let end = match part.ty {
        PartType::Int | PartType::Uint | PartType::Decimal { .. } | PartType::Date | PartType::Timestamp => {
            let h = byte(start)?;
            let n = h.abs_diff(0x80) as usize;
            if n > 16 {
                return corrupt("integer longer than 16 bytes");
            }
            start + 1 + n
        }
        PartType::Float64 => start + 8,
        PartType::Bool => start + 1,
        PartType::FixedBytes(n) => start + n,
        PartType::Bytes | PartType::String(_) => {
            let mut i = start;
            loop {
                if byte(i)? == 0 {
                    match byte(i + 1)? {
                        1 => break i + 2,
                        0xFF => i += 2,
                        _ => return corrupt("bad escape in a string part"),
                    }
                } else {
                    i += 1;
                }
            }
        }
    };
    if end > b.len() {
        return corrupt("truncated part");
    }
    *pos = end;
    Ok(b[start..end].iter().map(|&x| if part.desc { !x } else { x }).collect())
}

/// Move `pos` past one part (for splitting a component).
pub fn skip(b: &[u8], pos: &mut usize, part: &KeyPart) -> Result<()> {
    take(b, pos, part).map(|_| ())
}

fn unescape(b: &[u8]) -> Vec<u8> {
    let body = &b[..b.len() - 2];
    let mut out = Vec::with_capacity(body.len());
    let mut i = 0;
    while i < body.len() {
        out.push(body[i]);
        i += if body[i] == 0 { 2 } else { 1 };
    }
    out
}

/// Read one part's value at `pos` (only reversible parts: not a `fold` string).
pub fn decode(b: &[u8], pos: &mut usize, part: &KeyPart) -> Result<KeyValue> {
    let a = take(b, pos, part)?;
    Ok(match part.ty {
        PartType::Int | PartType::Decimal { .. } | PartType::Date | PartType::Timestamp | PartType::Uint => {
            let h = a[0];
            let mut m = 0u128;
            if h >= 0x80 {
                for &x in &a[1..] {
                    m = (m << 8) | x as u128;
                }
                if part.ty == PartType::Uint { KeyValue::Uint(m) } else { KeyValue::Int(i128::try_from(m).or_else(|_| corrupt("integer out of range"))?) }
            } else {
                for &x in &a[1..] {
                    m = (m << 8) | (!x) as u128;
                }
                if m == 1u128 << 127 { KeyValue::Int(i128::MIN) } else { KeyValue::Int(-(i128::try_from(m).or_else(|_| corrupt("integer out of range"))?)) }
            }
        }
        PartType::Float64 => {
            let k = u64::from_be_bytes(a[..8].try_into().unwrap());
            let bits = if k >> 63 == 1 { k & !(1 << 63) } else { !k };
            KeyValue::Float(f64::from_bits(bits))
        }
        PartType::Bool => KeyValue::Bool(a[0] != 0),
        PartType::FixedBytes(_) => KeyValue::Bytes(a),
        PartType::Bytes => KeyValue::Bytes(unescape(&a)),
        PartType::String(Collation::Binary) => KeyValue::Str(String::from_utf8(unescape(&a)).or_else(|_| corrupt("string part is not UTF-8"))?),
        PartType::String(Collation::Ebcdic(_)) => KeyValue::Str(unescape(&a).iter().map(|&x| crate::cp037::E2A[x as usize] as char).collect()),
        PartType::String(Collation::Fold) => return bad("a fold string part cannot be decoded"),
    })
}

/// A composite key: each part in its own direction, in the declared order.
pub fn encode_key(parts: &[KeyPart], values: &[KeyValue]) -> Result<Vec<u8>> {
    if parts.len() != values.len() {
        return bad(format!("{} values for {} key parts", values.len(), parts.len()));
    }
    let mut out = vec![];
    for (p, v) in parts.iter().zip(values) {
        encode(&mut out, p, v)?;
    }
    Ok(out)
}

pub fn decode_key(parts: &[KeyPart], b: &[u8]) -> Result<Vec<KeyValue>> {
    let mut pos = 0;
    let v = parts.iter().map(|p| decode(b, &mut pos, p)).collect::<Result<Vec<_>>>()?;
    if pos != b.len() {
        return corrupt("bytes after the last part");
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02X}")).collect::<Vec<_>>().join(" ")
    }

    fn one(p: KeyPart, v: KeyValue) -> Vec<u8> {
        let mut o = vec![];
        encode(&mut o, &p, &v).unwrap();
        o
    }

    /// The test vectors of spec/path-keys.md, "Format 2: Test vectors".
    #[test]
    fn spec_vectors() {
        let int = KeyPart::asc(PartType::Int);
        for (v, want) in [(0i128, "80"), (1, "81 01"), (255, "81 FF"), (256, "82 01 00"), (-1, "7F FE"), (-255, "7F 00"), (-256, "7E FE FF")] {
            assert_eq!(hex(&one(int, KeyValue::Int(v))), want, "{v}");
        }
        assert_eq!(hex(&one(KeyPart::asc(PartType::Decimal { scale: 2 }), KeyValue::Int(1250))), "82 04 E2", "12.50 as decimal(9,2)");
        let s = KeyPart::asc(PartType::String(Collation::Binary));
        assert_eq!(hex(&one(s, KeyValue::Str("".into()))), "00 01");
        assert_eq!(hex(&one(s, KeyValue::Str("a".into()))), "61 00 01");
        assert_eq!(hex(&one(s, KeyValue::Str("a\0".into()))), "61 00 FF 00 01");
        assert_eq!(hex(&one(KeyPart::desc(PartType::String(Collation::Binary)), KeyValue::Str("a".into()))), "9E FF FE");
        // The order check of the spec.
        let enc: Vec<Vec<u8>> = [-256i128, -255, -1, 0, 1, 255, 256].iter().map(|&v| one(int, KeyValue::Int(v))).collect();
        assert!(enc.windows(2).all(|w| w[0] < w[1]));
        // "ab" < "ab\0" < "ab\x01".
        let e: Vec<Vec<u8>> = ["ab", "ab\0", "ab\x01"].iter().map(|x| one(s, KeyValue::Str(x.to_string()))).collect();
        assert!(e[0] < e[1] && e[1] < e[2]);
    }

    fn check_order(p: KeyPart, mut vals: Vec<KeyValue>, cmp: impl Fn(&KeyValue, &KeyValue) -> std::cmp::Ordering) {
        vals.sort_by(&cmp);
        for w in vals.windows(2) {
            let (a, b) = (one(p, w[0].clone()), one(p, w[1].clone()));
            let want = cmp(&w[0], &w[1]);
            let want = if p.desc { want.reverse() } else { want };
            assert_eq!(a.cmp(&b), want, "{:?} {:?}", w[0], w[1]);
        }
        for v in &vals {
            let e = one(p, v.clone());
            let mut pos = 0;
            assert_eq!(&decode(&e, &mut pos, &p).unwrap(), v);
            assert_eq!(pos, e.len());
        }
    }

    #[test]
    fn byte_order_is_value_order() {
        let mut r = Rng::new(11);
        for desc in [false, true] {
            let kp = |t| KeyPart { ty: t, desc };
            let ints: Vec<KeyValue> = (0..2000)
                .map(|i| {
                    let bits = r.below(127) as u32 + 1;
                    let sample = u128::from(r.next_u64()) | (u128::from(r.next_u64()) << 64);
                    let m = (sample & ((1u128 << bits) - 1)) as i128;
                    KeyValue::Int(if i % 2 == 0 { m } else { -m })
                })
                .chain([KeyValue::Int(i128::MIN), KeyValue::Int(i128::MAX), KeyValue::Int(0)])
                .collect();
            let by_int = |a: &KeyValue, b: &KeyValue| match (a, b) {
                (KeyValue::Int(x), KeyValue::Int(y)) => x.cmp(y),
                _ => unreachable!(),
            };
            check_order(kp(PartType::Int), ints, by_int);
            let floats: Vec<KeyValue> = (0..500)
                .map(|_| f64::from_bits(r.next_u64()))
                .filter(|f| !f.is_nan() && *f != 0.0)
                .chain([0.0, f64::INFINITY, f64::NEG_INFINITY, f64::MIN_POSITIVE, -f64::MIN_POSITIVE])
                .map(KeyValue::Float)
                .collect();
            check_order(kp(PartType::Float64), floats, |a, b| match (a, b) {
                (KeyValue::Float(x), KeyValue::Float(y)) => x.partial_cmp(y).unwrap(),
                _ => unreachable!(),
            });
            let bytes: Vec<KeyValue> =
                (0..800).map(|_| KeyValue::Bytes((0..r.below(6)).map(|_| [0u8, 1, 0xFF, 0x61][r.below(4) as usize]).collect())).collect();
            let mut uniq = bytes.clone();
            uniq.dedup();
            check_order(kp(PartType::Bytes), uniq, |a, b| match (a, b) {
                (KeyValue::Bytes(x), KeyValue::Bytes(y)) => x.cmp(y),
                _ => unreachable!(),
            });
        }
        // -0 is +0.
        assert_eq!(one(KeyPart::asc(PartType::Float64), KeyValue::Float(-0.0)), one(KeyPart::asc(PartType::Float64), KeyValue::Float(0.0)));
        assert!(encode(&mut vec![], &KeyPart::asc(PartType::Float64), &KeyValue::Float(f64::NAN)).is_err());
    }

    #[test]
    fn composite_keys_and_collations() {
        // [posted: timestamp desc, seq: int]: newest first, then seq ascending.
        let parts = [KeyPart::desc(PartType::Timestamp), KeyPart::asc(PartType::Int)];
        let k = |t: i128, s: i128| encode_key(&parts, &[KeyValue::Int(t), KeyValue::Int(s)]).unwrap();
        assert!(k(200, 1) < k(100, 1) && k(100, 1) < k(100, 2));
        assert_eq!(decode_key(&parts, &k(100, -7)).unwrap(), [KeyValue::Int(100), KeyValue::Int(-7)]);
        // EBCDIC order: letters before digits (A=C1 < 1=F1), unlike ASCII.
        let e = KeyPart::asc(PartType::String(Collation::Ebcdic(37)));
        assert!(one(e, KeyValue::Str("A".into())) < one(e, KeyValue::Str("1".into())));
        assert_eq!(hex(&one(e, KeyValue::Str("A1".into()))), "C1 F1 00 01");
        assert!(encode(&mut vec![], &e, &KeyValue::Str("Ω".into())).is_err());
        assert!(encode(&mut vec![], &KeyPart::asc(PartType::String(Collation::Fold)), &KeyValue::Str("a".into())).is_err());
        // Wrong value types and counts are refused.
        assert!(encode_key(&parts, &[KeyValue::Int(1)]).is_err());
        assert!(encode(&mut vec![], &KeyPart::asc(PartType::Int), &KeyValue::Str("1".into())).is_err());
        // Prefix-free: no encoded string is a prefix of another.
        let s = KeyPart::asc(PartType::String(Collation::Binary));
        let (a, b) = (one(s, KeyValue::Str("a".into())), one(s, KeyValue::Str("ab".into())));
        assert!(!b.starts_with(&a));
    }
}
