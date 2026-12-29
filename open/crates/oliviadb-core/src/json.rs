// SPDX-License-Identifier: Apache-2.0
//! A small JSON reader and the canonical writer the layout registry hashes
//! (`spec/schema.md` 3: object keys sorted, no insignificant white space). Numbers are
//! integers (layouts have no others); a fraction or exponent is refused.

use crate::error::{Error, Result};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Json {
    Null,
    Bool(bool),
    Int(i64),
    /// A number as its text (decimals; written as it is, never produced by the reader).
    Num(String),
    Str(String),
    Arr(Vec<Json>),
    Obj(BTreeMap<String, Json>),
}

fn bad<T>(what: impl Into<String>) -> Result<T> {
    Err(Error::Invalid(format!("JSON: {}", what.into())))
}

impl Json {
    pub fn parse(text: &str) -> Result<Json> {
        Json::parse_with(text, false)
    }

    /// Like [`Json::parse`], but numbers with a fraction or an exponent are accepted and
    /// kept as their text ([`Json::Num`]): decimal values read without rounding (text
    /// extracts of packed and zoned decimal fields).
    pub fn parse_decimals(text: &str) -> Result<Json> {
        Json::parse_with(text, true)
    }

    fn parse_with(text: &str, dec: bool) -> Result<Json> {
        let b = text.as_bytes();
        let mut p = 0;
        let v = value(b, &mut p, dec, 0)?;
        ws(b, &mut p);
        if p != b.len() {
            return bad(format!("text after the value at byte {p}"));
        }
        Ok(v)
    }

    /// The canonical text: keys sorted (byte order of their UTF-8), no white space,
    /// strings escaped for quote, backslash and control characters only (`\u00XX`).
    pub fn canonical(&self) -> String {
        let mut s = String::new();
        self.write(&mut s);
        s
    }

    fn write(&self, s: &mut String) {
        match self {
            Json::Null => s.push_str("null"),
            Json::Bool(b) => s.push_str(if *b { "true" } else { "false" }),
            Json::Int(i) => s.push_str(&i.to_string()),
            Json::Num(n) => s.push_str(n),
            Json::Str(x) => string(x, s),
            Json::Arr(a) => {
                s.push('[');
                for (i, v) in a.iter().enumerate() {
                    if i > 0 {
                        s.push(',');
                    }
                    v.write(s);
                }
                s.push(']');
            }
            Json::Obj(o) => {
                s.push('{');
                for (i, (k, v)) in o.iter().enumerate() {
                    if i > 0 {
                        s.push(',');
                    }
                    string(k, s);
                    s.push(':');
                    v.write(s);
                }
                s.push('}');
            }
        }
    }

    pub fn get(&self, k: &str) -> Option<&Json> {
        match self {
            Json::Obj(o) => o.get(k),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Json::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_int(&self) -> Option<i64> {
        match self {
            Json::Int(i) => Some(*i),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Json::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_arr(&self) -> Option<&[Json]> {
        match self {
            Json::Arr(a) => Some(a),
            _ => None,
        }
    }
}

fn string(x: &str, s: &mut String) {
    s.push('"');
    for c in x.chars() {
        match c {
            '"' => s.push_str("\\\""),
            '\\' => s.push_str("\\\\"),
            c if (c as u32) < 0x20 => s.push_str(&format!("\\u{:04x}", c as u32)),
            c => s.push(c),
        }
    }
    s.push('"');
}

fn ws(b: &[u8], p: &mut usize) {
    while *p < b.len() && matches!(b[*p], b' ' | b'\t' | b'\n' | b'\r') {
        *p += 1;
    }
}

fn value(b: &[u8], p: &mut usize, dec: bool, depth: usize) -> Result<Json> {
    if depth > 64 {
        return bad("nested too deeply");
    }
    ws(b, p);
    let Some(&c) = b.get(*p) else { return bad("unexpected end") };
    match c {
        b'{' => {
            *p += 1;
            let mut o = BTreeMap::new();
            ws(b, p);
            if b.get(*p) == Some(&b'}') {
                *p += 1;
                return Ok(Json::Obj(o));
            }
            loop {
                ws(b, p);
                let k = match value(b, p, dec, depth + 1)? {
                    Json::Str(k) => k,
                    _ => return bad("an object key is not a string"),
                };
                ws(b, p);
                if b.get(*p) != Some(&b':') {
                    return bad(format!("':' expected at byte {p}"));
                }
                *p += 1;
                let v = value(b, p, dec, depth + 1)?;
                if o.insert(k.clone(), v).is_some() {
                    return bad(format!("key {k:?} twice"));
                }
                ws(b, p);
                match b.get(*p) {
                    Some(b',') => *p += 1,
                    Some(b'}') => {
                        *p += 1;
                        return Ok(Json::Obj(o));
                    }
                    _ => return bad(format!("',' or '}}' expected at byte {p}")),
                }
            }
        }
        b'[' => {
            *p += 1;
            let mut a = vec![];
            ws(b, p);
            if b.get(*p) == Some(&b']') {
                *p += 1;
                return Ok(Json::Arr(a));
            }
            loop {
                a.push(value(b, p, dec, depth + 1)?);
                ws(b, p);
                match b.get(*p) {
                    Some(b',') => *p += 1,
                    Some(b']') => {
                        *p += 1;
                        return Ok(Json::Arr(a));
                    }
                    _ => return bad(format!("',' or ']' expected at byte {p}")),
                }
            }
        }
        b'"' => {
            *p += 1;
            let mut s = String::new();
            loop {
                let Some(&c) = b.get(*p) else { return bad("unterminated string") };
                match c {
                    b'"' => {
                        *p += 1;
                        return Ok(Json::Str(s));
                    }
                    b'\\' => {
                        let e = b.get(*p + 1).copied();
                        *p += 2;
                        match e {
                            Some(b'"') => s.push('"'),
                            Some(b'\\') => s.push('\\'),
                            Some(b'/') => s.push('/'),
                            Some(b'b') => s.push('\u{8}'),
                            Some(b'f') => s.push('\u{c}'),
                            Some(b'n') => s.push('\n'),
                            Some(b'r') => s.push('\r'),
                            Some(b't') => s.push('\t'),
                            Some(b'u') => {
                                let h = |p: usize| -> Result<u32> {
                                    let t = b.get(p..p + 4).and_then(|x| std::str::from_utf8(x).ok());
                                    // Four hex digits (RFC 8259, section 7); from_str_radix alone also takes a sign.
                                    t.filter(|t| t.bytes().all(|c| c.is_ascii_hexdigit()))
                                        .and_then(|t| u32::from_str_radix(t, 16).ok())
                                        .map_or_else(|| bad("bad \\u escape"), Ok)
                                };
                                let mut u = h(*p)?;
                                *p += 4;
                                if (0xD800..0xDC00).contains(&u) && b.get(*p) == Some(&b'\\') && b.get(*p + 1) == Some(&b'u') {
                                    let lo = h(*p + 2)?;
                                    if !(0xDC00..0xE000).contains(&lo) {
                                        return bad("bad \\u escape");
                                    }
                                    *p += 6;
                                    u = 0x10000 + ((u - 0xD800) << 10) + (lo - 0xDC00);
                                }
                                match char::from_u32(u) {
                                    Some(c) => s.push(c),
                                    None => return bad("bad \\u escape"),
                                }
                            }
                            _ => return bad("bad escape"),
                        }
                    }
                    c if c < 0x20 => return bad("control character in a string"),
                    _ => {
                        let start = *p;
                        let n = match c {
                            0..=0x7F => 1,
                            0xC0..=0xDF => 2,
                            0xE0..=0xEF => 3,
                            _ => 4,
                        };
                        let Some(ch) = b.get(start..start + n).and_then(|x| std::str::from_utf8(x).ok()) else { return bad("bad UTF-8") };
                        s.push_str(ch);
                        *p += n;
                    }
                }
            }
        }
        b't' if b[*p..].starts_with(b"true") => {
            *p += 4;
            Ok(Json::Bool(true))
        }
        b'f' if b[*p..].starts_with(b"false") => {
            *p += 5;
            Ok(Json::Bool(false))
        }
        b'n' if b[*p..].starts_with(b"null") => {
            *p += 4;
            Ok(Json::Null)
        }
        b'-' | b'0'..=b'9' => {
            let start = *p;
            *p += 1;
            while *p < b.len() && b[*p].is_ascii_digit() {
                *p += 1;
            }
            if matches!(b.get(*p), Some(b'.' | b'e' | b'E')) {
                if !dec {
                    return bad("only integers are accepted");
                }
                if b[*p] == b'.' {
                    *p += 1;
                    let f = *p;
                    while *p < b.len() && b[*p].is_ascii_digit() {
                        *p += 1;
                    }
                    if *p == f {
                        return bad("a decimal point without digits");
                    }
                }
                if matches!(b.get(*p), Some(b'e' | b'E')) {
                    *p += 1;
                    if matches!(b.get(*p), Some(b'+' | b'-')) {
                        *p += 1;
                    }
                    let f = *p;
                    while *p < b.len() && b[*p].is_ascii_digit() {
                        *p += 1;
                    }
                    if *p == f {
                        return bad("an exponent without digits");
                    }
                }
                return Ok(Json::Num(std::str::from_utf8(&b[start..*p]).unwrap_or("").to_string()));
            }
            let t = std::str::from_utf8(&b[start..*p]).unwrap_or("");
            // An integer beyond i64 (a uint64 above i64::MAX) is a valid JSON number: kept as its
            // text, as the decimals are, for the field's own range check (RFC 8259, section 6).
            match t.parse::<i64>() {
                Ok(i) => Ok(Json::Int(i)),
                Err(_) if t.trim_start_matches('-').bytes().all(|c| c.is_ascii_digit()) && t != "-" => Ok(Json::Num(t.to_string())),
                Err(_) => bad(format!("bad integer {t}")),
            }
        }
        _ => bad(format!("unexpected byte {c:#04x} at {p}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 8259, section 7: `\u` takes four hex digits, and a character outside the Basic
    /// Multilingual Plane is a high surrogate followed by a low one. The first case is the
    /// scheduled fuzz run's (olv_schema).
    #[test]
    fn unpaired_surrogates_and_signed_escapes_are_refused() {
        for bad in ["{\"v\\uDB0D\\uDB02", "\"\\uDB0D\\uDB02\"", "\"\\uD83D\\u0041\"", "\"\\uD83D\\uE000\"", "\"\\uD83D\"", "\"\\uDE00\"", "\"\\u+041\""] {
            assert!(Json::parse(bad).is_err(), "{bad}");
        }
        assert_eq!(Json::parse("\"\\uD800\\uDC00\\uDBFF\\uDFFF\"").unwrap(), Json::Str("\u{10000}\u{10FFFF}".into()));
    }

    #[test]
    fn canonical_sorts_and_escapes() {
        let j = Json::parse(" { \"b\" : [1, -2, true, null], \"a\": \"x\\\"\\u0001\\u00e9\\ud83d\\ude00\" } ").unwrap();
        assert_eq!(j.canonical(), "{\"a\":\"x\\\"\\u0001é😀\",\"b\":[1,-2,true,null]}");
        assert_eq!(Json::parse(&j.canonical()).unwrap(), j);
        assert!(Json::parse("1.5").is_err());
        assert_eq!(Json::parse_decimals("[1.50,-0.5e3,7]").unwrap(), Json::Arr(vec![Json::Num("1.50".into()), Json::Num("-0.5e3".into()), Json::Int(7)]));
        assert!(Json::parse_decimals("1.").is_err());
        assert!(Json::parse("{\"a\":1,\"a\":2}").is_err());
        assert!(Json::parse("[1] x").is_err());
    }
}
