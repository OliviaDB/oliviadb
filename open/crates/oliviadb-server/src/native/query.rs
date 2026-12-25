// SPDX-License-Identifier: Apache-2.0
//! Filters over a bounded listing (`where`, spec/native-protocol.md 4.5): the same
//! conditions as the `check` of a transaction, evaluated on the nodes a listing reads.
//!
//! A condition may name only a field the caller's profile shows as it is stored: a
//! masked field or one the grant leaves out is 403, as it is for `check`, because the
//! matches (or their number) would tell the value. Rows rules apply before a filter: a node
//! the profile hides is neither a match nor counted.

use super::keys::inv;
use super::{Agg, Native, TypeInfo, View};
use crate::Problem;
use oliviadb_core::json::Json;
use oliviadb_schema::guard::Decision;
use oliviadb_schema::ir::Type;
use std::collections::BTreeMap;

pub(crate) const COMPARISONS: [&str; 6] = ["eq", "ne", "gt", "ge", "lt", "le"];

/// Whether `have` stands in the relation `cmp` to `want` for a field of type `ty`. The order
/// comparisons exist for numbers, strings, dates and timestamps; the rest compares only for
/// equality. An `Err` is the reason the values cannot be compared.
pub(crate) fn cmp_holds(ty: &Type, have: &Json, cmp: &str, want: &Json) -> Result<bool, String> {
    // An absent value (`null`, spec/schema.md 3): `eq null` and `ne null` tell absent from present;
    // an absent field fails every comparison with a value, `ne` included, as SQL's NULL does
    // (PostgreSQL, "Comparison Functions and Operators").
    match (have, want) {
        (_, Json::Null) => {
            return match cmp {
                "eq" => Ok(matches!(have, Json::Null)),
                "ne" => Ok(!matches!(have, Json::Null)),
                _ => Err(format!("{cmp} does not compare with null; use eq or ne")),
            };
        }
        (Json::Null, _) => return Ok(false),
        _ => {}
    }
    let (equal, order) = oliviadb_schema::codec::compare_value(ty, have, want)?;
    use std::cmp::Ordering::{Greater, Less};
    Ok(match cmp {
        "eq" => equal,
        "ne" => !equal,
        _ => {
            let o = order.ok_or_else(|| format!("{cmp} compares numbers, strings, dates and timestamps; this field is only compared with eq or ne"))?;
            match cmp {
                "gt" => o == Greater,
                "ge" => o != Less,
                "lt" => o == Less,
                _ => o != Greater,
            }
        }
    })
}

struct Cond {
    field: String,
    cmp: &'static str,
    want: Json,
    /// A computed right-hand side (a condition of a write, spec/native-protocol.md 4.11): when
    /// present it replaces `want`.
    rhs: Option<Operand>,
    ty: Type,
}

/// The right-hand side of a comparison in the `where` and `after` of a write: a value, a field of
/// the same node, or arithmetic over them (`neg`, `plus`, `minus`, `coalesce`).
#[derive(Debug)]
enum Operand {
    Lit(Json),
    Field(String),
    Neg(Box<Operand>),
    Plus(Vec<Operand>),
    Minus(Box<Operand>, Box<Operand>),
    Coalesce(Vec<Operand>),
}

#[derive(Clone, Copy)]
enum Num {
    I(i128),
    F(f64),
}

impl Operand {
    /// The value in the type of the compared field; `None` when it is absent (null), which makes the
    /// comparison unknown, as in SQL (PostgreSQL, "Comparison Functions and Operators").
    fn eval(&self, fields: &[(String, Json)], ty: &Type, what: &str, on: &str) -> Result<Option<Json>, Problem> {
        let bad = |e: String| inv(format!("{what} {on}: {e}")).with("field", on.to_string());
        Ok(match self {
            Operand::Lit(Json::Null) => None,
            Operand::Lit(j) => Some(j.clone()),
            Operand::Field(f) => fields.iter().find(|(n, _)| n == f).map(|(_, x)| x.clone()).filter(|x| !matches!(x, Json::Null)),
            Operand::Coalesce(xs) => {
                for x in xs {
                    if let Some(v) = x.eval(fields, ty, what, on)? {
                        return Ok(Some(v));
                    }
                }
                None
            }
            Operand::Neg(x) => match x.num(fields, ty, what, on)? {
                None => None,
                Some(Num::I(i)) => Some(num_json(ty, Num::I(i.checked_neg().ok_or_else(|| bad("the arithmetic overflows".into()))?)).map_err(bad)?),
                Some(Num::F(f)) => Some(num_json(ty, Num::F(-f)).map_err(bad)?),
            },
            Operand::Plus(xs) => {
                let mut acc: Option<Num> = None;
                for (i, x) in xs.iter().enumerate() {
                    let Some(n) = x.num(fields, ty, what, on)? else { return Ok(None) };
                    acc = Some(if i == 0 { n } else { combine(acc.unwrap(), n, false).map_err(bad)? });
                }
                match acc {
                    Some(n) => Some(num_json(ty, n).map_err(bad)?),
                    None => None,
                }
            }
            Operand::Minus(a, b) => {
                let (Some(x), Some(y)) = (a.num(fields, ty, what, on)?, b.num(fields, ty, what, on)?) else { return Ok(None) };
                Some(num_json(ty, combine(x, y, true).map_err(bad)?).map_err(bad)?)
            }
        })
    }

    fn num(&self, fields: &[(String, Json)], ty: &Type, what: &str, on: &str) -> Result<Option<Num>, Problem> {
        let Some(v) = self.eval(fields, ty, what, on)? else { return Ok(None) };
        to_num(ty, &v).map(Some).map_err(|e| inv(format!("{what} {on}: {e}")).with("field", on.to_string()))
    }
}

fn to_num(ty: &Type, v: &Json) -> Result<Num, String> {
    let text = match v {
        Json::Int(i) => i.to_string(),
        Json::Str(s) | Json::Num(s) => s.clone(),
        _ => return Err("a number expected".into()),
    };
    match ty {
        Type::Int { .. } => oliviadb_schema::codec::json_int(v).map(Num::I),
        Type::Decimal { scale, .. } => oliviadb_schema::codec::parse_decimal(&text, 38, u32::from(*scale)).map(Num::I),
        Type::Float64 => text.parse::<f64>().map(Num::F).map_err(|_| format!("{text:?} is not a number")),
        _ => Err("arithmetic is for integer, decimal and float64 fields".into()),
    }
}

fn combine(a: Num, b: Num, minus: bool) -> Result<Num, String> {
    match (a, b) {
        (Num::I(x), Num::I(y)) => {
            let r = if minus { x.checked_sub(y) } else { x.checked_add(y) };
            r.filter(|r| r.unsigned_abs() < 10u128.pow(38)).map(Num::I).ok_or_else(|| "the arithmetic overflows".to_string())
        }
        (Num::F(x), Num::F(y)) => Ok(Num::F(if minus { x - y } else { x + y })),
        _ => Err("integer and float64 mix".into()),
    }
}

fn num_json(ty: &Type, n: Num) -> Result<Json, String> {
    match (ty, n) {
        (Type::Int { .. }, Num::I(i)) => Ok(oliviadb_schema::codec::int_json(i)),
        (Type::Decimal { scale, .. }, Num::I(i)) => Ok(Json::Str(oliviadb_schema::codec::decimal_text(i, u32::from(*scale)))),
        (Type::Float64, Num::F(f)) if f.is_finite() => Ok(Json::Num(f.to_string())),
        (Type::Float64, Num::F(_)) => Err("the result is not finite".into()),
        _ => Err("arithmetic is for integer, decimal and float64 fields".into()),
    }
}

fn numeric(ty: &Type) -> bool {
    matches!(ty, Type::Int { .. } | Type::Decimal { .. } | Type::Float64)
}

/// Deepest nesting of `and`, `or` and `not` in one `where`, and the most conditions and boolean
/// nodes in all (spec/server-limits.md): a filter is evaluated for every node a page examines, so
/// its size is bounded.
pub(crate) const MAX_WHERE_DEPTH: usize = 8;
pub(crate) const MAX_WHERE_TERMS: usize = 64;

/// A condition tree. A member of a `where` object is a comparison of a field, or `and`, `or` or
/// `not` over nested objects; the members of one object all hold (an implicit `and`).
enum Expr {
    Cond(Cond),
    And(Vec<Expr>),
    Or(Vec<Expr>),
    Not(Box<Expr>),
}

impl Expr {
    /// The truth of the condition for a node's fields in SQL's three-valued logic (PostgreSQL,
    /// "Logical Operators"): `None` is unknown, which is what a comparison of an absent field with a
    /// value is. Only a true condition matches, so `not` of a condition on an absent field does not
    /// match either; `eq null` and `ne null` tell absent from present and are never unknown.
    fn eval(&self, fields: &[(String, Json)], what: &str) -> Result<Option<bool>, Problem> {
        match self {
            Expr::Cond(c) => {
                let have = fields.iter().find(|(n, _)| *n == c.field).map_or(&Json::Null, |(_, x)| x);
                let computed;
                let want = match &c.rhs {
                    None => &c.want,
                    Some(o) => match o.eval(fields, &c.ty, what, &c.field)? {
                        Some(x) => {
                            computed = x;
                            &computed
                        }
                        // A side that is absent makes the comparison unknown.
                        None => return Ok(None),
                    },
                };
                if matches!(have, Json::Null) && !matches!(want, Json::Null) {
                    return Ok(None);
                }
                cmp_holds(&c.ty, have, c.cmp, want).map(Some).map_err(|e| inv(format!("{what} {}: {e}", c.field)).with("field", c.field.clone()))
            }
            Expr::And(xs) => {
                let mut unknown = false;
                for x in xs {
                    match x.eval(fields, what)? {
                        Some(false) => return Ok(Some(false)),
                        None => unknown = true,
                        Some(true) => {}
                    }
                }
                Ok(if unknown { None } else { Some(true) })
            }
            Expr::Or(xs) => {
                let mut unknown = false;
                for x in xs {
                    match x.eval(fields, what)? {
                        Some(true) => return Ok(Some(true)),
                        None => unknown = true,
                        Some(false) => {}
                    }
                }
                Ok(if unknown { None } else { Some(false) })
            }
            Expr::Not(x) => Ok(x.eval(fields, what)?.map(|b| !b)),
        }
    }

    /// The first comparison that does not hold in a condition that is only comparisons joined by
    /// `and`: what a failed `check` names. `None` for a condition with `or` or `not`.
    fn first_failure(&self, fields: &[(String, Json)]) -> Result<Option<&Cond>, Problem> {
        match self {
            Expr::Cond(_) => Ok(if self.eval(fields, "check")? == Some(true) { None } else { self.as_cond() }),
            Expr::And(xs) => {
                for x in xs {
                    if !matches!(x, Expr::Cond(_) | Expr::And(_)) {
                        return Ok(None);
                    }
                }
                for x in xs {
                    if x.eval(fields, "check")? != Some(true) {
                        return x.first_failure(fields);
                    }
                }
                Ok(None)
            }
            _ => Ok(None),
        }
    }

    fn as_cond(&self) -> Option<&Cond> {
        if let Expr::Cond(c) = self { Some(c) } else { None }
    }
}

/// A parsed `where`: the nodes it matches are those for which the condition is true.
pub(crate) struct Filter(Expr);

impl Filter {
    /// The fields the condition names.
    pub(crate) fn fields(&self) -> Vec<&str> {
        fn walk<'a>(e: &'a Expr, out: &mut Vec<&'a str>) {
            match e {
                Expr::Cond(c) => out.push(&c.field),
                Expr::And(xs) | Expr::Or(xs) => xs.iter().for_each(|x| walk(x, out)),
                Expr::Not(x) => walk(x, out),
            }
        }
        let mut out = vec![];
        walk(&self.0, &mut out);
        out
    }

    /// The fields a filter's conditions can be served by an index on: the conditions that hold on
    /// their own (reached through `and` only; an `or` or `not` cannot be served by one index),
    /// as `(field, equality)`. Values are never read.
    pub(crate) fn index_fields(&self) -> Vec<(String, bool)> {
        fn walk(e: &Expr, out: &mut Vec<(String, bool)>) {
            match e {
                Expr::Cond(c) => out.push((c.field.clone(), c.cmp == "eq")),
                Expr::And(v) => v.iter().for_each(|x| walk(x, out)),
                Expr::Or(_) | Expr::Not(_) => {}
            }
        }
        let mut out = vec![];
        walk(&self.0, &mut out);
        out
    }

    /// Whether a node's fields satisfy the condition. A node without a value of a field a
    /// comparison names (absent or null) does not match it, as in SQL.
    pub(crate) fn matches(&self, fields: &[(String, Json)]) -> Result<bool, Problem> {
        Ok(self.0.eval(fields, "where")? == Some(true))
    }

    /// Whether the condition is true for a node's fields (three-valued: unknown is not true). `what` is
    /// the word the errors start with.
    pub(crate) fn holds(&self, fields: &[(String, Json)], what: &str) -> Result<bool, Problem> {
        Ok(self.0.eval(fields, what)? == Some(true))
    }

    /// The members that say which comparison of a failed condition did not hold: `field`, `op`
    /// and, for a comparison with a value, `expected`. Empty for a condition with `or` or `not`.
    pub(crate) fn failure_members(&self, fields: &[(String, Json)]) -> Result<Vec<(&'static str, serde_json::Value)>, Problem> {
        Ok(match self.0.first_failure(fields)? {
            Some(c) => {
                let mut m = vec![("field", serde_json::Value::from(c.field.as_str())), ("op", serde_json::Value::from(c.cmp))];
                if c.rhs.is_none() {
                    m.push(("expected", super::sv(&c.want)));
                }
                m
            }
            None => vec![],
        })
    }

    /// For `check`: `Ok(())` when the condition holds, else the 412 that names the first
    /// comparison that failed (a condition with `or` or `not` names the condition as a whole).
    pub(crate) fn check(&self, fields: &[(String, Json)], path: &str, given: &Json) -> Result<(), Problem> {
        if self.0.eval(fields, "check")? == Some(true) {
            return Ok(());
        }
        Err(match self.0.first_failure(fields)? {
            Some(c) => Problem::new(
                412,
                "precondition-failed",
                format!(
                    "{path}: check failed: {} is not {} {}",
                    c.field,
                    c.cmp,
                    if matches!(c.want, Json::Null) { "null".to_string() } else { super::text_of(&c.want) }
                ),
            )
            .with("path", path.to_string())
            .with("field", c.field.as_str())
            .with("op", c.cmp)
            .with("expected", super::sv(&c.want)),
            None => Problem::new(412, "precondition-failed", format!("{path}: check failed: {} does not hold", given.canonical()))
                .with("path", path.to_string())
                .with("where", super::sv(given)),
        })
    }
}

impl Native {
    /// The `where` of a listing request: a JSON object (see [`Native::parse_where`]). `None` when
    /// the request has none.
    pub(crate) fn parse_filter(&self, v: &View, agg: &Agg, ty: &TypeInfo, d: &Decision, q: &BTreeMap<String, String>) -> Result<Option<Filter>, Problem> {
        let Some(text) = q.get("where") else { return Ok(None) };
        let j = Json::parse_decimals(text).map_err(|e| inv(format!("where: not JSON: {e}")))?;
        Self::parse_where(v, agg, ty, d, "where", &j).map(Some)
    }

    /// A condition object (spec/native-protocol.md 4.6): a member is a field with a value (equal)
    /// or an object of `eq`, `ne`, `gt`, `ge`, `lt`, `le` with values, or `and` and `or` with a
    /// non-empty array of condition objects, or `not` with a condition object; all members hold.
    /// A field of the type named `and`, `or` or `not` is that field, not the operator. `what` is the
    /// word the errors start with (`where`, `check`).
    pub(crate) fn parse_where(v: &View, agg: &Agg, ty: &TypeInfo, d: &Decision, what: &str, j: &Json) -> Result<Filter, Problem> {
        let mut terms = 0;
        Self::parse_obj(v, agg, ty, d, what, j, 0, &mut terms, false).map(Filter)
    }

    /// A condition of a write (`where`, `after`): as [`Native::parse_where`], and a comparison's value
    /// may be a field of the node or arithmetic (`{"field": "overdraft"}`, `{"neg": ...}`,
    /// `{"plus": [...]}`, `{"minus": [a, b]}`, `{"coalesce": [...]}`), spec/native-protocol.md 4.11.
    pub(crate) fn parse_guard(v: &View, agg: &Agg, ty: &TypeInfo, d: &Decision, what: &str, j: &Json) -> Result<Filter, Problem> {
        let mut terms = 0;
        Self::parse_obj(v, agg, ty, d, what, j, 0, &mut terms, true).map(Filter)
    }

    /// One operand of a guard comparison, for the field `f` of type `cty`.
    #[allow(clippy::too_many_arguments)]
    fn parse_operand(
        v: &View,
        agg: &Agg,
        ty: &TypeInfo,
        d: &Decision,
        what: &str,
        f: &str,
        cty: &Type,
        j: &Json,
        depth: usize,
        terms: &mut usize,
    ) -> Result<Operand, Problem> {
        let bad = |m: String| inv(format!("{what} {f}: {m}")).with("field", f.to_string());
        *terms += 1;
        if depth > MAX_WHERE_DEPTH || *terms > MAX_WHERE_TERMS {
            return Err(bad(format!("more than {MAX_WHERE_TERMS} conditions and operands in all, or {MAX_WHERE_DEPTH} levels")));
        }
        match j {
            Json::Obj(m) if m.len() == 1 => {
                let (k, x) = m.iter().next().unwrap();
                let mut list = |min: usize, max: usize| -> Result<Vec<Operand>, Problem> {
                    let Json::Arr(a) = x else { return Err(bad(format!("{k}: an array of operands"))) };
                    if a.len() < min || a.len() > max {
                        return Err(bad(format!("{k}: {min} to {max} operands, not {}", a.len())));
                    }
                    a.iter().map(|y| Self::parse_operand(v, agg, ty, d, what, f, cty, y, depth + 1, terms)).collect()
                };
                match k.as_str() {
                    "field" => {
                        let name = x.as_str().ok_or_else(|| bad("field: a field name".into()))?;
                        let info = ty
                            .codec
                            .fields()
                            .into_iter()
                            .find(|i| i.name == name)
                            .ok_or_else(|| inv(format!("{what} {f}: field {name}: no such field of {}", ty.tpath)).with("field", name.to_string()))?;
                        if !Self::field_shown(v, agg, ty, d, name) {
                            return Err(Problem::new(
                                403,
                                "forbidden",
                                format!("{}: {what} {f}: the profile does not show {name} of {}", oliviadb_mcp::REFUSED_BY_PROFILE, ty.tpath),
                            ));
                        }
                        if numeric(cty) != numeric(&info.ty) {
                            return Err(bad(format!("field {name}: not comparable with {f} (one is a number, the other is not)")));
                        }
                        Ok(Operand::Field(name.to_string()))
                    }
                    "neg" => {
                        if !numeric(cty) {
                            return Err(bad("neg: only for integer, decimal and float64 fields".into()));
                        }
                        Ok(Operand::Neg(Box::new(Self::parse_operand(v, agg, ty, d, what, f, cty, x, depth + 1, terms)?)))
                    }
                    "plus" | "minus" => {
                        if !numeric(cty) {
                            return Err(bad(format!("{k}: only for integer, decimal and float64 fields")));
                        }
                        if k == "plus" {
                            Ok(Operand::Plus(list(2, 8)?))
                        } else {
                            let mut a = list(2, 2)?;
                            let b = a.pop().unwrap();
                            Ok(Operand::Minus(Box::new(a.pop().unwrap()), Box::new(b)))
                        }
                    }
                    "coalesce" => Ok(Operand::Coalesce(list(2, 8)?)),
                    _ => Err(bad(format!("{k}: an operand is a value, {{\"field\"}}, {{\"neg\"}}, {{\"plus\"}}, {{\"minus\"}} or {{\"coalesce\"}}"))),
                }
            }
            Json::Obj(_) | Json::Arr(_) => Err(bad("an operand is a value or an object with one of field, neg, plus, minus, coalesce".into())),
            lit => {
                if !matches!(lit, Json::Null) {
                    cmp_holds(cty, lit, "eq", lit).map_err(bad)?;
                }
                Ok(Operand::Lit(lit.clone()))
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn parse_obj(v: &View, agg: &Agg, ty: &TypeInfo, d: &Decision, what: &str, j: &Json, depth: usize, terms: &mut usize, ex: bool) -> Result<Expr, Problem> {
        let obj = match j {
            Json::Obj(o) if !o.is_empty() => o,
            _ => return Err(inv(format!("{what}: a JSON object of field values or of and, or, not, not empty"))),
        };
        let too_big = |n: &str| inv(format!("{what}: more than {MAX_WHERE_TERMS} conditions in all, or {MAX_WHERE_DEPTH} levels of and, or, not ({n})"));
        let mut all = vec![];
        let fields = ty.codec.fields();
        for (f, want) in obj {
            if matches!(f.as_str(), "and" | "or" | "not") && !fields.iter().any(|x| x.name == *f) {
                *terms += 1;
                if depth + 1 > MAX_WHERE_DEPTH || *terms > MAX_WHERE_TERMS {
                    return Err(too_big(f));
                }
                if f == "not" {
                    all.push(Expr::Not(Box::new(Self::parse_obj(v, agg, ty, d, what, want, depth + 1, terms, ex)?)));
                } else {
                    let xs = match want {
                        Json::Arr(a) if !a.is_empty() => a,
                        _ => return Err(inv(format!("{what} {f}: a non-empty array of condition objects"))),
                    };
                    let parts = xs.iter().map(|x| Self::parse_obj(v, agg, ty, d, what, x, depth + 1, terms, ex)).collect::<Result<Vec<_>, _>>()?;
                    all.push(if f == "or" { Expr::Or(parts) } else { Expr::And(parts) });
                }
                continue;
            }
            let info =
                fields.iter().find(|x| x.name == *f).ok_or_else(|| inv(format!("{what} {f}: no such field of {}", ty.tpath)).with("field", f.clone()))?;
            // A condition on a value the caller cannot read would tell it the value.
            if !Self::field_shown(v, agg, ty, d, f) {
                return Err(Problem::new(
                    403,
                    "forbidden",
                    format!("{}: {what} {f}: the profile does not show this field of {}", oliviadb_mcp::REFUSED_BY_PROFILE, ty.tpath),
                ));
            }
            let mut add = |cmp: &str, val: &Json| -> Result<(), Problem> {
                let cmp = COMPARISONS
                    .iter()
                    .find(|c| **c == cmp)
                    .ok_or_else(|| inv(format!("{what} {f}: {cmp:?}: eq, ne, gt, ge, lt or le")).with("field", f.clone()))?;
                if ex && let Json::Obj(_) = val {
                    let o = Self::parse_operand(v, agg, ty, d, what, f, &info.ty, val, 0, terms)?;
                    all.push(Expr::Cond(Cond { field: f.clone(), cmp, want: Json::Null, rhs: Some(o), ty: info.ty.clone() }));
                    return Ok(());
                }
                if matches!(val, Json::Obj(_) | Json::Arr(_)) || (matches!(val, Json::Null) && !matches!(*cmp, "eq" | "ne")) {
                    return Err(inv(format!("{what} {f}: a value, or an object of eq, ne, gt, ge, lt, le with values")).with("field", f.clone()));
                }
                // A value that is not valid for the field (`"banana"` for a date), or a comparison the
                // type has no order for, is refused here, whether or not a node is examined (an `or`
                // does not reach every branch).
                if !matches!(val, Json::Null) {
                    cmp_holds(&info.ty, val, cmp, val).map_err(|e| inv(format!("{what} {f}: {e}")).with("field", f.clone()))?;
                }
                *terms += 1;
                if *terms > MAX_WHERE_TERMS {
                    return Err(too_big(f));
                }
                all.push(Expr::Cond(Cond { field: f.clone(), cmp, want: val.clone(), rhs: None, ty: info.ty.clone() }));
                Ok(())
            };
            match want {
                Json::Obj(m) if !m.is_empty() => {
                    for (c, x) in m {
                        add(c, x)?;
                    }
                }
                x => add("eq", x)?,
            }
        }
        Ok(if all.len() == 1 { all.pop().unwrap() } else { Expr::And(all) })
    }
}

/// `aggregate=sum:FIELD`, `min:FIELD` or `max:FIELD` on a listing (spec/native-protocol.md 4.7): an
/// aggregate of a field over the nodes a bounded listing page examined and matched. Exactness
/// follows PostgreSQL's aggregate functions (docs, "Aggregate Functions", `sum`, `min`, `max`):
/// a null input (a node without a value of the field) is ignored, and the aggregate of no input is
/// null. A sum is exact: integers and decimals are added as integers (a decimal at its own scale), a
/// float is refused because its sum depends on the order of the additions.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum AggOp {
    Sum,
    Min,
    Max,
}

#[derive(Clone)]
pub(crate) struct Aggregate {
    op: AggOp,
    field: String,
    ty: Type,
    /// Nodes matched that had a value of the field.
    values: u64,
    sum: i128,
    best: Option<Json>,
}

impl Aggregate {
    /// Adds a node's fields. A node without a value (absent or null) is ignored.
    pub(crate) fn add(&mut self, fields: &[(String, Json)]) -> Result<(), Problem> {
        let Some((_, have)) = fields.iter().find(|(n, _)| *n == self.field) else { return Ok(()) };
        if matches!(have, Json::Null) {
            return Ok(());
        }
        let bad = |e: String| inv(format!("aggregate {}: {e}", self.field)).with("field", self.field.clone());
        self.values += 1;
        match self.op {
            AggOp::Sum => {
                let x = match &self.ty {
                    Type::Int { .. } => oliviadb_schema::codec::json_int(have).map_err(bad)?,
                    Type::Decimal { scale, .. } => {
                        let t = match have {
                            Json::Int(i) => i.to_string(),
                            Json::Str(s) | Json::Num(s) => s.clone(),
                            _ => return Err(bad("a number expected".into())),
                        };
                        oliviadb_schema::codec::parse_decimal(&t, 38, u32::from(*scale)).map_err(bad)?
                    }
                    _ => unreachable!("checked when the aggregate was parsed"),
                };
                // 38 digits (docs/queries.md): the i128 range is wider (39 digits), so a sum of
                // 10^38 or more is refused too (#277).
                const LIMIT: i128 = 10i128.pow(38);
                self.sum = self.sum.checked_add(x).filter(|s| s.unsigned_abs() < LIMIT as u128).ok_or_else(|| {
                    inv(format!("aggregate overflow: the sum of {} does not fit 38 digits; ask for a smaller range (limit, after, to)", self.field))
                        .with("field", self.field.clone())
                })?;
            }
            AggOp::Min | AggOp::Max => {
                let better = match &self.best {
                    None => true,
                    Some(b) => {
                        let (_, ord) = oliviadb_schema::codec::compare_value(&self.ty, have, b).map_err(bad)?;
                        let ord = ord.ok_or_else(|| bad("this type has no order".into()))?;
                        if self.op == AggOp::Min { ord.is_lt() } else { ord.is_gt() }
                    }
                };
                if better {
                    self.best = Some(have.clone());
                }
            }
        }
        Ok(())
    }

    /// `{"op", "field", "value", "values"}`: `value` is null when no node had a value; a sum is text
    /// (an integer's, or a decimal with the field's scale), a minimum or maximum is the field's own value.
    pub(crate) fn answer(&self) -> serde_json::Value {
        let op = match self.op {
            AggOp::Sum => "sum",
            AggOp::Min => "min",
            AggOp::Max => "max",
        };
        let value = match self.op {
            _ if self.values == 0 => serde_json::Value::Null,
            AggOp::Sum => {
                let scale = if let Type::Decimal { scale, .. } = &self.ty { u32::from(*scale) } else { 0 };
                serde_json::Value::String(oliviadb_schema::codec::decimal_text(self.sum, scale))
            }
            _ => match self.best.as_ref().expect("a value was seen") {
                Json::Int(i) => serde_json::json!(i),
                Json::Bool(b) => serde_json::json!(b),
                Json::Num(s) => serde_json::from_str(s).unwrap_or_else(|_| serde_json::Value::String(s.clone())),
                Json::Str(s) => serde_json::Value::String(s.clone()),
                other => serde_json::Value::String(other.canonical()),
            },
        };
        serde_json::json!({"op": op, "field": self.field, "value": value, "values": self.values})
    }
}

impl Native {
    /// The `aggregate` of a listing request. `None` when the request has none.
    pub(crate) fn parse_aggregate(&self, v: &View, agg: &Agg, ty: &TypeInfo, d: &Decision, q: &BTreeMap<String, String>) -> Result<Option<Aggregate>, Problem> {
        let Some(text) = q.get("aggregate") else { return Ok(None) };
        let (op, field) = text.split_once(':').ok_or_else(|| inv("aggregate: sum:FIELD, min:FIELD or max:FIELD"))?;
        let op = match op {
            "sum" => AggOp::Sum,
            "min" => AggOp::Min,
            "max" => AggOp::Max,
            _ => return Err(inv(format!("aggregate: {op:?}: sum, min or max"))),
        };
        let info = ty
            .codec
            .fields()
            .into_iter()
            .find(|x| x.name == field)
            .ok_or_else(|| inv(format!("aggregate {field}: no such field of {}", ty.tpath)).with("field", field.to_string()))?;
        // An aggregate of a value the caller cannot read would tell it the value (a sum of one node is the
        // value, and a minimum is a value): the field must be shown as it is stored, as for `where`.
        if !Self::field_shown(v, agg, ty, d, field) {
            return Err(Problem::new(
                403,
                "forbidden",
                format!("{}: aggregate {field}: the profile does not show this field of {}", oliviadb_mcp::REFUSED_BY_PROFILE, ty.tpath),
            ));
        }
        let ok = matches!(
            (&info.ty, op),
            (Type::Int { .. } | Type::Decimal { .. }, _)
                | (Type::Float64 | Type::String { .. } | Type::Text | Type::Date | Type::Timestamp, AggOp::Min | AggOp::Max)
        );
        if !ok {
            let why = match (&info.ty, op) {
                (Type::Float64, AggOp::Sum) => {
                    "the sum of a float depends on the order of the additions, so it is not offered; use a decimal field".to_string()
                }
                (_, AggOp::Sum) => "sum is for integer and decimal fields".to_string(),
                _ => "min and max are for numbers, strings, dates and timestamps".to_string(),
            };
            return Err(inv(format!("aggregate {field}: {why}")).with("field", field.to_string()));
        }
        Ok(Some(Aggregate { op, field: field.to_string(), ty: info.ty.clone(), values: 0, sum: 0, best: None }))
    }
}

/// `group_by=FIELD[,FIELD]` on a counting or aggregating listing (spec/native-protocol.md 4.7): the
/// nodes the page examined and matched, counted (and aggregated) per distinct value of the fields, as
/// SQL's `GROUP BY` (PostgreSQL, "Aggregate Functions" and "GROUP BY and HAVING Clauses"): an absent
/// value is one group of its own, and the groups are in the order of the values, absent last.
pub(crate) struct Grouping {
    /// The key's name as written in the request (`tag`, `month(opened)`), its type, the field it
    /// reads and the truncation applied to a date or timestamp field.
    fields: Vec<GroupKey>,
    groups: std::collections::BTreeMap<Vec<String>, (Vec<Json>, u64, Option<Aggregate>)>,
    proto: Option<Aggregate>,
}

pub(crate) struct GroupKey {
    name: String,
    ty: Type,
    field: String,
    trunc: Option<Trunc>,
}

/// `year(F)`, `month(F)`, `day(F)` in `group_by`: the date (or the date of the timestamp, in UTC) cut
/// down to the first day of its year, month or day, as a `date`, which is what PostgreSQL's
/// `date_trunc('year' | 'month' | 'day', value)` gives (PostgreSQL, "Date/Time Functions",
/// date_trunc).
#[derive(Clone, Copy)]
pub(crate) enum Trunc {
    Year,
    Month,
    Day,
}

impl Trunc {
    fn parse(item: &str) -> Option<(Trunc, &str)> {
        let inner = |p: &str| item.strip_prefix(p)?.strip_suffix(')');
        [("year(", Trunc::Year), ("month(", Trunc::Month), ("day(", Trunc::Day)].into_iter().find_map(|(p, t)| inner(p).map(|f| (t, f)))
    }

    /// The truncated value of a date (`YYYY-MM-DD`) or a timestamp (`YYYY-MM-DDT...Z`) as a date.
    fn apply(self, v: &Json) -> Json {
        let Json::Str(s) = v else { return Json::Null };
        let Some(d) = s.get(..10).filter(|d| d.as_bytes()[4] == b'-' && d.as_bytes()[7] == b'-') else { return Json::Null };
        Json::Str(match self {
            Trunc::Year => format!("{}-01-01", &d[..4]),
            Trunc::Month => format!("{}-01", &d[..7]),
            Trunc::Day => d.to_string(),
        })
    }
}

/// At most this many fields to group by.
pub(crate) const MAX_GROUP_FIELDS: usize = 4;

impl Grouping {
    pub(crate) fn add(&mut self, fields: &[(String, Json)]) -> Result<(), Problem> {
        let key: Vec<Json> = self
            .fields
            .iter()
            .map(|g| {
                let v = fields.iter().find(|(n, _)| *n == g.field).map_or(Json::Null, |(_, v)| v.clone());
                g.trunc.map_or(v.clone(), |t| t.apply(&v))
            })
            .collect();
        let id: Vec<String> = key.iter().map(Json::canonical).collect();
        let proto = &self.proto;
        let e = self.groups.entry(id).or_insert_with(|| (key, 0, proto.clone()));
        e.1 += 1;
        if let Some(a) = e.2.as_mut() {
            a.add(fields)?;
        }
        Ok(())
    }

    /// `[{"key": {field: value}, "count", "aggregate"}]` in the order of the values.
    pub(crate) fn answer(&self) -> serde_json::Value {
        let mut rows: Vec<&(Vec<Json>, u64, Option<Aggregate>)> = self.groups.values().collect();
        let order = |a: &Json, b: &Json, ty: &Type| -> std::cmp::Ordering {
            match (a, b) {
                (Json::Null, Json::Null) => std::cmp::Ordering::Equal,
                (Json::Null, _) => std::cmp::Ordering::Greater,
                (_, Json::Null) => std::cmp::Ordering::Less,
                _ => match oliviadb_schema::codec::compare_value(ty, a, b) {
                    Ok((_, Some(o))) => o,
                    _ => a.canonical().cmp(&b.canonical()),
                },
            }
        };
        rows.sort_by(|x, y| {
            for (i, g) in self.fields.iter().enumerate() {
                let o = order(&x.0[i], &y.0[i], &g.ty);
                if o.is_ne() {
                    return o;
                }
            }
            std::cmp::Ordering::Equal
        });
        let render = |j: &Json| match j {
            Json::Int(i) => serde_json::json!(i),
            Json::Bool(b) => serde_json::json!(b),
            Json::Num(s) => serde_json::from_str(s).unwrap_or_else(|_| serde_json::Value::String(s.clone())),
            Json::Str(s) => serde_json::Value::String(s.clone()),
            Json::Null => serde_json::Value::Null,
            other => serde_json::Value::String(other.canonical()),
        };
        serde_json::Value::Array(
            rows.into_iter()
                .map(|(key, n, agg)| {
                    let k: serde_json::Map<String, serde_json::Value> = self.fields.iter().zip(key).map(|(g, v)| (g.name.clone(), render(v))).collect();
                    let mut g = serde_json::json!({"key": k, "count": n});
                    if let Some(a) = agg {
                        g["aggregate"] = a.answer();
                    }
                    g
                })
                .collect(),
        )
    }
}

impl Native {
    /// The `group_by` of a listing request. `None` when the request has none. `aggregate` is the
    /// request's aggregate, each group's own starts from it.
    pub(crate) fn parse_group_by(
        &self,
        v: &View,
        agg: &Agg,
        ty: &TypeInfo,
        d: &Decision,
        q: &BTreeMap<String, String>,
        aggregate: Option<&Aggregate>,
    ) -> Result<Option<Grouping>, Problem> {
        let Some(text) = q.get("group_by") else { return Ok(None) };
        let names: Vec<&str> = text.split(',').collect();
        if names.len() > MAX_GROUP_FIELDS || names.iter().any(|n| n.is_empty()) {
            return Err(inv(format!("group_by: one to {MAX_GROUP_FIELDS} field names, separated by commas")));
        }
        let mut fields = vec![];
        for item in names {
            let (trunc, f) = match Trunc::parse(item) {
                Some((t, f)) => (Some(t), f),
                None => (None, item),
            };
            let info = ty
                .codec
                .fields()
                .into_iter()
                .find(|x| x.name == f)
                .ok_or_else(|| inv(format!("group_by {f}: no such field of {}", ty.tpath)).with("field", f.to_string()))?;
            // The groups name the values, so the field must be shown as it is stored, as for `where`.
            if !Self::field_shown(v, agg, ty, d, f) {
                return Err(Problem::new(
                    403,
                    "forbidden",
                    format!("{}: group_by {f}: the profile does not show this field of {}", oliviadb_mcp::REFUSED_BY_PROFILE, ty.tpath),
                ));
            }
            if trunc.is_some() && !matches!(info.ty, Type::Date | Type::Timestamp) {
                return Err(inv(format!("group_by {item}: year, month and day are for date and timestamp fields")).with("field", f.to_string()));
            }
            if fields.iter().any(|g: &GroupKey| g.name == item) {
                return Err(inv(format!("group_by {item}: named twice")).with("field", f.to_string()));
            }
            let ty = if trunc.is_some() { Type::Date } else { info.ty.clone() };
            fields.push(GroupKey { name: item.to_string(), ty, field: f.to_string(), trunc });
        }
        Ok(Some(Grouping { fields, groups: Default::default(), proto: aggregate.cloned() }))
    }
}

#[cfg(test)]
mod trunc_tests {
    use super::*;

    /// PostgreSQL, "Date/Time Functions", date_trunc: a timestamp is cut to its first day of year, month or day (here as a date).
    #[test]
    fn a_timestamp_is_cut_to_the_start_of_its_year_month_or_day() {
        let ts = Json::Str("2026-12-20T23:59:59.999999Z".into());
        assert_eq!(Trunc::Year.apply(&ts).canonical(), Json::Str("2026-01-01".into()).canonical());
        assert_eq!(Trunc::Month.apply(&ts).canonical(), Json::Str("2026-12-01".into()).canonical());
        assert_eq!(Trunc::Day.apply(&ts).canonical(), Json::Str("2026-12-20".into()).canonical());
        assert!(matches!(Trunc::Day.apply(&Json::Null), Json::Null));
    }
}
