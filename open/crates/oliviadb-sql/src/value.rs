// SPDX-License-Identifier: Apache-2.0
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
    /// timestamp without time zone (a `::timestamp` cast or literal; no column has it)
    Timestamp,
    /// double precision
    Float8,
    /// interval (months, days, microseconds), shown as `IntervalStyle` postgres
    Interval,
    /// int2vector: the text form is the numbers separated by blanks (`1 2`); `pg_index.indkey`
    /// and `indoption` (PostgreSQL 17, 53.27 "pg_index"). ODBC drivers read it by its type.
    Int2Vector,
    /// text[] (`_text`, oid 1009, PostgreSQL 16 `pg_type.dat`): text form `{a,b}`, binary form
    /// `array_send` with element oid 25 (`text`). SQLAlchemy reads constraint column arrays by it.
    TextArray,
}

impl SqlType {
    pub fn oid(self) -> u32 {
        match self {
            SqlType::Bool => 16,
            SqlType::Bytea => 17,
            SqlType::Int2 => 21,
            SqlType::Int2Vector => 22,
            SqlType::TextArray => 1009,
            SqlType::Float8 => 701,
            SqlType::Date => 1082,
            SqlType::Timestamptz => 1184,
            SqlType::Timestamp => 1114,
            SqlType::Interval => 1186,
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
            SqlType::Int8 | SqlType::Float8 | SqlType::Timestamptz | SqlType::Timestamp => 8,
            SqlType::Interval => 16,
            _ => -1,
        }
    }

    pub fn typname(self) -> &'static str {
        match self {
            SqlType::Bool => "bool",
            SqlType::Int2 => "int2",
            SqlType::Int2Vector => "int2vector",
            SqlType::TextArray => "_text",
            SqlType::Float8 => "float8",
            SqlType::Date => "date",
            SqlType::Timestamptz => "timestamptz",
            SqlType::Timestamp => "timestamp",
            SqlType::Interval => "interval",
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
            SqlType::Int2Vector => "int2vector".into(),
            SqlType::TextArray => "text[]".into(),
            SqlType::Float8 => "double precision".into(),
            SqlType::Date => "date".into(),
            SqlType::Timestamptz => "timestamp with time zone".into(),
            SqlType::Timestamp => "timestamp without time zone".into(),
            SqlType::Interval => "interval".into(),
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
            SqlType::Int2Vector => "int2vector",
            SqlType::TextArray => "ARRAY",
            SqlType::Float8 => "double precision",
            SqlType::Date => "date",
            SqlType::Timestamptz => "timestamp with time zone",
            SqlType::Timestamp => "timestamp without time zone",
            SqlType::Interval => "interval",
            SqlType::Int4 => "integer",
            SqlType::Int8 => "bigint",
            SqlType::Numeric(..) => "numeric",
            SqlType::Varchar(_) => "character varying",
            SqlType::Bpchar(_) => "character",
            SqlType::Text => "text",
            SqlType::Bytea => "bytea",
        }
    }

    /// A date or a timestamp (compared as one, whatever text it is written as).
    pub fn is_temporal(self) -> bool {
        matches!(self, SqlType::Date | SqlType::Timestamptz | SqlType::Timestamp)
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

    /// Division to `scale` digits after the point, rounded half away from zero; `None` when the
    /// divisor is zero or the result does not fit.
    pub fn divide(self, o: Dec, scale: u32) -> Option<Dec> {
        if o.m == 0 {
            return None;
        }
        // The quotient's digits are those of self.m * 10^(scale + o.s - self.s) / o.m, made one
        // at a time: the dividend with all its zeros may not fit where the quotient does.
        let (a, mut b) = (self.m.unsigned_abs(), o.m.unsigned_abs());
        let e = (scale + o.s) as i64 - self.s as i64;
        if e < 0 {
            b = b.checked_mul(10u128.checked_pow(u32::try_from(-e).ok()?)?)?;
        }
        let (mut q, mut r) = (a / b, a % b);
        for _ in 0..e {
            r = r.checked_mul(10)?;
            q = q.checked_mul(10)?.checked_add(r / b)?;
            r %= b;
        }
        if r >= b - r {
            q = q.checked_add(1)?;
        }
        let q = i128::try_from(q).ok()?;
        Some(Dec { m: if (self.m < 0) != (o.m < 0) { -q } else { q }, s: scale })
    }

    /// The scale PostgreSQL gives the quotient `self / o` of two numeric values (also `avg`): at
    /// least 16 significant digits, counted in its groups of four decimal digits, and never less
    /// than either operand's scale (PostgreSQL's `select_div_scale`; checked against a
    /// PostgreSQL 17 server, tests/numeric_scale.rs).
    pub fn div_scale(self, o: Dec) -> u32 {
        // The weight of the first group of four digits, and that group.
        let first = |d: Dec| -> (i64, u32) {
            if d.m == 0 {
                return (0, 0);
            }
            let digits = d.m.unsigned_abs().to_string();
            // The power of ten of the first digit.
            let top = digits.len() as i64 - 1 - d.s as i64;
            let weight = top.div_euclid(4);
            let n = (top - weight * 4 + 1) as usize;
            let group: String = digits.chars().chain(std::iter::repeat('0')).take(n).collect();
            (weight, group.parse().unwrap_or(0))
        };
        let ((w1, f1), (w2, f2)) = (first(self), first(o));
        let quotient = w1 - w2 - i64::from(f1 <= f2);
        (16 - quotient * 4).max(self.s.max(o.s) as i64).clamp(0, MAX_SCALE as i64) as u32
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
    /// The flag: the value is of a database that keeps EBCDIC key order, and is compared
    /// in the order of code page 037.
    Char(String, bool),
    Bytes(Vec<u8>),
    /// A double precision value.
    Float(f64),
}

/// A double precision value as PostgreSQL 16 writes it in text (the default
/// `extra_float_digits` 1: the shortest text that reads back as the same value, PostgreSQL 16
/// documentation 8.1.3 "Floating-Point Types",
/// <https://www.postgresql.org/docs/16/datatype-numeric.html#DATATYPE-FLOAT>): positional for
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
            Val::Char(t, _) => Dec::parse(t.trim_end_matches(' ')),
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
            Val::Char(t, _) => Some(t.trim_end_matches(' ').to_string()),
            Val::Bytes(b) => Some(format!("\\x{}", b.iter().map(|x| format!("{x:02x}")).collect::<String>())),
        }
    }

    /// The value as a double precision number, when it is or reads as a number.
    pub fn as_float(&self) -> Option<f64> {
        match self {
            Val::Float(f) => Some(*f),
            Val::Text(t) | Val::Char(t, _) => t.trim().parse().ok(),
            v => v.as_dec().map(Dec::to_f64),
        }
    }

    pub fn truth(&self) -> Option<bool> {
        match self {
            Val::Bool(b) => Some(*b),
            Val::Null => None,
            Val::Text(t) | Val::Char(t, _) => match t.trim_end_matches(' ').to_ascii_lowercase().as_str() {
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
            (Val::Char(a, x), Val::Char(b, y)) => Some(char_cmp(a, b, *x || *y)),
            (Val::Char(a, x), Val::Text(b)) => Some(char_cmp(a, b, *x)),
            (Val::Text(a), Val::Char(b, y)) => Some(char_cmp(a, b, *y)),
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
        if let Val::Char(t, _) = self {
            return Some(t.clone().into_bytes());
        }
        self.as_text().map(String::into_bytes)
    }

    /// Append this value in PostgreSQL wire text format (4-byte length prefix + bytes, or -1
    /// for NULL) directly into `buf` without intermediate allocations for common types.
    pub fn write_wire_text(&self, buf: &mut Vec<u8>) {
        match self {
            Val::Null => buf.extend_from_slice(&(-1i32).to_be_bytes()),
            Val::Bool(b) => {
                buf.extend_from_slice(&1i32.to_be_bytes());
                buf.push(if *b { b't' } else { b'f' });
            }
            Val::Text(t) | Val::Char(t, _) => {
                let b = t.as_bytes();
                buf.extend_from_slice(&(b.len() as i32).to_be_bytes());
                buf.extend_from_slice(b);
            }
            Val::Int(i) => {
                let mut tmp = [0u8; 24];
                let s = fmt_i64(*i, &mut tmp);
                buf.extend_from_slice(&(s.len() as i32).to_be_bytes());
                buf.extend_from_slice(s);
            }
            Val::Num(d) => {
                if d.s <= 70 {
                    let mut tmp = [0u8; 112];
                    let s = fmt_dec(*d, &mut tmp);
                    buf.extend_from_slice(&(s.len() as i32).to_be_bytes());
                    buf.extend_from_slice(s);
                } else {
                    let s = d.text();
                    buf.extend_from_slice(&(s.len() as i32).to_be_bytes());
                    buf.extend_from_slice(s.as_bytes());
                }
            }
            Val::Bytes(b) => {
                const HEX: &[u8; 16] = b"0123456789abcdef";
                let len = 2 + b.len() * 2;
                buf.extend_from_slice(&(len as i32).to_be_bytes());
                buf.extend_from_slice(b"\\x");
                for &x in b {
                    buf.push(HEX[(x >> 4) as usize]);
                    buf.push(HEX[(x & 15) as usize]);
                }
            }
            Val::Float(f) => {
                let s = float_text(*f);
                buf.extend_from_slice(&(s.len() as i32).to_be_bytes());
                buf.extend_from_slice(s.as_bytes());
            }
        }
    }

    /// Append this value in PostgreSQL wire binary format (4-byte length prefix + bytes, or -1
    /// for NULL) directly into `buf`.
    pub fn write_wire_binary(&self, ty: SqlType, buf: &mut Vec<u8>) -> Result<(), String> {
        if self.is_null() {
            buf.extend_from_slice(&(-1i32).to_be_bytes());
            return Ok(());
        }
        match (ty, self) {
            (SqlType::Varchar(_) | SqlType::Text, Val::Text(t)) | (SqlType::Bpchar(_), Val::Char(t, _)) => {
                let b = t.as_bytes();
                buf.extend_from_slice(&(b.len() as i32).to_be_bytes());
                buf.extend_from_slice(b);
                return Ok(());
            }
            (SqlType::Int4, Val::Int(i)) => {
                buf.extend_from_slice(&4i32.to_be_bytes());
                buf.extend_from_slice(&(*i as i32).to_be_bytes());
                return Ok(());
            }
            (SqlType::Int8, Val::Int(i)) => {
                buf.extend_from_slice(&8i32.to_be_bytes());
                buf.extend_from_slice(&i.to_be_bytes());
                return Ok(());
            }
            (SqlType::Int2, Val::Int(i)) => {
                buf.extend_from_slice(&2i32.to_be_bytes());
                buf.extend_from_slice(&(*i as i16).to_be_bytes());
                return Ok(());
            }
            (SqlType::Bool, Val::Bool(b)) => {
                buf.extend_from_slice(&1i32.to_be_bytes());
                buf.push(*b as u8);
                return Ok(());
            }
            (SqlType::Float8, Val::Float(f)) => {
                buf.extend_from_slice(&8i32.to_be_bytes());
                buf.extend_from_slice(&f.to_be_bytes());
                return Ok(());
            }
            (SqlType::Bytea, Val::Bytes(b)) => {
                buf.extend_from_slice(&(b.len() as i32).to_be_bytes());
                buf.extend_from_slice(b);
                return Ok(());
            }
            _ => {}
        }
        match self.wire_binary(ty)? {
            None => buf.extend_from_slice(&(-1i32).to_be_bytes()),
            Some(x) => {
                buf.extend_from_slice(&(x.len() as i32).to_be_bytes());
                buf.extend_from_slice(&x);
            }
        }
        Ok(())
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
            SqlType::Timestamptz | SqlType::Timestamp => timestamp_micros(&self.as_text().unwrap_or_default()).ok_or("not a timestamp")?.to_be_bytes().to_vec(),
            // Time, days, months (PostgreSQL interval_send).
            SqlType::Interval => crate::interval::Interval::parse(&self.as_text().unwrap_or_default())?.to_binary(),
            SqlType::Int4 => (self.as_dec().and_then(Dec::to_i64).ok_or("not an integer")? as i32).to_be_bytes().to_vec(),
            // int2vectorsend is array_send: dimensions, flags, element type 21, then length and
            // value of each element; the lower bound of an int2vector is 0.
            SqlType::Int2Vector => {
                let text = self.as_text().unwrap_or_default();
                let nums = text.split_whitespace().map(|w| w.parse::<i16>().map_err(|_| "not an int2vector")).collect::<Result<Vec<_>, _>>()?;
                let mut b = vec![];
                b.extend((if nums.is_empty() { 0i32 } else { 1 }).to_be_bytes());
                b.extend(0i32.to_be_bytes());
                b.extend(21i32.to_be_bytes());
                if !nums.is_empty() {
                    b.extend((nums.len() as i32).to_be_bytes());
                    b.extend(0i32.to_be_bytes());
                }
                for n in nums {
                    b.extend(2i32.to_be_bytes());
                    b.extend(n.to_be_bytes());
                }
                b
            }
            // array_send for text[] (oid 1009, elem oid 25, lower bound 1).
            SqlType::TextArray => {
                let elems = parse_pg_text_array(&self.as_text().unwrap_or_default())?;
                let mut b = vec![];
                b.extend((if elems.is_empty() { 0i32 } else { 1 }).to_be_bytes());
                b.extend(i32::from(elems.iter().any(Option::is_none)).to_be_bytes());
                b.extend(25i32.to_be_bytes());
                if !elems.is_empty() {
                    b.extend((elems.len() as i32).to_be_bytes());
                    b.extend(1i32.to_be_bytes());
                }
                for e in elems {
                    // array_send: a null element is the length -1 and no bytes.
                    match e {
                        Some(e) => {
                            b.extend((e.len() as i32).to_be_bytes());
                            b.extend(e.as_bytes());
                        }
                        None => b.extend((-1i32).to_be_bytes()),
                    }
                }
                b
            }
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

fn parse_pg_text_array(s: &str) -> Result<Vec<Option<String>>, String> {
    let inner = s.strip_prefix('{').and_then(|x| x.strip_suffix('}')).ok_or("not a text array")?;
    if inner.is_empty() {
        return Ok(vec![]);
    }
    let mut out = vec![];
    let mut cur = String::new();
    let mut quoted = false;
    let mut escaped = false;
    // An unquoted NULL is a null element (PostgreSQL 16 documentation, 8.15.2).
    let mut plain = true;
    let element = |s: String, plain: bool| (!(plain && s == "NULL")).then_some(s);
    for ch in inner.chars() {
        if escaped {
            cur.push(ch);
            escaped = false;
        } else if quoted {
            match ch {
                '\\' => escaped = true,
                '"' => quoted = false,
                _ => cur.push(ch),
            }
        } else {
            match ch {
                '"' => {
                    quoted = true;
                    plain = false;
                }
                ',' => {
                    out.push(element(std::mem::take(&mut cur), plain));
                    plain = true;
                }
                _ => cur.push(ch),
            }
        }
    }
    out.push(element(cur, plain));
    Ok(out)
}

fn fmt_i64(i: i64, buf: &mut [u8; 24]) -> &[u8] {
    let neg = i < 0;
    let mut n = i.unsigned_abs();
    let mut p = buf.len();
    loop {
        p -= 1;
        buf[p] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    if neg {
        p -= 1;
        buf[p] = b'-';
    }
    &buf[p..]
}

fn fmt_dec(d: Dec, buf: &mut [u8; 112]) -> &[u8] {
    let neg = d.m < 0;
    let mut n = d.m.unsigned_abs();
    let s = d.s as usize;
    let mut p = buf.len();
    let mut count = 0usize;
    while n > 0 || count <= s {
        if s > 0 && count == s {
            p -= 1;
            buf[p] = b'.';
        }
        p -= 1;
        buf[p] = b'0' + (n % 10) as u8;
        n /= 10;
        count += 1;
    }
    if neg {
        p -= 1;
        buf[p] = b'-';
    }
    &buf[p..]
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

/// Days from 1970-01-01 to 2000-01-01.
const DAYS_1970_TO_2000: i64 = 10957;

/// `numeric` from its binary form (PostgreSQL `numeric_recv`): ndigits, weight, sign, dscale
/// (int16 each), then ndigits base-10000 digits. NaN and infinities are refused.
fn numeric_from_binary(b: &[u8]) -> Result<Dec, String> {
    let i = |k: usize| i16::from_be_bytes([b[k], b[k + 1]]);
    let (nd, weight, sign, dscale) = (i(0), i(2) as i64, u16::from_be_bytes([b[4], b[5]]), i(6));
    if nd < 0 || b.len() != 8 + 2 * nd as usize || dscale < 0 {
        return Err("invalid numeric parameter".into());
    }
    if sign != 0 && sign != 0x4000 {
        return Err("numeric NaN and infinity parameters are not supported".into());
    }
    // value = sum(digit[k] * 10000^(weight - k))
    let mut digits = String::new();
    for k in 0..nd as usize {
        let g = i(8 + 2 * k);
        if !(0..10000).contains(&g) {
            return Err("invalid numeric digit".into());
        }
        digits.push_str(&format!("{g:04}"));
    }
    // `digits` has 4 decimal digits per group; the point lies after group `weight`.
    let int_groups = weight + 1;
    let (int_part, frac_part) = if int_groups <= 0 {
        ("0".to_string(), format!("{}{digits}", "0".repeat((-int_groups * 4) as usize)))
    } else if (int_groups * 4) as usize >= digits.len() {
        (format!("{digits}{}", "0".repeat((int_groups * 4) as usize - digits.len())), String::new())
    } else {
        let (a, f) = digits.split_at((int_groups * 4) as usize);
        (a.to_string(), f.to_string())
    };
    let mut frac = frac_part;
    frac.truncate(dscale as usize);
    while frac.len() < dscale as usize {
        frac.push('0');
    }
    let t = if frac.is_empty() { int_part } else { format!("{int_part}.{frac}") };
    let d = Dec::parse(&t).ok_or("numeric parameter out of range")?;
    Ok(if sign == 0x4000 && d.m != 0 {
        d.negate()
    } else if sign == 0x4000 {
        Dec { m: 0, s: d.s }
    } else {
        d
    })
}

/// A one-dimension array in PostgreSQL's binary form (array_recv: dimension count, a flag, the
/// element type, then per dimension its length and lower bound, then each element with its
/// byte length, -1 for NULL; PostgreSQL 16 documentation, 55.2 "Message Data Types" says the
/// binary formats are those of the type's send function) as its text form `{a,b}`.
fn array_from_binary(b: &[u8]) -> Result<String, String> {
    let int = |at: usize| -> Result<i32, String> {
        b.get(at..at + 4).map(|x| i32::from_be_bytes(x.try_into().unwrap())).ok_or_else(|| "22P03:the array parameter is cut short".to_string())
    };
    let ndim = int(0)?;
    let elem = int(8)? as u32;
    if ndim == 0 {
        return Ok("{}".into());
    }
    if ndim != 1 {
        return Err("0A000:arrays of more than one dimension are not supported as parameters".into());
    }
    let n = int(12)?;
    let mut at = 20;
    let mut items = Vec::new();
    for _ in 0..n.max(0) {
        let len = int(at)?;
        at += 4;
        if len < 0 {
            items.push("NULL".to_string());
            continue;
        }
        let len = len as usize;
        let raw = b.get(at..at + len).ok_or("22P03:the array parameter is cut short")?;
        at += len;
        let v = param_binary(elem, raw)?;
        let t = v.as_text().unwrap_or_default();
        items.push(if t.is_empty() || t.eq_ignore_ascii_case("null") || t.chars().any(|c| matches!(c, ',' | '{' | '}' | '"' | '\\') || c.is_whitespace()) {
            format!("\"{}\"", t.replace('\\', "\\\\").replace('"', "\\\""))
        } else {
            t
        });
    }
    Ok(format!("{{{}}}", items.join(",")))
}

/// A parameter of the extended protocol in binary format, by the type the client gave.
pub fn param_binary(oid: u32, b: &[u8]) -> Result<Val, String> {
    Ok(match (oid, b.len()) {
        (16, 1) => Val::Bool(b[0] != 0),
        (21, 2) => Val::Int(i16::from_be_bytes([b[0], b[1]]) as i64),
        (23, 4) => Val::Int(i32::from_be_bytes(b.try_into().unwrap()) as i64),
        (20, 8) => Val::Int(i64::from_be_bytes(b.try_into().unwrap())),
        (701, 8) => Val::Float(f64::from_be_bytes(b.try_into().unwrap())),
        (700, 4) => Val::Float(f32::from_be_bytes(b.try_into().unwrap()) as f64),
        // PostgreSQL's binary forms (date_recv, timestamp_recv, timestamptz_recv: days or
        // microseconds since 2000-01-01), shown as the text those types are compared in.
        (1082, 4) => {
            let days = i32::from_be_bytes(b.try_into().unwrap());
            if days == i32::MAX || days == i32::MIN {
                return Err("infinite dates are not supported".into());
            }
            Val::Text(crate::datetime::fmt_date(days as i64 + DAYS_1970_TO_2000))
        }
        (1114 | 1184, 8) => {
            let us = i64::from_be_bytes(b.try_into().unwrap());
            if us == i64::MAX || us == i64::MIN {
                return Err("infinite timestamps are not supported".into());
            }
            let us = us.checked_add(DAYS_1970_TO_2000 * 86_400_000_000).ok_or("timestamp out of range")?;
            Val::Text(if oid == 1114 { crate::datetime::fmt_timestamp(us) } else { crate::datetime::fmt_timestamptz(us) })
        }
        // interval_recv: the interval in the text the engine keeps intervals in.
        (1186, 16) => Val::Text(crate::interval::Interval::from_binary(b).ok_or("bad interval")?.text()),
        (1700, n) if n >= 8 => Val::Num(numeric_from_binary(b)?),
        (25 | 1043 | 1042 | 0, _) => Val::Text(String::from_utf8(b.to_vec()).map_err(|_| "parameter is not UTF-8")?),
        (17, _) => Val::Bytes(b.to_vec()),
        // The array types of the types above (_bool, _int2, _int4, _text, _bpchar, _varchar,
        // _int8, _float4, _float8, _numeric): PostgreSQL's array_recv layout.
        (1000 | 1005 | 1007 | 1009 | 1014 | 1015 | 1016 | 1021 | 1022 | 1231, _) => Val::Text(array_from_binary(b)?),
        _ => return Err(format!("binary parameters of type {oid} are not supported")),
    })
}

/// Before a sort, `min` or `max`: a column that holds values of a database with EBCDIC key
/// order and of one without (a `CASE` over both) is compared in that order throughout, so
/// that the order is one order.
pub(crate) fn one_order<T>(rows: &mut [T], columns: impl Fn(&mut T) -> &mut [Val]) {
    let n = rows.first_mut().map_or(0, |r| columns(r).len());
    for i in 0..n {
        if rows.iter_mut().any(|r| matches!(columns(r)[i], Val::Char(_, true))) {
            for r in rows.iter_mut() {
                if let Val::Char(_, ebcdic) = &mut columns(r)[i] {
                    *ebcdic = true;
                }
            }
        }
    }
}

/// `character(n)` values: trailing blanks disregarded, by code points; or, `ebcdic`, in the
/// order of the stored keys of a database that keeps EBCDIC key order.
fn char_cmp(a: &str, b: &str, ebcdic: bool) -> Ordering {
    if !ebcdic {
        return a.trim_end_matches(' ').cmp(b.trim_end_matches(' '));
    }
    // The fields are of fixed length and padded with blanks, which this order compares too.
    let (a, b) = (ebcdic_weights(a), ebcdic_weights(b));
    let blank = u32::from(oliviadb_dli::keyorder::to_order(b' '));
    (0..a.len().max(b.len())).map(|i| a.get(i).unwrap_or(&blank).cmp(b.get(i).unwrap_or(&blank))).find(|o| o.is_ne()).unwrap_or(Ordering::Equal)
}

/// The bytes a value stands for (`x:` and hexadecimal for a key with control bytes, such as
/// LOW-VALUES and HIGH-VALUES), each in the stored order; other characters after them.
fn ebcdic_weights(s: &str) -> Vec<u32> {
    let byte = |b: u8| u32::from(oliviadb_dli::keyorder::to_order(b));
    if let Some(h) = s.strip_prefix("x:").filter(|h| h.len() % 2 == 0 && h.bytes().all(|c| c.is_ascii_hexdigit())) {
        return (0..h.len() / 2).filter_map(|i| u8::from_str_radix(&h[2 * i..2 * i + 2], 16).ok()).map(byte).collect();
    }
    s.chars().map(|c| u8::try_from(c).map_or(0x100 + u32::from(c), byte)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An `_varchar` parameter as pgJDBC's `setArray` sends it: the layout of array_recv.
    #[test]
    fn binary_array_parameters() {
        let mut b = vec![];
        for x in [1i32, 0, 1043, 3, 1] {
            b.extend(x.to_be_bytes());
        }
        for e in ["Z000005", "a b", ""] {
            b.extend((e.len() as i32).to_be_bytes());
            b.extend(e.as_bytes());
        }
        assert_eq!(param_binary(1015, &b).unwrap().as_text().unwrap(), "{Z000005,\"a b\",\"\"}");
        let mut c = vec![];
        for x in [1i32, 1, 20, 2, 1] {
            c.extend(x.to_be_bytes());
        }
        c.extend(8i32.to_be_bytes());
        c.extend(7i64.to_be_bytes());
        c.extend((-1i32).to_be_bytes());
        assert_eq!(param_binary(1016, &c).unwrap().as_text().unwrap(), "{7,NULL}");
        let empty: Vec<u8> = [0i32, 0, 25].iter().flat_map(|x| x.to_be_bytes()).collect();
        assert_eq!(param_binary(1009, &empty).unwrap().as_text().unwrap(), "{}");
        assert!(param_binary(1015, &b[..10]).is_err());
    }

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

    /// Binary parameters of numeric, date, timestamp and timestamptz (issue 142), in the forms
    /// PostgreSQL's `numeric_recv`, `date_recv`, `timestamp_recv` and `timestamptz_recv` read
    /// (the layout the existing `numeric_binary` test pins for sending: ndigits, weight, sign,
    /// dscale, base-10000 digits; days and microseconds since 2000-01-01).
    #[test]
    fn binary_parameters_of_numeric_and_dates() {
        let num = |t: &str| param_binary(1700, &numeric_binary(Dec::parse(t).unwrap())).unwrap();
        for t in ["1250.00", "-0.05", "0", "12345678", "100000", "0.0001", "-99999999.99", "123456789.123456789"] {
            assert_eq!(num(t).as_text().unwrap(), t, "{t}");
        }
        // 1250.00 as the driver sends it (ndigits 1, weight 0, positive, dscale 2, digit 1250).
        assert_eq!(param_binary(1700, &[0, 1, 0, 0, 0, 0, 0, 2, 0x04, 0xE2]).unwrap().as_text().unwrap(), "1250.00");
        assert_eq!(param_binary(1082, &0i32.to_be_bytes()).unwrap(), Val::Text("2000-01-01".into()));
        assert_eq!(param_binary(1082, &(-1i32).to_be_bytes()).unwrap(), Val::Text("1999-12-31".into()));
        assert_eq!(param_binary(1184, &1_000_000i64.to_be_bytes()).unwrap(), Val::Text("2000-01-01 00:00:01+00".into()));
        assert_eq!(param_binary(1114, &250_000i64.to_be_bytes()).unwrap(), Val::Text("2000-01-01 00:00:00.25".into()));
        assert_eq!(param_binary(701, &1.5f64.to_be_bytes()).unwrap(), Val::Float(1.5));
        assert!(param_binary(1700, &[0, 0, 0, 0, 0xC0, 0, 0, 0]).unwrap_err().contains("NaN"));
        assert!(param_binary(1082, &i32::MAX.to_be_bytes()).is_err());
    }

    #[test]
    fn write_wire_matches_allocating_wire_byte_for_byte() {
        let vals = [
            Val::Null,
            Val::Bool(true),
            Val::Bool(false),
            Val::Int(0),
            Val::Int(42),
            Val::Int(-1),
            Val::Int(i64::MIN),
            Val::Int(i64::MAX),
            Val::Num(Dec::parse("0").unwrap()),
            Val::Num(Dec::parse("0.00").unwrap()),
            Val::Num(Dec::parse("-0.05").unwrap()),
            Val::Num(Dec::parse("1250.00").unwrap()),
            Val::Num(Dec::parse("-999999999999999999.123456").unwrap()),
            Val::Text(String::new()),
            Val::Text("hello é".into()),
            Val::Char("ABC  ".into(), false),
            Val::Bytes(vec![]),
            Val::Bytes(vec![0x00, 0xAB, 0xFF]),
            Val::Float(0.0),
            Val::Float(-0.0),
            Val::Float(1.5),
            Val::Float(f64::NAN),
            Val::Float(f64::INFINITY),
        ];
        for v in &vals {
            let mut got = Vec::new();
            v.write_wire_text(&mut got);
            let mut want = Vec::new();
            match v.wire_text() {
                None => want.extend_from_slice(&(-1i32).to_be_bytes()),
                Some(b) => {
                    want.extend_from_slice(&(b.len() as i32).to_be_bytes());
                    want.extend_from_slice(&b);
                }
            }
            assert_eq!(got, want, "write_wire_text mismatch for {v:?}");
        }
        let pairs: &[(Val, SqlType)] = &[
            (Val::Null, SqlType::Text),
            (Val::Bool(true), SqlType::Bool),
            (Val::Int(7), SqlType::Int2),
            (Val::Int(-12345), SqlType::Int4),
            (Val::Int(i64::MAX), SqlType::Int8),
            (Val::Float(3.25), SqlType::Float8),
            (Val::Text("hello".into()), SqlType::Text),
            (Val::Text("hello".into()), SqlType::Varchar(20)),
            (Val::Char("AB ".into(), false), SqlType::Bpchar(3)),
            (Val::Bytes(vec![1, 2, 3]), SqlType::Bytea),
            (Val::Num(Dec::parse("12.34").unwrap()), SqlType::Numeric(10, 2)),
            (Val::Text("2026-01-02".into()), SqlType::Date),
            (Val::Text("2026-01-02 03:04:05.25+00".into()), SqlType::Timestamptz),
        ];
        for (v, ty) in pairs {
            let mut got = Vec::new();
            v.write_wire_binary(*ty, &mut got).unwrap();
            let mut want = Vec::new();
            match v.wire_binary(*ty).unwrap() {
                None => want.extend_from_slice(&(-1i32).to_be_bytes()),
                Some(b) => {
                    want.extend_from_slice(&(b.len() as i32).to_be_bytes());
                    want.extend_from_slice(&b);
                }
            }
            assert_eq!(got, want, "write_wire_binary mismatch for ({v:?}, {ty:?})");
        }
    }
}
