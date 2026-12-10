// SPDX-License-Identifier: Apache-2.0
//! Executing statements of a session: planning (a key lookup when the leading key
//! columns are fixed by equalities, else a scan within the profile's limits), nested-loop
//! joins (the inner side planned again for every outer row, so a join on the foreign key
//! is a key lookup per row), filters, grouping and aggregates, ordering, limits, EXPLAIN.

use crate::data::{Data, WriteOp};
use crate::model::{Table, TableKind};
use crate::scan::{Budget, Fixed, Hint, Lower};
use crate::sql::{AsOf, Expr, FromItem, Item, JoinKind, Select, Stmt};
use crate::value::{Dec, SqlType, Val};
use oliviadb_dli_view::replica::ReplicaSource;
use std::cell::Cell;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

/// Where this node stands, for sessions to show and for the server to decide whether it
/// serves (see [`crate::server::Serving`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeInfo {
    /// `single`, `standby` or `primary`.
    pub role: String,
}

/// The profile's limits for a session.
#[derive(Debug, Clone, Default)]
pub struct Limits {
    /// Rows a scan without a key may read per statement.
    pub scan_rows: Option<u64>,
    /// Time a statement may take.
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct ResultSet {
    pub cols: Vec<(String, SqlType)>,
    pub rows: Vec<Vec<Val>>,
    pub tag: String,
}

#[derive(Debug, Clone)]
pub enum Outcome {
    Rows(ResultSet),
    Command(String),
}

/// A virtual table (catalogs): columns and rows.
pub type Virtual = (Vec<(String, SqlType)>, Vec<Vec<Val>>);

pub struct Session {
    /// What the session reads, with its profile's rights.
    pub data: Box<dyn Data>,
    pub tables: Vec<Table>,
    pub vars: HashMap<String, String>,
    pub limits: Limits,
    pub user: String,
    pub database: String,
    pub node: Arc<dyn Fn() -> NodeInfo + Send + Sync>,
    pub cancel: Arc<AtomicBool>,
    pub pid: i32,
    pub in_txn: bool,
    /// A statement of the transaction block failed: statements are refused until its end
    /// (SQLSTATE 25P02, as PostgreSQL does).
    pub failed: bool,
    /// Entries the last SELECT read from the data (the budget's `read`): what a plan that
    /// reads by key keeps small (tests assert it).
    pub last_read: Cell<u64>,
}

/// An error with its SQLSTATE: `CODE:message`.
pub fn code_of(e: &str) -> (&str, &str) {
    match e.split_once(':') {
        Some((c, m)) if c.len() == 5 && c.bytes().all(|b| b.is_ascii_alphanumeric()) => (c, m),
        _ => ("XX000", e),
    }
}

/// One FROM item resolved.
enum Source {
    User(usize),
    Virtual(Virtual),
}

struct Bound {
    qual: String,
    source: Source,
    cols: Vec<(String, SqlType)>,
    offset: usize,
    kind: JoinKind,
}

/// A statement's sources and their column scope.
struct Scope {
    srcs: Vec<Bound>,
    width: usize,
}

impl Scope {
    fn resolve(&self, q: &Option<String>, name: &str) -> Result<(usize, usize), String> {
        let mut hit = None;
        for (si, b) in self.srcs.iter().enumerate() {
            if q.as_ref().is_some_and(|q| *q != b.qual) {
                continue;
            }
            if let Some(ci) = b.cols.iter().position(|(n, _)| n == name) {
                if hit.is_some() {
                    return Err(format!("42702:column reference \"{name}\" is ambiguous"));
                }
                hit = Some((si, b.offset + ci));
            }
        }
        hit.ok_or_else(|| match q {
            Some(q) if !self.srcs.iter().any(|b| b.qual == *q) => format!("42P01:missing FROM-clause entry for table \"{q}\""),
            Some(q) => format!("42703:column {q}.{name} does not exist"),
            None => format!("42703:column \"{name}\" does not exist"),
        })
    }

    fn ty(&self, slot: usize) -> SqlType {
        for b in &self.srcs {
            if slot >= b.offset && slot < b.offset + b.cols.len() {
                return b.cols[slot - b.offset].1;
            }
        }
        SqlType::Text
    }
}

fn is_agg(name: &str) -> bool {
    matches!(name, "count" | "sum" | "min" | "max" | "avg" | "bool_and" | "bool_or" | "string_agg" | "every")
}

fn has_agg(e: &Expr) -> bool {
    match e {
        Expr::Func(n, args, _, _) => is_agg(n) || args.iter().any(has_agg),
        Expr::Bin(_, a, b) => has_agg(a) || has_agg(b),
        Expr::Not(a) | Expr::Neg(a) | Expr::IsNull(a, _) | Expr::Cast(a, _) => has_agg(a),
        Expr::In(a, l, _) => has_agg(a) || l.iter().any(has_agg),
        Expr::Like(a, b, ..) => has_agg(a) || has_agg(b),
        Expr::Between(a, b, c, _) => has_agg(a) || has_agg(b) || has_agg(c),
        Expr::Case(b, arms, e) => b.as_deref().is_some_and(has_agg) || arms.iter().any(|(x, y)| has_agg(x) || has_agg(y)) || e.as_deref().is_some_and(has_agg),
        _ => false,
    }
}

/// The sources an expression refers to (by index), resolving names in the scope.
fn refs(e: &Expr, sc: &Scope, out: &mut Vec<usize>) -> Result<(), String> {
    match e {
        Expr::Col(q, n) => {
            let (si, _) = sc.resolve(q, n)?;
            if !out.contains(&si) {
                out.push(si);
            }
        }
        Expr::Bin(_, a, b) | Expr::Like(a, b, ..) => {
            refs(a, sc, out)?;
            refs(b, sc, out)?;
        }
        Expr::Not(a) | Expr::Neg(a) | Expr::IsNull(a, _) | Expr::Cast(a, _) => refs(a, sc, out)?,
        Expr::In(a, l, _) => {
            refs(a, sc, out)?;
            for x in l {
                refs(x, sc, out)?;
            }
        }
        Expr::Between(a, b, c, _) => {
            refs(a, sc, out)?;
            refs(b, sc, out)?;
            refs(c, sc, out)?;
        }
        Expr::Func(_, args, ..) => {
            for x in args {
                refs(x, sc, out)?;
            }
        }
        Expr::Case(b, arms, el) => {
            if let Some(b) = b {
                refs(b, sc, out)?;
            }
            for (x, y) in arms {
                refs(x, sc, out)?;
                refs(y, sc, out)?;
            }
            if let Some(el) = el {
                refs(el, sc, out)?;
            }
        }
        Expr::Lit(_) | Expr::Param(_) => {}
        Expr::RowNumber(p, o) => {
            for x in p.iter().chain(o.iter().map(|x| &x.0)) {
                refs(x, sc, out)?;
            }
        }
        // A subquery may refer to any outer source: it is evaluated once all are bound.
        Expr::Sub(_) | Expr::Exists(_) | Expr::InSub(..) => {
            if let Expr::InSub(a, ..) = e {
                refs(a, sc, out)?;
            }
            for i in 0..sc.srcs.len() {
                if !out.contains(&i) {
                    out.push(i);
                }
            }
        }
    }
    Ok(())
}

/// An expression with every column reference `f` binds replaced (outer references of a
/// subquery become values).
fn subst(e: &Expr, f: &dyn Fn(&Option<String>, &str) -> Option<Val>) -> Expr {
    let b = |x: &Expr| Box::new(subst(x, f));
    match e {
        Expr::Col(q, n) => match f(q, n) {
            Some(v) => Expr::Lit(v),
            None => e.clone(),
        },
        Expr::Lit(_) | Expr::Param(_) => e.clone(),
        Expr::Bin(o, x, y) => Expr::Bin(o.clone(), b(x), b(y)),
        Expr::Not(x) => Expr::Not(b(x)),
        Expr::Neg(x) => Expr::Neg(b(x)),
        Expr::IsNull(x, n) => Expr::IsNull(b(x), *n),
        Expr::In(x, l, n) => Expr::In(b(x), l.iter().map(|y| subst(y, f)).collect(), *n),
        Expr::Like(x, y, n, c) => Expr::Like(b(x), b(y), *n, *c),
        Expr::Between(x, y, z, n) => Expr::Between(b(x), b(y), b(z), *n),
        Expr::Func(n, a, d, st) => Expr::Func(n.clone(), a.iter().map(|y| subst(y, f)).collect(), *d, *st),
        Expr::Cast(x, t) => Expr::Cast(b(x), t.clone()),
        Expr::Case(x, arms, el) => {
            Expr::Case(x.as_ref().map(|x| b(x)), arms.iter().map(|(p, q)| (subst(p, f), subst(q, f))).collect(), el.as_ref().map(|x| b(x)))
        }
        Expr::Sub(q) => Expr::Sub(Box::new(subst_select(q, f))),
        Expr::Exists(q) => Expr::Exists(Box::new(subst_select(q, f))),
        Expr::InSub(x, q, n) => Expr::InSub(b(x), Box::new(subst_select(q, f)), *n),
        Expr::RowNumber(p, o) => Expr::RowNumber(p.iter().map(|y| subst(y, f)).collect(), o.iter().map(|(y, d)| (subst(y, f), *d)).collect()),
    }
}

fn subst_select(s: &Select, f: &dyn Fn(&Option<String>, &str) -> Option<Val>) -> Select {
    let mut s = s.clone();
    for it in s.items.iter_mut() {
        if let Item::Expr(e, _) = it {
            *e = subst(e, f);
        }
    }
    for fi in s.from.iter_mut() {
        if let Some((_, Some(e))) = &mut fi.join {
            *e = subst(e, f);
        }
    }
    s.where_ = s.where_.as_ref().map(|e| subst(e, f));
    s.having = s.having.as_ref().map(|e| subst(e, f));
    s.group_by = s.group_by.iter().map(|e| subst(e, f)).collect();
    s.order = s.order.iter().map(|(e, d)| (subst(e, f), *d)).collect();
    s
}

fn conjuncts(e: Expr, out: &mut Vec<Expr>) {
    match e {
        Expr::Bin(o, a, b) if o == "and" => {
            conjuncts(*a, out);
            conjuncts(*b, out);
        }
        e => out.push(e),
    }
}

/// Evaluation context: one scope row, or a group of them (aggregates).
struct Ctx<'a> {
    sc: &'a Scope,
    row: &'a [Val],
    group: Option<&'a [Vec<Val>]>,
    params: &'a [Val],
    session: &'a Session,
}

/// The longest LIKE pattern accepted (characters).
const MAX_LIKE_PATTERN: usize = 4000;

/// LIKE: `%` any run, `_` one character, `\` escapes the next. Linear matching without
/// recursion: on a mismatch, resume after the last `%` one character further on.
fn like(s: &str, p: &str, ci: bool) -> Result<bool, String> {
    if p.chars().count() > MAX_LIKE_PATTERN {
        return Err(format!("54000:LIKE pattern is too long (more than {MAX_LIKE_PATTERN} characters)"));
    }
    let (s, p): (Vec<char>, Vec<char>) =
        if ci { (s.to_lowercase().chars().collect(), p.to_lowercase().chars().collect()) } else { (s.chars().collect(), p.chars().collect()) };
    let (mut i, mut j) = (0, 0);
    let mut star: Option<(usize, usize)> = None; // (pattern index after %, text index tried)
    while i < s.len() {
        let step = match p.get(j) {
            Some('%') => {
                star = Some((j + 1, i));
                j += 1;
                continue;
            }
            Some('_') => Some(1),
            Some('\\') if j + 1 < p.len() => (s[i] == p[j + 1]).then_some(2),
            Some(c) => (s[i] == *c).then_some(1),
            None => None,
        };
        match step {
            Some(n) => {
                i += 1;
                j += n;
            }
            None => match star {
                Some((pj, pi)) => {
                    star = Some((pj, pi + 1));
                    i = pi + 1;
                    j = pj;
                }
                None => return Ok(false),
            },
        }
    }
    while p.get(j) == Some(&'%') {
        j += 1;
    }
    Ok(j == p.len())
}

fn num(v: &Val) -> Result<Option<Dec>, String> {
    if v.is_null() {
        return Ok(None);
    }
    v.as_dec().map(Some).ok_or_else(|| format!("22P02:invalid input syntax for type numeric: \"{}\"", v.as_text().unwrap_or_default()))
}

fn int_or_num(d: Dec, ints: bool) -> Val {
    match (ints, d.to_i64()) {
        (true, Some(i)) => Val::Int(i),
        _ => Val::Num(d),
    }
}

fn cast(v: Val, ty: &str) -> Result<Val, String> {
    if v.is_null() {
        return Ok(Val::Null);
    }
    Ok(match ty {
        "int" | "int4" | "integer" | "int8" | "bigint" | "int2" | "smallint" => {
            let d = num(&v)?.unwrap();
            Val::Int(Dec { m: d.divide(Dec { m: 1, s: 0 }, 0).ok_or("22003:out of range")?.m, s: 0 }.to_i64().ok_or("22003:integer out of range")?)
        }
        "numeric" | "decimal" | "float8" | "float4" | "real" => Val::Num(num(&v)?.unwrap()),
        "text" | "varchar" | "char" | "bpchar" | "name" | "character" => Val::Text(v.as_text().unwrap_or_default()),
        "bool" | "boolean" => Val::Bool(v.truth().ok_or("22P02:invalid input syntax for type boolean")?),
        "regclass" | "regtype" | "regproc" | "oid" | "regnamespace" => v,
        t => return Err(format!("0A000:casts to {t} are not supported")),
    })
}

impl Ctx<'_> {
    fn eval(&self, e: &Expr) -> Result<Val, String> {
        Ok(match e {
            Expr::Lit(v) => v.clone(),
            Expr::Param(n) => self.params.get(n - 1).cloned().ok_or_else(|| format!("08P01:there is no parameter ${n}"))?,
            Expr::Col(q, n) => {
                let (_, slot) = self.sc.resolve(q, n)?;
                self.row.get(slot).cloned().unwrap_or(Val::Null)
            }
            Expr::Not(a) => match self.eval(a)?.truth() {
                Some(b) => Val::Bool(!b),
                None => Val::Null,
            },
            Expr::Neg(a) => match num(&self.eval(a)?)? {
                Some(d) => int_or_num(d.negate(), matches!(self.eval(a)?, Val::Int(_))),
                None => Val::Null,
            },
            Expr::IsNull(a, neg) => Val::Bool(self.eval(a)?.is_null() != *neg),
            Expr::In(a, list, neg) => {
                let v = self.eval(a)?;
                if v.is_null() {
                    return Ok(Val::Null);
                }
                let mut null = false;
                for x in list {
                    let x = self.eval(x)?;
                    match v.compare(&x) {
                        Some(Ordering::Equal) => return Ok(Val::Bool(!neg)),
                        None => null = true,
                        _ => {}
                    }
                }
                if null { Val::Null } else { Val::Bool(*neg) }
            }
            Expr::Like(a, p, neg, ci) => match (self.eval(a)?.as_text(), self.eval(p)?.as_text()) {
                (Some(s), Some(p)) => Val::Bool(like(&s, &p, *ci)? != *neg),
                _ => Val::Null,
            },
            Expr::Between(a, lo, hi, neg) => {
                let v = self.eval(a)?;
                match (v.compare(&self.eval(lo)?), v.compare(&self.eval(hi)?)) {
                    (Some(x), Some(y)) => Val::Bool((x != Ordering::Less && y != Ordering::Greater) != *neg),
                    _ => Val::Null,
                }
            }
            Expr::Cast(a, ty) if ty == "regclass" => match self.eval(a)? {
                // An object id shows as the relation's name; a name stays a name.
                v @ (Val::Int(_) | Val::Num(_)) => {
                    let oid = v.as_dec().and_then(Dec::to_i64).unwrap_or(0) as u32;
                    match self.session.tables.iter().find(|t| t.oid == oid || t.oid + 1 == oid) {
                        Some(t) if t.oid == oid => Val::Text(t.qualified()),
                        Some(t) => Val::Text(format!("{}.{}_pkey", t.schema, t.name)),
                        None => Val::Text(oid.to_string()),
                    }
                }
                v => v,
            },
            Expr::Cast(a, ty) => cast(self.eval(a)?, ty)?,
            Expr::Case(base, arms, els) => {
                let b = match base {
                    Some(b) => Some(self.eval(b)?),
                    None => None,
                };
                for (c, r) in arms {
                    let hit = match &b {
                        Some(b) => b.compare(&self.eval(c)?) == Some(Ordering::Equal),
                        None => self.eval(c)?.truth() == Some(true),
                    };
                    if hit {
                        return self.eval(r);
                    }
                }
                match els {
                    Some(e) => self.eval(e)?,
                    None => Val::Null,
                }
            }
            Expr::Bin(o, a, b) => self.bin(o, a, b)?,
            Expr::Func(name, args, distinct, star) => self.func(name, args, *distinct, *star)?,
            Expr::Sub(q) => {
                let rs = self.sub(q)?;
                if rs.rows.len() > 1 {
                    return Err("21000:more than one row returned by a subquery used as an expression".into());
                }
                rs.rows.into_iter().next().and_then(|r| r.into_iter().next()).unwrap_or(Val::Null)
            }
            Expr::Exists(q) => Val::Bool(!self.sub(q)?.rows.is_empty()),
            Expr::RowNumber(..) => return Err("42P20:window functions are allowed only in the select list".into()),
            Expr::InSub(a, q, neg) => {
                let v = self.eval(a)?;
                if v.is_null() {
                    return Ok(Val::Null);
                }
                let rs = self.sub(q)?;
                let mut null = false;
                for r in &rs.rows {
                    match r.first().map(|x| v.compare(x)) {
                        Some(Some(Ordering::Equal)) => return Ok(Val::Bool(!neg)),
                        Some(None) => null = true,
                        _ => {}
                    }
                }
                if null { Val::Null } else { Val::Bool(*neg) }
            }
        })
    }

    /// A subquery with this row's values for its outer references.
    fn sub(&self, q: &Select) -> Result<ResultSet, String> {
        let inner = self.session.bind(q, self.params)?;
        let outer = |qual: &Option<String>, n: &str| -> Option<Val> {
            if inner.resolve(qual, n).is_ok() {
                return None;
            }
            let (_, slot) = self.sc.resolve(qual, n).ok()?;
            Some(self.row.get(slot).cloned().unwrap_or(Val::Null))
        };
        self.session.select(&subst_select(q, &outer), self.params)
    }

    fn bin(&self, o: &str, a: &Expr, b: &Expr) -> Result<Val, String> {
        if o == "and" || o == "or" {
            let x = self.eval(a)?.truth();
            if o == "and" && x == Some(false) {
                return Ok(Val::Bool(false));
            }
            if o == "or" && x == Some(true) {
                return Ok(Val::Bool(true));
            }
            let y = self.eval(b)?.truth();
            return Ok(match (o, x, y) {
                ("and", Some(true), Some(y)) => Val::Bool(y),
                ("and", _, Some(false)) => Val::Bool(false),
                ("or", Some(false), Some(y)) => Val::Bool(y),
                ("or", _, Some(true)) => Val::Bool(true),
                _ => Val::Null,
            });
        }
        let (x, y) = (self.eval(a)?, self.eval(b)?);
        if x.is_null() || y.is_null() {
            return Ok(Val::Null);
        }
        let c = || x.compare(&y).ok_or_else(|| format!("42883:cannot compare {} with {}", x.as_text().unwrap_or_default(), y.as_text().unwrap_or_default()));
        Ok(match o {
            "=" => Val::Bool(c()? == Ordering::Equal),
            "<>" => Val::Bool(c()? != Ordering::Equal),
            "<" => Val::Bool(c()? == Ordering::Less),
            "<=" => Val::Bool(c()? != Ordering::Greater),
            ">" => Val::Bool(c()? == Ordering::Greater),
            ">=" => Val::Bool(c()? != Ordering::Less),
            "||" => Val::Text(format!("{}{}", x.as_text().unwrap_or_default(), y.as_text().unwrap_or_default())),
            "~" | "~*" | "!~" | "!~*" => {
                let (t, p) = (x.as_text().unwrap_or_default(), y.as_text().unwrap_or_default());
                let ci = o.ends_with('*');
                let (t, p) = if ci { (t.to_lowercase(), p.to_lowercase()) } else { (t, p) };
                let m = crate::regex::Regex::new(&p)?.find(&t)?;
                Val::Bool(m != o.starts_with('!'))
            }
            _ => {
                let ints = matches!(x, Val::Int(_)) && matches!(y, Val::Int(_));
                let (p, q) = (num(&x)?.unwrap(), num(&y)?.unwrap());
                let r = match o {
                    "+" => p.plus(q),
                    "-" => p.plus(q.negate()),
                    "*" => p.times(q),
                    "/" if q.m == 0 => return Err("22012:division by zero".into()),
                    "/" if ints => p.divide(q, 0).map(|d| Dec { m: p.m / q.m, s: d.s }),
                    "/" => p.divide(q, (p.s.max(q.s) + 4).clamp(16, 20)),
                    "%" if q.m == 0 => return Err("22012:division by zero".into()),
                    "%" => {
                        let s = p.s.max(q.s);
                        let (pm, qm) = (p.plus(Dec { m: 0, s }).unwrap().m, q.plus(Dec { m: 0, s }).unwrap().m);
                        Some(Dec { m: pm % qm, s })
                    }
                    _ => return Err(format!("42883:operator {o} is not supported")),
                };
                int_or_num(r.ok_or("22003:numeric value out of range")?, ints)
            }
        })
    }

    fn func(&self, name: &str, args: &[Expr], distinct: bool, star: bool) -> Result<Val, String> {
        if is_agg(name) {
            let Some(group) = self.group else { return Err(format!("42803:aggregate function {name} is not allowed here")) };
            let mut vals = vec![];
            for r in group {
                let c = Ctx { sc: self.sc, row: r, group: None, params: self.params, session: self.session };
                if star {
                    vals.push(Val::Int(1));
                } else {
                    let v = c.eval(args.first().ok_or_else(|| format!("42883:{name}() needs an argument"))?)?;
                    if !v.is_null() {
                        vals.push(v);
                    }
                }
            }
            if distinct {
                vals.sort_by(|a, b| a.sort_cmp(b));
                vals.dedup_by(|a, b| a.sort_cmp(b) == Ordering::Equal);
            }
            return Ok(match name {
                "count" => Val::Int(vals.len() as i64),
                "min" => vals.into_iter().min_by(|a, b| a.sort_cmp(b)).unwrap_or(Val::Null),
                "max" => vals.into_iter().max_by(|a, b| a.sort_cmp(b)).unwrap_or(Val::Null),
                "sum" | "avg" => {
                    if vals.is_empty() {
                        return Ok(Val::Null);
                    }
                    let n = vals.len();
                    let mut s = Dec { m: 0, s: 0 };
                    for v in &vals {
                        s = s.plus(num(v)?.unwrap()).ok_or("22003:numeric value out of range")?;
                    }
                    if name == "sum" { Val::Num(s) } else { Val::Num(s.divide(Dec { m: n as i128, s: 0 }, s.s.clamp(16, 20)).ok_or("22003:out of range")?) }
                }
                "bool_and" | "every" => Val::Bool(vals.iter().all(|v| v.truth() == Some(true))),
                "bool_or" => Val::Bool(vals.iter().any(|v| v.truth() == Some(true))),
                "string_agg" => {
                    let c = Ctx { sc: self.sc, row: group.first().map_or(&[][..], |r| r), group: None, params: self.params, session: self.session };
                    let sep = match args.get(1) {
                        Some(e) => c.eval(e)?.as_text().unwrap_or_default(),
                        None => String::new(),
                    };
                    if vals.is_empty() { Val::Null } else { Val::Text(vals.iter().filter_map(|v| v.as_text()).collect::<Vec<_>>().join(&sep)) }
                }
                _ => unreachable!(),
            });
        }
        if name == "array" {
            // ARRAY(SELECT ...): the values in the text form of an array.
            let Some(Expr::Sub(q)) = args.first() else { return Err("0A000:ARRAY[...] is not supported".into()) };
            let rs = self.sub(q)?;
            let items: Vec<String> = rs.rows.iter().map(|r| r.first().and_then(|v| v.as_text()).unwrap_or_else(|| "NULL".into())).collect();
            return Ok(Val::Text(format!("{{{}}}", items.join(","))));
        }
        let a: Vec<Val> = args.iter().map(|e| self.eval(e)).collect::<Result<_, _>>()?;
        if name == "any" {
            let (o, x, arr) = (a[0].as_text().unwrap_or_default(), &a[1], a[2].as_text().unwrap_or_default());
            if x.is_null() || a[2].is_null() {
                return Ok(Val::Null);
            }
            let items: Vec<Val> =
                arr.trim_matches(|c| c == '{' || c == '}').split(',').filter(|t| !t.is_empty()).map(|t| Val::Text(t.trim_matches('"').to_string())).collect();
            let hit = items.iter().any(|y| match (o.as_str(), x.compare(y)) {
                ("=", Some(Ordering::Equal)) => true,
                ("<>", Some(c)) => c != Ordering::Equal,
                ("<", Some(Ordering::Less)) | (">", Some(Ordering::Greater)) => true,
                ("<=", Some(c)) => c != Ordering::Greater,
                (">=", Some(c)) => c != Ordering::Less,
                _ => false,
            });
            return Ok(Val::Bool(hit));
        }
        if name == "array_to_string" {
            return Ok(match (a.first().and_then(|v| v.as_text()), a.get(1).and_then(|v| v.as_text())) {
                (Some(arr), Some(sep)) => {
                    Val::Text(arr.trim_matches(|c| c == '{' || c == '}').split(',').filter(|t| !t.is_empty()).collect::<Vec<_>>().join(&sep))
                }
                _ => Val::Null,
            });
        }
        let text = |i: usize| a.get(i).and_then(|v| v.as_text());
        let s = self.session;
        Ok(match name {
            "cosine_distance" => match a.as_slice() {
                [Val::Null, _] | [_, Val::Null] => Val::Null,
                [Val::Text(a), Val::Text(b)] => Val::Float(cosine_distance(a, b)?),
                _ => return Err("42883:cosine_distance takes two JSON vector strings".into()),
            },
            "upper" => text(0).map_or(Val::Null, |t| Val::Text(t.to_uppercase())),
            "lower" => text(0).map_or(Val::Null, |t| Val::Text(t.to_lowercase())),
            "trim" | "btrim" => text(0).map_or(Val::Null, |t| Val::Text(t.trim().into())),
            "rtrim" => text(0).map_or(Val::Null, |t| Val::Text(t.trim_end().into())),
            "ltrim" => text(0).map_or(Val::Null, |t| Val::Text(t.trim_start().into())),
            "length" | "char_length" | "character_length" => text(0).map_or(Val::Null, |t| Val::Int(t.chars().count() as i64)),
            "octet_length" => match a.first() {
                Some(Val::Bytes(b)) => Val::Int(b.len() as i64),
                _ => text(0).map_or(Val::Null, |t| Val::Int(t.len() as i64)),
            },
            "substr" | "substring" => match text(0) {
                None => Val::Null,
                Some(t) => {
                    let c: Vec<char> = t.chars().collect();
                    let from = a.get(1).and_then(|v| v.as_dec()).and_then(Dec::to_i64).unwrap_or(1);
                    let len = a.get(2).and_then(|v| v.as_dec()).and_then(Dec::to_i64);
                    let st = (from - 1).max(0) as usize;
                    let end = match len {
                        Some(l) => ((from - 1 + l).max(0) as usize).min(c.len()),
                        None => c.len(),
                    };
                    Val::Text(if st < end { c[st..end].iter().collect() } else { String::new() })
                }
            },
            "concat" => Val::Text(a.iter().filter_map(|v| v.as_text()).collect()),
            "coalesce" => a.into_iter().find(|v| !v.is_null()).unwrap_or(Val::Null),
            "nullif" => {
                if a.len() == 2 && a[0].compare(&a[1]) == Some(Ordering::Equal) {
                    Val::Null
                } else {
                    a.into_iter().next().unwrap_or(Val::Null)
                }
            }
            "abs" => match num(a.first().unwrap_or(&Val::Null))? {
                Some(d) => int_or_num(Dec { m: d.m.abs(), s: d.s }, matches!(a[0], Val::Int(_))),
                None => Val::Null,
            },
            "round" => match num(a.first().unwrap_or(&Val::Null))? {
                Some(d) => {
                    let sc = a.get(1).and_then(|v| v.as_dec()).and_then(Dec::to_i64).unwrap_or(0).max(0) as u32;
                    Val::Num(d.divide(Dec { m: 1, s: 0 }, sc).ok_or("22003:out of range")?)
                }
                None => Val::Null,
            },
            "version" => Val::Text(format!("PostgreSQL {} (OliviaDB SQL projection, read-only)", crate::server::SERVER_VERSION)),
            "current_database" | "current_catalog" => Val::Text(s.database.clone()),
            "current_schema" => Val::Text(s.search_path().first().cloned().unwrap_or_else(|| "public".into())),
            "current_user" | "session_user" | "user" => Val::Text(s.user.clone()),
            "pg_backend_pid" => Val::Int(s.pid as i64),
            "oliviadb_version" => Val::Int(s.now_version() as i64),
            "oliviadb_role" => Val::Text((s.node)().role),
            "oliviadb_position" => Val::Int(s.position() as i64),
            "current_setting" => Val::Text(s.show(&text(0).unwrap_or_default())?),
            "pg_table_is_visible" | "has_table_privilege" | "has_schema_privilege" => Val::Bool(true),
            "pg_get_userbyid" => Val::Text("oliviadb".into()),
            "pg_get_indexdef" | "pg_get_constraintdef" => match a.first().and_then(|v| v.as_dec()).and_then(Dec::to_i64) {
                Some(oid) if name == "pg_get_indexdef" => crate::pgcat::indexdef(s, oid as u32).map_or(Val::Null, Val::Text),
                Some(oid) => crate::pgcat::constraintdef(s, oid as u32).map_or(Val::Null, Val::Text),
                None => Val::Null,
            },
            "obj_description" | "col_description" | "shobj_description" | "pg_get_expr" | "pg_get_viewdef" | "pg_get_partkeydef" => Val::Null,
            "format_type" => match (a.first().and_then(|v| v.as_dec()).and_then(Dec::to_i64), a.get(1).and_then(|v| v.as_dec()).and_then(Dec::to_i64)) {
                (Some(oid), m) => Val::Text(crate::pgcat::format_type(oid as u32, m.unwrap_or(-1) as i32)),
                _ => Val::Null,
            },
            "now" | "current_timestamp" | "localtimestamp" | "statement_timestamp" | "transaction_timestamp" => Val::Text(now_text()),
            "current_date" => Val::Text(now_text()[..10].to_string()),
            n => return Err(format!("42883:function {n}() does not exist in the SQL projection")),
        })
    }
}

fn cosine_distance(a: &str, b: &str) -> Result<f64, String> {
    use oliviadb_core::json::Json;
    fn vector(s: &str) -> Result<Vec<f64>, String> {
        let bad = || "22023:expected a 1–2048 dimensional finite nonzero vector as JSON".to_string();
        if s.len() > 128 << 10 {
            return Err(bad());
        }
        let Ok(Json::Arr(xs)) = Json::parse_decimals(s) else { return Err(bad()) };
        if !(1..=2048).contains(&xs.len()) {
            return Err(bad());
        }
        let mut v = xs
            .iter()
            .map(|x| match x {
                Json::Int(i) => Some(*i as f64),
                Json::Num(s) => s.parse::<f64>().ok().filter(|n| n.is_finite()),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()
            .ok_or_else(bad)?;
        let scale = v.iter().fold(0.0f64, |m, x| m.max(x.abs()));
        if scale == 0.0 {
            return Err(bad());
        }
        for x in &mut v {
            *x /= scale;
        }
        let norm = v.iter().map(|x| x * x).sum::<f64>().sqrt();
        for x in &mut v {
            *x /= norm;
        }
        Ok(v)
    }
    let a = vector(a)?;
    let b = vector(b)?;
    if a.len() != b.len() {
        return Err("22023:cosine_distance: vectors must have equal dimension".into());
    }
    Ok(1.0 - a.iter().zip(b).map(|(x, y)| x * y).sum::<f64>().clamp(-1.0, 1.0))
}

fn vector_call(s: &Select) -> Option<(&Expr, &Option<String>)> {
    match s.items.as_slice() {
        [Item::Expr(expr @ Expr::Func(n, ..), alias)] if n == "vector_search" => Some((expr, alias)),
        _ => None,
    }
}

fn now_text() -> String {
    let d = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let (days, secs) = ((d.as_secs() / 86400) as i64, d.as_secs() % 86400);
    let (y, m, dd) = civil(days);
    format!("{y:04}-{m:02}-{dd:02} {:02}:{:02}:{:02}+00", secs / 3600, secs / 60 % 60, secs % 60)
}

/// Days since 1970-01-01 to (year, month, day), proleptic Gregorian.
pub fn civil(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// (year, month, day) to days since 1970-01-01.
pub fn days(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// A UTC timestamp `YYYY-MM-DD[ HH:MM[:SS[.ffffff]]]` as a store-clock source time:
/// microseconds since 1900-01-01 shifted left by 12 bits (the store clock's format: bit
/// 51 is one microsecond, as the capture log's times are written).
pub fn stck_of(ts: &str) -> Option<u64> {
    let ts = ts.trim().trim_end_matches('Z').trim_end_matches("+00");
    let (date, time) = ts.split_once([' ', 'T']).unwrap_or((ts, "00:00:00"));
    let mut d = date.split('-');
    let (y, m, dd): (i64, u32, u32) = (d.next()?.parse().ok()?, d.next()?.parse().ok()?, d.next()?.parse().ok()?);
    let (hms, frac) = time.split_once('.').unwrap_or((time, ""));
    let mut t = hms.split(':');
    let (h, mi, s): (u64, u64, u64) = (t.next()?.parse().ok()?, t.next().unwrap_or("0").parse().ok()?, t.next().unwrap_or("0").parse().ok()?);
    let micros: u64 = if frac.is_empty() { 0 } else { format!("{:0<6}", &frac[..frac.len().min(6)]).parse().ok()? };
    let days1900 = days(y, m, dd) - days(1900, 1, 1);
    if days1900 < 0 || m == 0 || m > 12 || dd == 0 || dd > 31 || h > 23 || mi > 59 || s > 60 {
        return None;
    }
    let us = (days1900 as u64 * 86400 + h * 3600 + mi * 60 + s) * 1_000_000 + micros;
    Some(us << 12)
}

/// A store-clock time as Unix milliseconds.
pub fn stck_millis(t: u64) -> i64 {
    ((t >> 12) / 1000) as i64 - (days(1970, 1, 1) - days(1900, 1, 1)) * 86_400_000
}

impl Session {
    /// A session of a single node for `user` under an agent PSB (tests and embedding).
    pub fn open(
        src: Arc<ReplicaSource>,
        psb: &oliviadb_dli_view::agentpsb::AgentPsb,
        attrs: HashMap<String, String>,
        limits: Limits,
        key: [u8; 32],
    ) -> Result<Session, String> {
        let (tables, data) = crate::data::dli_session(src, psb, attrs, key, None)?;
        Ok(Session::with_data(tables, data, limits))
    }

    /// A session of a single node over any source's tables and data.
    pub fn with_data(tables: Vec<Table>, data: Box<dyn Data>, limits: Limits) -> Session {
        Session {
            data,
            tables,
            vars: HashMap::new(),
            limits,
            user: "oliviadb".into(),
            database: "oliviadb".into(),
            node: Arc::new(|| NodeInfo { role: "single".into() }),
            cancel: Arc::new(AtomicBool::new(false)),
            pid: 1,
            in_txn: false,
            failed: false,
            last_read: Cell::new(0),
        }
    }

    /// Whether the session's statements may write (docs/sql.md, "Writes as DL/I calls").
    pub fn writes(&self) -> bool {
        self.data.writes()
    }

    /// Parse a statement as this session takes it (writes when its source takes them).
    pub fn parse(&self, q: &str) -> Result<Stmt, String> {
        crate::sql::parse_writes(q, self.writes())
    }

    /// The transaction status of ReadyForQuery: idle, in a block, or in a failed block.
    pub fn txn_status(&self) -> u8 {
        if self.failed {
            b'E'
        } else if self.in_txn {
            b'T'
        } else {
            b'I'
        }
    }

    /// Parse and run one statement; its rows (a command gives none).
    pub fn query(&mut self, q: &str) -> Result<ResultSet, String> {
        let st = self.parse(q)?;
        match self.run(&st, &[])? {
            Outcome::Rows(rs) => Ok(rs),
            Outcome::Command(tag) => Ok(ResultSet { cols: vec![], rows: vec![], tag }),
        }
    }

    pub fn search_path(&self) -> Vec<String> {
        match self.vars.get("search_path") {
            Some(p) => p.split(',').map(|s| s.trim().trim_matches('"').to_string()).filter(|s| !s.is_empty() && s != "$user").collect(),
            None => {
                let mut s: Vec<String> = self.tables.iter().map(|t| t.schema.clone()).collect();
                s.dedup();
                s
            }
        }
    }

    pub fn now_version(&self) -> u64 {
        self.data.now_version()
    }

    /// The source time of the newest change applied (0: none).
    pub fn position(&self) -> u64 {
        self.data.position()
    }

    pub fn show(&self, name: &str) -> Result<String, String> {
        let n = name.to_ascii_lowercase();
        if let Some(v) = self.vars.get(&n) {
            return Ok(v.clone());
        }
        Ok(match n.as_str() {
            "server_version" => crate::server::SERVER_VERSION.into(),
            "server_version_num" => "160000".into(),
            "server_encoding" | "client_encoding" => "UTF8".into(),
            "standard_conforming_strings" | "integer_datetimes" => "on".into(),
            "transaction_read_only" | "default_transaction_read_only" => (if self.writes() { "off" } else { "on" }).into(),
            "transaction_isolation" | "default_transaction_isolation" => "read committed".into(),
            "datestyle" => "ISO, MDY".into(),
            "timezone" => "UTC".into(),
            "intervalstyle" => "postgres".into(),
            "max_identifier_length" => "63".into(),
            "max_index_keys" => "32".into(),
            "search_path" => self.search_path().join(", "),
            "statement_timeout" => self.limits.timeout_ms.unwrap_or(0).to_string(),
            "is_superuser" => "off".into(),
            "oliviadb.role" => (self.node)().role,
            "oliviadb.version" => self.now_version().to_string(),
            "oliviadb.position" => self.position().to_string(),
            "oliviadb.lag_ms" => match self.position() {
                0 => "unknown".into(),
                p => {
                    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as i64;
                    (now - stck_millis(p)).max(0).to_string()
                }
            },
            "oliviadb.as_of" => "now".into(),
            "oliviadb.scan_rows" => self.limits.scan_rows.map_or("unlimited".into(), |n| n.to_string()),
            _ => return Err(format!("42704:unrecognized configuration parameter \"{name}\"")),
        })
    }

    /// Run one parsed statement with its parameters. A write outside a transaction block is
    /// its own unit of work; in a block (BEGIN ... COMMIT) the block is one, and an error
    /// backs it out and fails the block until ROLLBACK or COMMIT (PostgreSQL 16 documentation,
    /// 3.4 "Transactions"; SQLSTATE 25P02 in_failed_sql_transaction, Appendix A).
    pub fn run(&mut self, st: &Stmt, params: &[Val]) -> Result<Outcome, String> {
        if self.failed && !matches!(st, Stmt::Commit | Stmt::Rollback | Stmt::Empty) {
            return Err("25P02:current transaction is aborted, commands ignored until end of transaction block".into());
        }
        let write = matches!(st, Stmt::Insert(_) | Stmt::Update(_) | Stmt::Delete(_));
        let r = self.run_one(st, params);
        match (&r, self.in_txn) {
            (Err(_), true) => {
                self.failed = true;
                let _ = self.data.end_unit(false);
            }
            (Err(_), false) if write => {
                let _ = self.data.end_unit(false);
            }
            (Ok(_), false) if write => self.data.end_unit(true)?,
            _ => {}
        }
        r
    }

    fn run_one(&mut self, st: &Stmt, params: &[Val]) -> Result<Outcome, String> {
        match st {
            Stmt::Empty => Ok(Outcome::Command(String::new())),
            Stmt::Begin => {
                self.in_txn = true;
                Ok(Outcome::Command("BEGIN".into()))
            }
            Stmt::Commit => {
                let failed = std::mem::take(&mut self.failed);
                self.in_txn = false;
                if failed {
                    // PostgreSQL answers COMMIT of a failed block with ROLLBACK.
                    self.data.end_unit(false)?;
                    return Ok(Outcome::Command("ROLLBACK".into()));
                }
                self.data.end_unit(true)?;
                Ok(Outcome::Command("COMMIT".into()))
            }
            Stmt::Rollback => {
                self.failed = false;
                self.in_txn = false;
                self.data.end_unit(false)?;
                Ok(Outcome::Command("ROLLBACK".into()))
            }
            Stmt::Insert(i) => self.insert(i, params),
            Stmt::Update(u) => self.update(u, params),
            Stmt::Delete(d) => self.delete(d, params),
            Stmt::Ignored(t) => Ok(Outcome::Command(t.clone())),
            Stmt::Set(name, v) => {
                let n = name.to_ascii_lowercase();
                match (n.as_str(), v) {
                    ("oliviadb.as_of", Some(v)) => {
                        let a = parse_as_of(v)?;
                        self.version_of(&a, None)?;
                        self.vars.insert(n, v.clone());
                    }
                    ("transaction_read_only" | "default_transaction_read_only", Some(v))
                        if !self.writes() && !matches!(v.to_ascii_lowercase().as_str(), "on" | "true" | "1") =>
                    {
                        return Err("25006:the SQL projection is read-only".into());
                    }
                    ("statement_timeout", Some(v)) => {
                        let ms: u64 = v
                            .trim_matches('\'')
                            .trim_end_matches("ms")
                            .trim()
                            .parse()
                            .map_err(|_| format!("22023:invalid value for statement_timeout: {v}"))?;
                        self.vars.insert(n, ms.to_string());
                    }
                    (_, Some(v)) => {
                        self.vars.insert(n, v.trim_matches('\'').to_string());
                    }
                    (_, None) => {
                        self.vars.remove(&n);
                    }
                }
                Ok(Outcome::Command("SET".into()))
            }
            Stmt::Show(name) => {
                let v = self.show(name)?;
                Ok(Outcome::Rows(ResultSet { cols: vec![(name.to_ascii_lowercase(), SqlType::Text)], rows: vec![vec![Val::Text(v)]], tag: "SHOW".into() }))
            }
            Stmt::Explain(s) => {
                let lines = self.explain(s, params)?;
                Ok(Outcome::Rows(ResultSet {
                    cols: vec![("QUERY PLAN".into(), SqlType::Text)],
                    rows: lines.into_iter().map(|l| vec![Val::Text(l)]).collect(),
                    tag: "EXPLAIN".into(),
                }))
            }
            Stmt::Select(s) => {
                // Checks per statement of the source (a profile's quota and consistency).
                if let Some(result) = self.vector_select(s, params, false) {
                    return result.map(Outcome::Rows);
                }
                self.data.begin(self.as_of(s)?.is_some())?;
                let rs = self.select(s, params)?;
                Ok(Outcome::Rows(rs))
            }
        }
    }

    /// The base table a write names.
    fn write_table(&self, schema: &Option<String>, name: &str) -> Result<Table, String> {
        let fi = FromItem { schema: schema.clone(), name: name.to_string(), alias: None, join: None, sub: None };
        match self.find_table(&fi)? {
            Some(i) => Ok(self.tables[i].clone()),
            None => Err(format!("42P01:relation \"{}{name}\" does not exist", schema.as_ref().map(|s| format!("{s}.")).unwrap_or_default())),
        }
    }

    fn column_ix(t: &Table, c: &str) -> Result<usize, String> {
        t.columns.iter().position(|x| x.name == *c).ok_or_else(|| format!("42703:column \"{c}\" of relation \"{}\" does not exist", t.name))
    }

    fn plain_select(items: Vec<Item>, from: Vec<FromItem>, where_: Option<Expr>) -> Select {
        Select { distinct: false, items, from, where_, group_by: vec![], having: None, order: vec![], limit: None, offset: None, as_of: None }
    }

    /// INSERT ... VALUES: each row an ISRT (docs/sql.md, "Writes as DL/I calls").
    fn insert(&mut self, i: &crate::sql::Insert, params: &[Val]) -> Result<Outcome, String> {
        let t = self.write_table(&i.schema, &i.name)?;
        let cols: Vec<usize> = if i.cols.is_empty() {
            (0..t.columns.len()).filter(|&c| !matches!(t.columns[c].src, crate::model::ColSrc::Seq(_))).collect()
        } else {
            i.cols.iter().map(|c| Self::column_ix(&t, c)).collect::<Result<_, _>>()?
        };
        for (k, c) in cols.iter().enumerate() {
            if cols[..k].contains(c) {
                return Err(format!("42701:column \"{}\" specified more than once", t.columns[*c].name));
            }
        }
        self.data.check_write(&t, WriteOp::Insert, &cols)?;
        let mut n = 0u64;
        for r in &i.rows {
            if r.len() != cols.len() {
                return Err(format!("42601:INSERT has {} expressions than target columns", if r.len() > cols.len() { "more" } else { "fewer" }));
            }
            let rs = self.select(&Self::plain_select(r.iter().map(|e| Item::Expr(e.clone(), None)).collect(), vec![], None), params)?;
            let got = rs.rows.into_iter().next().ok_or("XX000:no values")?;
            let mut vals = vec![None; t.columns.len()];
            for (k, &c) in cols.iter().enumerate() {
                vals[c] = Some(got[k].clone());
            }
            self.data.insert(&t, &vals)?;
            n += 1;
        }
        Ok(Outcome::Command(format!("INSERT 0 {n}")))
    }

    /// The rows a write reads: every column of `t`, then `extra` expressions, under `where_`.
    fn targets(
        &self,
        t: &Table,
        schema: &Option<String>,
        alias: &Option<String>,
        extra: Vec<Expr>,
        where_: &Option<Expr>,
        params: &[Val],
    ) -> Result<Vec<Vec<Val>>, String> {
        let a = alias.clone().unwrap_or_else(|| t.name.clone());
        let mut items: Vec<Item> = t.columns.iter().map(|c| Item::Expr(Expr::Col(Some(a.clone()), c.name.clone()), None)).collect();
        items.extend(extra.into_iter().map(|e| Item::Expr(e, None)));
        let from = vec![FromItem { schema: schema.clone().or_else(|| Some(t.schema.clone())), name: t.name.clone(), alias: Some(a), join: None, sub: None }];
        let sel = Self::plain_select(items, from, where_.clone());
        // Checks per statement, as for a SELECT; whether it reads an older version.
        self.data.begin(self.as_of(&sel)?.is_some())?;
        Ok(self.select(&sel, params)?.rows)
    }

    /// UPDATE: each row read a GHU and a REPL.
    fn update(&mut self, u: &crate::sql::Update, params: &[Val]) -> Result<Outcome, String> {
        let t = self.write_table(&u.schema, &u.name)?;
        let cols: Vec<usize> = u.sets.iter().map(|(c, _)| Self::column_ix(&t, c)).collect::<Result<_, _>>()?;
        for (k, c) in cols.iter().enumerate() {
            if cols[..k].contains(c) {
                return Err(format!("42601:multiple assignments to same column \"{}\"", t.columns[*c].name));
            }
        }
        self.data.check_write(&t, WriteOp::Update, &cols)?;
        let n = t.columns.len();
        let rows = self.targets(&t, &u.schema, &u.alias, u.sets.iter().map(|(_, e)| e.clone()).collect(), &u.where_, params)?;
        for r in &rows {
            let set: Vec<(usize, Val)> = cols.iter().enumerate().map(|(k, &c)| (c, r[n + k].clone())).collect();
            self.data.update(&t, &r[..n], &set)?;
        }
        Ok(Outcome::Command(format!("UPDATE {}", rows.len())))
    }

    /// DELETE: each row read a GHU and a DLET (its dependents go with it).
    fn delete(&mut self, d: &crate::sql::Delete, params: &[Val]) -> Result<Outcome, String> {
        let t = self.write_table(&d.schema, &d.name)?;
        self.data.check_write(&t, WriteOp::Delete, &[])?;
        let rows = self.targets(&t, &d.schema, &d.alias, vec![], &d.where_, params)?;
        let mut n = 0;
        for r in &rows {
            self.data.delete(&t, r)?;
            n += 1;
        }
        Ok(Outcome::Command(format!("DELETE {n}")))
    }

    /// The version a read as of `a` uses (for the database `dbd` when it is a source
    /// time).
    fn version_of(&self, a: &AsOf, dbd: Option<&str>) -> Result<u64, String> {
        self.data.version_of(a, dbd)
    }

    fn as_of(&self, s: &Select) -> Result<Option<AsOf>, String> {
        Ok(match &s.as_of {
            Some(a) => Some(a.clone()),
            None => match self.vars.get("oliviadb.as_of") {
                Some(v) => Some(parse_as_of(v)?),
                None => None,
            },
        })
    }

    fn find_table(&self, fi: &FromItem) -> Result<Option<usize>, String> {
        let cands: Vec<usize> =
            self.tables.iter().enumerate().filter(|(_, t)| t.name == fi.name && fi.schema.as_ref().is_none_or(|s| *s == t.schema)).map(|(i, _)| i).collect();
        Ok(match cands.len() {
            0 => None,
            1 => Some(cands[0]),
            _ => {
                let sp = self.search_path();
                sp.iter().find_map(|s| cands.iter().copied().find(|&i| self.tables[i].schema == *s)).or(Some(cands[0]))
            }
        })
    }

    fn bind(&self, s: &Select, params: &[Val]) -> Result<Scope, String> {
        let mut srcs = vec![];
        let mut off = 0;
        for fi in &s.from {
            let kind = fi.join.as_ref().map_or(JoinKind::Inner, |j| j.0);
            let qual = fi.alias.clone().unwrap_or_else(|| fi.name.clone());
            if srcs.iter().any(|b: &Bound| b.qual == qual) {
                return Err(format!("42712:table name \"{qual}\" specified more than once"));
            }
            let (source, cols) = if let Some(q) = &fi.sub {
                let rs = self.select(q, params)?;
                let cols = rs.cols.clone();
                (Source::Virtual((rs.cols, rs.rows)), cols)
            } else if let Some(ti) = self.find_table(fi)? {
                (Source::User(ti), self.tables[ti].columns.iter().map(|c| (c.name.clone(), c.ty)).collect())
            } else if let Some(v) = crate::pgcat::virtual_table(self, fi.schema.as_deref(), &fi.name) {
                let cols = v.0.clone();
                (Source::Virtual(v), cols)
            } else {
                let n = match &fi.schema {
                    Some(sc) => format!("{sc}.{}", fi.name),
                    None => fi.name.clone(),
                };
                return Err(format!("42P01:relation \"{n}\" does not exist"));
            };
            let w = cols.len();
            srcs.push(Bound { qual, source, cols, offset: off, kind });
            off += w;
        }
        Ok(Scope { srcs, width: off })
    }

    /// Per source: (match conditions of a LEFT join, filters applied to its output).
    #[allow(clippy::type_complexity)]
    fn place(&self, s: &Select, sc: &Scope) -> Result<(Vec<Vec<Expr>>, Vec<Vec<Expr>>), String> {
        let n = sc.srcs.len().max(1);
        let mut on: Vec<Vec<Expr>> = vec![vec![]; n];
        let mut post: Vec<Vec<Expr>> = vec![vec![]; n];
        let place_post = |e: Expr, post: &mut Vec<Vec<Expr>>| -> Result<(), String> {
            let mut r = vec![];
            refs(&e, sc, &mut r)?;
            post[r.into_iter().max().unwrap_or(0)].push(e);
            Ok(())
        };
        for (i, fi) in s.from.iter().enumerate() {
            if let Some((k, Some(e))) = &fi.join {
                let mut cs = vec![];
                conjuncts(e.clone(), &mut cs);
                for c in cs {
                    let mut r = vec![];
                    refs(&c, sc, &mut r)?;
                    if r.iter().any(|&x| x > i) {
                        return Err("42P01:a JOIN ... ON condition refers to a table joined later".into());
                    }
                    if *k == JoinKind::Left {
                        on[i].push(c);
                    } else {
                        place_post(c, &mut post)?;
                    }
                }
            }
        }
        if let Some(w) = &s.where_ {
            let mut cs = vec![];
            conjuncts(w.clone(), &mut cs);
            for c in cs {
                if has_agg(&c) {
                    return Err("42803:aggregate functions are not allowed in WHERE".into());
                }
                place_post(c, &mut post)?;
            }
        }
        Ok((on, post))
    }

    /// Key constraints of user table source `i` from conditions `conds`: per column slot
    /// of the table, an expression that depends only on earlier sources.
    fn key_exprs(&self, sc: &Scope, i: usize, conds: &[Expr]) -> Result<HashMap<usize, Expr>, String> {
        let mut out = HashMap::new();
        for c in conds {
            let Expr::Bin(o, a, b) = c else { continue };
            if o != "=" {
                continue;
            }
            for (x, y) in [(a, b), (b, a)] {
                let Expr::Col(q, n) = &**x else { continue };
                let Ok((si, slot)) = sc.resolve(q, n) else { continue };
                if si != i {
                    continue;
                }
                let mut r = vec![];
                refs(y, sc, &mut r)?;
                if r.iter().all(|&s| s < i) && !has_agg(y) {
                    out.insert(slot - sc.srcs[i].offset, (**y).clone());
                }
            }
        }
        Ok(out)
    }

    /// The fixed key prefix of a table for key expressions (values evaluated by `val`).
    fn fixed(&self, t: &Table, keys: &HashMap<usize, Expr>, val: &mut dyn FnMut(&Expr) -> Result<Val, String>) -> Result<Option<Vec<Fixed>>, String> {
        let mut out = vec![];
        for lvl in 0..t.path.len() {
            // A level is fixed by all its key parts, each shown plainly to the session.
            let kcs: Vec<usize> = t.key_cols(lvl).into_iter().filter(|&c| t.columns[c].plain()).collect();
            let qc = t.seq_col(lvl);
            let parts = t.key_parts[lvl];
            let key = if parts == 0 {
                None
            } else if kcs.len() == parts && kcs.iter().all(|c| keys.contains_key(c)) {
                let mut vs = vec![];
                for c in &kcs {
                    match val(&keys[c])? {
                        Val::Null => return Ok(None),
                        v => vs.push(v.as_text().unwrap_or_default()),
                    }
                }
                Some(vs)
            } else {
                break;
            };
            let nth = match qc.and_then(|c| keys.get(&c)) {
                Some(e) => match val(e)?.as_dec().and_then(Dec::to_i64) {
                    Some(n) if n >= 1 => Some(n as u32),
                    _ => return Ok(None),
                },
                None => None,
            };
            if !t.keyed[lvl] && nth.is_none() {
                break;
            }
            out.push(Fixed { key, nth });
            if !t.unique[lvl] && nth.is_none() {
                break;
            }
        }
        Ok(Some(out))
    }

    /// What the conditions on source `i` tell the data about the rows it will be asked for
    /// beyond the fixed key prefix (see [`Hint`]).
    #[allow(clippy::too_many_arguments)]
    fn hint(
        &self,
        sc: &Scope,
        i: usize,
        t: &Table,
        fixed: &[Fixed],
        keys: &HashMap<usize, Expr>,
        conds: &[Expr],
        want: Option<usize>,
        val: &mut dyn FnMut(&Expr) -> Result<Val, String>,
    ) -> Hint {
        let mut h = Hint { want, ..Hint::default() };
        let mut cols: Vec<usize> = keys.keys().copied().filter(|&c| t.columns[c].plain() && ordered_type(&t.columns[c].ty)).collect();
        cols.sort();
        for c in cols {
            if let Ok(v) = val(&keys[&c])
                && !v.is_null()
                && let Some(x) = v.as_text()
            {
                h.eq.push((c, x));
            }
        }
        // A bound on the key column of the first level the fixed prefix leaves open.
        let l = fixed.len();
        let prefix_ok = fixed.iter().enumerate().all(|(lv, f)| f.key.is_some() && (t.unique[lv] || f.nth.is_some()));
        if !prefix_ok || l >= t.path.len() || t.key_parts[l] != 1 {
            return h;
        }
        let kcs = t.key_cols(l);
        let [kc] = kcs[..] else { return h };
        if !t.columns[kc].plain() || !ordered_type(&t.columns[kc].ty) {
            return h;
        }
        for c in conds {
            let Expr::Bin(o, a, b) = c else { continue };
            let (col, other, inclusive) = match (o.as_str(), &**a, &**b) {
                (">", Expr::Col(..), _) => (&**a, &**b, false),
                (">=", Expr::Col(..), _) => (&**a, &**b, true),
                ("<", _, Expr::Col(..)) => (&**b, &**a, false),
                ("<=", _, Expr::Col(..)) => (&**b, &**a, true),
                _ => continue,
            };
            let Expr::Col(q, n) = col else { continue };
            let Ok((si, slot)) = sc.resolve(q, n) else { continue };
            if si != i || slot - sc.srcs[i].offset != kc {
                continue;
            }
            let mut r = vec![];
            if refs(other, sc, &mut r).is_err() || !r.iter().all(|&s| s < i) || has_agg(other) {
                continue;
            }
            if let Ok(v) = val(other)
                && !v.is_null()
                && let Some(text) = v.as_text()
            {
                h.lower = Some(Lower { col: kc, text, inclusive });
                break;
            }
        }
        h
    }

    /// Whether a one-table statement's ORDER BY is the order its rows come in from a data
    /// source that reads in key order: ascending key columns (text, integers), from the
    /// first one that no equality fixes, in the order of the key. Its first rows are then
    /// the first rows read.
    fn ordered_by_key(&self, s: &Select, sc: &Scope, post: &[Vec<Expr>]) -> bool {
        let [b] = &sc.srcs[..] else { return false };
        let Source::User(ti) = &b.source else { return false };
        let t = &self.tables[*ti];
        if !self.data.key_ordered() || s.order.is_empty() || t.kind != TableKind::Base {
            return false;
        }
        let Ok(keys) = self.key_exprs(sc, 0, &post[0]) else { return false };
        // The key columns in key order; a level whose key a column does not show ends it.
        let mut seq: Vec<usize> = vec![];
        for lvl in 0..t.path.len() {
            let cols = t.key_cols(lvl);
            if cols.len() != t.key_parts[lvl] {
                break;
            }
            seq.extend(cols);
        }
        let mut want = vec![];
        for (e, desc) in &s.order {
            let Expr::Col(q, n) = e else { return false };
            let Ok((0, slot)) = sc.resolve(q, n) else { return false };
            if *desc {
                return false;
            }
            want.push(slot - b.offset);
        }
        let skip = seq.iter().take_while(|c| keys.contains_key(c) && !want.contains(c)).count();
        let rest = &seq[skip..];
        want.len() <= rest.len() && rest[..want.len()] == want[..] && want.iter().all(|&c| t.columns[c].plain() && ordered_type(&t.columns[c].ty))
    }

    fn budget(&self) -> Budget {
        let set: Option<u64> = self.vars.get("statement_timeout").and_then(|v| v.parse().ok()).filter(|&v| v > 0);
        let ms = match (self.limits.timeout_ms, set) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        Budget {
            deadline: ms.map(|m| Instant::now() + Duration::from_millis(m)),
            scan_limit: self.limits.scan_rows,
            scanned: Cell::new(0),
            cancel: self.cancel.clone(),
            read: Cell::new(0),
        }
    }

    /// The rows of the joined sources that pass the conditions (scope rows), at most
    /// `stop` of them when given.
    #[allow(clippy::too_many_arguments)]
    fn rows(
        &self,
        sc: &Scope,
        on: &[Vec<Expr>],
        post: &[Vec<Expr>],
        versions: &[u64],
        params: &[Val],
        stop: Option<usize>,
        budget: &Budget,
    ) -> Result<Vec<Vec<Val>>, String> {
        let mut out = vec![];
        let mut row = vec![Val::Null; sc.width];
        if sc.srcs.is_empty() {
            let c = Ctx { sc, row: &row, group: None, params, session: self };
            for e in &post[0] {
                if c.eval(e)?.truth() != Some(true) {
                    return Ok(out);
                }
            }
            out.push(row);
            return Ok(out);
        }
        let mut lv = Levels { s: self, sc, on, post, versions, params, stop, budget, out: &mut out };
        lv.level(0, &mut row)?;
        Ok(out)
    }

    fn versions(&self, s: &Select, sc: &Scope) -> Result<(Vec<u64>, String), String> {
        let a = self.as_of(s)?;
        let now = self.now_version();
        let mut out = vec![];
        for b in &sc.srcs {
            let v = match (&a, &b.source) {
                (Some(a), Source::User(ti)) => self.version_of(a, Some(&self.tables[*ti].dbd))?,
                (Some(AsOf::Version(v)), _) => *v,
                _ => now,
            };
            out.push(v);
        }
        let desc = if let Some(a) = &a {
            match a {
                AsOf::Version(v) => format!("as of version {v}"),
                AsOf::Source(t) => format!("as of source time {t} (version {})", out.first().copied().unwrap_or(now)),
                AsOf::Timestamp(ts) => format!("as of {ts} UTC (version {})", out.first().copied().unwrap_or(now)),
            }
        } else {
            format!("current version {now}")
        };
        if out.is_empty() {
            out.push(now);
        }
        Ok((out, desc))
    }

    /// Recognize the top-level SQL vector request; never run it from an expression or subquery.
    pub(crate) fn vector_select(&self, s: &Select, params: &[Val], describe: bool) -> Option<Result<ResultSet, String>> {
        let (Expr::Func(_, args, distinct, star), alias) = vector_call(s)? else { unreachable!() };
        Some((|| {
            if args.len() != 2 || *distinct || *star {
                return Err("42883:vector_search takes an index name and a JSON request string".into());
            }
            if self.in_txn
                || s.distinct
                || !s.from.is_empty()
                || s.where_.is_some()
                || !s.group_by.is_empty()
                || s.having.is_some()
                || !s.order.is_empty()
                || s.offset.is_some()
                || self.as_of(s)?.is_some()
            {
                return Err("0A000:vector_search must be the only expression of a standalone SELECT, without AS OF or other clauses".into());
            }
            let cols = vec![(alias.clone().unwrap_or_else(|| "vector_search".into()), SqlType::Text)];
            if describe || s.limit == Some(Expr::Lit(Val::Int(0))) {
                return Ok(ResultSet { cols, rows: vec![], tag: "SELECT 0".into() });
            }
            if s.limit.is_some() {
                return Err("0A000:set vector search limit in its JSON request".into());
            }
            let sc = Scope { srcs: vec![], width: 0 };
            let ctx = Ctx { sc: &sc, row: &[], group: None, params, session: self };
            let (Val::Text(name), Val::Text(body)) = (ctx.eval(&args[0])?, ctx.eval(&args[1])?) else {
                return Err("22023:vector_search expects two text arguments".into());
            };
            let budget = self.budget();
            let response = self.data.vector_search(&name, &body, &budget);
            self.last_read.set(budget.read.get());
            Ok(ResultSet { cols, rows: vec![vec![Val::Text(response?)]], tag: "SELECT 1".into() })
        })())
    }

    pub fn select(&self, s: &Select, params: &[Val]) -> Result<ResultSet, String> {
        let sc = self.bind(s, params)?;
        let (on, post) = self.place(s, &sc)?;
        let (versions, _) = self.versions(s, &sc)?;
        let budget = self.budget();
        // Output columns.
        let mut out_exprs: Vec<(String, Expr)> = vec![];
        for it in &s.items {
            match it {
                Item::Star(q) => {
                    let mut any = false;
                    for b in &sc.srcs {
                        if q.as_ref().is_some_and(|q| *q != b.qual) {
                            continue;
                        }
                        any = true;
                        for (n, _) in &b.cols {
                            out_exprs.push((n.clone(), Expr::Col(Some(b.qual.clone()), n.clone())));
                        }
                    }
                    if !any {
                        return Err(match q {
                            Some(q) => format!("42P01:missing FROM-clause entry for table \"{q}\""),
                            None => "42601:SELECT * with no tables specified is not valid".into(),
                        });
                    }
                }
                Item::Expr(e, alias) => out_exprs.push((alias.clone().unwrap_or_else(|| default_name(e)), e.clone())),
            }
        }
        let aggregate = !s.group_by.is_empty() || out_exprs.iter().any(|(_, e)| has_agg(e)) || s.having.is_some();
        let lim = |e: &Option<Expr>| -> Result<Option<usize>, String> {
            match e {
                None => Ok(None),
                Some(e) => {
                    let v = Ctx { sc: &sc, row: &[], group: None, params, session: self }.eval(e)?;
                    match v {
                        Val::Null => Ok(None),
                        v => v
                            .as_dec()
                            .and_then(Dec::to_i64)
                            .filter(|&n| n >= 0)
                            .map(|n| Some(n as usize))
                            .ok_or_else(|| "22023:LIMIT and OFFSET take a non-negative integer".to_string()),
                    }
                }
            }
        };
        let (limit, offset) = (lim(&s.limit)?, lim(&s.offset)?.unwrap_or(0));
        let first_rows = !aggregate && !s.distinct && (s.order.is_empty() || self.ordered_by_key(s, &sc, &post));
        let stop = if first_rows { limit.map(|l| l + offset) } else { None };
        let rows = if stop == Some(0) { vec![] } else { self.rows(&sc, &on, &post, &versions, params, stop, &budget)? };
        self.last_read.set(budget.read.get());
        // Groups: every row its own, or by the GROUP BY values.
        let groups: Vec<Vec<Vec<Val>>> = if aggregate {
            let mut g: Vec<(Vec<Val>, Vec<Vec<Val>>)> = vec![];
            let mut ix: HashMap<String, usize> = HashMap::new();
            for r in rows {
                let c = Ctx { sc: &sc, row: &r, group: None, params, session: self };
                let k: Vec<Val> = s.group_by.iter().map(|e| self.group_expr(e, &out_exprs, &c)).collect::<Result<_, _>>()?;
                let ks = format!("{k:?}");
                match ix.get(&ks) {
                    Some(&i) => g[i].1.push(r),
                    None => {
                        ix.insert(ks, g.len());
                        g.push((k, vec![r]));
                    }
                }
            }
            if g.is_empty() && s.group_by.is_empty() {
                g.push((vec![], vec![]));
            }
            g.into_iter().map(|x| x.1).collect()
        } else {
            rows.into_iter().map(|r| vec![r]).collect()
        };
        // row_number() OVER (...) in the select list: numbered within each partition in
        // the window's order.
        let mut windows: HashMap<usize, Vec<i64>> = HashMap::new();
        for (j, (_, e)) in out_exprs.iter().enumerate() {
            let Expr::RowNumber(part, order) = e else { continue };
            if aggregate {
                return Err("0A000:window functions together with GROUP BY or aggregates are not supported".into());
            }
            let mut keyed: Vec<(Vec<Val>, Vec<Val>, usize)> = vec![];
            for (gi, g) in groups.iter().enumerate() {
                let c = Ctx { sc: &sc, row: &g[0], group: None, params, session: self };
                let p: Vec<Val> = part.iter().map(|x| c.eval(x)).collect::<Result<_, _>>()?;
                let o: Vec<Val> = order.iter().map(|x| c.eval(&x.0)).collect::<Result<_, _>>()?;
                keyed.push((p, o, gi));
            }
            keyed.sort_by(|a, b| {
                for (x, y) in a.0.iter().zip(&b.0) {
                    let o = x.sort_cmp(y);
                    if o != Ordering::Equal {
                        return o;
                    }
                }
                for (k, (x, y)) in a.1.iter().zip(&b.1).enumerate() {
                    let o = x.sort_cmp(y);
                    let o = if order[k].1 { o.reverse() } else { o };
                    if o != Ordering::Equal {
                        return o;
                    }
                }
                a.2.cmp(&b.2)
            });
            let mut nums = vec![0i64; groups.len()];
            let mut prev: Option<&Vec<Val>> = None;
            let mut n = 0;
            for (p, _, gi) in &keyed {
                n = if prev.is_some_and(|q| q.iter().zip(p).all(|(a, b)| a.sort_cmp(b) == Ordering::Equal)) { n + 1 } else { 1 };
                nums[*gi] = n;
                prev = Some(p);
            }
            windows.insert(j, nums);
        }
        let mut result: Vec<(Vec<Val>, Vec<Val>)> = vec![];
        let empty = vec![Val::Null; sc.width];
        for (gi, g) in groups.iter().enumerate() {
            let first = g.first().unwrap_or(&empty);
            let c = Ctx { sc: &sc, row: first, group: if aggregate { Some(g) } else { None }, params, session: self };
            if let Some(h) = &s.having
                && c.eval(h)?.truth() != Some(true)
            {
                continue;
            }
            let vals: Vec<Val> = out_exprs
                .iter()
                .enumerate()
                .map(|(j, (_, e))| match windows.get(&j) {
                    Some(w) => Ok(Val::Int(w[gi])),
                    None => c.eval(e),
                })
                .collect::<Result<_, _>>()?;
            let mut keys = vec![];
            for (e, _) in &s.order {
                keys.push(match e {
                    Expr::Lit(Val::Int(n)) => {
                        vals.get((*n as usize).wrapping_sub(1)).cloned().ok_or_else(|| format!("42P10:ORDER BY position {n} is not in select list"))?
                    }
                    Expr::Col(None, n) if out_exprs.iter().any(|(a, _)| a == n) && sc.resolve(&None, n).is_err() => {
                        vals[out_exprs.iter().position(|(a, _)| a == n).unwrap()].clone()
                    }
                    e => c.eval(e)?,
                });
            }
            result.push((vals, keys));
        }
        if s.distinct {
            let mut seen = std::collections::HashSet::new();
            result.retain(|(v, _)| seen.insert(format!("{v:?}")));
        }
        if !s.order.is_empty() {
            result.sort_by(|a, b| {
                for (i, (_, desc)) in s.order.iter().enumerate() {
                    let o = a.1[i].sort_cmp(&b.1[i]);
                    let o = if *desc { o.reverse() } else { o };
                    if o != Ordering::Equal {
                        return o;
                    }
                }
                Ordering::Equal
            });
        }
        let rows: Vec<Vec<Val>> = result.into_iter().skip(offset).take(limit.unwrap_or(usize::MAX)).map(|r| r.0).collect();
        let cols: Vec<(String, SqlType)> =
            out_exprs.iter().map(|(n, e)| (n.clone(), self.type_of(e, &sc, &rows, out_exprs.iter().position(|x| x.0 == *n).unwrap_or(0)))).collect();
        let n = rows.len();
        Ok(ResultSet { cols, rows, tag: format!("SELECT {n}") })
    }

    fn group_expr(&self, e: &Expr, out: &[(String, Expr)], c: &Ctx) -> Result<Val, String> {
        match e {
            Expr::Lit(Val::Int(n)) => c.eval(&out.get((*n as usize).wrapping_sub(1)).ok_or("42P10:GROUP BY position is not in select list")?.1),
            Expr::Col(None, n) if c.sc.resolve(&None, n).is_err() => match out.iter().find(|(a, _)| a == n) {
                Some((_, e)) => c.eval(e),
                None => c.eval(e),
            },
            e => c.eval(e),
        }
    }

    fn type_of(&self, e: &Expr, sc: &Scope, rows: &[Vec<Val>], col: usize) -> SqlType {
        match e {
            Expr::Col(q, n) => sc.resolve(q, n).map(|(_, slot)| sc.ty(slot)).unwrap_or(SqlType::Text),
            Expr::Func(n, args, ..) => match n.as_str() {
                "count" | "pg_backend_pid" | "oliviadb_version" | "oliviadb_position" => SqlType::Int8,
                "length" | "char_length" | "octet_length" | "character_length" => SqlType::Int4,
                "sum" | "avg" | "round" => SqlType::Numeric(0, 0),
                "cosine_distance" => SqlType::Float8,
                "min" | "max" | "coalesce" | "abs" | "nullif" => args.first().map_or(SqlType::Text, |a| self.type_of(a, sc, rows, col)),
                "bool_and" | "bool_or" | "every" | "pg_table_is_visible" | "has_table_privilege" | "has_schema_privilege" => SqlType::Bool,
                _ => SqlType::Text,
            },
            Expr::Cast(_, t) => match t.as_str() {
                "int" | "int4" | "integer" | "int2" | "smallint" => SqlType::Int4,
                "int8" | "bigint" => SqlType::Int8,
                "numeric" | "decimal" | "float8" | "float4" | "real" => SqlType::Numeric(0, 0),
                "bool" | "boolean" => SqlType::Bool,
                _ => SqlType::Text,
            },
            Expr::Bin(o, a, b) => match o.as_str() {
                "=" | "<>" | "<" | "<=" | ">" | ">=" | "and" | "or" | "~" | "~*" | "!~" | "!~*" => SqlType::Bool,
                "||" => SqlType::Text,
                _ => {
                    let (x, y) = (self.type_of(a, sc, rows, col), self.type_of(b, sc, rows, col));
                    if matches!(x, SqlType::Int4 | SqlType::Int8) && matches!(y, SqlType::Int4 | SqlType::Int8) {
                        SqlType::Int8
                    } else {
                        SqlType::Numeric(0, 0)
                    }
                }
            },
            Expr::Not(_) | Expr::IsNull(..) | Expr::In(..) | Expr::Like(..) | Expr::Between(..) => SqlType::Bool,
            Expr::Neg(a) => self.type_of(a, sc, rows, col),
            _ => {
                // Literals, parameters, CASE: by the values.
                let mut ty = None;
                for r in rows {
                    let t = match &r[col] {
                        Val::Null => continue,
                        Val::Int(i) if i32::try_from(*i).is_ok() => SqlType::Int4,
                        Val::Int(_) => SqlType::Int8,
                        Val::Num(_) => SqlType::Numeric(0, 0),
                        Val::Float(_) => SqlType::Float8,
                        Val::Bool(_) => SqlType::Bool,
                        Val::Bytes(_) => SqlType::Bytea,
                        Val::Text(_) => SqlType::Text,
                        Val::Char(t) => SqlType::Bpchar(t.chars().count()),
                    };
                    ty = Some(match ty {
                        None => t,
                        Some(SqlType::Int4) if t == SqlType::Int8 => t,
                        Some(x) if x == t => x,
                        Some(x) if x.is_numeric() && t.is_numeric() => SqlType::Numeric(0, 0),
                        Some(_) => SqlType::Text,
                    });
                }
                ty.unwrap_or(match e {
                    Expr::Lit(Val::Int(_)) => SqlType::Int4,
                    Expr::Lit(Val::Num(_)) => SqlType::Numeric(0, 0),
                    Expr::Lit(Val::Bool(_)) => SqlType::Bool,
                    _ => SqlType::Text,
                })
            }
        }
    }

    /// EXPLAIN: the plan, without running it.
    pub fn explain(&self, s: &Select, params: &[Val]) -> Result<Vec<String>, String> {
        let sc = self.bind(s, params)?;
        let (on, post) = self.place(s, &sc)?;
        let (_, version) = self.versions(s, &sc)?;
        let mut lines = vec![];
        let n = sc.srcs.len();
        let mut indent = String::new();
        for b in sc.srcs.iter().skip(1) {
            let kind = match b.kind {
                JoinKind::Left => "Nested Loop Left Join",
                _ => "Nested Loop",
            };
            lines.push(format!("{indent}{kind}"));
            indent += "  ";
        }
        let mut unkeyed = false;
        for (i, b) in sc.srcs.iter().enumerate() {
            let pre = if n > 1 { format!("{}-> ", "  ".repeat(i.max(1))) } else { String::new() };
            let alias = if b.qual != s.from[i].name { format!(" {}", b.qual) } else { String::new() };
            match &b.source {
                Source::Virtual(_) => lines.push(format!("{pre}Catalog Scan on {}{alias}", s.from[i].name)),
                Source::User(ti) => {
                    let t = &self.tables[*ti];
                    let conds: Vec<Expr> = if b.kind == JoinKind::Left { on[i].clone() } else { post[i].clone() };
                    let keys = self.key_exprs(&sc, i, &conds)?;
                    let mut shown = vec![];
                    let mut probe = |e: &Expr| -> Result<Val, String> {
                        shown.push(show_expr(e));
                        Ok(Val::Int(1))
                    };
                    let fixed = self.fixed(t, &keys, &mut probe)?.unwrap_or_default();
                    let mut cols = vec![];
                    for (lvl, f) in fixed.iter().enumerate() {
                        if f.key.is_some() {
                            for c in t.key_cols(lvl) {
                                cols.push(format!("{} = {}", t.columns[c].name, show_expr(&keys[&c])));
                            }
                        }
                        if f.nth.is_some()
                            && let Some(c) = t.seq_col(lvl)
                        {
                            cols.push(format!("{} = {}", t.columns[c].name, show_expr(&keys[&c])));
                        }
                    }
                    let what = if t.kind == TableKind::View { "rows of the variant of" } else { "" };
                    if fixed.first().is_some_and(|f| f.key.is_some()) {
                        lines.push(format!(
                            "{pre}Index Scan using {}_pkey on {}{alias}{}",
                            t.name,
                            t.qualified(),
                            if what.is_empty() { String::new() } else { format!(" ({what} {})", t.segname) }
                        ));
                        lines.push(format!("{pre}  Index Cond: ({})", cols.join(" AND ")));
                    } else {
                        unkeyed = true;
                        lines.push(format!("{pre}Seq Scan on {}{alias}", t.qualified()));
                        if let Some(v) = &t.variant {
                            lines.push(format!("{pre}  Variant: {} IN ({}) or recorded by the writer", v.field, v.values.join(", ")));
                        }
                    }
                    if self.data.row_rule(t) {
                        lines.push(format!("{pre}  Row predicate: the profile's ROWS"));
                    }
                }
            }
            let f: Vec<String> = on[i].iter().chain(post[i].iter()).map(show_expr).collect();
            if !f.is_empty() {
                lines.push(format!("{pre}  Filter: ({})", f.join(" AND ")));
            }
        }
        let _ = params;
        lines.push(format!("Reads: {version}"));
        if unkeyed {
            lines.push(format!(
                "Limits: a scan without a key reads at most {} rows; time limit {}",
                self.limits.scan_rows.map_or("unlimited".into(), |n| n.to_string()),
                self.limits.timeout_ms.map_or("none".into(), |n| format!("{n} ms"))
            ));
        }
        Ok(lines)
    }
}

/// The nested loop over a statement's sources.
struct Levels<'a> {
    s: &'a Session,
    sc: &'a Scope,
    on: &'a [Vec<Expr>],
    post: &'a [Vec<Expr>],
    versions: &'a [u64],
    params: &'a [Val],
    stop: Option<usize>,
    budget: &'a Budget,
    out: &'a mut Vec<Vec<Val>>,
}

impl Levels<'_> {
    fn pass(&self, row: &[Val], conds: &[Expr]) -> Result<bool, String> {
        let c = Ctx { sc: self.sc, row, group: None, params: self.params, session: self.s };
        for e in conds {
            if c.eval(e)?.truth() != Some(true) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// One candidate of level `i` (a match, or the NULL row of a LEFT join): checked,
    /// then on to the next level or out. False: enough rows.
    fn emit(&mut self, i: usize, cand: &[Val], row: &mut Vec<Val>, is_match: bool, matched: &mut bool) -> Result<bool, String> {
        let off = self.sc.srcs[i].offset;
        row[off..off + cand.len()].clone_from_slice(cand);
        if is_match {
            if !self.pass(row, &self.on[i])? {
                return Ok(true);
            }
            *matched = true;
        }
        if !self.pass(row, &self.post[i])? {
            return Ok(true);
        }
        if i + 1 == self.sc.srcs.len() {
            self.out.push(row.clone());
            return Ok(self.stop.is_none_or(|s| self.out.len() < s));
        }
        self.level(i + 1, row)
    }

    fn level(&mut self, i: usize, row: &mut Vec<Val>) -> Result<bool, String> {
        let (sc, s) = (self.sc, self.s);
        let b = &sc.srcs[i];
        let mut matched = false;
        let mut go = true;
        match &b.source {
            Source::Virtual((_, rows)) => {
                for r in rows {
                    self.budget.check()?;
                    if !self.emit(i, r, row, true, &mut matched)? {
                        go = false;
                        break;
                    }
                }
            }
            Source::User(ti) => {
                let t = &s.tables[*ti];
                let conds: &[Expr] = if b.kind == JoinKind::Left { &self.on[i] } else { &self.post[i] };
                let keys = s.key_exprs(sc, i, conds)?;
                let fixed = {
                    let snapshot = row.clone();
                    let params = self.params;
                    let mut val = |e: &Expr| Ctx { sc, row: &snapshot, group: None, params, session: s }.eval(e);
                    s.fixed(t, &keys, &mut val)?
                };
                if let Some(fixed) = fixed {
                    let budget = self.budget;
                    let version = self.versions[i];
                    let hint = {
                        let snapshot = row.clone();
                        let params = self.params;
                        let mut val = |e: &Expr| Ctx { sc, row: &snapshot, group: None, params, session: s }.eval(e);
                        s.hint(sc, i, t, &fixed, &keys, conds, self.stop, &mut val)
                    };
                    s.data.rows_hinted(t, version, &fixed, &hint, budget, &mut |cand| {
                        let more = self.emit(i, cand, row, true, &mut matched)?;
                        go = more;
                        Ok(more)
                    })?;
                }
            }
        }
        if !go {
            return Ok(false);
        }
        if b.kind == JoinKind::Left && !matched {
            let nulls = vec![Val::Null; b.cols.len()];
            return self.emit(i, &nulls, row, false, &mut matched);
        }
        Ok(true)
    }
}

/// Key columns whose order in the key is the order SQL gives their values: text (by bytes)
/// and integers.
fn ordered_type(t: &SqlType) -> bool {
    matches!(t, SqlType::Varchar(_) | SqlType::Text | SqlType::Int2 | SqlType::Int4 | SqlType::Int8)
}

pub fn parse_as_of(v: &str) -> Result<AsOf, String> {
    let v = v.trim().trim_matches('\'');
    let w: Vec<&str> = v.split_whitespace().collect();
    match w.as_slice() {
        [n] if n.parse::<u64>().is_ok() => Ok(AsOf::Version(n.parse().unwrap())),
        ["version", n] | ["VERSION", n] => n.trim_matches('\'').parse().map(AsOf::Version).map_err(|_| format!("22023:bad version {n}")),
        ["source", n] | ["SOURCE", n] => n.trim_matches('\'').parse().map(AsOf::Source).map_err(|_| format!("22023:bad source time {n}")),
        [] => Err("22023:oliviadb.as_of needs a value".into()),
        _ => {
            let t = v.strip_prefix("timestamp ").or_else(|| v.strip_prefix("TIMESTAMP ")).unwrap_or(v).trim().trim_matches('\'');
            if stck_of(t).is_some() {
                Ok(AsOf::Timestamp(t.to_string()))
            } else {
                Err(format!("22023:invalid value for oliviadb.as_of: {v} (a version, 'source N' or a timestamp)"))
            }
        }
    }
}

fn default_name(e: &Expr) -> String {
    match e {
        Expr::Col(_, n) => n.clone(),
        Expr::Func(n, ..) => n.clone(),
        Expr::Cast(a, _) => default_name(a),
        Expr::Case(..) => "case".into(),
        _ => "?column?".into(),
    }
}

pub fn show_expr(e: &Expr) -> String {
    match e {
        Expr::Col(Some(q), n) => format!("{q}.{n}"),
        Expr::Col(None, n) => n.clone(),
        Expr::Lit(Val::Text(t)) => format!("'{}'", t.replace('\'', "''")),
        Expr::Lit(v) => v.as_text().unwrap_or_else(|| "NULL".into()),
        Expr::Param(n) => format!("${n}"),
        Expr::Bin(o, a, b) => format!("{} {} {}", show_expr(a), if o == "and" || o == "or" { o.to_uppercase() } else { o.clone() }, show_expr(b)),
        Expr::Not(a) => format!("NOT {}", show_expr(a)),
        Expr::Neg(a) => format!("-{}", show_expr(a)),
        Expr::IsNull(a, n) => format!("{} IS {}NULL", show_expr(a), if *n { "NOT " } else { "" }),
        Expr::In(a, l, n) => format!("{} {}IN ({})", show_expr(a), if *n { "NOT " } else { "" }, l.iter().map(show_expr).collect::<Vec<_>>().join(", ")),
        Expr::Like(a, b, n, ci) => format!("{} {}{} {}", show_expr(a), if *n { "NOT " } else { "" }, if *ci { "ILIKE" } else { "LIKE" }, show_expr(b)),
        Expr::Between(a, b, c, n) => format!("{} {}BETWEEN {} AND {}", show_expr(a), if *n { "NOT " } else { "" }, show_expr(b), show_expr(c)),
        Expr::Func(n, a, d, s) => {
            format!("{n}({}{})", if *d { "DISTINCT " } else { "" }, if *s { "*".into() } else { a.iter().map(show_expr).collect::<Vec<_>>().join(", ") })
        }
        Expr::Cast(a, t) => format!("{}::{t}", show_expr(a)),
        Expr::Case(..) => "CASE ...".into(),
        Expr::Sub(_) => "(SubPlan)".into(),
        Expr::Exists(_) => "EXISTS(SubPlan)".into(),
        Expr::InSub(a, _, n) => format!("{} {}IN (SubPlan)", show_expr(a), if *n { "NOT " } else { "" }),
        Expr::RowNumber(..) => "row_number() OVER (...)".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_clock_times() {
        // The TOD clock epoch is 1900-01-01 00:00 UTC; bit 51 is one microsecond, so one
        // second is 1_000_000 << 12 (the store clock's format).
        assert_eq!(stck_of("1900-01-01 00:00:01"), Some(1_000_000 << 12));
        // 1970-01-01 is 25 567 days after 1900-01-01.
        assert_eq!(stck_of("1970-01-01"), Some((25_567 * 86_400 * 1_000_000) << 12));
        assert_eq!(stck_millis(stck_of("1970-01-01 00:00:02.5").unwrap()), 2500);
        assert_eq!(civil(days(2026, 12, 1)), (2026, 12, 1));
        assert_eq!(parse_as_of("source 42").unwrap(), AsOf::Source(42));
        assert_eq!(parse_as_of("7").unwrap(), AsOf::Version(7));
        assert!(parse_as_of("2026-12-01 10:00:00").is_ok());
    }

    #[test]
    fn like_patterns() {
        let l = |s: &str, p: &str, ci: bool| like(s, p, ci).unwrap();
        assert!(l("ALICE", "AL%", false));
        assert!(l("ALICE", "_LICE", false));
        assert!(!l("ALICE", "al%", false));
        assert!(l("ALICE", "al%", true));
        assert!(l("abcabc", "%bc", false));
        assert!(l("a%b", "a\\%b", false));
        assert!(!l("axb", "a\\%b", false));
        assert!(l("", "%", false));
        assert!(!l("", "_", false));
        assert!(l("aXbXc", "%X%X%", false));
        assert!(!l("aXbc", "%X%X%", false));
    }

    #[test]
    fn like_is_linear() {
        let t = "a".repeat(5000);
        let p = format!("{}b", "%a".repeat(20));
        let start = std::time::Instant::now();
        assert!(!like(&t, &p, false).unwrap());
        assert!(start.elapsed().as_secs() < 5);
        assert!(like(&t, &"x".repeat(MAX_LIKE_PATTERN + 1), false).is_err());
    }
}
