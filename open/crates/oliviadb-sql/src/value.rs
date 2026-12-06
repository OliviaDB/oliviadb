// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! SQL values and column types, and their PostgreSQL wire forms (type OIDs, text and
//! binary formats, from the PostgreSQL documentation, "Frontend/Backend Protocol" and the
//! `pg_type` catalog of the server's sources: `src/include/catalog/pg_type.dat`).

use std::cmp::Ordering;

/// A column's type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SqlType {
    Bool,
    /// smallint
    Int2,
    Int4,
    Int8,
    /// numeric(precision, scale); precision 0: unconstrained.
    Numeric(u32, u32),
    /// character varying(n); 0: unconstrained.
    Varchar(usize),
    /// character(n) (`bpchar`): a fixed-length character field, padded with blanks to n
    /// (PostgreSQL documentation 8.3 "Character Types").
    Bpchar(usize),
    Text,
    Bytea,
    /// date: `YYYY-MM-DD`
    Date,
    /// timestamp with time zone, shown in UTC (`TimeZone` is `UTC`)
    Timestamptz,
    /// double precision
    Float8,
}

impl SqlType {
    pub fn oid(self) -> u32 {
        match self {
            SqlType::Bool => 16,
            SqlType::Bytea => 17,
            SqlType::Int2 => 21,
            SqlType::Float8 => 701,
            SqlType::Date => 1082,
            SqlType::Timestamptz => 1184,
            SqlType::Int8 => 20,
            SqlType::Int4 => 23,
            SqlType::Text => 25,
            SqlType::Varchar(_) => 1043,
            SqlType::Bpchar(_) => 1042,
            SqlType::Numeric(..) => 1700,
        }
    }

    /// `pg_attribute.atttypmod`: varchar n+4, numeric ((p << 16) | s) + 4, else -1.
    pub fn typmod(self) -> i32 {
        match self {
            SqlType::Varchar(n) | SqlType::Bpchar(n) if n > 0 => n as i32 + 4,
            SqlType::Numeric(p, s) if p > 0 => (((p << 16) | s) + 4) as i32,
            _ => -1,
        }
    }

    /// `pg_type.typlen`.
    pub fn typlen(self) -> i16 {
        match self {
            SqlType::Bool => 1,
            SqlType::Int2 => 2,
            SqlType::Int4 | SqlType::Date => 4,
            SqlType::Int8 | SqlType::Float8 | SqlType::Timestamptz => 8,
            _ => -1,
        }
    }

    pub fn typname(self) -> &'static str {
        match self {
            SqlType::Bool => "bool",
            SqlType::Int2 => "int2",
            SqlType::Float8 => "float8",
            SqlType::Date => "date",
            SqlType::Timestamptz => "timestamptz",
            SqlType::Int4 => "int4",
            SqlType::Int8 => "int8",
            SqlType::Numeric(..) => "numeric",
            SqlType::Varchar(_) => "varchar",
            SqlType::Bpchar(_) => "bpchar",
            SqlType::Text => "text",
            SqlType::Bytea => "bytea",
        }
    }

    /// The type as `format_type` shows it (`information_schema.columns.data_type` drops
    /// the modifier).
    pub fn display(self) -> String {
        match self {
            SqlType::Bool => "boolean".into(),
            SqlType::Int2 => "smallint".into(),
            SqlType::Float8 => "double precision".into(),
            SqlType::Date => "date".into(),
            SqlType::Timestamptz => "timestamp with time zone".into(),
            SqlType::Int4 => "integer".into(),
            SqlType::Int8 => "bigint".into(),
            SqlType::Numeric(p, s) if p > 0 => format!("numeric({p},{s})"),
            SqlType::Numeric(..) => "numeric".into(),
            SqlType::Varchar(n) if n > 0 => format!("character varying({n})"),
            SqlType::Varchar(_) => "character varying".into(),
            SqlType::Bpchar(n) if n > 0 => format!("character({n})"),
            SqlType::Bpchar(_) => "character".into(),
            SqlType::Text => "text".into(),
            SqlType::Bytea => "bytea".into(),
        }
    }

    pub fn data_type(self) -> &'static str {
        match self {
            SqlType::Bool => "boolean",
            SqlType::Int2 => "smallint",
            SqlType::Float8 => "double precision",
            SqlType::Date => "date",
            SqlType::Timestamptz => "timestamp with time zone",
            SqlType::Int4 => "integer",
            SqlType::Int8 => "bigint",
            SqlType::Numeric(..) => "numeric",
            SqlType::Varchar(_) => "character varying",
            SqlType::Bpchar(_) => "character",
            SqlType::Text => "text",
            SqlType::Bytea => "bytea",
        }
    }

    pub fn is_numeric(self) -> bool {
        matches!(self, SqlType::Int2 | SqlType::Int4 | SqlType::Int8 | SqlType::Numeric(..) | SqlType::Float8)
    }
}

/// An exact decimal: `m * 10^-s`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dec {
    pub m: i128,
    pub s: u32,
}

const MAX_SCALE: u32 = 30;

impl Dec {
    pub fn parse(t: &str) -> Option<Dec> {
        let t = t.trim();
        let (neg, t) = match t.strip_prefix('-') {
            Some(r) => (true, r),
            None => (false, t.strip_prefix('+').unwrap_or(t)),
        };
        let (i, f) = t.split_once('.').unwrap_or((t, ""));
        if (i.is_empty() && f.is_empty()) || !i.bytes().chain(f.bytes()).all(|c| c.is_ascii_digit()) || f.len() > MAX_SCALE as usize {
            return None;
        }
        let digits = format!("{i}{f}");
        let m: i128 = if digits.is_empty() { 0 } else { digits.parse().ok()? };
        Some(Dec { m: if neg { -m } else { m }, s: f.len() as u32 })
    }

    fn rescale(self, s: u32) -> Option<i128> {
        if s >= self.s { self.m.checked_mul(10i128.checked_pow(s - self.s)?) } else { Some(self.m / 10i128.pow(self.s - s)) }
    }

    pub fn compare(self, o: Dec) -> Ordering {
        let s = self.s.max(o.s);
        match (self.rescale(s), o.rescale(s)) {
            (Some(a), Some(b)) => a.cmp(&b),
            _ => self.to_f64().partial_cmp(&o.to_f64()).unwrap_or(Ordering::Equal),
        }
    }

    pub fn plus(self, o: Dec) -> Option<Dec> {
        let s = self.s.max(o.s);
        Some(Dec { m: self.rescale(s)?.checked_add(o.rescale(s)?)?, s })
    }

    pub fn negate(self) -> Dec {
        Dec { m: -self.m, s: self.s }
    }

    pub fn times(self, o: Dec) -> Option<Dec> {
        let d = Dec { m: self.m.checked_mul(o.m)?, s: self.s + o.s };
        if d.s > MAX_SCALE { Some(Dec { m: d.rescale(MAX_SCALE)?, s: MAX_SCALE }) } else { Some(d) }
    }

    /// Division to `scale` digits after the point, rounded half away from zero.
    pub fn divide(self, o: Dec, scale: u32) -> Option<Dec> {
        if o.m == 0 {
            return None;
        }
        // self.m * 10^(scale + o.s - self.s + 1) / o.m, then round the last digit.
        let e = (scale + o.s + 1) as i64 - self.s as i64;
        let num = if e >= 0 { self.m.checked_mul(10i128.checked_pow(e as u32)?)? } else { self.m / 10i128.pow((-e) as u32) };
        let q = num / o.m;
        let r = if q >= 0 { (q + 5) / 10 } else { (q - 5) / 10 };
        Some(Dec { m: r, s: scale })
    }

    pub fn to_f64(self) -> f64 {
        self.m as f64 / 10f64.powi(self.s as i32)
    }

    pub fn to_i64(self) -> Option<i64> {
        if self.m % 10i128.pow(self.s) != 0 {
            return None;
        }
        i64::try_from(self.m / 10i128.pow(self.s)).ok()
    }

    pub fn text(self) -> String {
        let neg = self.m < 0;
        let d = self.m.unsigned_abs().to_string();
        let s = self.s as usize;
        let d = if d.len() <= s { format!("{}{d}", "0".repeat(s + 1 - d.len())) } else { d };
        let (i, f) = d.split_at(d.len() - s);
        let body = if s == 0 { i.to_string() } else { format!("{i}.{f}") };
        if neg { format!("-{body}") } else { body }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Val {
    Null,
    Bool(bool),
    Int(i64),
    Num(Dec),
    Text(String),
    /// A `character(n)` value, padded with blanks to n: shown so, while its trailing
    /// blanks are disregarded in comparisons and removed when it is converted to text
    /// (PostgreSQL documentation 8.3 "Character Types").
    Char(String),
    Bytes(Vec<u8>),
    /// A double precision value.
    Float(f64),
}

/// A double precision value as PostgreSQL 16 writes it in text (the default
/// `extra_float_digits` 1: the shortest text that reads back as the same value, PostgreSQL 16
/// documentation 8.1.3 "Floating-Point Types",
/// https://www.postgresql.org/docs/16/datatype-numeric.html#DATATYPE-FLOAT): positional for
/// decimal exponents from -4 to 14, else `d.ddde+NN` / `de-NN` with a sign and at least two
/// exponent digits, as a PostgreSQL 16 server answered `SELECT 123456789012345::float8,
/// 1234567890123456::float8, 0.00012::float8, 0.000012::float8, 1e15::float8,
/// 1.5e300::float8, 5e-324::float8` (`123456789012345`, `1.234567890123456e+15`, `0.00012`,
/// `1.2e-05`, `1e+15`, `1.5e+300`, `5e-324`).
pub fn float_text(x: f64) -> String {
    if x.is_nan() {
        return "NaN".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "Infinity".into() } else { "-Infinity".into() };
    }
    if x == 0.0 {
        return if x.is_sign_negative() { "-0".into() } else { "0".into() };
    }
    // Rust's `{:e}` is the shortest round-trip form: `d[.ddd]e<exp>`.
    let e = format!("{x:e}");
    let (mant, exp) = e.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    let neg = mant.starts_with('-');
    let digits: String = mant.chars().filter(|c| c.is_ascii_digit()).collect();
    let sign = if neg { "-" } else { "" };
    if !(-4..15).contains(&exp) {
        let m = if digits.len() > 1 { format!("{}.{}", &digits[..1], &digits[1..]) } else { digits };
        return format!("{sign}{m}e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.abs());
    }
    let n = digits.len() as i32;
    let body = if exp < 0 {
        format!("0.{}{digits}", "0".repeat((-exp - 1) as usize))
    } else if exp + 1 >= n {
        format!("{digits}{}", "0".repeat((exp + 1 - n) as usize))
    } else {
        format!("{}.{}", &digits[..(exp + 1) as usize], &digits[(exp + 1) as usize..])
    };
    format!("{sign}{body}")
}

impl Val {
    pub fn is_null(&self) -> bool {
        matches!(self, Val::Null)
    }

    /// The value as a decimal, when it is or reads as a number.
    pub fn as_dec(&self) -> Option<Dec> {
        match self {
            Val::Int(i) => Some(Dec { m: *i as i128, s: 0 }),
            Val::Num(d) => Some(*d),
            Val::Text(t) => Dec::parse(t),
            Val::Char(t) => Dec::parse(t.trim_end_matches(' ')),
            Val::Float(f) => Dec::parse(&format!("{f}")),
            Val::Bool(_) | Val::Null | Val::Bytes(_) => None,
        }
    }

    pub fn as_text(&self) -> Option<String> {
        match self {
            Val::Null => None,
            Val::Bool(b) => Some(if *b { "t" } else { "f" }.into()),
            Val::Int(i) => Some(i.to_string()),
            Val::Num(d) => Some(d.text()),
            Val::Float(f) => Some(float_text(*f)),
            Val::Text(t) => Some(t.clone()),
            Val::Char(t) => Some(t.trim_end_matches(' ').to_string()),
            Val::Bytes(b) => Some(format!("\\x{}", b.iter().map(|x| format!("{x:02x}")).collect::<String>())),
        }
    }

    /// The value as a double precision number, when it is or reads as a number.
    pub fn as_float(&self) -> Option<f64> {
        match self {
            Val::Float(f) => Some(*f),
            Val::Text(t) | Val::Char(t) => t.trim().parse().ok(),
            v => v.as_dec().map(Dec::to_f64),
        }
    }

    pub fn truth(&self) -> Option<bool> {
        match self {
            Val::Bool(b) => Some(*b),
            Val::Null => None,
            Val::Text(t) | Val::Char(t) => match t.trim_end_matches(' ').to_ascii_lowercase().as_str() {
                "t" | "true" | "on" | "yes" | "1" => Some(true),
                "f" | "false" | "off" | "no" | "0" => Some(false),
                _ => None,
            },
            Val::Int(i) => Some(*i != 0),
            _ => None,
        }
    }

    /// SQL comparison: `None` when either side is NULL or the two cannot be compared.
    /// A text compared with a number is read as a number (a literal `'5'` against a
    /// numeric column); texts compare by code points.
    pub fn compare(&self, o: &Val) -> Option<Ordering> {
        match (self, o) {
            (Val::Null, _) | (_, Val::Null) => None,
            (Val::Text(a), Val::Text(b)) => Some(a.as_str().cmp(b.as_str())),
            // character(n) against a character value: trailing blanks disregarded on both
            // sides (a literal compared with it takes its type).
            (Val::Char(a), Val::Text(b) | Val::Char(b)) | (Val::Text(a), Val::Char(b)) => Some(a.trim_end_matches(' ').cmp(b.trim_end_matches(' '))),
            (Val::Bool(a), Val::Bool(b)) => Some(a.cmp(b)),
            (Val::Bytes(a), Val::Bytes(b)) => Some(a.cmp(b)),
            (Val::Float(a), b) => a.partial_cmp(&b.as_float()?),
            (a, Val::Float(b)) => a.as_float()?.partial_cmp(b),
            (Val::Bool(a), b) | (b, Val::Bool(a)) if b.truth().is_some() => {
                let c = a.cmp(&b.truth()?);
                Some(if matches!(self, Val::Bool(_)) { c } else { c.reverse() })
            }
            (a, b) => Some(a.as_dec()?.compare(b.as_dec()?)),
        }
    }

    /// Order for ORDER BY and DISTINCT: NULLs last, values that do not compare by their
    /// text.
    pub fn sort_cmp(&self, o: &Val) -> Ordering {
        match (self.is_null(), o.is_null()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            _ => self.compare(o).unwrap_or_else(|| self.as_text().cmp(&o.as_text())),
        }
    }

    /// The text format of the wire protocol.
    pub fn wire_text(&self) -> Option<Vec<u8>> {
        if let Val::Char(t) = self {
            return Some(t.clone().into_bytes());
        }
        self.as_text().map(String::into_bytes)
    }

    /// The binary format of the wire protocol for a column of type `ty`.
    pub fn wire_binary(&self, ty: SqlType) -> Result<Option<Vec<u8>>, String> {
        if self.is_null() {
            return Ok(None);
        }
        Ok(Some(match ty {
            SqlType::Bool => vec![self.truth().ok_or("not a boolean")? as u8],
            SqlType::Int2 => (self.as_dec().and_then(Dec::to_i64).ok_or("not an integer")? as i16).to_be_bytes().to_vec(),
            // IEEE 754 in network byte order (PostgreSQL float8send).
            SqlType::Float8 => self.as_float().ok_or("not a number")?.to_be_bytes().to_vec(),
            // Days since 2000-01-01 (PostgreSQL date_send).
            SqlType::Date => (date_days(&self.as_text().unwrap_or_default()).ok_or("not a date")? as i32).to_be_bytes().to_vec(),
            // Microseconds since 2000-01-01 00:00:00 UTC (PostgreSQL timestamptz_send).
            SqlType::Timestamptz => timestamp_micros(&self.as_text().unwrap_or_default()).ok_or("not a timestamp")?.to_be_bytes().to_vec(),
            SqlType::Int4 => (self.as_dec().and_then(Dec::to_i64).ok_or("not an integer")? as i32).to_be_bytes().to_vec(),
            SqlType::Int8 => self.as_dec().and_then(Dec::to_i64).ok_or("not an integer")?.to_be_bytes().to_vec(),
            SqlType::Numeric(..) => numeric_binary(self.as_dec().ok_or("not a number")?),
            SqlType::Bytea => match self {
                Val::Bytes(b) => b.clone(),
                v => v.as_text().unwrap_or_default().into_bytes(),
            },
            SqlType::Varchar(_) | SqlType::Text => self.as_text().unwrap_or_default().into_bytes(),
            SqlType::Bpchar(_) => self.wire_text().unwrap_or_default(),
        }))
    }
}

/// Days from 2000-01-01 (the epoch of PostgreSQL's binary date and timestamp forms) to a
/// `YYYY-MM-DD` date.
pub fn date_days(t: &str) -> Option<i64> {
    let (y, m, d) = (t.get(..4)?.parse::<i64>().ok()?, t.get(5..7)?.parse::<u32>().ok()?, t.get(8..10)?.parse::<u32>().ok()?);
    Some(crate::exec::days(y, m, d) - crate::exec::days(2000, 1, 1))
}

/// Microseconds from 2000-01-01 00:00:00 UTC to `YYYY-MM-DD HH:MM:SS[.ffffff]+00`.
pub fn timestamp_micros(t: &str) -> Option<i64> {
    let days = date_days(t)?;
    let (h, mi, s) = (t.get(11..13)?.parse::<i64>().ok()?, t.get(14..16)?.parse::<i64>().ok()?, t.get(17..19)?.parse::<i64>().ok()?);
    let rest = t.get(19..)?.trim_end_matches("+00");
    let us = match rest.strip_prefix('.') {
        Some(f) if !f.is_empty() && f.len() <= 6 && f.bytes().all(|b| b.is_ascii_digit()) => format!("{f:0<6}").parse::<i64>().ok()?,
        Some(_) => return None,
        None if rest.is_empty() => 0,
        None => return None,
    };
    Some(((days * 24 + h) * 60 + mi) * 60_000_000 + s * 1_000_000 + us)
}

/// `numeric` in binary: ndigits, weight, sign, dscale (int16 each), then base-10000
/// digits (PostgreSQL `numeric_send`).
fn numeric_binary(d: Dec) -> Vec<u8> {
    let neg = d.m < 0;
    let digits = d.m.unsigned_abs().to_string();
    let s = d.s as usize;
    let digits = if digits.len() <= s { format!("{}{digits}", "0".repeat(s + 1 - digits.len())) } else { digits };
    let (int, frac) = digits.split_at(digits.len() - s);
    let int = int.trim_start_matches('0');
    // Group the integer part from the right and the fraction from the left in fours.
    let ipad = (4 - int.len() % 4) % 4;
    let int = format!("{}{int}", "0".repeat(ipad));
    let fpad = (4 - frac.len() % 4) % 4;
    let frac = format!("{frac}{}", "0".repeat(fpad));
    let mut groups: Vec<i16> = vec![];
    for c in int.as_bytes().chunks(4).chain(frac.as_bytes().chunks(4)) {
        groups.push(std::str::from_utf8(c).unwrap().parse().unwrap());
    }
    let mut weight = (int.len() / 4) as i16 - 1;
    // Strip leading and trailing zero groups.
    while groups.first() == Some(&0) {
        groups.remove(0);
        weight -= 1;
    }
    while groups.last() == Some(&0) {
        groups.pop();
    }
    if groups.is_empty() {
        weight = 0;
    }
    let mut out = vec![];
    out.extend((groups.len() as i16).to_be_bytes());
    out.extend(weight.to_be_bytes());
    out.extend((if neg && !groups.is_empty() { 0x4000u16 } else { 0 }).to_be_bytes());
    out.extend((d.s as i16).to_be_bytes());
    for g in groups {
        out.extend(g.to_be_bytes());
    }
    out
}

/// A parameter of the extended protocol in binary format, by the type the client gave.
pub fn param_binary(oid: u32, b: &[u8]) -> Result<Val, String> {
    Ok(match (oid, b.len()) {
        (16, 1) => Val::Bool(b[0] != 0),
        (21, 2) => Val::Int(i16::from_be_bytes([b[0], b[1]]) as i64),
        (23, 4) => Val::Int(i32::from_be_bytes(b.try_into().unwrap()) as i64),
        (20, 8) => Val::Int(i64::from_be_bytes(b.try_into().unwrap())),
        (701, 8) => Val::Num(Dec::parse(&format!("{}", f64::from_be_bytes(b.try_into().unwrap()))).ok_or("float parameter")?),
        (25 | 1043 | 1042 | 0, _) => Val::Text(String::from_utf8(b.to_vec()).map_err(|_| "parameter is not UTF-8")?),
        (17, _) => Val::Bytes(b.to_vec()),
        _ => return Err(format!("binary parameters of type {oid} are not supported")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimals() {
        let a = Dec::parse("1250.00").unwrap();
        assert_eq!(a.text(), "1250.00");
        assert_eq!(Dec::parse("-0.05").unwrap().text(), "-0.05");
        assert_eq!(a.compare(Dec::parse("1250").unwrap()), Ordering::Equal);
        assert_eq!(a.plus(Dec::parse("-50.5").unwrap()).unwrap().text(), "1199.50");
        assert_eq!(Dec::parse("10").unwrap().divide(Dec::parse("3").unwrap(), 4).unwrap().text(), "3.3333");
        assert_eq!(Dec::parse("-2").unwrap().divide(Dec::parse("3").unwrap(), 2).unwrap().text(), "-0.67");
    }

    /// Double precision text as a PostgreSQL 16 server writes it (the values of
    /// [`float_text`]'s comment, asked of the server with `SELECT v::float8`).
    #[test]
    fn float_text_as_postgresql_writes_it() {
        for (v, t) in [
            (123456789012345.0, "123456789012345"),
            (1234567890123456.0, "1.234567890123456e+15"),
            (0.00012, "0.00012"),
            (0.000012, "1.2e-05"),
            (1e15, "1e+15"),
            (1e16, "1e+16"),
            (1.25e20, "1.25e+20"),
            (1e22, "1e+22"),
            (1.5e300, "1.5e+300"),
            (5e-324, "5e-324"),
            (0.1, "0.1"),
            (0.0001, "0.0001"),
            (1e-5, "1e-05"),
            (123.456, "123.456"),
            (100.0, "100"),
        ] {
            assert_eq!(float_text(v), t, "{v}");
        }
    }

    /// The binary epoch of dates and timestamps is 2000-01-01 (PostgreSQL date_send,
    /// timestamptz_send): that day is 0, the day after 1; one second is 1 000 000.
    #[test]
    fn binary_dates_from_2000() {
        assert_eq!(date_days("2000-01-01"), Some(0));
        assert_eq!(date_days("2000-01-02"), Some(1));
        assert_eq!(date_days("1999-12-31"), Some(-1));
        assert_eq!(timestamp_micros("2000-01-01 00:00:01+00"), Some(1_000_000));
        assert_eq!(timestamp_micros("2000-01-01 00:00:00.25+00"), Some(250_000));
        assert_eq!(timestamp_micros("2000-01-02 00:00:00+00"), Some(86_400_000_000));
    }

    #[test]
    fn numeric_binary_form() {
        // 1250.00: one group 1250, weight 0, dscale 2 (PostgreSQL numeric_send).
        assert_eq!(numeric_binary(Dec::parse("1250.00").unwrap()), [0, 1, 0, 0, 0, 0, 0, 2, 0x04, 0xE2]);
        // -0.05: one group 500 at weight -1.
        assert_eq!(numeric_binary(Dec::parse("-0.05").unwrap()), [0, 1, 0xFF, 0xFF, 0x40, 0, 0, 2, 0x01, 0xF4]);
        assert_eq!(numeric_binary(Dec::parse("0").unwrap()), [0, 0, 0, 0, 0, 0, 0, 0]);
        // 12345678: groups 1234 5678, weight 1.
        assert_eq!(numeric_binary(Dec::parse("12345678").unwrap()), [0, 2, 0, 1, 0, 0, 0, 0, 0x04, 0xD2, 0x16, 0x2E]);
    }
}
