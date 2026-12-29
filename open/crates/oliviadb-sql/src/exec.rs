// SPDX-License-Identifier: Apache-2.0
//! Executing statements of a session: planning (a key lookup when the leading key
//! columns are fixed by equalities, else a scan within the profile's limits), nested-loop
//! joins (the inner side planned again for every outer row, so a join on the foreign key
//! is a key lookup per row), filters, grouping and aggregates, ordering, limits, EXPLAIN.

use crate::data::{Data, WriteOp};
use crate::model::{Table, TableKind};
use crate::scan::{Budget, Fixed, Hint, Lower};
use crate::sql::{AsOf, Expr, FromItem, Item, JoinKind, Select, Stmt};
use crate::value::{Dec, SqlType, Val, one_order};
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
    /// Whether a SELECT bound since this was cleared reads a table under a row rule.
    pub(crate) row_ruled: Cell<bool>,
    /// An operator-granted right; SQL SET cannot change it.
    pub can_profile: bool,
    /// When the running statement ends by time, and which limit that is: one deadline for the statement and its
    /// subqueries, checked while expressions are evaluated too.
    pub(crate) stmt_end: Cell<Option<(Instant, &'static str)>>,
    pub(crate) ticks: Cell<u32>,
    /// Bytes the running statement holds ([`crate::meter`]).
    pub(crate) memory: Arc<std::sync::atomic::AtomicUsize>,
    /// The values expressions are building now, counted in `memory` ([`Session::temps_guard`]).
    pub(crate) temps: crate::meter::Hold,
    pub(crate) txn: crate::settings::Txn,
    /// Warnings of the last statement (SQLSTATE, message), for the client as NoticeResponse.
    pub warnings: Vec<(&'static str, String)>,
}

/// Columns of a result: the protocol counts them in a signed 16-bit integer (PostgreSQL 16 documentation, "Message
/// Formats", RowDescription: Int16). PostgreSQL itself stops at 1,664; a wide mapped segment may have more.
const MAX_COLUMNS: usize = i16::MAX as usize;

/// Evaluations between two looks at the clock.
const TICKS: u32 = 64;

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
    /// The rows of derived and virtual tables, held as long as the scope.
    _held: Option<crate::meter::Hold>,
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

/// The expressions an expression is made of (a subquery's own are not among them).
fn children(e: &Expr) -> Vec<&Expr> {
    match e {
        Expr::Col(..) | Expr::Lit(_) | Expr::Param(_) | Expr::Sub(_) | Expr::Exists(_) => vec![],
        Expr::Bin(_, a, b) | Expr::Like(a, b, ..) => vec![a, b],
        Expr::Not(a) | Expr::Neg(a) | Expr::IsNull(a, _) | Expr::Cast(a, _) | Expr::InSub(a, ..) => vec![a],
        Expr::In(a, l, _) => std::iter::once(&**a).chain(l.iter()).collect(),
        Expr::Between(a, b, c, _) => vec![a, b, c],
        Expr::Func(_, args, ..) => args.iter().collect(),
        Expr::Case(b, arms, el) => b.iter().map(|x| &**x).chain(arms.iter().flat_map(|(x, y)| [x, y])).chain(el.iter().map(|x| &**x)).collect(),
        Expr::RowNumber(p, o) => p.iter().chain(o.iter().map(|x| &x.0)).collect(),
    }
}

fn is_agg(name: &str) -> bool {
    matches!(name, "count" | "sum" | "min" | "max" | "avg" | "bool_and" | "bool_or" | "string_agg" | "array_agg" | "every")
}

/// Whether function `name` takes a column of type `t` as its argument `i`, as PostgreSQL 16
/// declares its functions (documentation, 9.3 to 9.21 and 9.9 for the date and time ones).
fn takes(name: &str, i: usize, t: SqlType) -> bool {
    use SqlType::*;
    let string = matches!(t, Text | Varchar(_) | Bpchar(_));
    let number = matches!(t, Int2 | Int4 | Int8 | Numeric(..) | Float8);
    match (name, i) {
        ("upper" | "lower" | "trim" | "btrim" | "rtrim" | "ltrim" | "char_length" | "character_length" | "to_regtype" | "current_setting", 0) => string,
        ("substr" | "substring" | "length" | "octet_length" | "string_agg", 0) => string || t == Bytea,
        ("replace", _) => string,
        ("abs" | "round", 0) => number,
        ("sum" | "avg", 0) => number || t == Interval,
        ("min" | "max", 0) => !matches!(t, Bytea | Bool),
        ("bool_and" | "bool_or" | "every", 0) => t == Bool,
        ("date_trunc" | "extract" | "date_part", 1) => t.is_temporal() || t == Interval,
        // The arrays of the catalogs are columns of type text.
        ("array_to_string" | "array_length", 0) => matches!(t, Text | Int2Vector | TextArray),
        _ => true,
    }
}

/// The same for an operator; `a` and `b` are the types of the operands that are columns.
fn operator_takes(o: &str, a: Option<SqlType>, b: Option<SqlType>) -> bool {
    use SqlType::*;
    let string = |t: SqlType| matches!(t, Text | Varchar(_) | Bpchar(_));
    let both = [a, b].into_iter().flatten();
    match o {
        // text || anything, or bytea || bytea (9.4, 9.5).
        "||" => match (a, b) {
            (Some(a), Some(b)) => string(a) || string(b) || (a == Bytea && b == Bytea),
            _ => true,
        },
        "+" | "-" => both.into_iter().all(|t| !(string(t) || matches!(t, Bytea | Bool))),
        "*" | "/" | "%" => both.into_iter().all(|t| !(string(t) || t.is_temporal() || matches!(t, Bytea | Bool))),
        "~" | "~*" | "!~" | "!~*" => both.into_iter().all(string),
        _ => true,
    }
}

fn no_operator(o: &str, a: Option<SqlType>, b: Option<SqlType>) -> String {
    let n = |t: Option<SqlType>| t.map_or("unknown", SqlType::typname);
    format!("42883:operator does not exist: {} {o} {}", n(a), n(b))
}

/// A string read as a `bytea` value: the hex format, else its bytes (8.4 "Binary Data Types").
fn bytea(v: &Val) -> Vec<u8> {
    match v {
        Val::Bytes(b) => b.clone(),
        v => {
            let t = v.as_text().unwrap_or_default();
            let hex = |h: &str| (0..h.len()).step_by(2).map(|i| h.get(i..i + 2).and_then(|p| u8::from_str_radix(p, 16).ok())).collect::<Option<Vec<u8>>>();
            t.strip_prefix("\\x").and_then(hex).unwrap_or_else(|| t.into_bytes())
        }
    }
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

/// A select with every column reference `f` binds replaced (outer references of a
/// subquery become values).
fn subst_select(s: &Select, f: &dyn Fn(&Option<String>, &str) -> Option<Val>) -> Select {
    map_leaves_select(s, &|x| match x {
        Expr::Col(q, n) => f(q, n).map(Expr::Lit),
        _ => None,
    })
}

/// An expression with every leaf (column, literal, parameter) that `g` answers for replaced.
fn map_leaves(e: &Expr, g: &dyn Fn(&Expr) -> Option<Expr>) -> Expr {
    let b = |x: &Expr| Box::new(map_leaves(x, g));
    match e {
        Expr::Col(..) | Expr::Lit(_) | Expr::Param(_) => g(e).unwrap_or_else(|| e.clone()),
        Expr::Bin(o, x, y) => Expr::Bin(o.clone(), b(x), b(y)),
        Expr::Not(x) => Expr::Not(b(x)),
        Expr::Neg(x) => Expr::Neg(b(x)),
        Expr::IsNull(x, n) => Expr::IsNull(b(x), *n),
        Expr::In(x, l, n) => Expr::In(b(x), l.iter().map(|y| map_leaves(y, g)).collect(), *n),
        Expr::Like(x, y, n, c) => Expr::Like(b(x), b(y), *n, *c),
        Expr::Between(x, y, z, n) => Expr::Between(b(x), b(y), b(z), *n),
        Expr::Func(n, a, d, st) => Expr::Func(n.clone(), a.iter().map(|y| map_leaves(y, g)).collect(), *d, *st),
        Expr::Cast(x, t) => Expr::Cast(b(x), t.clone()),
        Expr::Case(x, arms, el) => {
            Expr::Case(x.as_ref().map(|x| b(x)), arms.iter().map(|(p, q)| (map_leaves(p, g), map_leaves(q, g))).collect(), el.as_ref().map(|x| b(x)))
        }
        Expr::Sub(q) => Expr::Sub(Box::new(map_leaves_select(q, g))),
        Expr::Exists(q) => Expr::Exists(Box::new(map_leaves_select(q, g))),
        Expr::InSub(x, q, n) => Expr::InSub(b(x), Box::new(map_leaves_select(q, g)), *n),
        Expr::RowNumber(p, o) => Expr::RowNumber(p.iter().map(|y| map_leaves(y, g)).collect(), o.iter().map(|(y, d)| (map_leaves(y, g), *d)).collect()),
    }
}

fn map_leaves_select(s: &Select, g: &dyn Fn(&Expr) -> Option<Expr>) -> Select {
    let mut s = s.clone();
    for it in s.items.iter_mut() {
        if let Item::Expr(e, _) = it {
            *e = map_leaves(e, g);
        }
    }
    for fi in s.from.iter_mut() {
        if let Some((_, Some(e))) = &mut fi.join {
            *e = map_leaves(e, g);
        }
    }
    s.where_ = s.where_.as_ref().map(|e| map_leaves(e, g));
    s.having = s.having.as_ref().map(|e| map_leaves(e, g));
    s.group_by = s.group_by.iter().map(|e| map_leaves(e, g)).collect();
    s.order = s.order.iter().map(|(e, d)| (map_leaves(e, g), *d)).collect();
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

/// The elements of a one-dimension array in PostgreSQL's text form `{a,b,"c d"}` (8.15.2
/// "Array Value Input": double quotes protect commas, braces and blanks, a backslash escapes
/// the next character; an unquoted `NULL` is a null element, here `None`).
fn array_items(t: &str) -> Vec<Option<String>> {
    let t = t.trim();
    let inner = t.strip_prefix('{').and_then(|x| x.strip_suffix('}')).unwrap_or(t);
    let mut out = vec![];
    let mut cur = String::new();
    let (mut quoted, mut seen, mut esc, mut in_q) = (false, false, false, false);
    for ch in inner.chars() {
        if esc {
            cur.push(ch);
            esc = false;
        } else if ch == '\\' {
            esc = true;
            seen = true;
        } else if ch == '"' {
            in_q = !in_q;
            quoted = true;
            seen = true;
        } else if ch == ',' && !in_q {
            out.push(item(&mut cur, quoted));
            quoted = false;
            seen = false;
        } else if in_q || !ch.is_whitespace() || !cur.is_empty() {
            cur.push(ch);
            seen = true;
        }
    }
    if seen || !out.is_empty() {
        out.push(item(&mut cur, quoted));
    }
    return out;
    fn item(cur: &mut String, quoted: bool) -> Option<String> {
        let v = std::mem::take(cur);
        let v = if quoted { v } else { v.trim_end().to_string() };
        if !quoted && v.eq_ignore_ascii_case("null") { None } else { Some(v) }
    }
}

/// Gives back, when dropped, what was charged for values since it was made: a row's values
/// that were kept are counted by the query that keeps them.
struct Temps<'a>(&'a crate::meter::Hold, usize);

impl Drop for Temps<'_> {
    fn drop(&mut self) {
        self.0.release_to(self.1);
    }
}

impl Session {
    fn temps_guard(&self) -> Temps<'_> {
        Temps(&self.temps, self.temps.mark())
    }

    /// Before `n` bytes are allocated for a copy or for working memory of an expression.
    fn scratch(&self, n: usize) -> Result<(), String> {
        if n >= crate::meter::BIG_VALUE {
            self.temps.add(n)?;
        }
        Ok(())
    }

    /// Before an expression builds a value of `n` bytes.
    fn grow(&self, n: usize) -> Result<(), String> {
        let max = crate::meter::max_value_bytes();
        if n > max {
            // At 1 GiB - 1 the limit is fixed; below, it follows the statement's.
            let next = if max >= (1 << 30) - 1 {
                "a value is at most 1 GiB - 1: build smaller values".into()
            } else {
                format!("a quarter of statement_memory_bytes: build smaller values, or raise statement_memory_bytes to at least {}", n.saturating_mul(4))
            };
            return Err(format!("53200:a value of {n} bytes is over the highest size of a value, {max} bytes ({next})"));
        }
        self.scratch(n)
    }

    /// The elements of an array's text form, charged before they are made: each one takes a
    /// string and a value beside its bytes.
    fn elements(&self, t: &str) -> Result<Vec<Option<String>>, String> {
        let n = t.bytes().filter(|b| *b == b',').count() + 1;
        self.scratch(t.len().saturating_add(n.saturating_mul(64)))?;
        Ok(array_items(t))
    }
}

/// The text `LIKE` and `~` match: a character(n) value with its blanks, as PostgreSQL does.
fn subject(v: &Val) -> String {
    match v {
        Val::Char(c, _) => c.clone(),
        v => v.as_text().unwrap_or_default(),
    }
}

/// About how long a value is as text.
fn text_len(v: &Val) -> usize {
    match v {
        Val::Text(s) | Val::Char(s, _) => s.len(),
        Val::Bytes(b) => b.len().saturating_mul(2) + 2,
        Val::Null => 0,
        v => v.as_text().map_or(0, |t| t.len()),
    }
}

/// The key of values for GROUP BY and DISTINCT: texts as they are, with their length (their
/// debug form may be several times as long).
fn group_key(values: &[Val]) -> String {
    use std::fmt::Write;
    let mut k = String::with_capacity(values.iter().map(|v| crate::meter::heap_bytes(v) + 24).sum());
    for v in values {
        match v {
            Val::Text(s) => {
                let _ = write!(k, "T{}:", s.len());
                k.push_str(s);
            }
            Val::Char(s, _) => {
                let _ = write!(k, "C{}:", s.len());
                k.push_str(s);
            }
            v => {
                let _ = write!(k, "{v:?};");
            }
        }
    }
    k
}

/// The text form of an array of values (`ARRAY[...]`): elements that hold a comma, a brace, a
/// quote, a backslash, a blank, or are empty or `NULL` are quoted.
fn array_text(items: &[Val]) -> String {
    let parts: Vec<String> = items
        .iter()
        // A character(n) element keeps its blanks.
        .map(|v| match if let Val::Char(c, _) = v { Some(c.clone()) } else { v.as_text() } {
            None => "NULL".to_string(),
            Some(t) if t.is_empty() || t.eq_ignore_ascii_case("null") || t.chars().any(|c| matches!(c, ',' | '{' | '}' | '"' | '\\') || c.is_whitespace()) => {
                format!("\"{}\"", t.replace('\\', "\\\\").replace('"', "\\\""))
            }
            Some(t) => t,
        })
        .collect();
    format!("{{{}}}", parts.join(","))
}

/// `like_escape(pattern, escape)` (PostgreSQL 16 documentation, 9.7.1).
fn like_escape(p: &str, escape: &str) -> Result<String, String> {
    let mut chars = escape.chars();
    let esc = chars.next();
    if chars.next().is_some() {
        return Err("22019:invalid escape string: it must be empty or one character".into());
    }
    if esc == Some('\\') {
        return Ok(p.to_string());
    }
    let mut out = String::with_capacity(p.len());
    let mut p = p.chars();
    while let Some(c) = p.next() {
        if Some(c) == esc {
            out.push('\\');
            out.extend(p.next());
            continue;
        }
        if c == '\\' {
            out.push('\\');
        }
        out.push(c);
    }
    Ok(out)
}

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

/// The type a cast or a typed literal names.
fn type_by_name(t: &str) -> Option<SqlType> {
    let (t, mods) = modifiers(t);
    let length = mods.first().map_or(0, |&n| n as usize);
    Some(match t {
        "int" | "int4" | "integer" => SqlType::Int4,
        "int2" | "smallint" => SqlType::Int2,
        "int8" | "bigint" => SqlType::Int8,
        "numeric" | "decimal" => SqlType::Numeric(0, 0),
        "float8" | "float4" | "real" | "double" => SqlType::Float8,
        "bool" | "boolean" => SqlType::Bool,
        "date" => SqlType::Date,
        "timestamptz" => SqlType::Timestamptz,
        "timestamp" => SqlType::Timestamp,
        "interval" => SqlType::Interval,
        "varchar" => SqlType::Varchar(length),
        "bpchar" => SqlType::Bpchar(length),
        "text" | "name" => SqlType::Text,
        _ => return None,
    })
}

/// The type of arithmetic on two typed operands, as PostgreSQL resolves operators
/// (documentation 10.2 "Operators"): a double precision operand makes double precision, a
/// numeric one numeric, else the wider integer. A side whose type is not known (a literal
/// text, a parameter) takes the other's.
fn promote(a: Option<SqlType>, b: Option<SqlType>) -> Option<SqlType> {
    let rank = |t: SqlType| match t {
        SqlType::Int2 => 1,
        SqlType::Int4 => 2,
        _ => 3,
    };
    match (a, b) {
        (Some(x), Some(y)) if x.is_numeric() && y.is_numeric() => Some(if x == SqlType::Float8 || y == SqlType::Float8 {
            SqlType::Float8
        } else if matches!(x, SqlType::Numeric(..)) || matches!(y, SqlType::Numeric(..)) {
            SqlType::Numeric(0, 0)
        } else if rank(x) >= rank(y) {
            x
        } else {
            y
        }),
        (Some(x), None) | (None, Some(x)) if x.is_numeric() => Some(x),
        _ => None,
    }
}

/// The type of `+ - * /` when an operand is a date, a timestamp or an interval (PostgreSQL 16
/// documentation, 9.9 "Date/Time Functions and Operators", Table 9.33): timestamp plus or
/// minus interval is a timestamp (a date and an interval give a timestamp), the difference of
/// two timestamps is an interval, of two dates the number of days (integer), interval times
/// or divided by a number an interval. A text literal beside a date or timestamp in `+`/`-`
/// is read as an interval, as for PostgreSQL's unknown-type literals.
fn temporal_result(o: &str, ta: Option<SqlType>, tb: Option<SqlType>, a: &Expr, b: &Expr) -> Option<SqlType> {
    use SqlType::*;
    let unknown = |e: &Expr| matches!(e, Expr::Lit(Val::Text(_)));
    let ts = |t: SqlType| if t == Date { Timestamp } else { t };
    let tm = |t: Option<SqlType>| t.filter(|t| t.is_temporal());
    let (ta, tb) = match (o, ta, tb) {
        ("+" | "-", Some(t), None) if t.is_temporal() && unknown(b) => (ta, Some(Interval)),
        ("+", None, Some(t)) if t.is_temporal() && unknown(a) => (Some(Interval), tb),
        _ => (ta, tb),
    };
    match (o, ta, tb) {
        ("+" | "-", Some(t), Some(Interval)) if t.is_temporal() => Some(ts(t)),
        ("+", Some(Interval), Some(t)) if t.is_temporal() => Some(ts(t)),
        ("+" | "-", Some(Interval), Some(Interval)) => Some(Interval),
        ("-", _, _) if tm(ta).is_some() && tm(tb).is_some() => Some(if ta == Some(Date) && tb == Some(Date) { Int4 } else { Interval }),
        ("+" | "-", Some(Date), Some(Int2 | Int4 | Int8)) | ("+", Some(Int2 | Int4 | Int8), Some(Date)) => Some(Date),
        ("*", Some(Interval), Some(n)) | ("*", Some(n), Some(Interval)) if n.is_numeric() => Some(Interval),
        ("/", Some(Interval), Some(n)) if n.is_numeric() => Some(Interval),
        _ => None,
    }
}

/// A date, timestamp or timestamp with time zone as microseconds since 1970-01-01.
fn temporal_micros(v: &Val, t: SqlType) -> Result<i64, String> {
    let text = v.as_text().unwrap_or_default();
    Ok(match t {
        SqlType::Date => crate::datetime::parse_date(&text)? * 86_400_000_000,
        SqlType::Timestamptz => crate::datetime::parse_timestamptz(&text)?,
        _ => crate::datetime::parse_timestamp(&text)?,
    })
}

/// The value to order or group by: an interval's key (PostgreSQL's order: a month is 30 days,
/// a day 24 hours), so that `ORDER BY`, `GROUP BY` and `DISTINCT` agree with `<` and `=`
/// (OliviaDB/oliviadb#614); any other value as it is.
fn iv_key(c: &Ctx, e: &Expr, v: Val) -> Result<Val, String> {
    if v.is_null() || c.sty(e) != Some(SqlType::Interval) {
        return Ok(v);
    }
    Ok(Val::Num(Dec { m: interval_of(&v)?.key(), s: 0 }))
}

/// What DISTINCT compares of an output row: its values, intervals by their key.
fn distinct_key(c: &Ctx, out: &[(String, Expr)], row: &[Val]) -> Result<String, String> {
    let mut k = Vec::with_capacity(row.len());
    for (v, (_, e)) in row.iter().zip(out) {
        k.push(iv_key(c, e, v.clone())?);
    }
    c.session.scratch(crate::meter::row_bytes(&k))?;
    Ok(group_key(&k))
}

fn interval_of(v: &Val) -> Result<crate::interval::Interval, String> {
    crate::interval::Interval::parse(&v.as_text().unwrap_or_default())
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

/// A type name of a cast and its modifiers: `varchar(3)` is (`varchar`, [3]).
fn modifiers(ty: &str) -> (&str, Vec<u32>) {
    match ty.split_once('(') {
        Some((base, m)) => (base, m.trim_end_matches(')').split(',').filter_map(|x| x.parse().ok()).collect()),
        None => (ty, vec![]),
    }
}

fn cast(v: Val, ty: &str) -> Result<Val, String> {
    if v.is_null() {
        return Ok(Val::Null);
    }
    let (ty, mods) = modifiers(ty);
    let length = mods.first().map(|&n| n as usize);
    Ok(match ty {
        "int" | "int4" | "integer" | "int8" | "bigint" | "int2" | "smallint" => {
            let d = num(&v)?.unwrap();
            let i = Dec { m: d.divide(Dec { m: 1, s: 0 }, 0).ok_or("22003:out of range")?.m, s: 0 }.to_i64().ok_or("22003:bigint out of range")?;
            // PostgreSQL 16 documentation, 8.1 "Numeric Types", Table 8.2: the ranges.
            match ty {
                "int2" | "smallint" if i16::try_from(i).is_err() => return Err("22003:smallint out of range".into()),
                "int" | "int4" | "integer" if i32::try_from(i).is_err() => return Err("22003:integer out of range".into()),
                _ => {}
            }
            Val::Int(i)
        }
        "numeric" | "decimal" => {
            let d = num(&v)?.unwrap();
            match mods.first() {
                None => Val::Num(d),
                // numeric(p, s): rounded to s places; at most p - s digits before the point
                // (PostgreSQL 16 documentation, 8.1.2 "Arbitrary Precision Numbers").
                Some(&p) => {
                    let s = mods.get(1).copied().unwrap_or(0);
                    let r = d.divide(Dec { m: 1, s: 0 }, s).ok_or("22003:numeric field overflow")?;
                    if 10u128.checked_pow(p).is_some_and(|max| r.m.unsigned_abs() >= max) {
                        return Err("22003:numeric field overflow".into());
                    }
                    Val::Num(r)
                }
            }
        }
        "float8" | "float4" | "real" | "double" => {
            Val::Float(v.as_float().ok_or_else(|| format!("22P02:invalid input syntax for type double precision: \"{}\"", v.as_text().unwrap_or_default()))?)
        }
        // Dates and timestamps are values written in PostgreSQL's output form (module
        // `datetime`: the input forms, the errors).
        "date" => Val::Text(crate::datetime::fmt_date(crate::datetime::parse_date(&v.as_text().unwrap_or_default())?)),
        "timestamptz" => Val::Text(crate::datetime::fmt_timestamptz(crate::datetime::parse_timestamptz(&v.as_text().unwrap_or_default())?)),
        "timestamp" => Val::Text(crate::datetime::fmt_timestamp(crate::datetime::parse_timestamp(&v.as_text().unwrap_or_default())?)),
        // An interval is kept in PostgreSQL's output form (module `interval`).
        "interval" => Val::Text(crate::interval::Interval::parse(&v.as_text().unwrap_or_default())?.text()),
        // A cast to a length cuts silently; character(n) is padded with blanks to n (PostgreSQL 16
        // documentation, 8.3 "Character Types"). bpchar without a length keeps the value.
        "bpchar" => Val::Char(
            match (length, v) {
                (None, Val::Char(c, _)) => c,
                (None, v) => v.as_text().unwrap_or_default(),
                (Some(n), v) => {
                    let t = v.as_text().unwrap_or_default();
                    t.chars().chain(std::iter::repeat(' ')).take(n).collect()
                }
            },
            false,
        ),
        "varchar" => {
            let t = v.as_text().unwrap_or_default();
            Val::Text(match length {
                Some(n) => t.chars().take(n).collect(),
                None => t,
            })
        }
        "text" | "name" => Val::Text(v.as_text().unwrap_or_default()),
        "bool" | "boolean" => Val::Bool(v.truth().ok_or("22P02:invalid input syntax for type boolean")?),
        "oid" => match &v {
            Val::Text(t) => Val::Int(t.trim().parse().map_err(|_| format!("22P02:invalid input syntax for type oid: \"{t}\""))?),
            _ => v,
        },
        "regclass" | "regtype" | "regproc" | "regnamespace" => v,
        // An array is kept in its text form `{a,b}` (see `array_items`): a cast to an array
        // of a type the elements are compared in changes nothing.
        "text[]" | "varchar[]" | "bpchar[]" | "char[]" | "int[]" | "int2[]" | "int4[]" | "int8[]" | "integer[]" | "smallint[]" | "bigint[]" | "numeric[]"
        | "float4[]" | "float8[]" => v,
        t => return Err(format!("0A000:casts to {t} are not supported")),
    })
}

/// The identifiers of a dotted name: an unquoted one folds to lower case, a quoted one keeps its
/// characters, a doubled quote standing for one.
fn identifiers(name: &str) -> Vec<String> {
    let mut parts = vec![String::new()];
    let mut quoted = false;
    let mut chars = name.trim().chars().peekable();
    while let Some(c) = chars.next() {
        let last = parts.last_mut().expect("never empty");
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                last.push('"');
            }
            '"' => quoted = !quoted,
            '.' if !quoted => parts.push(String::new()),
            _ if quoted => last.push(c),
            _ if c.is_whitespace() => {}
            _ => last.push(c.to_ascii_lowercase()),
        }
    }
    parts
}

impl Ctx<'_> {
    /// The type of `e` when it is a column of a table (not of a subquery or a catalog, whose
    /// types are partly inferred).
    fn column_type(&self, e: &Expr) -> Option<SqlType> {
        let Expr::Col(q, n) = e else { return None };
        let (source, slot) = self.sc.resolve(q, n).ok()?;
        matches!(self.sc.srcs[source].source, Source::User(_)).then(|| self.sc.ty(slot))
    }

    fn eval(&self, e: &Expr) -> Result<Val, String> {
        self.session.tick()?;
        Ok(match e {
            Expr::Lit(v) => self.copy(Some(v))?,
            Expr::Param(n) => {
                let p = n.checked_sub(1).and_then(|i| self.params.get(i)).ok_or_else(|| format!("08P01:there is no parameter ${n}"))?;
                self.copy(Some(p))?
            }
            Expr::Col(q, n) => {
                let (_, slot) = self.sc.resolve(q, n)?;
                self.copy(self.row.get(slot))?
            }
            Expr::Not(a) => match self.eval(a)?.truth() {
                Some(b) => Val::Bool(!b),
                None => Val::Null,
            },
            Expr::Neg(a) if self.sty(a) == Some(SqlType::Interval) => match self.eval(a)? {
                Val::Null => Val::Null,
                v => Val::Text(interval_of(&v)?.negate()?.text()),
            },
            Expr::Neg(a) => {
                if let Some(t) = self.column_type(a)
                    && (t.is_temporal() || matches!(t, SqlType::Text | SqlType::Varchar(_) | SqlType::Bpchar(_) | SqlType::Bytea | SqlType::Bool))
                {
                    return Err(format!("42883:operator does not exist: - {}", t.typname()));
                }
                let v = self.eval(a)?;
                match num(&v)? {
                    Some(d) => int_or_num(d.negate(), matches!(v, Val::Int(_))),
                    None => Val::Null,
                }
            }
            Expr::IsNull(a, neg) => Val::Bool(self.eval(a)?.is_null() != *neg),
            Expr::In(a, list, neg) => {
                let v = self.eval(a)?;
                if v.is_null() {
                    return Ok(Val::Null);
                }
                let mut null = false;
                for xe in list {
                    let x = self.eval(xe)?;
                    let (v, x) = if x.is_null() { (v.clone(), x) } else { self.coerce(a, xe, v.clone(), x)? };
                    let (v, x) = if self.sty(a) == Some(SqlType::Interval) && !x.is_null() {
                        (Val::Num(Dec { m: interval_of(&v)?.key(), s: 0 }), Val::Num(Dec { m: interval_of(&x)?.key(), s: 0 }))
                    } else {
                        (v, x)
                    };
                    match v.compare(&x) {
                        Some(Ordering::Equal) => return Ok(Val::Bool(!neg)),
                        None => null = true,
                        _ => {}
                    }
                }
                if null { Val::Null } else { Val::Bool(*neg) }
            }
            Expr::Like(a, p, neg, ci) => {
                let (ta, tp) = (self.column_type(a), self.column_type(p));
                let string = |t: SqlType| matches!(t, SqlType::Text | SqlType::Varchar(_) | SqlType::Bpchar(_));
                if ta.is_some_and(|t| !(string(t) || (t == SqlType::Bytea && !*ci))) || tp.is_some_and(|t| !(string(t) || t == SqlType::Bytea)) {
                    return Err(no_operator(if *ci { "~~*" } else { "~~" }, ta, tp));
                }
                let (v, p) = (self.eval(a)?, self.eval(p)?);
                if v.is_null() || p.is_null() {
                    return Ok(Val::Null);
                }
                // A bytea value matches byte by byte: each byte as one character.
                let (s, p) = if matches!(v, Val::Bytes(_)) {
                    self.session.scratch(text_len(&v).saturating_add(text_len(&p)).saturating_mul(2))?;
                    let chars = |v: &Val| bytea(v).into_iter().map(char::from).collect::<String>();
                    (chars(&v), chars(&p))
                } else {
                    (subject(&v), p.as_text().unwrap_or_default())
                };
                self.session.scratch(s.len().saturating_mul(6))?;
                Val::Bool(like(&s, &p, *ci)? != *neg)
            }
            Expr::Between(a, lo, hi, neg) => {
                let v = self.eval(a)?;
                let bound = |e: &Expr| -> Result<(Val, Val), String> {
                    let x = self.eval(e)?;
                    if v.is_null() || x.is_null() { Ok((v.clone(), x)) } else { self.coerce(a, e, v.clone(), x) }
                };
                let ((vl, l), (vh, h)) = (bound(lo)?, bound(hi)?);
                let ((vl, l), (vh, h)) = if self.sty(a) == Some(SqlType::Interval) && !v.is_null() {
                    let k = |v: Val| if v.is_null() { Ok(v) } else { interval_of(&v).map(|i| Val::Num(Dec { m: i.key(), s: 0 })) };
                    ((k(vl)?, k(l)?), (k(vh)?, k(h)?))
                } else {
                    ((vl, l), (vh, h))
                };
                match (vl.compare(&l), vh.compare(&h)) {
                    (Some(x), Some(y)) => Val::Bool((x != Ordering::Less && y != Ordering::Greater) != *neg),
                    _ => Val::Null,
                }
            }
            Expr::Cast(..) => self.chain(e)?,
            Expr::Bin(o, a, b) if o == "and" || o == "or" => self.both(o, a, b)?,
            Expr::Bin(..) => self.chain(e)?,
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

    /// A copy of a value, charged before it is made.
    fn copy(&self, v: Option<&Val>) -> Result<Val, String> {
        let Some(v) = v else { return Ok(Val::Null) };
        self.session.scratch(crate::meter::heap_bytes(v))?;
        Ok(v.clone())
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

    /// `a + b + c` and `x::text::int`: the innermost left operand, then each operator on the
    /// result before it, in a loop. Such a chain may be long (`sql::MAX_CHAINED`).
    fn chain(&self, e: &Expr) -> Result<Val, String> {
        let (mut ops, mut first) = (vec![], e);
        loop {
            match first {
                Expr::Bin(o, a, _) if o != "and" && o != "or" => {
                    ops.push(first);
                    first = a;
                }
                Expr::Cast(a, _) => {
                    ops.push(first);
                    first = a;
                }
                _ => break,
            }
        }
        let mut v = self.eval(first)?;
        for e in ops.into_iter().rev() {
            v = match e {
                Expr::Bin(o, a, b) => self.bin(o, a, b, v)?,
                Expr::Cast(a, ty) => self.cast(a, ty, v)?,
                _ => unreachable!("only operators and casts were collected"),
            };
        }
        Ok(v)
    }

    /// The object id a `regclass` value names: a number as it is, a name read as SQL identifiers
    /// (PostgreSQL 16 documentation, 8.19 and 4.1.1).
    fn reg_oid(&self, v: &Val) -> Result<Val, String> {
        let Val::Text(text) = v else { return Ok(v.clone()) };
        let parts = identifiers(text);
        let found = self
            .session
            .tables
            .iter()
            .find_map(|t| {
                let pkey = format!("{}_pkey", t.name);
                let (schema, name) = match parts.as_slice() {
                    [name] => (None, name),
                    [schema, name] => (Some(schema), name),
                    _ => return None,
                };
                if schema.is_some_and(|s| *s != t.schema) {
                    None
                } else if *name == t.name {
                    Some(t.oid as i64)
                } else if *name == pkey {
                    Some(t.oid as i64 + 1)
                } else {
                    None
                }
            })
            .or_else(|| {
                // System catalog OIDs (PostgreSQL 16 src/include/catalog/pg_*_d.h):
                // SQLAlchemy joins pg_description on classoid = 'pg_catalog.pg_constraint'::regclass.
                let name = match parts.as_slice() {
                    [n] => n.as_str(),
                    [s, n] if s == "pg_catalog" => n.as_str(),
                    _ => return None,
                };
                Some(match name {
                    "pg_type" => 1247,
                    "pg_attribute" => 1249,
                    "pg_proc" => 1255,
                    "pg_class" => 1259,
                    "pg_constraint" => 2606,
                    "pg_description" => 2609,
                    "pg_index" => 2610,
                    "pg_namespace" => 2615,
                    _ => return None,
                })
            });
        found.map(Val::Int).ok_or_else(|| format!("42P01:relation \"{text}\" does not exist"))
    }

    /// `v`, the value of `a`, as type `ty`.
    fn cast(&self, a: &Expr, ty: &str, v: Val) -> Result<Val, String> {
        if ty == "regclass" {
            return Ok(match v {
                // An object id shows as the relation's name; a name stays a name.
                Val::Int(_) | Val::Num(_) => {
                    let oid = v.as_dec().and_then(Dec::to_i64).unwrap_or(0) as u32;
                    match self.session.tables.iter().find(|t| t.oid == oid || t.oid + 1 == oid) {
                        Some(t) if t.oid == oid => Val::Text(t.qualified()),
                        Some(t) => Val::Text(format!("{}.{}_pkey", t.schema, t.name)),
                        None => Val::Text(oid.to_string()),
                    }
                }
                v => v,
            });
        }
        if ty == "oid" && matches!(a, Expr::Cast(_, t) if t == "regclass") && !v.is_null() {
            return self.reg_oid(&v);
        }
        // A timestamp with time zone becomes a date, or text, in the session's time zone
        // (PostgreSQL 16 documentation, 8.5.3 "Time Zones").
        if matches!(modifiers(ty).0, "date" | "text" | "varchar" | "bpchar") && self.sty(a) == Some(SqlType::Timestamptz) {
            if v.is_null() {
                return Ok(Val::Null);
            }
            let us = crate::datetime::parse_timestamptz(&v.as_text().unwrap_or_default())?;
            if ty == "date" {
                return Ok(Val::Text(crate::datetime::fmt_date(crate::datetime::zoned_date(us))));
            }
            return cast(Val::Text(crate::datetime::fmt_timestamptz_zoned(us)), ty);
        }
        let padded = match modifiers(ty) {
            ("bpchar", m) => m.first().map_or(0, |&n| n as usize),
            _ => 0,
        };
        self.session.grow(text_len(&v).max(padded))?;
        cast(v, ty)
    }

    /// AND and OR: the right side is evaluated only when the left one does not decide.
    fn both(&self, o: &str, a: &Expr, b: &Expr) -> Result<Val, String> {
        let x = self.eval(a)?.truth();
        if o == "and" && x == Some(false) {
            return Ok(Val::Bool(false));
        }
        if o == "or" && x == Some(true) {
            return Ok(Val::Bool(true));
        }
        let y = self.eval(b)?.truth();
        Ok(match (o, x, y) {
            ("and", Some(true), Some(y)) => Val::Bool(y),
            ("and", _, Some(false)) => Val::Bool(false),
            ("or", Some(false), Some(y)) => Val::Bool(y),
            ("or", _, Some(true)) => Val::Bool(true),
            _ => Val::Null,
        })
    }

    /// A binary operator other than AND and OR, with the left operand's value.
    fn bin(&self, o: &str, a: &Expr, b: &Expr, x: Val) -> Result<Val, String> {
        if matches!(o, "||" | "+" | "-" | "*" | "/" | "%" | "~" | "~*" | "!~" | "!~*") {
            let (ta, tb) = (self.column_type(a), self.column_type(b));
            if !operator_takes(o, ta, tb) {
                return Err(no_operator(o, ta, tb));
            }
        }
        let y = self.eval(b)?;
        if x.is_null() || y.is_null() {
            return Ok(Val::Null);
        }
        if let (true, Some(v)) = (matches!(o, "+" | "-" | "*" | "/"), self.temporal(o, a, b, &x, &y)?) {
            return Ok(v);
        }
        let (x, y) = if matches!(o, "=" | "<>" | "<" | "<=" | ">" | ">=") { self.coerce(a, b, x, y)? } else { (x, y) };
        // Intervals compare by the order PostgreSQL uses (a month is 30 days), not as text.
        let (x, y) = if matches!(o, "=" | "<>" | "<" | "<=" | ">" | ">=") && (self.sty(a) == Some(SqlType::Interval) || self.sty(b) == Some(SqlType::Interval))
        {
            let k = |v: &Val| interval_of(v).map(|i| Val::Num(Dec { m: i.key(), s: 0 }));
            (k(&x)?, k(&y)?)
        } else {
            (x, y)
        };
        let c = || x.compare(&y).ok_or_else(|| format!("42883:cannot compare {} with {}", x.as_text().unwrap_or_default(), y.as_text().unwrap_or_default()));
        Ok(match o {
            "=" => Val::Bool(c()? == Ordering::Equal),
            "<>" => Val::Bool(c()? != Ordering::Equal),
            "<" => Val::Bool(c()? == Ordering::Less),
            "<=" => Val::Bool(c()? != Ordering::Greater),
            ">" => Val::Bool(c()? == Ordering::Greater),
            ">=" => Val::Bool(c()? != Ordering::Less),
            // bytea || bytea, where a literal or parameter beside a bytea value is read as one.
            "||" if matches!((&x, &y), (Val::Bytes(_), Val::Bytes(_)))
                || matches!((&x, b), (Val::Bytes(_), Expr::Lit(_) | Expr::Param(_)))
                || matches!((a, &y), (Expr::Lit(_) | Expr::Param(_), Val::Bytes(_))) =>
            {
                self.session.grow(text_len(&x).saturating_add(text_len(&y)))?;
                let mut v = bytea(&x);
                v.extend(bytea(&y));
                Val::Bytes(v)
            }
            "||" => {
                let n = text_len(&x).saturating_add(text_len(&y));
                self.session.grow(n)?;
                let mut t = String::with_capacity(n);
                t.push_str(&x.as_text().unwrap_or_default());
                t.push_str(&y.as_text().unwrap_or_default());
                Val::Text(t)
            }
            "~" | "~*" | "!~" | "!~*" => {
                // The matcher works on characters (four bytes each), after a copy in lower case.
                self.session.scratch(text_len(&x).saturating_mul(6))?;
                let (t, p) = (subject(&x), y.as_text().unwrap_or_default());
                let ci = o.ends_with('*');
                let (t, p) = if ci { (t.to_lowercase(), p.to_lowercase()) } else { (t, p) };
                let m = crate::regex::Regex::new(&p)?.find(&t)?;
                Val::Bool(m != o.starts_with('!'))
            }
            _ => {
                let ints = matches!(x, Val::Int(_)) && matches!(y, Val::Int(_));
                if let (true, Val::Int(i), Val::Int(j)) = (ints, &x, &y) {
                    return self.int_arith(o, *i, *j, a, b);
                }
                let (p, q) = (num(&x)?.unwrap(), num(&y)?.unwrap());
                let r = match o {
                    "+" => p.plus(q),
                    "-" => p.plus(q.negate()),
                    "*" => p.times(q),
                    "/" if q.m == 0 => return Err("22012:division by zero".into()),
                    "/" if ints => p.divide(q, 0).map(|d| Dec { m: p.m / q.m, s: d.s }),
                    "/" => p.divide(q, p.div_scale(q)),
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

    /// `+ - * /` with a date, timestamp or interval operand; None when the operands are not of
    /// those types (see `temporal_result`).
    fn temporal(&self, o: &str, a: &Expr, b: &Expr, x: &Val, y: &Val) -> Result<Option<Val>, String> {
        use crate::interval::Interval;
        let (ta, tb) = (self.sty(a), self.sty(b));
        let Some(rt) = temporal_result(o, ta, tb, a, b) else { return Ok(None) };
        let unknown_iv = |e: &Expr, t: Option<SqlType>| t.is_none() && matches!(e, Expr::Lit(Val::Text(_)));
        let ta = if unknown_iv(a, ta) { Some(SqlType::Interval) } else { ta };
        let tb = if unknown_iv(b, tb) { Some(SqlType::Interval) } else { tb };
        let (Some(ta), Some(tb)) = (ta, tb) else { return Ok(None) };
        let shown = |micros: i64| match rt {
            SqlType::Timestamptz => crate::datetime::fmt_timestamptz(micros),
            _ => crate::datetime::fmt_timestamp(micros),
        };
        let sign = |i: Interval| if o == "-" { i.negate() } else { Ok(i) };
        Ok(Some(match (ta, tb) {
            (SqlType::Interval, SqlType::Interval) => {
                let (i, j) = (interval_of(x)?, interval_of(y)?);
                Val::Text(if o == "+" { i.plus(j)? } else { i.minus(j)? }.text())
            }
            (t, SqlType::Interval) if t.is_temporal() => Val::Text(shown(sign(interval_of(y)?)?.add_to(temporal_micros(x, t)?)?)),
            (SqlType::Interval, t) if t.is_temporal() => Val::Text(shown(interval_of(x)?.add_to(temporal_micros(y, t)?)?)),
            (SqlType::Date, SqlType::Date) => Val::Int((temporal_micros(x, ta)? - temporal_micros(y, tb)?) / 86_400_000_000),
            (s, t) if s.is_temporal() && t.is_temporal() => Val::Text(Interval::between(temporal_micros(x, s)?, temporal_micros(y, t)?)?.text()),
            (SqlType::Date, n) if n.is_numeric() => {
                let d = y.as_dec().and_then(Dec::to_i64).ok_or("42883:date arithmetic needs an integer")?;
                let days = crate::datetime::parse_date(&x.as_text().unwrap_or_default())?;
                Val::Text(crate::datetime::fmt_date(if o == "+" { days + d } else { days - d }))
            }
            (n, SqlType::Date) if n.is_numeric() => {
                let d = x.as_dec().and_then(Dec::to_i64).ok_or("42883:date arithmetic needs an integer")?;
                Val::Text(crate::datetime::fmt_date(crate::datetime::parse_date(&y.as_text().unwrap_or_default())? + d))
            }
            (SqlType::Interval, n) if n.is_numeric() => Val::Text(interval_of(x)?.scale(y.as_float().ok_or("22P02:invalid number")?, o == "/")?.text()),
            (n, SqlType::Interval) if n.is_numeric() => Val::Text(interval_of(y)?.scale(x.as_float().ok_or("22P02:invalid number")?, false)?.text()),
            _ => return Ok(None),
        }))
    }

    /// Integer arithmetic in the width PostgreSQL gives the operands' types: an overflow is
    /// 22003 (numeric_value_out_of_range) naming the type, never a wider value.
    fn int_arith(&self, o: &str, i: i64, j: i64, a: &Expr, b: &Expr) -> Result<Val, String> {
        let r = match o {
            "+" => i.checked_add(j),
            "-" => i.checked_sub(j),
            "*" => i.checked_mul(j),
            "/" | "%" if j == 0 => return Err("22012:division by zero".into()),
            "/" => i.checked_div(j),
            "%" => i.checked_rem(j),
            _ => return Err(format!("42883:operator {o} is not supported")),
        };
        let r = match promote(self.sty(a), self.sty(b)) {
            Some(SqlType::Int2) => r.filter(|v| i16::try_from(*v).is_ok()).ok_or("22003:smallint out of range")?,
            Some(SqlType::Int4) => r.filter(|v| i32::try_from(*v).is_ok()).ok_or("22003:integer out of range")?,
            _ => r.ok_or("22003:bigint out of range")?,
        };
        Ok(Val::Int(r))
    }

    fn sty(&self, e: &Expr) -> Option<SqlType> {
        self.session.static_type(e, self.sc)
    }

    /// A text literal or parameter compared with a date or timestamp is read as that type
    /// before the comparison (PostgreSQL 16 documentation, 10.2 "Operators": an unknown-type
    /// literal takes the other operand's type); a date against a timestamp compares as
    /// timestamps. A text that does not read as the type is 22007 or 22008.
    fn coerce(&self, a: &Expr, b: &Expr, x: Val, y: Val) -> Result<(Val, Val), String> {
        let (ta, tb) = (self.sty(a), self.sty(b));
        let unknown = |e: &Expr, v: &Val| matches!(e, Expr::Lit(_) | Expr::Param(_)) && matches!(v, Val::Text(_));
        // `x::regclass` is an object id of a relation (PostgreSQL 16 documentation, 8.19 "Object Identifier Types"):
        // against a number it compares as that id; alone it shows as the name.
        let is_reg = |e: &Expr| matches!(e, Expr::Cast(_, t) if t == "regclass");
        if is_reg(a) && matches!(y, Val::Int(_) | Val::Num(_)) {
            return Ok((self.reg_oid(&x)?, y));
        }
        if is_reg(b) && matches!(x, Val::Int(_) | Val::Num(_)) {
            return Ok((x, self.reg_oid(&y)?));
        }
        let is_regtype = |e: &Expr| matches!(e, Expr::Func(f, ..) if f == "to_regtype");
        let type_oid = |v: &Val| match v {
            Val::Text(n) => crate::pgcat::type_named(&identifiers(n)).map_or(Val::Null, |t| Val::Int(t.0)),
            v => v.clone(),
        };
        if is_regtype(a) && matches!(y, Val::Int(_) | Val::Num(_)) {
            return Ok((type_oid(&x), y));
        }
        if is_regtype(b) && matches!(x, Val::Int(_) | Val::Num(_)) {
            return Ok((x, type_oid(&y)));
        }
        // character(n) against a text value compares as text: the character(n) value without
        // its blanks, the text as it is.
        let text = |e: &Expr| self.sty(e) == Some(SqlType::Text);
        Ok(match (ta, tb) {
            (Some(SqlType::Bpchar(_)), _) if text(b) && matches!(x, Val::Char(..)) => (x.as_text().map_or(Val::Null, Val::Text), y),
            (_, Some(SqlType::Bpchar(_))) if text(a) && matches!(y, Val::Char(..)) => (x, y.as_text().map_or(Val::Null, Val::Text)),
            (Some(SqlType::Interval), _) if unknown(b, &y) => (x, cast(y, "interval")?),
            (_, Some(SqlType::Interval)) if unknown(a, &x) => (cast(x, "interval")?, y),
            (Some(t), _) if t.is_temporal() && unknown(b, &y) => (x, cast(y, t.typname())?),
            (_, Some(t)) if t.is_temporal() && unknown(a, &x) => (cast(x, t.typname())?, y),
            (Some(s), Some(t)) if s.is_temporal() && t.is_temporal() && s != t => {
                let to = if s == SqlType::Timestamptz || t == SqlType::Timestamptz { "timestamptz" } else { "timestamp" };
                (cast(x, to)?, cast(y, to)?)
            }
            _ => (x, y),
        })
    }

    /// Whether an expression is `ARRAY[...]` of character(n) values.
    fn char_array(&self, e: &Expr) -> bool {
        matches!(e, Expr::Func(n, items, ..) if n == "array_lit" && items.iter().any(|x| matches!(self.sty(x), Some(SqlType::Bpchar(_)))))
    }

    fn func(&self, name: &str, args: &[Expr], distinct: bool, star: bool) -> Result<Val, String> {
        for (i, arg) in args.iter().enumerate() {
            if let Some(t) = self.column_type(arg)
                && !takes(name, i, t)
            {
                return Err(format!("42883:function {name}({}) does not exist", t.typname()));
            }
        }
        if is_agg(name) {
            let Some(group) = self.group else { return Err(format!("42803:aggregate function {name} is not allowed here")) };
            // The hidden trailing arguments of the parser: `__filter(cond)` (FILTER (WHERE cond)) and
            // `__aggorder(expr, desc)` (ORDER BY inside the call); PostgreSQL 16 documentation, 4.2.7.
            let is_hidden = |e: &Expr, n: &str| matches!(e, Expr::Func(f, ..) if f == n);
            let filter = args.iter().find(|e| is_hidden(e, "__filter"));
            let orders: Vec<(&Expr, bool)> = args
                .iter()
                .filter_map(|e| match e {
                    Expr::Func(f, a, ..) if f == "__aggorder" => Some((&a[0], matches!(a[1], Expr::Lit(Val::Bool(true))))),
                    _ => None,
                })
                .collect();
            let args = &args[..args.iter().position(|e| is_hidden(e, "__filter") || is_hidden(e, "__aggorder")).unwrap_or(args.len())];
            // What the call keeps of the group's rows: its sort keys and values.
            let kept = crate::meter::Hold::new(&self.session.memory);
            let mut rows: Vec<(Vec<Val>, &Vec<Val>)> = vec![];
            for r in group {
                let _temps = self.session.temps_guard();
                let c = Ctx { sc: self.sc, row: r, group: None, params: self.params, session: self.session };
                if let Some(Expr::Func(_, f, ..)) = filter
                    && c.eval(&f[0])?.truth() != Some(true)
                {
                    continue;
                }
                let keys = orders.iter().map(|(e, _)| c.eval(e)).collect::<Result<Vec<_>, _>>()?;
                if !keys.is_empty() {
                    kept.row(&keys)?;
                }
                rows.push((keys, r));
            }
            if !orders.is_empty() {
                one_order(&mut rows, |r| &mut r.0);
                rows.sort_by(|a, b| {
                    for (i, (_, desc)) in orders.iter().enumerate() {
                        let o = a.0[i].sort_cmp(&b.0[i]);
                        if o != Ordering::Equal {
                            return if *desc { o.reverse() } else { o };
                        }
                    }
                    Ordering::Equal
                });
            }
            let mut vals = vec![];
            for (_, r) in &rows {
                let _temps = self.session.temps_guard();
                let c = Ctx { sc: self.sc, row: r, group: None, params: self.params, session: self.session };
                if star {
                    vals.push(Val::Int(1));
                } else {
                    let v = c.eval(args.first().ok_or_else(|| format!("42883:{name}() needs an argument"))?)?;
                    // array_agg keeps the nulls; the other aggregates pass over them.
                    if !v.is_null() || name == "array_agg" {
                        kept.add(crate::meter::heap_bytes(&v))?;
                        vals.push(v);
                    }
                }
            }
            // Intervals order and compare by PostgreSQL's interval order (a month is 30 days),
            // not by their text: min, max and DISTINCT go by that key (OliviaDB/oliviadb#614).
            if !star && args.first().is_some_and(|a| self.sty(a) == Some(SqlType::Interval)) && matches!(name, "min" | "max" | "count") {
                let mut keyed: Vec<(i128, Val)> = vec![];
                for v in vals {
                    keyed.push((interval_of(&v)?.key(), v));
                }
                if distinct {
                    keyed.sort_by_key(|k| k.0);
                    keyed.dedup_by_key(|k| k.0);
                }
                return Ok(match name {
                    "count" => Val::Int(keyed.len() as i64),
                    "min" => keyed.into_iter().min_by_key(|k| k.0).map_or(Val::Null, |k| k.1),
                    _ => keyed.into_iter().max_by_key(|k| k.0).map_or(Val::Null, |k| k.1),
                });
            }
            one_order(&mut vals, std::slice::from_mut);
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
                    let aty = args.first().and_then(|a| self.sty(a));
                    // sum of an interval is an interval (PostgreSQL 16 documentation, 9.21 "Aggregate Functions":
                    // sum takes smallint, int, bigint, real, double precision, numeric or interval).
                    if name == "sum" && aty == Some(SqlType::Interval) {
                        let mut t = crate::interval::Interval { months: 0, days: 0, micros: 0 };
                        for v in &vals {
                            t = t.plus(interval_of(v)?)?;
                        }
                        return Ok(Val::Text(t.text()));
                    }
                    let n = vals.len();
                    let mut s = Dec { m: 0, s: 0 };
                    for v in &vals {
                        s = s.plus(num(v)?.unwrap()).ok_or("22003:numeric value out of range")?;
                    }
                    // sum of a smallint or int is a bigint (9.21), so integer division follows it; past
                    // the range of a bigint it fails with 22003.
                    if name == "sum" && matches!(aty, Some(SqlType::Int2 | SqlType::Int4)) {
                        Val::Int(s.to_i64().ok_or("22003:bigint out of range")?)
                    } else if name == "sum" {
                        Val::Num(s)
                    } else {
                        let n = Dec { m: n as i128, s: 0 };
                        Val::Num(s.divide(n, s.div_scale(n)).ok_or("22003:numeric value out of range")?)
                    }
                }
                "bool_and" | "every" => Val::Bool(vals.iter().all(|v| v.truth() == Some(true))),
                "bool_or" => Val::Bool(vals.iter().any(|v| v.truth() == Some(true))),
                "string_agg" if matches!(vals.first(), Some(Val::Bytes(_))) => {
                    let c = Ctx { sc: self.sc, row: rows.first().map_or(&[][..], |r| r.1), group: None, params: self.params, session: self.session };
                    let sep = match args.get(1) {
                        Some(e) => bytea(&c.eval(e)?),
                        None => vec![],
                    };
                    let n = vals.iter().map(text_len).fold(sep.len().saturating_mul(vals.len()), usize::saturating_add);
                    self.session.grow(n)?;
                    Val::Bytes(vals.iter().map(bytea).collect::<Vec<_>>().join(&sep[..]))
                }
                "string_agg" => {
                    let c = Ctx { sc: self.sc, row: rows.first().map_or(&[][..], |r| r.1), group: None, params: self.params, session: self.session };
                    let sep = match args.get(1) {
                        Some(e) => c.eval(e)?.as_text().unwrap_or_default(),
                        None => String::new(),
                    };
                    if vals.is_empty() {
                        Val::Null
                    } else {
                        let texts: usize = vals.iter().map(text_len).sum();
                        let n = texts.saturating_add(sep.len().saturating_mul(vals.len() - 1));
                        self.session.grow(n)?;
                        let mut t = String::with_capacity(n);
                        for (i, v) in vals.iter().enumerate() {
                            if i > 0 {
                                t.push_str(&sep);
                            }
                            t.push_str(&v.as_text().unwrap_or_default());
                        }
                        Val::Text(t)
                    }
                }
                "array_agg" => {
                    let typed = args.first().and_then(|a| self.sty(a));
                    if typed.is_some_and(|t| !matches!(t, SqlType::Text | SqlType::Varchar(_) | SqlType::Bpchar(_)))
                        || vals.iter().any(|v| !matches!(v, Val::Null | Val::Text(_)))
                    {
                        return Err("0A000:array_agg is answered for text values only".into());
                    }
                    if vals.is_empty() {
                        Val::Null
                    } else {
                        let texts: Vec<Option<String>> = vals.iter().map(|v| v.as_text()).collect();
                        let s = crate::pgcat::format_pg_text_array(texts.iter().map(Option::as_deref));
                        self.session.grow(s.len())?;
                        Val::Text(s)
                    }
                }
                _ => unreachable!(),
            });
        }
        if name == "array" {
            // ARRAY(SELECT ...): the values in the text form of an array.
            let Some(Expr::Sub(q)) = args.first() else { return Err("0A000:ARRAY[...] is not supported".into()) };
            let rs = self.sub(q)?;
            let n = rs.rows.iter().map(|r| r.first().map_or(4, |v| text_len(v).max(4) + 1)).sum::<usize>();
            self.session.grow(n)?;
            self.session.scratch(n)?;
            let items: Vec<Val> = rs.rows.iter().map(|r| r.first().cloned().unwrap_or(Val::Null)).collect();
            return Ok(Val::Text(array_text(&items)));
        }
        let a: Vec<Val> = args.iter().map(|e| self.eval(e)).collect::<Result<_, _>>()?;
        if name == "array_lit" {
            // Quoted and escaped, an element takes at most twice its length and three bytes.
            let n = a.iter().map(|v| text_len(v).saturating_mul(2).saturating_add(3)).fold(2, usize::saturating_add);
            self.session.grow(n)?;
            self.session.scratch(n)?;
            return Ok(Val::Text(array_text(&a)));
        }
        if name == "any" || name == "all" {
            let (o, x, arr) = (a[0].as_text().unwrap_or_default(), &a[1], a[2].as_text().unwrap_or_default());
            if x.is_null() || a[2].is_null() {
                return Ok(Val::Null);
            }
            // Elements of a character(n) array, or compared with a character(n) value, compare
            // without their trailing blanks.
            let chars = matches!(x, Val::Char(..)) || args.get(2).is_some_and(|e| self.char_array(e));
            let item = |t: String| if chars { Val::Char(t, false) } else { Val::Text(t) };
            let items: Vec<Val> = self.session.elements(&arr)?.into_iter().map(|i| i.map_or(Val::Null, item)).collect();
            let holds = |y: &Val| match (o.as_str(), x.compare(y)) {
                ("=", Some(Ordering::Equal)) => true,
                ("<>", Some(c)) => c != Ordering::Equal,
                ("<", Some(Ordering::Less)) | (">", Some(Ordering::Greater)) => true,
                ("<=", Some(c)) => c != Ordering::Greater,
                (">=", Some(c)) => c != Ordering::Less,
                _ => false,
            };
            // ANY is true with one element that holds, ALL false with one that does not; else a
            // NULL element leaves the answer unknown (PostgreSQL 16 documentation, 9.24).
            let any = name == "any";
            return Ok(if items.iter().filter(|y| !y.is_null()).any(|y| holds(y) == any) {
                Val::Bool(any)
            } else if items.iter().any(Val::is_null) {
                Val::Null
            } else {
                Val::Bool(!any)
            });
        }
        let s = self.session;
        // The string functions copy their arguments, and the ones below build values as long.
        if matches!(
            name,
            "upper" | "lower" | "trim" | "btrim" | "rtrim" | "ltrim" | "substr" | "substring" | "length" | "char_length" | "character_length" | "octet_length"
        ) {
            s.grow(a.first().map_or(0, text_len))?;
        }
        let text = |i: usize| a.get(i).and_then(|v| v.as_text());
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
            "length" if matches!(a.first(), Some(Val::Bytes(_))) => match a.first() {
                Some(Val::Bytes(b)) => Val::Int(b.len() as i64),
                _ => Val::Null,
            },
            "length" | "char_length" | "character_length" => text(0).map_or(Val::Null, |t| Val::Int(t.chars().count() as i64)),
            "octet_length" => match a.first() {
                Some(Val::Bytes(b)) => Val::Int(b.len() as i64),
                // A character(n) value takes its n characters (9.4).
                Some(Val::Char(t, _)) => Val::Int(t.len() as i64),
                _ => text(0).map_or(Val::Null, |t| Val::Int(t.len() as i64)),
            },
            "substr" | "substring" => match text(0) {
                None => Val::Null,
                Some(t) => {
                    let binary = match a.first() {
                        Some(Val::Bytes(b)) => Some(b),
                        _ => None,
                    };
                    let chars = binary.map_or_else(|| t.chars().count(), Vec::len);
                    let from = a.get(1).and_then(|v| v.as_dec()).and_then(Dec::to_i64).unwrap_or(1);
                    let len = a.get(2).and_then(|v| v.as_dec()).and_then(Dec::to_i64);
                    let st = (from - 1).max(0) as usize;
                    let end = match len {
                        Some(l) => ((from - 1 + l).max(0) as usize).min(chars),
                        None => chars,
                    };
                    match binary {
                        Some(b) => Val::Bytes(b.get(st..end).unwrap_or_default().to_vec()),
                        None => Val::Text(if st < end { t.chars().skip(st).take(end - st).collect() } else { String::new() }),
                    }
                }
            },
            "concat" => {
                let n = a.iter().map(text_len).fold(0, usize::saturating_add);
                s.grow(n)?;
                let mut t = String::with_capacity(n);
                for v in &a {
                    // concat writes a character(n) value with its blanks.
                    match v {
                        Val::Char(c, _) => t.push_str(c),
                        v => t.push_str(&v.as_text().unwrap_or_default()),
                    }
                }
                Val::Text(t)
            }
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
                    let places = a.get(1).and_then(|v| v.as_dec()).and_then(Dec::to_i64).unwrap_or(0).clamp(-40, 1000);
                    let r = if places >= 0 {
                        d.divide(Dec { m: 1, s: 0 }, places as u32)
                    } else {
                        // To the left of the point: round in units of 10^-places.
                        10i128.checked_pow((-places) as u32).and_then(|unit| {
                            let q = d.divide(Dec { m: unit, s: 0 }, 0)?;
                            Some(Dec { m: q.m.checked_mul(unit)?, s: 0 })
                        })
                    };
                    Val::Num(r.ok_or("22003:numeric value out of range")?)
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
            "pg_table_is_visible"
            | "pg_type_is_visible"
            | "pg_collation_is_visible"
            | "has_table_privilege"
            | "has_schema_privilege"
            | "has_function_privilege" => Val::Bool(true),
            "pg_get_serial_sequence" => Val::Null,
            // PostgreSQL 16, 9.27.5 "System Catalog Information Functions": whether a schema is
            // another session's temporary schema. The projection has no temporary schemas.
            "pg_is_other_temp_schema" => Val::Bool(false),
            "pg_get_userbyid" => Val::Text("oliviadb".into()),
            // 9.4 "String Functions and Operators": replace(string, from, to).
            // A character(n) argument is taken as text, without its trailing blanks (PostgreSQL 16
            // documentation, 8.3 "Character Types").
            "replace" => {
                match a.into_iter().map(|v| if let Val::Char(..) = v { v.as_text().map_or(Val::Null, Val::Text) } else { v }).collect::<Vec<_>>().as_slice() {
                    [Val::Text(t), Val::Text(f), Val::Text(r)] if !f.is_empty() => {
                        let found = t.matches(f.as_str()).count();
                        s.grow((t.len() - found * f.len()).saturating_add(found.saturating_mul(r.len())))?;
                        Val::Text(t.replace(f.as_str(), r))
                    }
                    [Val::Text(t), Val::Text(_), Val::Text(_)] => Val::Text(t.clone()),
                    _ => Val::Null,
                }
            }
            // PostgreSQL 16 documentation, 9.27 "System Information Functions": the schemas
            // searched, with the implicit pg_catalog first when asked for (true).
            "current_schemas" => {
                let mut v: Vec<String> = if a.first().and_then(Val::truth).unwrap_or(false) { vec!["pg_catalog".into()] } else { vec![] };
                v.extend(s.search_path());
                Val::Text(format!("{{{}}}", v.join(",")))
            }
            // 8.15.3 "Accessing Arrays": `array[n]` counts from 1; outside the bounds is NULL.
            "__subscript" => match (&a[0], a[1].as_dec().and_then(Dec::to_i64)) {
                (Val::Text(t), Some(n)) if n >= 1 => {
                    let element = s.elements(t)?.into_iter().nth(n as usize - 1).flatten();
                    let chars = args.first().is_some_and(|e| self.char_array(e));
                    element.map_or(Val::Null, |x| if chars { Val::Char(x, false) } else { Val::Text(x) })
                }
                _ => Val::Null,
            },
            // 9.19 "Array Functions": array_to_string(NULL, ...) is NULL.
            // A NULL element is left out, or written as the third argument when that is not NULL.
            "array_to_string" => match (&a[0], a.get(1).and_then(|v| v.as_text())) {
                (Val::Text(t), Some(sep)) => {
                    let null = a.get(2).and_then(|v| v.as_text());
                    let items = s.elements(t)?;
                    let nulls = null.as_ref().map_or(0, |n| items.iter().filter(|i| i.is_none()).count().saturating_mul(n.len()));
                    s.grow(t.len().saturating_add(items.len().saturating_mul(sep.len())).saturating_add(nulls))?;
                    Val::Text(items.into_iter().filter_map(|i| i.or_else(|| null.clone())).collect::<Vec<_>>().join(&sep))
                }
                _ => Val::Null,
            },
            // 9.19 "Array Functions", array_length(anyarray, int): the length of the requested
            // dimension, "NULL instead of 0 for empty or missing array dimensions". Arrays here
            // have one dimension.
            "array_length" => match (&a[0], a.get(1).and_then(|v| v.as_dec()).and_then(Dec::to_i64)) {
                (Val::Text(t), Some(1)) => match s.elements(t)?.len() {
                    0 => Val::Null,
                    n => Val::Num(Dec { m: n as i128, s: 0 }),
                },
                _ => Val::Null,
            },
            // 9.27: pg_encoding_to_char(6) is UTF8 (the projection's only encoding).
            "pg_encoding_to_char" => match a.first().and_then(|v| v.as_dec()).and_then(Dec::to_i64) {
                Some(6) => Val::Text("UTF8".into()),
                Some(0) => Val::Text("SQL_ASCII".into()),
                _ => Val::Text(String::new()),
            },
            // The projection has no functions of its own: pg_proc is empty, so these are never
            // reached for a row; they exist for clients that name them.
            "pg_get_function_result" | "pg_get_function_arguments" => Val::Null,
            "pg_function_is_visible" => Val::Bool(true),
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
            "date_trunc" => match a.as_slice() {
                [Val::Null, _] | [_, Val::Null] => Val::Null,
                [f, t] => {
                    let us = crate::datetime::parse_timestamptz(&t.as_text().unwrap_or_default())?;
                    Val::Text(crate::datetime::fmt_timestamptz(crate::datetime::trunc_zoned(&f.as_text().unwrap_or_default().to_lowercase(), us)?))
                }
                _ => return Err("0A000:date_trunc(field, timestamp) is supported; the time zone argument is not".into()),
            },
            "extract" | "date_part" => match a.as_slice() {
                [Val::Null, _] | [_, Val::Null] => Val::Null,
                [f, t] if args.get(1).is_some_and(|e| self.sty(e) == Some(SqlType::Interval)) => {
                    let (m, sc) = interval_of(t)?.extract(&f.as_text().unwrap_or_default().to_lowercase())?;
                    let d = Dec { m, s: sc };
                    if name == "extract" { Val::Num(d) } else { Val::Float(d.to_f64()) }
                }
                [f, t] => {
                    let us = crate::datetime::parse_timestamptz(&t.as_text().unwrap_or_default())?;
                    let (m, sc) = crate::datetime::extract_zoned(&f.as_text().unwrap_or_default().to_lowercase(), us)?;
                    let d = Dec { m, s: sc };
                    // extract returns numeric, date_part double precision (PostgreSQL 16, 9.9.1).
                    if name == "extract" { Val::Num(d) } else { Val::Float(d.to_f64()) }
                }
                _ => return Err(format!("42883:{name}(field, timestamp) takes two arguments")),
            },
            "now" | "current_timestamp" | "localtimestamp" | "statement_timestamp" | "transaction_timestamp" => Val::Text(now_text()),
            "current_date" => Val::Text(now_text()[..10].to_string()),
            // The pattern as it reads with a backslash for the escape; `''` leaves no escape at all.
            "like_escape" => match a.as_slice() {
                [Val::Null, _] | [_, Val::Null] => Val::Null,
                [p, e] => Val::Text(like_escape(&p.as_text().unwrap_or_default(), &e.as_text().unwrap_or_default())?),
                _ => return Err("42883:like_escape(pattern, escape) takes two arguments".into()),
            },
            // NULL for a type there is none of (PostgreSQL 16 documentation, 9.26, to_regtype); else the type's name,
            // which a comparison with an object id reads as the id (see `coerce`).
            "to_regtype" => match a.as_slice() {
                [Val::Null] => Val::Null,
                [v] => crate::pgcat::type_named(&identifiers(&v.as_text().unwrap_or_default())).map_or(Val::Null, |t| Val::Text(t.1)),
                _ => return Err("42883:to_regtype(text) takes one argument".into()),
            },
            // What pg_dump runs before it reads anything: say so rather than name one function.
            "set_config" => {
                return Err("0A000:set_config() is not supported by the SQL projection (use SET). pg_dump does not work against it: export the data through the network API (docs/sql.md)".into());
            }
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
    let micros: u64 = if frac.is_empty() { 0 } else { format!("{:0<6}", frac.get(..frac.len().min(6))?).parse().ok()? };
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
    /// The members (name, code) of the enum column `e` names, with the column's name.
    fn enum_column<'a>(&'a self, sc: &Scope, e: &Expr) -> Option<(&'a [(String, String)], &'a str)> {
        let Expr::Col(q, n) = e else { return None };
        let (si, slot) = sc.resolve(q, n).ok()?;
        let Source::User(ti) = sc.srcs[si].source else { return None };
        let c = self.tables.get(ti)?.columns.get(slot - sc.srcs[si].offset)?;
        (!c.enum_members.is_empty()).then_some((c.enum_members.as_slice(), c.name.as_str()))
    }

    /// `text` as the code of a member of `members`: itself when it is a code, the member's code
    /// when it is a name, else 22P02 (PostgreSQL: invalid input value for enum).
    fn enum_code(members: &[(String, String)], col: &str, text: &str) -> Result<String, String> {
        if members.iter().any(|(_, c)| c == text) {
            return Ok(text.to_string());
        }
        if let Some((_, c)) = members.iter().find(|(n, _)| n == text) {
            return Ok(c.clone());
        }
        let list = members.iter().map(|(n, c)| format!("{c} ({n})")).collect::<Vec<_>>().join(", ");
        Err(format!("22P02:invalid input value for enum column \"{col}\": \"{text}\"; the column holds the codes {list}"))
    }

    /// The literal or parameter `x`, compared with an enum column, with its text taken as a code.
    fn enum_operand(members: &[(String, String)], col: &str, x: &Expr, params: &[Val]) -> Result<Option<Expr>, String> {
        let text = match x {
            Expr::Lit(Val::Text(t)) => t.clone(),
            Expr::Param(n) => match n.checked_sub(1).and_then(|i| params.get(i)) {
                Some(Val::Text(t)) => t.clone(),
                _ => return Ok(None),
            },
            _ => return Ok(None),
        };
        Ok(Some(Expr::Lit(Val::Text(Self::enum_code(members, col, &text)?))))
    }

    fn enum_expr(&self, sc: &Scope, e: &Expr, params: &[Val], changed: &mut bool) -> Result<Expr, String> {
        let again = |x: &Expr, ch: &mut bool| self.enum_expr(sc, x, params, ch);
        Ok(match e {
            Expr::Bin(o, a, b) if matches!(o.as_str(), "=" | "<>" | "<" | "<=" | ">" | ">=") => {
                let (mut a2, mut b2) = ((**a).clone(), (**b).clone());
                if let Some((m, col)) = self.enum_column(sc, a)
                    && let Some(x) = Self::enum_operand(m, col, b, params)?
                {
                    b2 = x;
                    *changed = true;
                }
                if let Some((m, col)) = self.enum_column(sc, b)
                    && let Some(x) = Self::enum_operand(m, col, a, params)?
                {
                    a2 = x;
                    *changed = true;
                }
                Expr::Bin(o.clone(), Box::new(a2), Box::new(b2))
            }
            Expr::Bin(o, a, b) if o == "and" || o == "or" => Expr::Bin(o.clone(), Box::new(again(a, changed)?), Box::new(again(b, changed)?)),
            Expr::Not(a) => Expr::Not(Box::new(again(a, changed)?)),
            Expr::In(a, list, neg) => match self.enum_column(sc, a) {
                Some((m, col)) => {
                    let mut out = vec![];
                    for x in list {
                        match Self::enum_operand(m, col, x, params)? {
                            Some(y) => {
                                *changed = true;
                                out.push(y);
                            }
                            None => out.push(x.clone()),
                        }
                    }
                    Expr::In(a.clone(), out, *neg)
                }
                None => e.clone(),
            },
            Expr::Between(a, lo, hi, neg) => match self.enum_column(sc, a) {
                Some((m, col)) => {
                    let one = |x: &Expr, ch: &mut bool| -> Result<Box<Expr>, String> {
                        Ok(Box::new(match Self::enum_operand(m, col, x, params)? {
                            Some(y) => {
                                *ch = true;
                                y
                            }
                            None => x.clone(),
                        }))
                    };
                    Expr::Between(a.clone(), one(lo, changed)?, one(hi, changed)?, *neg)
                }
                None => e.clone(),
            },
            _ => e.clone(),
        })
    }

    /// `s` with the text literals and parameters that are compared with an enum column in its
    /// WHERE, HAVING and join conditions replaced by the member's code; `None` when nothing
    /// changed.
    fn enum_literals(&self, s: &Select, sc: &Scope, params: &[Val]) -> Result<Option<Select>, String> {
        if !sc
            .srcs
            .iter()
            .any(|b| matches!(b.source, Source::User(ti) if self.tables.get(ti).is_some_and(|t| t.columns.iter().any(|c| !c.enum_members.is_empty()))))
        {
            return Ok(None);
        }
        let mut changed = false;
        let mut out = s.clone();
        out.where_ = s.where_.as_ref().map(|e| self.enum_expr(sc, e, params, &mut changed)).transpose()?;
        out.having = s.having.as_ref().map(|e| self.enum_expr(sc, e, params, &mut changed)).transpose()?;
        for f in out.from.iter_mut() {
            if let Some((_, Some(on))) = &mut f.join {
                *on = self.enum_expr(sc, on, params, &mut changed)?;
            }
        }
        Ok(changed.then_some(out))
    }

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
        let memory = Arc::default();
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
            row_ruled: Cell::new(false),
            stmt_end: Cell::new(None),
            ticks: Cell::new(0),
            temps: crate::meter::Hold::new(&memory),
            memory,
            txn: Default::default(),
            warnings: vec![],
            can_profile: false,
        }
    }

    /// Whether the session's statements may write (docs/sql.md, "Writes as DL/I calls").
    pub fn writes(&self) -> bool {
        self.data.writes()
    }

    /// Parse a statement as this session takes it (writes when its source takes them).
    pub fn parse(&self, q: &str) -> Result<Stmt, String> {
        crate::sql::parse_writes(&crate::pgcat::normalize(q), self.writes())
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
        if let Some(v) = self.show_read_only(&n) {
            return Ok(v);
        }
        // The limit that applies, not the value last SET: a session cannot raise its user's limit.
        if n == "statement_timeout" {
            return Ok(duration_text(self.statement_limit().0.unwrap_or(0)));
        }
        if let Some(v) = self.vars.get(&n) {
            return Ok(v.clone());
        }
        Ok(match n.as_str() {
            "server_version" => crate::server::SERVER_VERSION.into(),
            "server_version_num" => "160000".into(),
            "server_encoding" | "client_encoding" => "UTF8".into(),
            "standard_conforming_strings" | "integer_datetimes" => "on".into(),
            "transaction_isolation" | "default_transaction_isolation" => "read committed".into(),
            "datestyle" => "ISO, MDY".into(),
            "timezone" => "UTC".into(),
            "intervalstyle" => "postgres".into(),
            "max_identifier_length" => "63".into(),
            "max_index_keys" => "32".into(),
            // PostgreSQL 16 documentation, 20.11.1 "Statement Behavior".
            "default_table_access_method" => "heap".into(),
            "search_path" => self.search_path().join(", "),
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
        if self.failed && !matches!(st, Stmt::Commit | Stmt::Rollback | Stmt::Chain(_) | Stmt::Savepoint { tag: "ROLLBACK", .. } | Stmt::Empty) {
            return Err("25P02:current transaction is aborted, commands ignored until end of transaction block".into());
        }
        let write = matches!(st, Stmt::Insert(_) | Stmt::Update(_) | Stmt::Delete(_));
        let zone = self.vars.get("oliviadb.tz").map_or(crate::datetime::Zone::Utc, |k| crate::datetime::Zone::from_key(k));
        crate::datetime::set_zone(zone.clone());
        self.stmt_end.set(self.statement_end());
        let r = self.run_one(st, params);
        self.stmt_end.set(None);
        let r = r.map(|o| match o {
            // Timestamps with time zone are shown in the session's zone.
            Outcome::Rows(mut rs) if zone != crate::datetime::Zone::Utc => {
                for (i, (_, ty)) in rs.cols.clone().iter().enumerate() {
                    if *ty == SqlType::Timestamptz {
                        for row in rs.rows.iter_mut() {
                            if let Some(Val::Text(t)) = row.get(i)
                                && let Ok(us) = crate::datetime::parse_timestamptz(t)
                            {
                                row[i] = Val::Text(crate::datetime::fmt_timestamptz_zoned(us));
                            }
                        }
                    }
                }
                Outcome::Rows(rs)
            }
            o => o,
        });
        if write && r.is_ok() && self.in_txn {
            self.wrote();
        }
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
        // PostgreSQL 16 documentation, SET TRANSACTION: a read-only transaction refuses writes (25006).
        let write = match st {
            Stmt::Insert(_) => Some("INSERT"),
            Stmt::Update(_) => Some("UPDATE"),
            Stmt::Delete(_) => Some("DELETE"),
            _ => None,
        };
        if let Some(w) = write
            && self.read_only()
        {
            return Err(format!("25006:cannot execute {w} in a read-only transaction"));
        }
        if write.is_some() || matches!(st, Stmt::Select(_) | Stmt::Explain { .. }) {
            self.queried();
        }
        match st {
            Stmt::Empty => Ok(Outcome::Command(String::new())),
            Stmt::BeginAs(read_only) => {
                self.begin_block(*read_only);
                Ok(Outcome::Command("BEGIN".into()))
            }
            Stmt::Commit => {
                let failed = std::mem::take(&mut self.failed);
                self.end_block(!failed);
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
                self.end_block(false);
                self.data.end_unit(false)?;
                Ok(Outcome::Command("ROLLBACK".into()))
            }
            Stmt::Chain(commit) => {
                if !self.in_txn {
                    return Err("25P01:AND CHAIN can only be used in transaction blocks".into());
                }
                let read_only = self.read_only();
                let done = self.run_one(if *commit { &Stmt::Commit } else { &Stmt::Rollback }, params)?;
                self.begin_block(Some(read_only));
                Ok(done)
            }
            Stmt::Savepoint { tag, name } => {
                self.savepoint(tag, name)?;
                Ok(Outcome::Command((*tag).into()))
            }
            Stmt::Insert(i) => self.insert(i, params),
            Stmt::Update(u) => self.update(u, params),
            Stmt::Delete(d) => self.delete(d, params),
            Stmt::Ignored(t) => Ok(Outcome::Command(t.clone())),
            Stmt::DiscardAll => {
                self.set("all", None)?;
                Ok(Outcome::Command("DISCARD ALL".into()))
            }
            Stmt::Set(name, v) => {
                self.set(name, v.as_deref())?;
                Ok(Outcome::Command("SET".into()))
            }
            Stmt::Reset(name) => {
                self.set(name, None)?;
                Ok(Outcome::Command("RESET".into()))
            }
            Stmt::SetLocal(name, v) => {
                self.set_local(name, v.as_deref())?;
                Ok(Outcome::Command("SET".into()))
            }
            Stmt::Show(name) => {
                let v = self.show(name)?;
                Ok(Outcome::Rows(ResultSet { cols: vec![(name.to_ascii_lowercase(), SqlType::Text)], rows: vec![vec![Val::Text(v)]], tag: "SHOW".into() }))
            }
            Stmt::Explain { select: s, analyze } => {
                let bound = Self::bind_as_of(s, params)?;
                let s: &Select = &bound;
                self.row_ruled.set(false);
                let mut lines = self.explain(s, params)?;
                if *analyze {
                    self.data.begin(self.as_of(s)?.is_some())?;
                    let started = std::time::Instant::now();
                    let (result, stats) = oliviadb_observe::profile(|| self.select(s, params));
                    let elapsed = started.elapsed();
                    lines.push(format!("Actual output rows: {}", result?.rows.len()));
                    // As PostgreSQL's last line of EXPLAIN ANALYZE: the time to run the statement.
                    lines.push(format!("Execution Time: {:.3} ms", elapsed.as_secs_f64() * 1000.0));
                    // What was read includes what a row rule hides, so under one it is not said.
                    if self.row_ruled.get() {
                        lines.push("Entries examined, storage reads and phase times: not shown under a row rule".into());
                    } else {
                        lines.push(format!("Entries examined: {}", self.last_read.get()));
                        lines.push(format!("Storage reads: {}; bytes: {}", stats.reads, stats.bytes));
                        for phase in oliviadb_observe::PHASES {
                            lines.push(format!("{}: {} ns", phase.name(), stats.nanos(phase)));
                        }
                    }
                }
                Ok(Outcome::Rows(ResultSet {
                    cols: vec![("QUERY PLAN".into(), SqlType::Text)],
                    rows: lines.into_iter().map(|l| vec![Val::Text(l)]).collect(),
                    tag: "EXPLAIN".into(),
                }))
            }
            Stmt::Select(s) => {
                let bound = Self::bind_as_of(s, params)?;
                let s: &Select = &bound;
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
        let fi = FromItem { schema: schema.clone(), name: name.to_string(), alias: None, join: None, sub: None, values: None };
        match self.find_table(&fi)? {
            Some(i) => Ok(self.tables[i].clone()),
            None => Err(format!("42P01:relation \"{}{name}\" does not exist", schema.as_ref().map(|s| format!("{s}.")).unwrap_or_default())),
        }
    }

    fn column_ix(t: &Table, c: &str) -> Result<usize, String> {
        t.columns.iter().position(|x| x.name == *c).ok_or_else(|| format!("42703:column \"{c}\" of relation \"{}\" does not exist", t.name))
    }

    fn plain_select(items: Vec<Item>, from: Vec<FromItem>, where_: Option<Expr>) -> Select {
        Select { distinct: false, items, from, where_, group_by: vec![], having: None, order: vec![], nulls: vec![], limit: None, offset: None, as_of: None }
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
        let from = vec![FromItem {
            schema: schema.clone().or_else(|| Some(t.schema.clone())),
            name: t.name.clone(),
            alias: Some(a),
            join: None,
            sub: None,
            values: None,
        }];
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
    pub(crate) fn version_of(&self, a: &AsOf, dbd: Option<&str>) -> Result<u64, String> {
        self.data.version_of(a, dbd)
    }

    /// The statement with `AS OF TIMESTAMP $n` bound to the text of its parameter (UTC, as the
    /// literal form is read).
    fn bind_as_of<'a>(s: &'a Select, params: &[Val]) -> Result<std::borrow::Cow<'a, Select>, String> {
        let Some(AsOf::TimestampParam(n)) = &s.as_of else { return Ok(std::borrow::Cow::Borrowed(s)) };
        let v = n.checked_sub(1).and_then(|i| params.get(i)).ok_or_else(|| format!("08P01:there is no parameter ${n}"))?;
        let text = match v {
            Val::Text(t) | Val::Char(t, _) => t.clone(),
            Val::Null => return Err(format!("22004:AS OF TIMESTAMP ${n} is null")),
            _ => return Err(format!("42804:AS OF TIMESTAMP ${n} must be text (YYYY-MM-DD HH:MM:SS[.ffffff], UTC)")),
        };
        let mut b = s.clone();
        b.as_of = Some(AsOf::Timestamp(text));
        Ok(std::borrow::Cow::Owned(b))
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
        let held = crate::meter::Hold::new(&self.memory);
        for fi in &s.from {
            let kind = fi.join.as_ref().map_or(JoinKind::Inner, |j| j.0);
            let qual = fi.alias.clone().unwrap_or_else(|| fi.name.clone());
            if srcs.iter().any(|b: &Bound| b.qual == qual) {
                return Err(format!("42712:table name \"{qual}\" specified more than once"));
            }
            let (source, cols) = if let Some((vrows, names)) = &fi.values {
                let none = Scope { srcs: vec![], width: 0, _held: None };
                let c = Ctx { sc: &none, row: &[], group: None, params, session: self };
                let mut rows = vec![];
                for r in vrows {
                    rows.push(r.iter().map(|e| c.eval(e)).collect::<Result<Vec<_>, _>>()?);
                }
                // A column's type is that of its first row's expression.
                let cols: Vec<(String, SqlType)> =
                    names.iter().enumerate().map(|(k, n)| (n.clone(), self.static_type(&vrows[0][k], &none).unwrap_or(SqlType::Text))).collect();
                (Source::Virtual((cols.clone(), rows)), cols)
            } else if let Some(q) = &fi.sub {
                let rs = self.select(q, params)?;
                let cols = rs.cols.clone();
                (Source::Virtual((rs.cols, rs.rows)), cols)
            } else if let Some(ti) = self.find_table(fi)? {
                if self.data.row_rule(&self.tables[ti]) {
                    self.row_ruled.set(true);
                }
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
            if let Source::Virtual((_, rows)) = &source {
                for r in rows {
                    held.row(r)?;
                }
            }
            let w = cols.len();
            srcs.push(Bound { qual, source, cols, offset: off, kind });
            off += w;
        }
        Ok(Scope { srcs, width: off, _held: Some(held) })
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
        // A condition on a second column of the key reads by key, as on the key column, so a
        // value the code page cannot hold is refused there too (OliviaDB/oliviadb#938).
        if let Source::User(ti) = sc.srcs[i].source {
            let t = &self.tables[ti];
            for &(a, k) in &t.key_aliases {
                if t.columns[a].plain()
                    && !out.contains_key(&k)
                    && let Some(e) = out.get(&a).cloned()
                {
                    out.insert(k, e);
                }
            }
        }
        Ok(out)
    }

    /// An `IN (...)` condition on a key column of user table source `i` that no equality
    /// already fixes, and whose list depends only on earlier sources: the column's slot and
    /// the list. The data are then read by one lookup per value (a statement with `IN` over
    /// a key is the union of its `=` lookups: PostgreSQL 16 documentation, 9.25.1 `IN`).
    ///
    /// `col = ANY (array)` (an array parameter, `ARRAY[...]`, a text array) is the same list:
    /// the result is then the one expression that holds the array, and the flag is true
    /// (PostgreSQL 16 documentation, 9.25.3 `ANY`/`SOME` (array): the result is true if any
    /// comparison with an element is true).
    fn in_list<'e>(&self, sc: &Scope, i: usize, t: &Table, keys: &HashMap<usize, Expr>, conds: &'e [Expr]) -> Option<(usize, &'e [Expr], bool)> {
        for c in conds {
            let (a, list, array): (&Expr, &[Expr], bool) = match c {
                Expr::In(a, list, false) => (a, list, false),
                Expr::Func(f, args, false, false) if f == "any" && matches!(&args[..], [Expr::Lit(Val::Text(o)), _, _] if o == "=") => {
                    (&args[1], &args[2..], true)
                }
                _ => continue,
            };
            let Expr::Col(q, n) = a else { continue };
            let Ok((si, slot)) = sc.resolve(q, n) else { continue };
            let col = slot.checked_sub(sc.srcs[i].offset)?;
            // A second column of the key lists the key's values.
            let col = t.key_aliases.iter().find(|&&(a, _)| a == col && si == i && t.columns[a].plain()).map_or(col, |&(_, k)| k);
            if si != i || keys.contains_key(&col) || !t.columns[col].plain() || !(0..t.path.len()).any(|l| t.key_cols(l).contains(&col)) {
                continue;
            }
            let mut r = vec![];
            if !(list.iter().all(|e| refs(e, sc, &mut r).is_ok() && !has_agg(e)) && r.iter().all(|&x| x < i)) {
                continue;
            }
            // Only when a value fixes one more level of the key than the conditions do
            // (a part of a composite key does not: the table would be scanned once per value).
            let levels = |ks: &HashMap<usize, Expr>| {
                self.fixed(t, ks, &mut |_| Ok(Val::Int(1))).ok().flatten().map_or(0, |f| f.iter().filter(|x| x.key.is_some()).count())
            };
            let mut with = keys.clone();
            with.insert(col, Expr::Lit(Val::Int(1)));
            if levels(&with) > levels(keys) {
                return Some((col, list, array));
            }
        }
        None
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
        // The bounds the conditions give the key column, as (below?, the other side,
        // inclusive): `col > x`, `col >= x`, `x < col`, `x <= col` bound it from below;
        // `col < x`, `col <= x`, `x > col`, `x >= col` from above; `col BETWEEN x AND y` is
        // `col >= x AND col <= y` (PostgreSQL 16 documentation, 9.2 "Comparison Functions and
        // Operators").
        let mut bounds: Vec<(bool, &Expr, bool)> = vec![];
        let mut like_bounds: Vec<String> = vec![];
        let is_key = |e: &Expr| match e {
            Expr::Col(q, n) => sc.resolve(q, n).is_ok_and(|(si, slot)| si == i && slot - sc.srcs[i].offset == kc),
            _ => false,
        };
        for c in conds {
            match c {
                Expr::Bin(o, a, b) => {
                    let (below, other, inclusive) = match (o.as_str(), is_key(a), is_key(b)) {
                        (">", true, _) => (true, &**b, false),
                        (">=", true, _) => (true, &**b, true),
                        ("<", _, true) => (true, &**a, false),
                        ("<=", _, true) => (true, &**a, true),
                        ("<", true, _) => (false, &**b, false),
                        ("<=", true, _) => (false, &**b, true),
                        (">", _, true) => (false, &**a, false),
                        (">=", _, true) => (false, &**a, true),
                        _ => continue,
                    };
                    bounds.push((below, other, inclusive));
                }
                Expr::Between(a, lo, hi, false) if is_key(a) => {
                    bounds.push((true, &**lo, true));
                    bounds.push((false, &**hi, true));
                }
                // `col LIKE 'abc%'` on a text key: the keys from `abc` up to, not including,
                // `abd` (the pattern's literal prefix and the prefix with its last character
                // one code point higher; PostgreSQL 16 documentation, 9.7.1 `LIKE`).
                Expr::Like(a, p, false, false) if is_key(a) && matches!(t.columns[kc].ty, SqlType::Text | SqlType::Varchar(_)) => {
                    let mut r = vec![];
                    if refs(p, sc, &mut r).is_err() || !r.iter().all(|&s| s < i) || has_agg(p) {
                        continue;
                    }
                    if let Ok(v) = val(p)
                        && let Some(pat) = v.as_text()
                    {
                        let prefix: String = pat.chars().take_while(|c| !matches!(c, '%' | '_' | '\\')).collect();
                        if !prefix.is_empty() {
                            like_bounds.push(prefix);
                        }
                    }
                }
                _ => {}
            }
        }
        for prefix in like_bounds {
            if h.lower.is_none() {
                h.lower = Some(Lower { col: kc, text: prefix.clone(), inclusive: true });
            }
            if h.upper.is_none() {
                let mut chars: Vec<char> = prefix.chars().collect();
                while let Some(last) = chars.pop() {
                    if let Some(next) = (last as u32 + 1..=0x10FFFF).find_map(char::from_u32) {
                        chars.push(next);
                        h.upper = Some(Lower { col: kc, text: chars.into_iter().collect(), inclusive: false });
                        break;
                    }
                }
            }
        }
        for (below, other, inclusive) in bounds {
            let slot = if below { &mut h.lower } else { &mut h.upper };
            if slot.is_some() {
                continue;
            }
            let mut r = vec![];
            if refs(other, sc, &mut r).is_err() || !r.iter().all(|&s| s < i) || has_agg(other) {
                continue;
            }
            if let Ok(v) = val(other)
                && !v.is_null()
                // A value of a database with EBCDIC key order compares in that order, which
                // bounds no walk of a table that is in another.
                && (!matches!(v, Val::Char(_, true)) || self.data.ebcdic_order(t))
                && let Some(text) = v.as_text()
            {
                *slot = Some(Lower { col: kc, text, inclusive });
            }
        }
        h
    }

    /// Whether a one-table statement's ORDER BY is the order its rows come in from a data
    /// source that reads in key order: ascending key columns (text, integers), from the
    /// first one that no equality fixes, in the order of the key. Its first rows are then
    /// the first rows read. `Some(true)`: all of them descending, and the data reads the
    /// table backwards ([`Data::key_reverse`]): the first rows are the first rows read
    /// backwards.
    fn ordered_by_key(&self, s: &Select, sc: &Scope, post: &[Vec<Expr>]) -> Option<bool> {
        let [b] = &sc.srcs[..] else { return None };
        let Source::User(ti) = &b.source else { return None };
        let t = &self.tables[*ti];
        if !self.data.key_ordered_table(t) || s.order.is_empty() || t.kind != TableKind::Base {
            return None;
        }
        let keys = self.key_exprs(sc, 0, &post[0]).ok()?;
        // An IN list reads its values one lookup at a time, in the list's order.
        if self.in_list(sc, 0, t, &keys, &post[0]).is_some() {
            return None;
        }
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
        let descending = s.order.first().is_some_and(|o| o.1);
        for (e, desc) in &s.order {
            let Expr::Col(q, n) = e else { return None };
            let Ok((0, slot)) = sc.resolve(q, n) else { return None };
            // Every column the same way: a mix is neither the key's order nor its reverse.
            if *desc != descending {
                return None;
            }
            want.push(slot - b.offset);
        }
        let skip = seq.iter().take_while(|c| keys.contains_key(c) && !want.contains(c)).count();
        let rest = &seq[skip..];
        let ok = want.len() <= rest.len() && rest[..want.len()] == want[..] && want.iter().all(|&c| t.columns[c].plain() && ordered_type(&t.columns[c].ty));
        (ok && (!descending || self.data.key_reverse(t))).then_some(descending)
    }

    fn statement_end(&self) -> Option<(Instant, &'static str)> {
        let (ms, by) = self.statement_limit();
        ms.map(|m| (Instant::now() + Duration::from_millis(m), by))
    }

    /// The statement time in milliseconds (`None`: none) and which setting it is.
    pub(crate) fn statement_limit(&self) -> (Option<u64>, &'static str) {
        let set: Option<u64> = self.vars.get("statement_timeout").and_then(|v| v.parse().ok()).filter(|&v| v > 0);
        let ms = match (self.limits.timeout_ms, set) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        let by = match (self.limits.timeout_ms, set) {
            (Some(a), Some(b)) if b <= a => "the session's statement_timeout",
            (None, Some(_)) => "the session's statement_timeout",
            _ => "the user's timeout_ms limit",
        };
        (ms, by)
    }

    /// Count one step of evaluation: the statement ends at its time or when cancelled.
    fn tick(&self) -> Result<(), String> {
        let n = self.ticks.get().wrapping_add(1);
        self.ticks.set(n);
        if !n.is_multiple_of(TICKS) {
            return Ok(());
        }
        if self.cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return Err("57014:canceling statement due to user request".into());
        }
        match self.stmt_end.get() {
            Some((end, by)) if Instant::now() > end => Err(format!("57014:canceling statement due to statement timeout ({by})")),
            _ => Ok(()),
        }
    }

    fn budget(&self) -> Budget {
        let end = self.stmt_end.get().or_else(|| self.statement_end());
        Budget {
            timeout_by: end.map_or("the user's timeout_ms limit", |e| e.1),
            deadline: end.map(|e| e.0),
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
        reverse: bool,
        budget: &Budget,
        hold: &crate::meter::Hold,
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
        let mut lv = Levels { s: self, sc, on, post, versions, params, stop, reverse, budget, hold, out: &mut out };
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
                AsOf::TimestampParam(n) => format!("as of ${n} (version {})", out.first().copied().unwrap_or(now)),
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
            let sc = Scope { srcs: vec![], width: 0, _held: None };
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

    /// Column names of `e` against the scopes (innermost first): a name no scope has is
    /// 42703, found when the statement is planned, as PostgreSQL does, not when a row is
    /// evaluated (PostgreSQL 16 documentation, Appendix A, 42703 undefined_column; 4.2.1
    /// "Column References"). `aliases` are the select list's names, which GROUP BY and
    /// ORDER BY may use bare. A subquery without derived tables is checked with its outer
    /// scopes; one with derived tables is checked when it runs.
    fn check_columns(&self, e: &Expr, scopes: &[&Scope], aliases: &[String], params: &[Val]) -> Result<(), String> {
        match e {
            Expr::Col(q, n) => {
                let mut first = None;
                for sc in scopes {
                    match sc.resolve(q, n) {
                        Ok(_) => return Ok(()),
                        Err(m) if m.starts_with("42702") => return Err(m),
                        Err(m) => {
                            first.get_or_insert(m);
                        }
                    }
                }
                if q.is_none() && aliases.iter().any(|a| a == n) {
                    return Ok(());
                }
                return Err(first.unwrap_or_else(|| format!("42703:column \"{n}\" does not exist")));
            }
            Expr::Sub(q) | Expr::Exists(q) | Expr::InSub(_, q, _) => {
                if let Expr::InSub(a, ..) = e {
                    self.check_columns(a, scopes, aliases, params)?;
                }
                self.check_select(q, scopes, params)?;
                return Ok(());
            }
            _ => {}
        }
        for c in children(e) {
            self.check_columns(c, scopes, aliases, params)?;
        }
        Ok(())
    }

    fn check_select(&self, s: &Select, outer: &[&Scope], params: &[Val]) -> Result<(), String> {
        if s.from.iter().any(|f| f.sub.is_some()) {
            return Ok(());
        }
        let sc = self.bind(s, params)?;
        let mut scopes: Vec<&Scope> = vec![&sc];
        scopes.extend(outer);
        self.check_select_in(s, &scopes, params)
    }

    fn check_select_in(&self, s: &Select, scopes: &[&Scope], params: &[Val]) -> Result<(), String> {
        let mut aliases = vec![];
        for it in &s.items {
            if let Item::Expr(e, a) = it {
                aliases.push(a.clone().unwrap_or_else(|| default_name(e)));
            }
        }
        for it in &s.items {
            match it {
                Item::Expr(e, _) => self.check_columns(e, scopes, &[], params)?,
                Item::Star(Some(q)) if !scopes[0].srcs.iter().any(|b| b.qual == *q) => {
                    return Err(format!("42P01:missing FROM-clause entry for table \"{q}\""));
                }
                Item::Star(_) => {}
            }
        }
        for e in s.where_.iter().chain(s.having.iter()) {
            self.check_columns(e, scopes, &[], params)?;
        }
        for e in s.group_by.iter().chain(s.order.iter().map(|o| &o.0)) {
            if matches!(e, Expr::Lit(Val::Int(_))) {
                continue;
            }
            self.check_columns(e, scopes, &aliases, params)?;
        }
        for fi in &s.from {
            if let Some((_, Some(on))) = &fi.join {
                self.check_columns(on, scopes, &[], params)?;
            }
        }
        Ok(())
    }

    pub fn select(&self, s: &Select, params: &[Val]) -> Result<ResultSet, String> {
        let _temps = self.temps_guard();
        let sc = self.bind(s, params)?;
        // A text compared with an enum column is a member's code; a member's name is taken for
        // its code, and a text that is neither is refused (it would match nothing).
        let rewritten = self.enum_literals(s, &sc, params)?;
        let s = rewritten.as_ref().unwrap_or(s);
        self.check_select_in(s, &[&sc], params)?;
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
        if out_exprs.len() > MAX_COLUMNS {
            return Err(format!("54011:target lists can have at most {MAX_COLUMNS} entries"));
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
        let by_key = if s.order.is_empty() { Some(false) } else { self.ordered_by_key(s, &sc, &post) };
        let first_rows = !aggregate && !s.distinct && by_key.is_some();
        let stop = if first_rows { limit.map(|l| l + offset) } else { None };
        // Backwards only when the first rows are all that is read: without a limit the
        // rows are sorted as any others.
        let reverse = first_rows && stop.is_some() && by_key == Some(true);
        let hold = crate::meter::Hold::new(&self.memory);
        let rows = if stop == Some(0) { vec![] } else { self.rows(&sc, &on, &post, &versions, params, stop, reverse, &budget, &hold)? };
        self.last_read.set(budget.read.get());
        let has_window = out_exprs.iter().any(|(_, e)| matches!(e, Expr::RowNumber(..)));
        // Fast path for non-aggregate, non-window SELECT without HAVING (including point
        // lookups, keyset pages, and simple scans): avoids single-row group Vec allocations,
        // per-cell Scope::resolve calls, per-cell Val clones, and redundant sorting when the
        // data source already returned rows in ORDER BY order.
        if !aggregate && !has_window && s.having.is_none() {
            enum OutCol<'a> {
                Slot(usize),
                Expr(&'a Expr),
            }
            let mut plan: Vec<OutCol<'_>> = Vec::with_capacity(out_exprs.len());
            let mut all_slots = true;
            let mut slot_uses = vec![0usize; sc.width];
            for (_, e) in &out_exprs {
                if let Expr::Col(q, n) = e
                    && let Ok((_, slot)) = sc.resolve(q, n)
                {
                    if slot < slot_uses.len() {
                        slot_uses[slot] += 1;
                    }
                    plan.push(OutCol::Slot(slot));
                } else {
                    all_slots = false;
                    plan.push(OutCol::Expr(e));
                }
            }
            let already_sorted = s.order.is_empty() || (!s.distinct && first_rows && (by_key == Some(false) || reverse) && s.nulls.iter().all(|n| n.is_none()));
            let out_rows: Vec<Vec<Val>> = if already_sorted && !s.distinct {
                let unique_slots = all_slots && slot_uses.iter().all(|&u| u <= 1);
                let identity = unique_slots && plan.len() == sc.width && plan.iter().enumerate().all(|(j, p)| matches!(p, OutCol::Slot(slot) if *slot == j));
                let slice = rows.into_iter().skip(offset).take(limit.unwrap_or(usize::MAX));
                if identity {
                    slice.collect()
                } else if unique_slots {
                    let mut out = Vec::with_capacity(slice.size_hint().0);
                    for mut r in slice {
                        let mut vals = Vec::with_capacity(plan.len());
                        for p in &plan {
                            if let OutCol::Slot(slot) = *p {
                                vals.push(r.get_mut(slot).map(|v| std::mem::replace(v, Val::Null)).unwrap_or(Val::Null));
                            }
                        }
                        hold.row(&vals)?;
                        out.push(vals);
                    }
                    out
                } else {
                    let mut out = Vec::with_capacity(slice.size_hint().0);
                    for r in slice {
                        let _temps = self.temps_guard();
                        let c = Ctx { sc: &sc, row: &r, group: None, params, session: self };
                        let mut vals = Vec::with_capacity(plan.len());
                        for p in &plan {
                            match *p {
                                OutCol::Slot(slot) => vals.push(c.copy(r.get(slot))?),
                                OutCol::Expr(e) => vals.push(c.eval(e)?),
                            }
                        }
                        hold.row(&vals)?;
                        out.push(vals);
                    }
                    out
                }
            } else {
                let mut result: Vec<(Vec<Val>, Vec<Val>)> = Vec::with_capacity(rows.len());
                for r in &rows {
                    let _temps = self.temps_guard();
                    let c = Ctx { sc: &sc, row: r, group: None, params, session: self };
                    let mut vals = Vec::with_capacity(plan.len());
                    for p in &plan {
                        match *p {
                            OutCol::Slot(slot) => vals.push(c.copy(r.get(slot))?),
                            OutCol::Expr(e) => vals.push(c.eval(e)?),
                        }
                    }
                    let mut keys = Vec::with_capacity(s.order.len());
                    for (e, _) in &s.order {
                        let (v, ke): (Val, &Expr) = match e {
                            Expr::Lit(Val::Int(n)) => {
                                let at = (*n as usize).wrapping_sub(1);
                                (c.copy(Some(vals.get(at).ok_or_else(|| format!("42P10:ORDER BY position {n} is not in select list"))?))?, &out_exprs[at].1)
                            }
                            Expr::Col(None, n) if out_exprs.iter().any(|(a, _)| a == n) && sc.resolve(&None, n).is_err() => {
                                let at = out_exprs.iter().position(|(a, _)| a == n).unwrap();
                                (c.copy(Some(&vals[at]))?, &out_exprs[at].1)
                            }
                            e => (c.eval(e)?, e),
                        };
                        keys.push(iv_key(&c, ke, v)?);
                    }
                    hold.row(&vals)?;
                    hold.row(&keys)?;
                    result.push((vals, keys));
                }
                if s.distinct {
                    let mut seen = std::collections::HashSet::new();
                    let c = Ctx { sc: &sc, row: &[], group: None, params, session: self };
                    let mut dup = vec![];
                    for (v, _) in &result {
                        let key = distinct_key(&c, &out_exprs, v)?;
                        hold.add(key.len())?;
                        dup.push(seen.insert(key));
                    }
                    let mut it = dup.into_iter();
                    result.retain(|_| it.next().unwrap_or(true));
                }
                if !s.order.is_empty() && !already_sorted {
                    one_order(&mut result, |r| &mut r.1);
                    result.sort_by(|a, b| {
                        for (i, (_, desc)) in s.order.iter().enumerate() {
                            let o = a.1[i].sort_cmp(&b.1[i]);
                            let o = match (s.nulls.get(i).copied().flatten(), a.1[i].is_null() != b.1[i].is_null()) {
                                (Some(first), true) => {
                                    if a.1[i].is_null() == first {
                                        Ordering::Less
                                    } else {
                                        Ordering::Greater
                                    }
                                }
                                _ if *desc => o.reverse(),
                                _ => o,
                            };
                            if o != Ordering::Equal {
                                return o;
                            }
                        }
                        Ordering::Equal
                    });
                }
                result.into_iter().skip(offset).take(limit.unwrap_or(usize::MAX)).map(|r| r.0).collect()
            };
            let cols: Vec<(String, SqlType)> = out_exprs
                .iter()
                .enumerate()
                .map(|(j, (n, e))| {
                    let ty = match plan[j] {
                        OutCol::Slot(slot) => sc.ty(slot),
                        OutCol::Expr(_) => self.type_of(e, &sc, &out_rows, j),
                    };
                    (n.clone(), ty)
                })
                .collect();
            let n = out_rows.len();
            return Ok(ResultSet { cols, rows: out_rows, tag: format!("SELECT {n}") });
        }
        // Groups: every row its own, or by the GROUP BY values.
        let groups: Vec<Vec<Vec<Val>>> = if aggregate {
            let mut g: Vec<(Vec<Val>, Vec<Vec<Val>>)> = vec![];
            let mut ix: HashMap<String, usize> = HashMap::new();
            for r in rows {
                let _temps = self.temps_guard();
                let c = Ctx { sc: &sc, row: &r, group: None, params, session: self };
                let k: Vec<Val> = s.group_by.iter().map(|e| self.group_expr(e, &out_exprs, &c)).collect::<Result<_, _>>()?;
                let mut kv = Vec::with_capacity(k.len());
                for (e, v) in s.group_by.iter().zip(&k) {
                    // Equal intervals are one group (a month is 30 days), as in PostgreSQL.
                    kv.push(iv_key(&c, self.group_target(e, &out_exprs), c.copy(Some(v))?)?);
                }
                hold.add(crate::meter::row_bytes(&kv) + crate::meter::row_bytes(&k))?;
                let ks = group_key(&kv);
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
                let _temps = self.temps_guard();
                let c = Ctx { sc: &sc, row: &g[0], group: None, params, session: self };
                let p: Vec<Val> = part.iter().map(|x| c.eval(x).and_then(|v| iv_key(&c, x, v))).collect::<Result<_, _>>()?;
                let o: Vec<Val> = order.iter().map(|x| c.eval(&x.0).and_then(|v| iv_key(&c, &x.0, v))).collect::<Result<_, _>>()?;
                hold.row(&p)?;
                hold.row(&o)?;
                keyed.push((p, o, gi));
            }
            one_order(&mut keyed, |k| &mut k.0);
            one_order(&mut keyed, |k| &mut k.1);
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
            let _temps = self.temps_guard();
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
                let (v, ke): (Val, &Expr) = match e {
                    Expr::Lit(Val::Int(n)) => {
                        let at = (*n as usize).wrapping_sub(1);
                        (c.copy(Some(vals.get(at).ok_or_else(|| format!("42P10:ORDER BY position {n} is not in select list"))?))?, &out_exprs[at].1)
                    }
                    Expr::Col(None, n) if out_exprs.iter().any(|(a, _)| a == n) && sc.resolve(&None, n).is_err() => {
                        let at = out_exprs.iter().position(|(a, _)| a == n).unwrap();
                        (c.copy(Some(&vals[at]))?, &out_exprs[at].1)
                    }
                    e => (c.eval(e)?, e),
                };
                keys.push(iv_key(&c, ke, v)?);
            }
            hold.row(&vals)?;
            hold.row(&keys)?;
            result.push((vals, keys));
        }
        if s.distinct {
            let mut seen = std::collections::HashSet::new();
            let c = Ctx { sc: &sc, row: &[], group: None, params, session: self };
            let mut dup = vec![];
            for (v, _) in &result {
                let key = distinct_key(&c, &out_exprs, v)?;
                hold.add(key.len())?;
                dup.push(seen.insert(key));
            }
            let mut it = dup.into_iter();
            result.retain(|_| it.next().unwrap_or(true));
        }
        if !s.order.is_empty() {
            one_order(&mut result, |r| &mut r.1);
            result.sort_by(|a, b| {
                for (i, (_, desc)) in s.order.iter().enumerate() {
                    let o = a.1[i].sort_cmp(&b.1[i]);
                    let o = match (s.nulls.get(i).copied().flatten(), a.1[i].is_null() != b.1[i].is_null()) {
                        // NULLS FIRST or LAST said where the NULLs go, whatever the direction.
                        (Some(first), true) => {
                            if a.1[i].is_null() == first {
                                Ordering::Less
                            } else {
                                Ordering::Greater
                            }
                        }
                        _ if *desc => o.reverse(),
                        _ => o,
                    };
                    if o != Ordering::Equal {
                        return o;
                    }
                }
                Ordering::Equal
            });
        }
        let rows: Vec<Vec<Val>> = result.into_iter().skip(offset).take(limit.unwrap_or(usize::MAX)).map(|r| r.0).collect();
        let cols: Vec<(String, SqlType)> = out_exprs.iter().enumerate().map(|(j, (n, e))| (n.clone(), self.type_of(e, &sc, &rows, j))).collect();
        let n = rows.len();
        Ok(ResultSet { cols, rows, tag: format!("SELECT {n}") })
    }

    /// The expression a GROUP BY item stands for (a position names an output column).
    fn group_target<'a>(&self, e: &'a Expr, out: &'a [(String, Expr)]) -> &'a Expr {
        match e {
            Expr::Lit(Val::Int(n)) => out.get((*n as usize).wrapping_sub(1)).map_or(e, |o| &o.1),
            e => e,
        }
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

    /// The types PostgreSQL gives the parameters of a SELECT that compare with a column (`col = $1`,
    /// `col BETWEEN $1 AND $2`, `col IN ($1, ...)`) and that the client left unspecified (0):
    /// Describe announces them and a client sends the value in that type, in binary for
    /// numeric, date and timestamptz (PostgreSQL 16 documentation, 10.2 "Operators" and the
    /// protocol's "Parse": a parameter with no type is inferred). A column of a character
    /// type gives text, `LIMIT`/`OFFSET` bigint.
    pub fn infer_param_types(&self, st: &Stmt, types: &mut [u32]) {
        let Stmt::Select(s) = st else { return };
        if s.from.iter().any(|f| f.sub.is_some()) {
            return;
        }
        let Ok(sc) = self.bind(s, &[]) else { return };
        let oid_of = |t: SqlType| match t {
            SqlType::Varchar(_) => 25,
            t => t.oid(),
        };
        let mut set = |p: &Expr, other: &Expr, types: &mut [u32]| {
            if let (Expr::Param(n), Some(t)) = (p, self.static_type(other, &sc))
                && let Some(slot) = n.checked_sub(1).and_then(|i| types.get_mut(i))
                && *slot == 0
            {
                *slot = oid_of(t);
            }
        };
        fn walk(e: &Expr, set: &mut dyn FnMut(&Expr, &Expr, &mut [u32]), types: &mut [u32]) {
            match e {
                Expr::Bin(o, a, b) if matches!(o.as_str(), "=" | "<>" | "<" | "<=" | ">" | ">=") => {
                    set(a, b, types);
                    set(b, a, types);
                }
                Expr::Between(a, lo, hi, _) => {
                    set(lo, a, types);
                    set(hi, a, types);
                }
                Expr::In(a, list, _) => {
                    for x in list {
                        set(x, a, types);
                    }
                }
                _ => {}
            }
            for c in children(e) {
                walk(c, set, types);
            }
        }
        for e in s.where_.iter().chain(s.having.iter()) {
            walk(e, &mut set, types);
        }
        for f in &s.from {
            if let Some((_, Some(on))) = &f.join {
                walk(on, &mut set, types);
            }
        }
        // `timestamp - $1` / `timestamp + $1`: an unknown-type operand of a timestamp is an
        // interval (PostgreSQL 16 documentation, 10.2 "Operators": the unknown literal or
        // parameter takes the type the operator with a known operand accepts; `now() - '30 days'`).
        fn arith(e: &Expr, ex: &Session, sc: &Scope, types: &mut [u32]) {
            if let Expr::Bin(o, a, b) = e
                && matches!(o.as_str(), "+" | "-")
                && let (Some(t), Expr::Param(n)) = (ex.static_type(a, sc), &**b)
                && matches!(t, SqlType::Timestamp | SqlType::Timestamptz)
                && let Some(slot) = n.checked_sub(1).and_then(|i| types.get_mut(i))
                && *slot == 0
            {
                *slot = SqlType::Interval.oid();
            }
            for c in children(e) {
                arith(c, ex, sc, types);
            }
        }
        for e in s.where_.iter().chain(s.having.iter()).chain(s.items.iter().filter_map(|i| if let Item::Expr(e, _) = i { Some(e) } else { None })) {
            arith(e, self, &sc, types);
        }
        for e in s.limit.iter().chain(s.offset.iter()) {
            if let Expr::Param(n) = e
                && let Some(slot) = n.checked_sub(1).and_then(|i| types.get_mut(i))
                && *slot == 0
            {
                *slot = SqlType::Int8.oid();
            }
        }
    }

    /// A parameter of type interval is read as one: the statement with `$n::interval` where
    /// the client gave (or the inference found) oid 1186, so that arithmetic and comparison
    /// see the type PostgreSQL's Parse gives the parameter.
    pub fn bind_param_types(&self, st: Stmt, types: &[u32]) -> Stmt {
        let Stmt::Select(s) = st else { return st };
        if !types.contains(&SqlType::Interval.oid()) {
            return Stmt::Select(s);
        }
        let g = |x: &Expr| match x {
            Expr::Param(n) if n.checked_sub(1).and_then(|i| types.get(i)) == Some(&SqlType::Interval.oid()) => {
                Some(Expr::Cast(Box::new(x.clone()), "interval".into()))
            }
            _ => None,
        };
        Stmt::Select(Box::new(map_leaves_select(&s, &g)))
    }

    /// The type an expression has by the types of what it is made of, without reading rows:
    /// literals by their form (`10` int4, `10.0` numeric), casts by their target, arithmetic
    /// by PostgreSQL's operator rules, aggregates by their argument (PostgreSQL 16
    /// documentation, 9.21 "Aggregate Functions"). `None`: not known (a text literal, a
    /// parameter, an unknown function).
    fn static_type(&self, e: &Expr, sc: &Scope) -> Option<SqlType> {
        let st = |x: &Expr| self.static_type(x, sc);
        Some(match e {
            Expr::Col(q, n) => return sc.resolve(q, n).ok().map(|(_, slot)| sc.ty(slot)),
            Expr::Lit(v) => match v {
                Val::Int(i) if i32::try_from(*i).is_ok() => SqlType::Int4,
                Val::Int(_) => SqlType::Int8,
                Val::Num(_) => SqlType::Numeric(0, 0),
                Val::Float(_) => SqlType::Float8,
                Val::Bool(_) => SqlType::Bool,
                Val::Bytes(_) => SqlType::Bytea,
                Val::Char(t, _) => SqlType::Bpchar(t.chars().count()),
                Val::Text(_) | Val::Null => return None,
            },
            Expr::Param(_) => return None,
            Expr::Cast(_, t) => return type_by_name(t),
            Expr::Neg(a) => return st(a),
            Expr::Not(_) | Expr::IsNull(..) | Expr::In(..) | Expr::Like(..) | Expr::Between(..) | Expr::Exists(_) | Expr::InSub(..) => SqlType::Bool,
            Expr::RowNumber(..) => SqlType::Int8,
            Expr::Bin(o, a, b) => match o.as_str() {
                "=" | "<>" | "<" | "<=" | ">" | ">=" | "and" | "or" | "~" | "~*" | "!~" | "!~*" => SqlType::Bool,
                "||" => SqlType::Text,
                _ => {
                    // Each side once: asking twice per level doubles the work with every operator.
                    let (ta, tb) = (st(a), st(b));
                    return temporal_result(o, ta, tb, a, b).or_else(|| promote(ta, tb));
                }
            },
            Expr::Func(n, args, ..) => match n.as_str() {
                "count" | "pg_backend_pid" | "oliviadb_version" | "oliviadb_position" => SqlType::Int8,
                "length" | "char_length" | "octet_length" | "character_length" => SqlType::Int4,
                "sum" => match args.first().and_then(st) {
                    Some(SqlType::Int2 | SqlType::Int4) => SqlType::Int8,
                    Some(SqlType::Interval) => SqlType::Interval,
                    Some(SqlType::Float8) => SqlType::Float8,
                    _ => SqlType::Numeric(0, 0),
                },
                "avg" => match args.first().and_then(st) {
                    Some(SqlType::Float8) => SqlType::Float8,
                    _ => SqlType::Numeric(0, 0),
                },
                "round" => match args.first().and_then(st) {
                    Some(SqlType::Float8) => SqlType::Float8,
                    _ => SqlType::Numeric(0, 0),
                },
                "cosine_distance" | "date_part" => SqlType::Float8,
                "extract" => SqlType::Numeric(0, 0),
                "date_trunc" | "now" | "current_timestamp" | "statement_timestamp" | "transaction_timestamp" => SqlType::Timestamptz,
                "current_date" => SqlType::Date,
                "to_regtype" | "like_escape" => SqlType::Text,
                "array_agg" => SqlType::TextArray,
                "min" | "max" | "abs" | "nullif" => return args.first().and_then(st),
                "coalesce" => return args.iter().find_map(st),
                "bool_and"
                | "bool_or"
                | "every"
                | "pg_table_is_visible"
                | "pg_type_is_visible"
                | "pg_collation_is_visible"
                | "pg_is_other_temp_schema"
                | "has_table_privilege"
                | "has_schema_privilege"
                | "has_function_privilege" => SqlType::Bool,
                _ => return None,
            },
            Expr::Case(_, arms, els) => {
                let ts: Vec<Option<SqlType>> = arms.iter().map(|a| &a.1).chain(els.iter().map(|x| &**x)).map(st).collect();
                let first = ts.first().copied().flatten()?;
                return ts.iter().try_fold(first, |acc, t| match (*t)? {
                    t if t == acc => Some(acc),
                    t => promote(Some(acc), Some(t)),
                });
            }
            Expr::Sub(q) => {
                // A scalar subquery has the type of its select list's first item.
                if q.from.iter().any(|f| f.sub.is_some()) {
                    return None;
                }
                let inner = self.bind(q, &[]).ok()?;
                return match q.items.first()? {
                    Item::Expr(x, _) => self.static_type(x, &inner),
                    Item::Star(_) => None,
                };
            }
        })
    }

    fn type_of(&self, e: &Expr, sc: &Scope, rows: &[Vec<Val>], col: usize) -> SqlType {
        if let Some(t) = self.static_type(e, sc) {
            return t;
        }
        match e {
            Expr::Col(..) | Expr::Func(..) => SqlType::Text,
            Expr::Cast(..) => SqlType::Text,
            Expr::Bin(o, ..) if !matches!(o.as_str(), "=" | "<>" | "<" | "<=" | ">" | ">=" | "and" | "or" | "~" | "~*" | "!~" | "!~*" | "||") => {
                SqlType::Numeric(0, 0)
            }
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
                        Val::Char(t, _) => SqlType::Bpchar(t.chars().count()),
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
        if !self.can_profile {
            return Err("42501:EXPLAIN requires the profile right".into());
        }
        let sc = self.bind(s, params)?;
        let (on, post) = self.place(s, &sc)?;
        let historical = self.as_of(s)?.is_some();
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
                    let mut keys = self.key_exprs(&sc, i, &conds)?;
                    // `col IN (...)` on a key: one lookup per value, shown as `= ANY`.
                    let in_col = self.in_list(&sc, i, t, &keys, &conds).map(|(c, list, _)| {
                        keys.insert(c, Expr::Lit(Val::Int(1)));
                        (c, format!("{} = ANY ({})", t.columns[c].name, list.iter().map(show_expr).collect::<Vec<_>>().join(", ")))
                    });
                    let show_key = |c: usize, keys: &HashMap<usize, Expr>| match &in_col {
                        Some((ic, text)) if *ic == c => text.clone(),
                        _ => format!("{} = {}", t.columns[c].name, show_expr(&keys[&c])),
                    };
                    // For structural key pushdown, unknown expressions (e.g. join columns)
                    // stand in for a valid bound. Index selection below uses real constants only.
                    let fixed = self.fixed(t, &keys, &mut |_| Ok(Val::Int(1)))?.unwrap_or_default();
                    let mut constant = |e: &Expr| match e {
                        Expr::Lit(v) => Ok(v.clone()),
                        Expr::Param(p) => p.checked_sub(1).and_then(|i| params.get(i)).cloned().ok_or_else(|| "unbound parameter".into()),
                        _ => Err("not a literal or bound parameter".into()),
                    };
                    let hint = self.hint(&sc, i, t, &fixed, &keys, &conds, None, &mut constant);
                    let mut cols = vec![];
                    for (lvl, f) in fixed.iter().enumerate() {
                        if f.key.is_some() {
                            for c in t.key_cols(lvl) {
                                cols.push(show_key(c, &keys));
                            }
                        }
                        if f.nth.is_some()
                            && let Some(c) = t.seq_col(lvl)
                        {
                            cols.push(show_key(c, &keys));
                        }
                    }
                    // A schema view says what it reads (spec/schema.md 4.19).
                    let what = match (&t.view_of, t.kind) {
                        (Some(of), _) => format!("view of {of}"),
                        (None, TableKind::View) => format!("rows of the variant of {}", t.segname),
                        (None, _) => String::new(),
                    };
                    if fixed.first().is_some_and(|f| f.key.is_some()) {
                        lines.push(format!(
                            "{pre}Index Scan using {}_pkey on {}{alias}{}",
                            t.name,
                            t.qualified(),
                            if what.is_empty() { String::new() } else { format!(" ({what})") }
                        ));
                        lines.push(format!("{pre}  Index Cond: ({})", cols.join(" AND ")));
                    } else if let Some(index) = self.data.explain_index(t, &hint) {
                        lines.push(format!("{pre}Index Scan using {index} on {}{alias}", t.qualified()));
                        if t.view_of.is_some() {
                            lines.push(format!("{pre}  {what}"));
                        }
                    } else {
                        unkeyed = true;
                        lines.push(format!("{pre}Seq Scan on {}{alias}", t.qualified()));
                        if t.view_of.is_some() {
                            lines.push(format!("{pre}  {what}"));
                        }
                        if let Some(v) = &t.variant {
                            lines.push(format!("{pre}  Variant: {} (values omitted)", v.field));
                        }
                    }
                    let aggregates = s.items.iter().any(|it| matches!(it, Item::Expr(e, _) if has_agg(e)));
                    if n == 1
                        && s.limit.is_some()
                        && !s.distinct
                        && !aggregates
                        && s.group_by.is_empty()
                        && s.having.is_none()
                        && self.ordered_by_key(s, &sc, &post) == Some(true)
                    {
                        lines.push(format!("{pre}  Key order: backwards (ORDER BY the key DESC with a LIMIT reads from the last key)"));
                    }
                    if let Some(lower) = hint.lower.as_ref().filter(|_| self.data.key_ordered_table(t)) {
                        lines.push(format!("{pre}  Key lower bound pushed on {}", t.columns[lower.col].name));
                    }
                    if let Some(upper) = hint.upper.as_ref().filter(|_| self.data.key_ordered_table(t)) {
                        lines.push(format!("{pre}  Key upper bound pushed on {}", t.columns[upper.col].name));
                    }
                    if in_col.is_some() {
                        lines.push(format!("{pre}  Lookups: one per value of the IN list"));
                    }
                    let one = fixed.len() == t.path.len() && fixed.iter().zip(&t.unique).all(|(f, unique)| *unique || f.nth.is_some());
                    let estimate = if one { "at most 1 per probe" } else { "unknown (no cardinality statistics)" };
                    lines.push(format!("{pre}  Estimated rows: {estimate}"));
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
        lines.push(if historical { "Reads: historical snapshot".into() } else { "Reads: current snapshot".into() });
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
    reverse: bool,
    budget: &'a Budget,
    hold: &'a crate::meter::Hold,
    out: &'a mut Vec<Vec<Val>>,
}

#[derive(Clone, Copy)]
enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

impl CmpOp {
    fn from_str(s: &str) -> Option<CmpOp> {
        Some(match s {
            "=" => CmpOp::Eq,
            "<>" => CmpOp::Ne,
            "<" => CmpOp::Lt,
            "<=" => CmpOp::Le,
            ">" => CmpOp::Gt,
            ">=" => CmpOp::Ge,
            _ => return None,
        })
    }

    fn flip(self) -> CmpOp {
        match self {
            CmpOp::Eq => CmpOp::Eq,
            CmpOp::Ne => CmpOp::Ne,
            CmpOp::Lt => CmpOp::Gt,
            CmpOp::Le => CmpOp::Ge,
            CmpOp::Gt => CmpOp::Lt,
            CmpOp::Ge => CmpOp::Le,
        }
    }

    fn holds(self, o: Ordering) -> bool {
        match self {
            CmpOp::Eq => o == Ordering::Equal,
            CmpOp::Ne => o != Ordering::Equal,
            CmpOp::Lt => o == Ordering::Less,
            CmpOp::Le => o != Ordering::Greater,
            CmpOp::Gt => o == Ordering::Greater,
            CmpOp::Ge => o != Ordering::Less,
        }
    }
}

/// A compiled single-table filter conjunct avoiding per-row `Scope::resolve` and `Val::clone`.
enum FastPred<'a> {
    Cmp { slot: usize, op: CmpOp, rhs: Val },
    General(&'a Expr),
}

fn compile_preds<'a>(s: &Session, sc: &Scope, params: &[Val], conds: &'a [Expr]) -> Result<Vec<FastPred<'a>>, String> {
    let mut out = Vec::with_capacity(conds.len());
    let const_val = |e: &Expr| -> Result<Option<Val>, String> {
        match e {
            Expr::Lit(v) => Ok(Some(v.clone())),
            Expr::Param(n) => Ok(Some(n.checked_sub(1).and_then(|i| params.get(i)).cloned().ok_or_else(|| format!("08P01:there is no parameter ${n}"))?)),
            _ => Ok(None),
        }
    };
    for e in conds {
        if let Expr::Bin(op, a, b) = e
            && let Some(cmp) = CmpOp::from_str(op)
        {
            let pair = if let Expr::Col(q, n) = &**a
                && let Some(rhs) = const_val(b)?
            {
                Some((q, n, cmp, b.as_ref(), rhs))
            } else if let Expr::Col(q, n) = &**b
                && let Some(rhs) = const_val(a)?
            {
                Some((q, n, cmp.flip(), a.as_ref(), rhs))
            } else {
                None
            };
            if let Some((q, n, cmp, other_expr, rhs)) = pair
                && let Ok((_, slot)) = sc.resolve(q, n)
                && !sc.ty(slot).is_temporal()
                && !s.static_type(other_expr, sc).is_some_and(SqlType::is_temporal)
            {
                out.push(FastPred::Cmp { slot, op: cmp, rhs });
                continue;
            }
        }
        out.push(FastPred::General(e));
    }
    Ok(out)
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

    fn pass_fast(&self, row: &[Val], preds: &[FastPred<'_>]) -> Result<bool, String> {
        for p in preds {
            self.s.tick()?;
            match p {
                FastPred::Cmp { slot, op, rhs } => {
                    let x = row.get(*slot).unwrap_or(&Val::Null);
                    if x.is_null() || rhs.is_null() {
                        return Ok(false);
                    }
                    let ord = x
                        .compare(rhs)
                        .ok_or_else(|| format!("42883:cannot compare {} with {}", x.as_text().unwrap_or_default(), rhs.as_text().unwrap_or_default()))?;
                    if !op.holds(ord) {
                        return Ok(false);
                    }
                }
                FastPred::General(e) => {
                    let c = Ctx { sc: self.sc, row, group: None, params: self.params, session: self.s };
                    if c.eval(e)?.truth() != Some(true) {
                        return Ok(false);
                    }
                }
            }
        }
        Ok(true)
    }

    /// One candidate of level `i` (a match, or the NULL row of a LEFT join): checked,
    /// then on to the next level or out. False: enough rows.
    fn emit(&mut self, i: usize, cand: &[Val], row: &mut Vec<Val>, is_match: bool, matched: &mut bool) -> Result<bool, String> {
        let session = self.s;
        let _temps = session.temps_guard();
        self.s.tick()?;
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
            self.hold.row(row)?;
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
                let base = s.key_exprs(sc, i, conds)?;
                // `col IN (a, b, ...)` on a key column: one pass per distinct non-NULL value.
                let mut variants: Vec<Option<(usize, Expr)>> = vec![None];
                if let Some((col, list, array)) = s.in_list(sc, i, t, &base, conds) {
                    let snapshot = row.clone();
                    let c = Ctx { sc, row: &snapshot, group: None, params: self.params, session: s };
                    let mut seen = std::collections::HashSet::new();
                    variants.clear();
                    for e in list {
                        let v = c.eval(e)?;
                        let vals: Vec<Val> = if array {
                            // The array's non-NULL elements (a NULL one never makes `=` true).
                            if v.is_null() {
                                vec![]
                            } else {
                                s.elements(&v.as_text().unwrap_or_default())?.into_iter().map(|i| i.map_or(Val::Null, Val::Text)).collect()
                            }
                        } else {
                            vec![v]
                        };
                        for v in vals {
                            if !v.is_null() && seen.insert(v.as_text().unwrap_or_default()) {
                                variants.push(Some((col, Expr::Lit(v))));
                            }
                        }
                    }
                }
                let single_table = self.sc.srcs.len() == 1 && self.on[0].is_empty();
                let fast_post = if single_table { Some(compile_preds(s, sc, self.params, &self.post[0])?) } else { None };
                for variant in variants {
                    let mut keys = base.clone();
                    if let Some((col, e)) = variant {
                        keys.insert(col, e);
                    }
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
                            let mut h = s.hint(sc, i, t, &fixed, &keys, conds, self.stop, &mut val);
                            h.reverse = self.reverse && i == 0;
                            h
                        };
                        if let Some(preds) = &fast_post {
                            s.data.rows_hinted_owned(t, version, &fixed, &hint, budget, &mut |cand| {
                                matched = true;
                                if !self.pass_fast(&cand, preds)? {
                                    return Ok(true);
                                }
                                self.hold.row(&cand)?;
                                self.out.push(cand);
                                let more = self.stop.is_none_or(|st| self.out.len() < st);
                                go = more;
                                Ok(more)
                            })?;
                        } else {
                            s.data.rows_hinted(t, version, &fixed, &hint, budget, &mut |cand| {
                                let more = self.emit(i, cand, row, true, &mut matched)?;
                                go = more;
                                Ok(more)
                            })?;
                        }
                    }
                    if !go {
                        break;
                    }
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

/// Key columns whose order in the key is the order SQL gives their values: text (by bytes;
/// a `character(n)` value is compared without its trailing blanks, PostgreSQL 16
/// documentation 8.3, and its key is padded with blanks to the same width) and integers.
fn ordered_type(t: &SqlType) -> bool {
    matches!(t, SqlType::Varchar(_) | SqlType::Bpchar(_) | SqlType::Text | SqlType::Int2 | SqlType::Int4 | SqlType::Int8)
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
            crate::datetime::check_fields(t)?;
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
        Expr::Lit(_) => "?".into(),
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

/// A time as PostgreSQL shows a setting kept in milliseconds: in the largest unit that holds it
/// without a remainder (documentation 20.1.1 "Parameter Names and Values"), 0 without a unit.
fn duration_text(ms: u64) -> String {
    let units = [(86_400_000, "d"), (3_600_000, "h"), (60_000, "min"), (1000, "s")];
    match units.iter().find(|(u, _)| ms > 0 && ms.is_multiple_of(*u)) {
        Some((u, name)) => format!("{}{name}", ms / u),
        None if ms == 0 => "0".into(),
        None => format!("{ms}ms"),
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
        assert!(parse_as_of("2028-02-29 23:59:59.5").is_ok());
        // PostgreSQL 16 documentation, Appendix A: 22008 datetime_field_overflow.
        for t in ["2026-02-30 12:00:00", "2026-02-29", "2026-04-31T00:00:00Z", "2026-12-23 25:00:00", "2026-13-01 00:00:00", "2026-12-23 23:61:00"] {
            let e = parse_as_of(t).unwrap_err();
            assert!(e.starts_with("22008:"), "{t}: {e}");
        }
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
