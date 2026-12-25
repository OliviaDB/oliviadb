// SPDX-License-Identifier: Apache-2.0
//! The functions of an expression index (`spec/schema.md` 3): a small, deterministic set
//! applied to one field or key part of the indexed type.
//!
//! | function | argument | result |
//! |---|---|---|
//! | `lower(f)`, `upper(f)`, `trim(f)` | `string(n)` | `string(n)` |
//! | `prefix(f, n)` | `string(m)` | `string(n)`: the first `n` characters (`n` from 1 to 255) |
//! | `date(f)` | `timestamp` | `date`: the UTC day |
//! | `year(f)`, `month(f)`, `day(f)` | `date` or `timestamp` | `int32`: the UTC calendar part |
//!
//! Case mapping is Unicode's (`char::to_lowercase`/`to_uppercase`), `trim` removes Unicode
//! white space at both ends. An absent or null argument gives no entry.

use crate::codec::{civil_from_days, key_from_text};
use crate::ir::{IdxFn, Type};
use oliviadb_core::typedkey::KeyValue;

const DAY_MICROS: i128 = 86_400_000_000;

impl IdxFn {
    /// The function's name as written in the schema.
    pub fn name(&self) -> &'static str {
        match self {
            IdxFn::Lower => "lower",
            IdxFn::Upper => "upper",
            IdxFn::Trim => "trim",
            IdxFn::Prefix(_) => "prefix",
            IdxFn::Date => "date",
            IdxFn::Year => "year",
            IdxFn::Month => "month",
            IdxFn::Day => "day",
        }
    }

    /// The function from its name (and the number `prefix` takes).
    pub fn from_name(name: &str, arg: Option<u32>) -> Result<IdxFn, String> {
        let f = match name {
            "lower" => IdxFn::Lower,
            "upper" => IdxFn::Upper,
            "trim" => IdxFn::Trim,
            "prefix" => IdxFn::Prefix(arg.ok_or("prefix(field, n) takes a length")?),
            "date" => IdxFn::Date,
            "year" => IdxFn::Year,
            "month" => IdxFn::Month,
            "day" => IdxFn::Day,
            _ => return Err(format!("{name}: not an index function (lower, upper, trim, prefix, date, year, month, day)")),
        };
        if arg.is_some() && !matches!(f, IdxFn::Prefix(_)) {
            return Err(format!("{name} takes no number"));
        }
        if matches!(f, IdxFn::Prefix(0) | IdxFn::Prefix(256..)) {
            return Err("prefix(field, n): n from 1 to 255".into());
        }
        Ok(f)
    }

    /// The type of the function's value, or why it does not take an argument of type `arg`.
    pub fn result_type(&self, arg: &Type) -> Result<Type, String> {
        let bad = |want: &str| Err(format!("{}() takes {want}", self.name()));
        match (self, arg) {
            (IdxFn::Lower | IdxFn::Upper | IdxFn::Trim, Type::String { len, collation, chars }) => {
                Ok(Type::String { len: *len, collation: collation.clone(), chars: *chars })
            }
            (IdxFn::Lower | IdxFn::Upper | IdxFn::Trim, _) => bad("a string field"),
            (IdxFn::Prefix(n), Type::String { collation, .. }) => Ok(Type::String { len: *n, collation: collation.clone(), chars: true }),
            (IdxFn::Prefix(_), _) => bad("a string field"),
            (IdxFn::Date, Type::Timestamp) => Ok(Type::Date),
            (IdxFn::Date, _) => bad("a timestamp field"),
            (IdxFn::Year | IdxFn::Month | IdxFn::Day, Type::Date | Type::Timestamp) => Ok(Type::Int { bits: 32, signed: true }),
            (IdxFn::Year | IdxFn::Month | IdxFn::Day, _) => bad("a date or timestamp field"),
        }
    }

    /// The value of the function for a stored value. The string functions are idempotent,
    /// so a lookup applies them to the value it is asked for.
    pub fn apply(&self, v: &KeyValue) -> Result<KeyValue, String> {
        Ok(match (self, v) {
            (IdxFn::Lower, KeyValue::Str(s)) => KeyValue::Str(s.to_lowercase()),
            (IdxFn::Upper, KeyValue::Str(s)) => KeyValue::Str(s.to_uppercase()),
            (IdxFn::Trim, KeyValue::Str(s)) => KeyValue::Str(s.trim().to_string()),
            (IdxFn::Prefix(n), KeyValue::Str(s)) => KeyValue::Str(s.chars().take(*n as usize).collect()),
            (IdxFn::Date, KeyValue::Int(us)) => KeyValue::Int(us.div_euclid(DAY_MICROS)),
            (IdxFn::Year | IdxFn::Month | IdxFn::Day, KeyValue::Int(x)) => {
                // A date holds days; a timestamp, microseconds. The two are told apart by the
                // argument's type, which the caller passes through `apply_typed`.
                let _ = x;
                return Err("a date function needs the type of its argument".into());
            }
            _ => return Err(format!("{}(): not applicable to this value", self.name())),
        })
    }

    /// [`IdxFn::apply`] for an argument of type `arg` (a date holds days, a timestamp
    /// microseconds).
    pub fn apply_typed(&self, arg: &Type, v: &KeyValue) -> Result<KeyValue, String> {
        match (self, arg, v) {
            (IdxFn::Year | IdxFn::Month | IdxFn::Day, Type::Date | Type::Timestamp, KeyValue::Int(x)) => {
                let days = if *arg == Type::Date { *x } else { x.div_euclid(DAY_MICROS) };
                let (y, m, d) = civil_from_days(days as i64);
                Ok(KeyValue::Int(match self {
                    IdxFn::Year => y as i128,
                    IdxFn::Month => m as i128,
                    _ => d as i128,
                }))
            }
            _ => self.apply(v),
        }
    }

    /// The value a lookup is asked for, as the function's result: text of the result type
    /// (`2026-12-03` for `date`, `12` for `month`); the string functions are applied to it.
    pub fn from_text(&self, arg: &Type, text: &str) -> Result<KeyValue, String> {
        let res = self.result_type(arg)?;
        match self {
            IdxFn::Lower | IdxFn::Upper | IdxFn::Trim | IdxFn::Prefix(_) => self.apply(&key_from_text(&res, text)?),
            _ => key_from_text(&res, text),
        }
    }
}

/// How an index part is written: `lower(email)`, `prefix(name, 3)`.
pub fn part_text(field: &str, f: &IdxFn) -> String {
    match f {
        IdxFn::Prefix(n) => format!("prefix({field}, {n})"),
        f => format!("{}({field})", f.name()),
    }
}
