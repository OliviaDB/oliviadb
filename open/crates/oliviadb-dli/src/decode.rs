// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Segment data decoded by a layout (`oliviadb_core::layout`): the fields' values as JSON, for
//! the JSON export and the readers that decode by the writer's layout (`spec/schema.md`
//! 4.3). Characters in CCSID 37 or 819, trailing blanks off; packed and zoned decimal and
//! binary as numbers with their scale; anything else, and bytes that are not valid in
//! their encoding, as hexadecimal text (`"x:..."`).

use crate::ebcdic::Charset;
use oliviadb_core::json::Json;
use oliviadb_core::layout::{Encoding, Field, Layout};

fn hex(b: &[u8]) -> Json {
    Json::Str(format!("x:{}", b.iter().map(|x| format!("{x:02X}")).collect::<String>()))
}

fn with_scale(digits: &str, scale: u32, neg: bool) -> String {
    let d = digits.trim_start_matches('0');
    let s = scale as usize;
    let d = if d.len() <= s { format!("{}{}", "0".repeat(s + 1 - d.len()), d) } else { d.to_string() };
    let (i, f) = d.split_at(d.len() - s);
    let n = if s == 0 { i.to_string() } else { format!("{i}.{f}") };
    let zero = n.chars().all(|c| c == '0' || c == '.');
    if neg && !zero { format!("-{n}") } else { n }
}

fn text(b: &[u8], cs: Charset) -> Json {
    let s: String = cs.decode(b).iter().map(|&c| c as char).collect();
    let t = s.trim_end_matches(' ');
    if t.chars().any(|c| (c as u32) < 0x20 || (0x7F..0xA0).contains(&(c as u32))) { hex(b) } else { Json::Str(t.to_string()) }
}

/// One field's value.
pub fn field(f: &Field, b: &[u8]) -> Json {
    match f.encoding {
        Encoding::Char(37) => text(b, Charset::Ebcdic),
        Encoding::Char(819) => text(b, Charset::Ascii),
        Encoding::Packed => {
            let mut digits = String::new();
            for (i, &x) in b.iter().enumerate() {
                let (h, l) = (x >> 4, x & 15);
                if h > 9 {
                    return hex(b);
                }
                digits.push((b'0' + h) as char);
                if i + 1 < b.len() {
                    if l > 9 {
                        return hex(b);
                    }
                    digits.push((b'0' + l) as char);
                } else if l < 10 {
                    return hex(b);
                }
            }
            let neg = matches!(b.last().map(|x| x & 15), Some(0xD | 0xB));
            Json::Num(with_scale(&digits, f.scale, neg))
        }
        Encoding::Zoned => {
            let mut digits = String::new();
            for (i, &x) in b.iter().enumerate() {
                let (z, d) = (x >> 4, x & 15);
                let last = i + 1 == b.len();
                if d > 9 || (!last && z != 0xF && z != 0x3) {
                    return hex(b);
                }
                digits.push((b'0' + d) as char);
            }
            let neg = matches!(b.last().map(|x| x >> 4), Some(0xD | 0xB | 0x7));
            Json::Num(with_scale(&digits, f.scale, neg))
        }
        Encoding::BinaryBe | Encoding::BinaryLe => {
            if b.is_empty() || b.len() > 16 {
                return hex(b);
            }
            let mut be = b.to_vec();
            if f.encoding == Encoding::BinaryLe {
                be.reverse();
            }
            let neg = f.signed && be[0] & 0x80 != 0;
            let mut v: u128 = 0;
            for &x in &be {
                v = (v << 8) | x as u128;
            }
            let mag = if neg { (!v).wrapping_add(1) & (u128::MAX >> (128 - 8 * be.len())) } else { v };
            Json::Num(with_scale(&mag.to_string(), f.scale, neg))
        }
        _ => hex(b),
    }
}

/// The fields of segment data by a layout: the common fields, then those of the variant the
/// writer recorded (`variant`, 1-based) or, when it recorded none, of each variant whose
/// discriminator has one of its values.
pub fn fields(l: &Layout, data: &[u8], variant: Option<u32>) -> Vec<(String, Json)> {
    let get = |f: &Field| data.get(f.offset..f.offset + f.length).map(|b| field(f, b));
    let mut out: Vec<(String, Json)> = l.fields.iter().filter_map(|f| Some((f.name.clone(), get(f)?))).collect();
    for (i, v) in l.variants.iter().enumerate() {
        let selected = match variant {
            Some(n) => n as usize == i + 1,
            None => l.fields.iter().find(|f| f.number == v.discriminator).and_then(get).is_some_and(|d| match d {
                Json::Str(s) | Json::Num(s) => v.values.contains(&s),
                _ => false,
            }),
        };
        if selected {
            out.extend(v.fields.iter().filter_map(|f| Some((f.name.clone(), get(f)?))));
        }
    }
    out
}

/// The byte that fills segment data outside every field when it is built from field
/// values ([`encode`]): a blank in the layout's character set (EBCDIC when any field is
/// in CCSID 37, else ASCII when any is in 819), else zero.
pub fn fill_byte(l: &Layout) -> u8 {
    if l.all_fields().any(|f| f.encoding == Encoding::Char(37)) {
        0x40
    } else if l.all_fields().any(|f| f.encoding == Encoding::Char(819)) {
        0x20
    } else {
        0
    }
}

/// Digits of a decimal value as text (`-12.50`), scaled to `scale` places: (negative,
/// digits without the point). Refuses more fraction digits than the scale.
fn scaled_digits(v: &Json, scale: u32) -> Result<(bool, String), String> {
    let t = match v {
        Json::Num(t) | Json::Str(t) => t.clone(),
        Json::Int(i) => i.to_string(),
        _ => return Err("not a number".into()),
    };
    let (neg, t) = match t.strip_prefix('-') {
        Some(r) => (true, r.to_string()),
        None => (false, t.clone()),
    };
    let (i, f) = t.split_once('.').unwrap_or((&t, ""));
    if i.is_empty() && f.is_empty() || !i.chars().chain(f.chars()).all(|c| c.is_ascii_digit()) {
        return Err(format!("not a decimal number: {t}"));
    }
    if f.len() > scale as usize {
        return Err(format!("{t}: more than {scale} decimal places"));
    }
    let digits = format!("{i}{f}{}", "0".repeat(scale as usize - f.len()));
    let digits = digits.trim_start_matches('0').to_string();
    Ok((neg && !digits.is_empty(), digits))
}

/// Write one field's value (as [`field`] gives it) into its bytes `out`.
pub fn encode_field(f: &Field, v: &Json, out: &mut [u8]) -> Result<(), String> {
    let name = &f.name;
    if let Json::Str(s) = v
        && let Some(h) = s.strip_prefix("x:")
    {
        let b: Option<Vec<u8>> = (0..h.len()).step_by(2).map(|i| h.get(i..i + 2).and_then(|x| u8::from_str_radix(x, 16).ok())).collect();
        let b = b.filter(|b| b.len() == out.len()).ok_or_else(|| format!("{name}: {} hexadecimal bytes needed", out.len()))?;
        out.copy_from_slice(&b);
        return Ok(());
    }
    match f.encoding {
        Encoding::Char(cp @ (37 | 819)) => {
            let Json::Str(s) = v else { return Err(format!("{name}: text expected")) };
            let cs = if cp == 37 { Charset::Ebcdic } else { Charset::Ascii };
            let chars: Vec<u8> = s
                .chars()
                .map(|c| if (c as u32) < 256 { Ok(c as u8) } else { Err(format!("{name}: character {c} not in the code page")) })
                .collect::<Result<_, _>>()?;
            if chars.len() > out.len() {
                return Err(format!("{name}: {} characters, the field has {}", chars.len(), out.len()));
            }
            let enc = cs.encode(&chars);
            let blank = cs.encode_byte(b' ');
            out.fill(blank);
            out[..enc.len()].copy_from_slice(&enc);
            Ok(())
        }
        Encoding::Packed => {
            let (neg, d) = scaled_digits(v, f.scale).map_err(|e| format!("{name}: {e}"))?;
            let n = out.len() * 2 - 1;
            if d.len() > n {
                return Err(format!("{name}: {} digits, the field holds {n}", d.len()));
            }
            let mut nib: Vec<u8> = std::iter::repeat_n(0, n - d.len()).chain(d.bytes().map(|c| c - b'0')).collect();
            nib.push(if neg { 0xD } else { 0xC });
            for (i, o) in out.iter_mut().enumerate() {
                *o = (nib[2 * i] << 4) | nib[2 * i + 1];
            }
            Ok(())
        }
        Encoding::Zoned => {
            let (neg, d) = scaled_digits(v, f.scale).map_err(|e| format!("{name}: {e}"))?;
            if d.len() > out.len() {
                return Err(format!("{name}: {} digits, the field holds {}", d.len(), out.len()));
            }
            let pad = out.len() - d.len();
            for (i, o) in out.iter_mut().enumerate() {
                *o = 0xF0 | if i < pad { 0 } else { d.as_bytes()[i - pad] - b'0' };
            }
            let last = out.len() - 1;
            out[last] = (out[last] & 0x0F)
                | if neg {
                    0xD0
                } else if f.signed {
                    0xC0
                } else {
                    0xF0
                };
            Ok(())
        }
        Encoding::BinaryBe | Encoding::BinaryLe => {
            let (neg, d) = scaled_digits(v, f.scale).map_err(|e| format!("{name}: {e}"))?;
            let mag: u128 = if d.is_empty() { 0 } else { d.parse().map_err(|_| format!("{name}: out of range"))? };
            let bits = 8 * out.len() as u32;
            let limit: u128 = if bits >= 128 { u128::MAX } else { 1u128 << (bits - u32::from(f.signed)) };
            if (!neg && mag >= limit) || (neg && (!f.signed || mag > limit)) {
                return Err(format!("{name}: out of range for {} bytes", out.len()));
            }
            let v = if neg { (!mag).wrapping_add(1) } else { mag };
            let be = v.to_be_bytes();
            out.copy_from_slice(&be[16 - out.len()..]);
            if f.encoding == Encoding::BinaryLe {
                out.reverse();
            }
            Ok(())
        }
        _ => Err(format!("{name}: only hexadecimal text (x:...) for this encoding")),
    }
}

/// Segment data of `len` bytes from field values by a layout ([`fields`] in reverse): bytes
/// outside the given fields hold [`fill_byte`]. A field named twice in the layout (a
/// common field and a variant's) is written once per definition.
pub fn encode(l: &Layout, values: &std::collections::BTreeMap<String, Json>, len: usize) -> Result<Vec<u8>, String> {
    let mut out = vec![fill_byte(l); len];
    for (name, v) in values {
        let defs: Vec<&Field> = l.all_fields().filter(|f| &f.name == name).collect();
        if defs.is_empty() {
            return Err(format!("field {name} is not in the layout of {}", l.node_type));
        }
        for f in defs {
            let b = out.get_mut(f.offset..f.offset + f.length).ok_or_else(|| format!("field {name} lies beyond {len} bytes"))?;
            encode_field(f, v, b)?;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(encoding: Encoding, scale: u32, signed: bool, len: usize) -> Field {
        Field { number: 1, name: "F".into(), offset: 0, length: len, encoding, scale, signed }
    }

    #[test]
    fn values() {
        // Packed X'00000125000C' with 2 places: 1250.00; X'00000000500D': -5.00.
        assert_eq!(field(&f(Encoding::Packed, 2, true, 6), &[0, 0, 1, 0x25, 0, 0x0C]), Json::Num("1250.00".into()));
        assert_eq!(field(&f(Encoding::Packed, 2, true, 6), &[0, 0, 0, 0, 0x50, 0x0D]), Json::Num("-5.00".into()));
        assert_eq!(field(&f(Encoding::Packed, 0, true, 2), &[0x12, 0x34]), hex(&[0x12, 0x34]), "a digit in the sign position: not packed");
        // Zoned F1 F2 D3 (EBCDIC "12L"): -123.
        assert_eq!(field(&f(Encoding::Zoned, 0, true, 3), &[0xF1, 0xF2, 0xD3]), Json::Num("-123".into()));
        assert_eq!(field(&f(Encoding::BinaryBe, 0, true, 2), &[0xFF, 0xFE]), Json::Num("-2".into()));
        assert_eq!(field(&f(Encoding::BinaryLe, 1, false, 2), &[0x10, 0x27]), Json::Num("1000.0".into()));
        assert_eq!(field(&f(Encoding::Char(37), 0, true, 4), &[0xC1, 0xC2, 0x40, 0x40]), Json::Str("AB".into()));
        assert_eq!(field(&f(Encoding::Bytes, 0, true, 2), &[1, 2]), Json::Str("x:0102".into()));
    }

    #[test]
    fn encode_reverses_decode() {
        // The same byte strings as above, from their values.
        let cases: Vec<(Field, Vec<u8>)> = vec![
            (f(Encoding::Packed, 2, true, 6), vec![0, 0, 1, 0x25, 0, 0x0C]),
            (f(Encoding::Packed, 2, true, 6), vec![0, 0, 0, 0, 0x50, 0x0D]),
            (f(Encoding::Zoned, 0, true, 3), vec![0xF1, 0xF2, 0xD3]),
            (f(Encoding::BinaryBe, 0, true, 2), vec![0xFF, 0xFE]),
            (f(Encoding::BinaryLe, 1, false, 2), vec![0x10, 0x27]),
            (f(Encoding::Char(37), 0, true, 4), vec![0xC1, 0xC2, 0x40, 0x40]),
            (f(Encoding::Bytes, 0, true, 2), vec![1, 2]),
        ];
        for (fd, bytes) in cases {
            let mut out = vec![0u8; bytes.len()];
            encode_field(&fd, &field(&fd, &bytes), &mut out).unwrap();
            assert_eq!(out, bytes, "{:?}", fd.encoding);
        }
        let mut o = [0u8; 2];
        assert!(encode_field(&f(Encoding::Packed, 0, true, 2), &Json::Num("1234".into()), &mut o).is_err(), "4 digits in 3");
        assert!(encode_field(&f(Encoding::Packed, 1, true, 2), &Json::Num("1.25".into()), &mut o).is_err(), "scale 1");
        assert!(encode_field(&f(Encoding::BinaryBe, 0, true, 2), &Json::Num("40000".into()), &mut o).is_err(), "above 32767");
    }
}
