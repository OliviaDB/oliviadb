// SPDX-License-Identifier: Apache-2.0
//! `check` rules (spec/schema.md 4.13, OliviaDB/oliviadb#450): a small expression language over
//! the fields and key parts of one node, with the three-valued logic of SQL.
//!
//! ```text
//! expr    = or [ "implies" expr ]
//! or      = and { "or" and }
//! and     = not { "and" not }
//! not     = "not" not | cmp
//! cmp     = sum [ ( "=" | "!=" | "<" | "<=" | ">" | ">=" ) sum | "is" [ "not" ] "null" ]
//! sum     = prod { ( "+" | "-" ) prod }
//! prod    = unary { "*" unary }
//! unary   = "-" unary | atom
//! atom    = number | string | "true" | "false" | "null" | name
//!         | "coalesce" "(" expr { "," expr } ")" | "part" "(" name "," int ")" | "(" expr ")"
//! ```
//!
//! A rule is satisfied unless it is false: PostgreSQL 16, 5.5.1 "Check Constraints": "a check
//! constraint is satisfied if the check expression evaluates to true or the null value". The
//! operators follow 9.1 "Logical Operators" (the truth tables of AND, OR, NOT with null) and 9.2
//! "Comparison Functions and Operators" ("Ordinary comparison operators yield null ... when
//! either input is null"; `IS NULL`).

use crate::codec::{key_json, parse_date, parse_decimal, parse_timestamp};
use crate::ir::{NodeType, Type};
use crate::lex::{Tok, Token, lex};
use oliviadb_core::json::Json;
use std::cmp::Ordering;

#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Null,
    Bool(bool),
    /// A number as written (`7`, `0.05`).
    Num(String),
    Str(String),
    Name(String),
    Neg(Box<Expr>),
    Not(Box<Expr>),
    IsNull(Box<Expr>, bool),
    Bin(Op, Box<Expr>, Box<Expr>),
    Coalesce(Vec<Expr>),
    Part(String, u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Implies,
    Or,
    And,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Add,
    Sub,
    Mul,
}

impl Op {
    fn word(self) -> &'static str {
        match self {
            Op::Implies => "implies",
            Op::Or => "or",
            Op::And => "and",
            Op::Eq => "=",
            Op::Ne => "!=",
            Op::Lt => "<",
            Op::Le => "<=",
            Op::Gt => ">",
            Op::Ge => ">=",
            Op::Add => "+",
            Op::Sub => "-",
            Op::Mul => "*",
        }
    }
}

const KEYWORDS: &[&str] = &["and", "or", "not", "implies", "is", "null", "true", "false", "coalesce", "part"];

// ---- text ----

impl Expr {
    /// Every name the expression uses: fields, key parts and enum members, `part(name, n)` too.
    pub fn names(&self) -> Vec<&str> {
        match self {
            Expr::Null | Expr::Bool(_) | Expr::Num(_) | Expr::Str(_) => vec![],
            Expr::Name(n) | Expr::Part(n, _) => vec![n],
            Expr::Neg(x) | Expr::Not(x) | Expr::IsNull(x, _) => x.names(),
            Expr::Bin(_, a, b) => [a.names(), b.names()].concat(),
            Expr::Coalesce(v) => v.iter().flat_map(Expr::names).collect(),
        }
    }

    /// The canonical text: operands of a binary operator are parenthesized unless they are atoms.
    /// Whether more than `most` operators stand one inside another; without recursion.
    fn deeper_than(&self, most: usize) -> bool {
        let mut todo = vec![(self, 0)];
        while let Some((e, above)) = todo.pop() {
            let below: Vec<&Expr> = match e {
                Expr::Bin(_, a, b) => vec![a, b],
                Expr::Neg(a) | Expr::Not(a) | Expr::IsNull(a, _) => vec![a],
                Expr::Coalesce(v) => v.iter().collect(),
                _ => continue,
            };
            if above == most {
                return true;
            }
            todo.extend(below.into_iter().map(|e| (e, above + 1)));
        }
        false
    }

    pub fn text(&self) -> String {
        self.print(true)
    }

    fn print(&self, top: bool) -> String {
        let atom = |e: &Expr| e.print(false);
        let wrap = |s: String| if top { s } else { format!("({s})") };
        match self {
            Expr::Null => "null".into(),
            Expr::Bool(b) => b.to_string(),
            Expr::Num(n) => n.clone(),
            Expr::Str(s) => format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n").replace('\t', "\\t")),
            Expr::Name(n) => {
                if KEYWORDS.contains(&n.as_str()) || !n.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_') {
                    format!("`{n}`")
                } else {
                    n.clone()
                }
            }
            Expr::Neg(e) => format!("-{}", e.print_operand()),
            Expr::Not(e) => wrap(format!("not {}", e.print_operand())),
            Expr::IsNull(e, neg) => wrap(format!("{} is {}null", e.print_operand(), if *neg { "not " } else { "" })),
            Expr::Bin(op, a, b) => wrap(format!("{} {} {}", atom(a), op.word(), atom(b))),
            Expr::Coalesce(v) => format!("coalesce({})", v.iter().map(|e| e.print(true)).collect::<Vec<_>>().join(", ")),
            Expr::Part(n, i) => format!("part({}, {i})", Expr::Name(n.clone()).print(true)),
        }
    }

    fn print_operand(&self) -> String {
        match self {
            Expr::Bin(..) | Expr::Not(_) | Expr::IsNull(..) => self.print(false),
            _ => self.print(true),
        }
    }
}

// ---- parsing ----

struct P<'a> {
    t: &'a [Token],
    i: usize,
    depth: usize,
}

/// The most words, values and signs of one rule, and the most operators that may stand one
/// inside another: every pass over the tree recurses (spec/schema.md 4.13, "Size").
const MAX_TOKENS: usize = 4000;
const MAX_DEPTH: usize = 64;
/// How deep the parser may recurse: the canonical text of a tree writes two levels for one
/// (`not (...)`).
const MAX_NESTING: usize = 2 * MAX_DEPTH + 2;
/// What a refused rule's author can do. A chain of `and` or `or` is operators nested from the
/// left (spec/schema.md 4.13, "Size"): several rules, or groups in parentheses, are less deep.
const SPLIT: &str = "split it into several rules, which are all checked, or group a long chain of and/or in parentheses";

type Res<T> = Result<T, String>;

impl P<'_> {
    fn peek(&self) -> &Tok {
        &self.t[self.i.min(self.t.len() - 1)].tok
    }
    fn bump(&mut self) -> Tok {
        let t = self.peek().clone();
        if self.i < self.t.len() - 1 {
            self.i += 1;
        }
        t
    }
    fn word(&self, w: &str) -> bool {
        matches!(self.peek(), Tok::Ident { text, quoted: false } if text == w)
    }
    fn eat_word(&mut self, w: &str) -> bool {
        let r = self.word(w);
        if r {
            self.bump();
        }
        r
    }
    fn p(&self, s: &str) -> bool {
        matches!(self.peek(), Tok::P(x) if *x == s)
    }
    fn eat_p(&mut self, s: &str) -> bool {
        let r = self.p(s);
        if r {
            self.bump();
        }
        r
    }
    fn expect_p(&mut self, s: &str) -> Res<()> {
        if self.eat_p(s) { Ok(()) } else { Err(format!("expected '{s}', found {}", self.peek())) }
    }

    fn deeper<T>(&mut self, f: impl FnOnce(&mut Self) -> Res<T>) -> Res<T> {
        if self.depth == MAX_NESTING {
            return Err(format!("the rule nests more than {MAX_DEPTH} levels deep: {SPLIT}"));
        }
        self.depth += 1;
        let r = f(self);
        self.depth -= 1;
        r
    }

    fn expr(&mut self) -> Res<Expr> {
        self.deeper(Self::implication)
    }
    fn implication(&mut self) -> Res<Expr> {
        let a = self.or()?;
        if self.eat_word("implies") {
            let b = self.expr()?;
            return Ok(Expr::Bin(Op::Implies, Box::new(a), Box::new(b)));
        }
        Ok(a)
    }
    fn or(&mut self) -> Res<Expr> {
        let mut a = self.and()?;
        while self.eat_word("or") {
            a = Expr::Bin(Op::Or, Box::new(a), Box::new(self.and()?));
        }
        Ok(a)
    }
    fn and(&mut self) -> Res<Expr> {
        let mut a = self.not()?;
        while self.eat_word("and") {
            a = Expr::Bin(Op::And, Box::new(a), Box::new(self.not()?));
        }
        Ok(a)
    }
    fn not(&mut self) -> Res<Expr> {
        if self.eat_word("not") {
            return Ok(Expr::Not(Box::new(self.deeper(Self::not)?)));
        }
        self.cmp()
    }
    fn cmp(&mut self) -> Res<Expr> {
        let a = self.sum()?;
        if self.eat_word("is") {
            let neg = self.eat_word("not");
            if !self.eat_word("null") {
                return Err(format!("expected null after is, found {}", self.peek()));
            }
            return Ok(Expr::IsNull(Box::new(a), neg));
        }
        let op = [("=", Op::Eq), ("!=", Op::Ne), ("<=", Op::Le), (">=", Op::Ge), ("<", Op::Lt), (">", Op::Gt)].into_iter().find(|(s, _)| self.p(s));
        if let Some((_, op)) = op {
            self.bump();
            return Ok(Expr::Bin(op, Box::new(a), Box::new(self.sum()?)));
        }
        Ok(a)
    }
    fn sum(&mut self) -> Res<Expr> {
        let mut a = self.prod()?;
        loop {
            let op = if self.eat_p("+") {
                Op::Add
            } else if self.eat_p("-") {
                Op::Sub
            } else {
                return Ok(a);
            };
            a = Expr::Bin(op, Box::new(a), Box::new(self.prod()?));
        }
    }
    fn prod(&mut self) -> Res<Expr> {
        let mut a = self.unary()?;
        while self.eat_p("*") {
            a = Expr::Bin(Op::Mul, Box::new(a), Box::new(self.unary()?));
        }
        Ok(a)
    }
    fn unary(&mut self) -> Res<Expr> {
        if self.eat_p("-") {
            return Ok(Expr::Neg(Box::new(self.deeper(Self::unary)?)));
        }
        self.atom()
    }
    fn atom(&mut self) -> Res<Expr> {
        match self.bump() {
            Tok::Int(n) => Ok(Expr::Num(n.to_string())),
            Tok::Num(n) => Ok(Expr::Num(n)),
            Tok::Str(s) => Ok(Expr::Str(s)),
            Tok::P("(") => {
                let e = self.expr()?;
                self.expect_p(")")?;
                Ok(e)
            }
            Tok::Ident { text, quoted: true } => Ok(Expr::Name(text)),
            Tok::Ident { text, .. } => match text.as_str() {
                "null" => Ok(Expr::Null),
                "true" => Ok(Expr::Bool(true)),
                "false" => Ok(Expr::Bool(false)),
                "coalesce" => {
                    self.expect_p("(")?;
                    let mut v = vec![self.expr()?];
                    while self.eat_p(",") {
                        v.push(self.expr()?);
                    }
                    self.expect_p(")")?;
                    Ok(Expr::Coalesce(v))
                }
                "part" => {
                    self.expect_p("(")?;
                    let Tok::Ident { text: f, .. } = self.bump() else { return Err("part: a ref field's name expected".into()) };
                    self.expect_p(",")?;
                    let Tok::Int(n) = self.bump() else { return Err("part: the number of a key level (1, 2, ...) expected".into()) };
                    self.expect_p(")")?;
                    Ok(Expr::Part(f, u32::try_from(n).map_err(|_| "part: level too large".to_string())?))
                }
                w if KEYWORDS.contains(&w) => Err(format!("unexpected word {w:?} (quote a field of that name with backquotes)")),
                _ => Ok(Expr::Name(text)),
            },
            t => Err(format!("expected a value, found {t}")),
        }
    }
}

/// Parse the tokens of one rule (to the end of `tokens`, whose last token is the end marker).
pub fn parse_tokens(tokens: &[Token]) -> Res<Expr> {
    if tokens.len() > MAX_TOKENS + 1 {
        return Err(format!("the rule has more than {MAX_TOKENS} words, values and signs: split it into several rules, which are all checked"));
    }
    let mut p = P { t: tokens, i: 0, depth: 0 };
    let e = p.expr()?;
    match p.peek() {
        Tok::Eof if e.deeper_than(MAX_DEPTH) => Err(format!("the rule nests more than {MAX_DEPTH} levels deep: {SPLIT}")),
        Tok::Eof => Ok(e),
        t => Err(format!("expected the end of the rule, found {t}")),
    }
}

/// Parse a rule from its text (the canonical text the schema keeps).
pub fn parse_text(s: &str) -> Res<Expr> {
    let toks = lex(s).map_err(|e| e.to_string())?;
    parse_tokens(&toks)
}

// ---- types ----

/// What a name or an expression is, for the comparison rules.
#[derive(Debug, Clone, PartialEq)]
enum Ty {
    Bool,
    Num,
    Str,
    Time,
    Date,
    Enum(Vec<String>),
    /// A reference with this many key levels.
    Ref(u32),
    /// An identifier that is no field: an enum member's name, if the other side is an enum.
    Member(String),
    Null,
}

/// The names a rule may use: the fields (not those of variant cases) and the key parts.
pub struct Scope {
    names: Vec<(String, Type)>,
}

impl Scope {
    pub fn of(n: &NodeType) -> Scope {
        let mut names: Vec<(String, Type)> = n.key.iter().map(|k| (k.name.clone(), k.ty.clone())).collect();
        names.extend(n.fields.iter().map(|f| (f.name.clone(), f.ty.clone())));
        Scope { names }
    }

    fn get(&self, n: &str) -> Option<&Type> {
        self.names.iter().find(|(k, _)| k == n).map(|(_, t)| t)
    }
}

fn ref_levels(target: &str) -> u32 {
    target.split('/').filter(|s| *s != ".." && !s.is_empty()).count() as u32
}

fn ty_of(t: &Type) -> Result<Ty, String> {
    Ok(match t {
        Type::Int { .. } | Type::Decimal { .. } | Type::Float64 => Ty::Num,
        Type::String { .. } | Type::Text => Ty::Str,
        Type::Bool => Ty::Bool,
        Type::Date => Ty::Date,
        Type::Timestamp => Ty::Time,
        Type::Enum(v) => Ty::Enum(v.iter().map(|m| m.name.clone()).collect()),
        // A reference by index holds the value of an index, one string, not the levels of a path.
        Type::Ref { by: Some(_), .. } => Ty::Str,
        Type::Ref { target, .. } => Ty::Ref(ref_levels(target)),
        Type::Bytes(_) => return Err("a bytes field cannot be used in a rule".into()),
    })
}

/// Check a rule against a node's names: every name exists, the operands of each operator fit, and
/// the rule as a whole is true, false or unknown. The error says what is wrong.
pub fn check_types(e: &Expr, scope: &Scope) -> Result<(), String> {
    match ty(e, scope)? {
        Ty::Bool | Ty::Null => Ok(()),
        _ => Err("the rule must be true or false (a comparison, and, or, not, is null, implies)".into()),
    }
}

fn ty(e: &Expr, sc: &Scope) -> Result<Ty, String> {
    Ok(match e {
        Expr::Null => Ty::Null,
        Expr::Bool(_) => Ty::Bool,
        Expr::Num(_) => Ty::Num,
        Expr::Str(_) => Ty::Str,
        Expr::Name(n) => match sc.get(n) {
            Some(t) => ty_of(t).map_err(|m| format!("{n}: {m}"))?,
            None => Ty::Member(n.clone()),
        },
        Expr::Neg(a) => {
            expect(ty(a, sc)?, &Ty::Num, "-")?;
            Ty::Num
        }
        Expr::Not(a) => {
            expect(ty(a, sc)?, &Ty::Bool, "not")?;
            Ty::Bool
        }
        Expr::IsNull(a, _) => {
            if let Ty::Member(n) = ty(a, sc)? {
                return Err(format!("no field or key part {n}"));
            }
            Ty::Bool
        }
        Expr::Coalesce(v) => {
            let mut out = Ty::Null;
            for a in v {
                let t = ty(a, sc)?;
                if let Ty::Member(n) = t {
                    return Err(format!("no field or key part {n}"));
                }
                match (&out, &t) {
                    (Ty::Null, _) => out = t,
                    (_, Ty::Null) => {}
                    (a, b) if same(a, b) => {}
                    (a, b) => return Err(format!("coalesce: {} and {} do not fit", name(a), name(b))),
                }
            }
            out
        }
        Expr::Part(f, i) => match sc.get(f) {
            Some(Type::Ref { by: Some(_), .. }) => return Err(format!("part: {f} is a reference by index: it holds one value, not the levels of a path")),
            Some(Type::Ref { target, .. }) => {
                let n = ref_levels(target);
                if *i == 0 || *i > n {
                    return Err(format!("part: {f} has {n} levels, not {i}"));
                }
                Ty::Str
            }
            Some(_) => return Err(format!("part: {f} is not a ref field")),
            None => return Err(format!("no field or key part {f}")),
        },
        Expr::Bin(op, a, b) => {
            let (ta, tb) = (ty(a, sc)?, ty(b, sc)?);
            match op {
                Op::Implies | Op::Or | Op::And => {
                    expect(ta, &Ty::Bool, op.word())?;
                    expect(tb, &Ty::Bool, op.word())?;
                    Ty::Bool
                }
                Op::Add | Op::Sub | Op::Mul => {
                    expect(ta, &Ty::Num, op.word())?;
                    expect(tb, &Ty::Num, op.word())?;
                    Ty::Num
                }
                _ => {
                    compare_types(*op, &ta, &tb, a, b)?;
                    Ty::Bool
                }
            }
        }
    })
}

fn name(t: &Ty) -> String {
    match t {
        Ty::Bool => "a boolean".into(),
        Ty::Num => "a number".into(),
        Ty::Str => "a string".into(),
        Ty::Time => "a timestamp".into(),
        Ty::Date => "a date".into(),
        Ty::Enum(_) => "an enum".into(),
        Ty::Ref(_) => "a reference".into(),
        Ty::Member(m) => format!("the name {m}"),
        Ty::Null => "null".into(),
    }
}

fn same(a: &Ty, b: &Ty) -> bool {
    matches!((a, b), (Ty::Bool, Ty::Bool) | (Ty::Num, Ty::Num) | (Ty::Str, Ty::Str) | (Ty::Time, Ty::Time) | (Ty::Date, Ty::Date) | (Ty::Ref(_), Ty::Ref(_)))
        || matches!((a, b), (Ty::Enum(x), Ty::Enum(y)) if x == y)
}

fn expect(t: Ty, want: &Ty, op: &str) -> Result<(), String> {
    if let Ty::Member(n) = &t {
        return Err(format!("no field or key part {n}"));
    }
    if t == Ty::Null || same(&t, want) { Ok(()) } else { Err(format!("{op}: {} where {} is needed", name(&t), name(want))) }
}

fn compare_types(op: Op, ta: &Ty, tb: &Ty, a: &Expr, b: &Expr) -> Result<(), String> {
    let bad = || Err(format!("cannot compare {} with {}", name(ta), name(tb)));
    let ordered = !matches!(op, Op::Eq | Op::Ne);
    let members = |t: &Ty, other: &Ty| -> Result<bool, String> {
        match (t, other) {
            (Ty::Member(m), Ty::Enum(v)) => {
                if v.contains(m) {
                    Ok(true)
                } else {
                    Err(format!("{m} is no member of the enum ({})", v.join(", ")))
                }
            }
            (Ty::Member(m), _) => Err(format!("no field or key part {m}")),
            _ => Ok(false),
        }
    };
    if members(ta, tb)? || members(tb, ta)? {
        return if ordered { Err("an enum is compared with = and != only".into()) } else { Ok(()) };
    }
    if *ta == Ty::Null || *tb == Ty::Null {
        return Ok(());
    }
    match (ta, tb) {
        (Ty::Time, Ty::Str) => literal(b, parse_timestamp),
        (Ty::Str, Ty::Time) => literal(a, parse_timestamp),
        (Ty::Date, Ty::Str) => literal(b, parse_date),
        (Ty::Str, Ty::Date) => literal(a, parse_date),
        (Ty::Ref(_), Ty::Str) | (Ty::Str, Ty::Ref(_)) if !ordered => Ok(()),
        _ if same(ta, tb) => {
            if ordered && matches!(ta, Ty::Bool | Ty::Enum(_) | Ty::Ref(_)) {
                return Err(format!("{} is compared with = and != only", name(ta)));
            }
            Ok(())
        }
        _ => bad(),
    }
}

/// A string written where a date or timestamp is compared must be one.
fn literal(e: &Expr, parse: fn(&str) -> Result<i64, String>) -> Result<(), String> {
    match e {
        Expr::Str(s) => parse(s).map(|_| ()).map_err(|m| format!("{s:?}: {m}")),
        _ => Ok(()),
    }
}

// ---- evaluation ----

#[derive(Debug, Clone)]
enum Val {
    Null,
    Bool(bool),
    Dec(i128, u32),
    Float(f64),
    Str(String),
    Time(i64),
    Date(i64),
}

fn pow10(n: u32) -> Option<i128> {
    10i128.checked_pow(n)
}

fn align(a: (i128, u32), b: (i128, u32)) -> Option<(i128, i128, u32)> {
    let s = a.1.max(b.1);
    Some((a.0.checked_mul(pow10(s - a.1)?)?, b.0.checked_mul(pow10(s - b.1)?)?, s))
}

fn literal_dec(s: &str) -> Result<Val, String> {
    let (ip, fp) = s.split_once('.').unwrap_or((s, ""));
    let digits = format!("{ip}{fp}");
    Ok(Val::Dec(digits.parse::<i128>().map_err(|_| format!("{s}: number too large"))?, fp.len() as u32))
}

fn from_json(ty: &Type, v: &Json) -> Result<Val, String> {
    let text = |v: &Json| match v {
        Json::Int(i) => i.to_string(),
        Json::Str(s) | Json::Num(s) => s.clone(),
        Json::Bool(b) => b.to_string(),
        _ => String::new(),
    };
    if matches!(v, Json::Null) {
        return Ok(Val::Null);
    }
    Ok(match ty {
        Type::Int { .. } => Val::Dec(crate::codec::json_int(v)?, 0),
        Type::Decimal { scale, .. } => Val::Dec(parse_decimal(&text(v), 38, *scale as u32)?, *scale as u32),
        Type::Float64 => Val::Float(text(v).parse::<f64>().map_err(|_| "a number expected".to_string())?),
        Type::Bool => Val::Bool(matches!(v, Json::Bool(true))),
        Type::Date => Val::Date(parse_date(&text(v))?),
        Type::Timestamp => Val::Time(parse_timestamp(&text(v))?),
        _ => Val::Str(text(v)),
    })
}

fn dec_of(v: &Val) -> Option<(i128, u32)> {
    match v {
        Val::Dec(m, s) => Some((*m, *s)),
        _ => None,
    }
}

fn float_of(v: &Val) -> Option<f64> {
    match v {
        Val::Dec(m, s) => Some(*m as f64 / 10f64.powi(*s as i32)),
        Val::Float(f) => Some(*f),
        _ => None,
    }
}

fn order(a: &Val, b: &Val) -> Result<Option<Ordering>, String> {
    Ok(match (a, b) {
        (Val::Null, _) | (_, Val::Null) => None,
        (Val::Dec(..), Val::Dec(..)) => {
            let (x, y, _) = align(dec_of(a).unwrap(), dec_of(b).unwrap()).ok_or("the numbers are too large to compare")?;
            Some(x.cmp(&y))
        }
        (Val::Dec(..) | Val::Float(_), Val::Dec(..) | Val::Float(_)) => float_of(a).unwrap().partial_cmp(&float_of(b).unwrap()),
        (Val::Str(x), Val::Str(y)) => Some(x.cmp(y)),
        (Val::Bool(x), Val::Bool(y)) => Some(x.cmp(y)),
        (Val::Time(x), Val::Time(y)) | (Val::Date(x), Val::Date(y)) => Some(x.cmp(y)),
        (Val::Time(x), Val::Str(s)) => Some(x.cmp(&parse_timestamp(s)?)),
        (Val::Str(s), Val::Time(y)) => Some(parse_timestamp(s)?.cmp(y)),
        (Val::Date(x), Val::Str(s)) => Some(x.cmp(&parse_date(s)?)),
        (Val::Str(s), Val::Date(y)) => Some(parse_date(s)?.cmp(y)),
        _ => return Err("values that cannot be compared".into()),
    })
}

fn arith(op: Op, a: Val, b: Val) -> Result<Val, String> {
    if matches!(a, Val::Null) || matches!(b, Val::Null) {
        return Ok(Val::Null);
    }
    match (&a, &b) {
        (Val::Dec(..), Val::Dec(..)) => {
            let (x, s) = (dec_of(&a).unwrap(), dec_of(&b).unwrap());
            let over = || "the arithmetic of the rule overflows".to_string();
            Ok(match op {
                Op::Mul => Val::Dec(x.0.checked_mul(s.0).ok_or_else(over)?, x.1 + s.1),
                _ => {
                    let (p, q, sc) = align(x, s).ok_or_else(over)?;
                    Val::Dec(if op == Op::Add { p.checked_add(q) } else { p.checked_sub(q) }.ok_or_else(over)?, sc)
                }
            })
        }
        _ => {
            let (x, y) = (float_of(&a).ok_or("a number expected")?, float_of(&b).ok_or("a number expected")?);
            Ok(Val::Float(match op {
                Op::Add => x + y,
                Op::Sub => x - y,
                _ => x * y,
            }))
        }
    }
}

type Tri = Option<bool>;

fn truth(v: Val) -> Tri {
    match v {
        Val::Bool(b) => Some(b),
        _ => None,
    }
}

fn tri(t: Tri) -> Val {
    t.map_or(Val::Null, Val::Bool)
}

/// Evaluate a rule that passed [`check_types`] for a node: `get` gives the value of a field or key
/// part as JSON (`None`: absent, which is null). `Some(false)` is a violation; `Some(true)` and
/// `None` (unknown) satisfy the rule.
pub fn eval(e: &Expr, scope: &Scope, get: &dyn Fn(&str) -> Option<Json>) -> Result<Option<bool>, String> {
    let v = value(e, scope, get)?;
    Ok(truth(v))
}

fn value(e: &Expr, sc: &Scope, get: &dyn Fn(&str) -> Option<Json>) -> Result<Val, String> {
    Ok(match e {
        Expr::Null => Val::Null,
        Expr::Bool(b) => Val::Bool(*b),
        Expr::Num(n) => literal_dec(n)?,
        Expr::Str(s) => Val::Str(s.clone()),
        Expr::Name(n) => match sc.get(n) {
            Some(t) => from_json(t, &get(n).unwrap_or(Json::Null))?,
            None => Val::Str(n.clone()),
        },
        Expr::Neg(a) => match value(a, sc, get)? {
            Val::Dec(m, s) => Val::Dec(m.checked_neg().ok_or("the arithmetic of the rule overflows")?, s),
            Val::Float(f) => Val::Float(-f),
            _ => Val::Null,
        },
        Expr::Not(a) => tri(truth(value(a, sc, get)?).map(|b| !b)),
        Expr::IsNull(a, neg) => Val::Bool(matches!(value(a, sc, get)?, Val::Null) != *neg),
        Expr::Coalesce(v) => {
            for a in v {
                let x = value(a, sc, get)?;
                if !matches!(x, Val::Null) {
                    return Ok(x);
                }
            }
            Val::Null
        }
        Expr::Part(f, i) => match get(f) {
            Some(Json::Str(s)) => s.split('/').nth(*i as usize - 1).map_or(Val::Null, |p| Val::Str(p.to_string())),
            _ => Val::Null,
        },
        Expr::Bin(op, a, b) => match op {
            Op::And | Op::Or | Op::Implies => {
                let (x, y) = (truth(value(a, sc, get)?), truth(value(b, sc, get)?));
                tri(match op {
                    Op::And => match (x, y) {
                        (Some(false), _) | (_, Some(false)) => Some(false),
                        (Some(true), Some(true)) => Some(true),
                        _ => None,
                    },
                    Op::Or => match (x, y) {
                        (Some(true), _) | (_, Some(true)) => Some(true),
                        (Some(false), Some(false)) => Some(false),
                        _ => None,
                    },
                    _ => match (x.map(|b| !b), y) {
                        (Some(true), _) | (_, Some(true)) => Some(true),
                        (Some(false), Some(false)) => Some(false),
                        _ => None,
                    },
                })
            }
            Op::Add | Op::Sub | Op::Mul => arith(*op, value(a, sc, get)?, value(b, sc, get)?)?,
            _ => {
                let o = order(&value(a, sc, get)?, &value(b, sc, get)?)?;
                tri(o.map(|o| match op {
                    Op::Eq => o == Ordering::Equal,
                    Op::Ne => o != Ordering::Equal,
                    Op::Lt => o == Ordering::Less,
                    Op::Le => o != Ordering::Greater,
                    Op::Gt => o == Ordering::Greater,
                    _ => o != Ordering::Less,
                }))
            }
        },
    })
}

/// A key part's value as the JSON a rule reads it as.
pub fn key_value(ty: &Type, v: &oliviadb_core::typedkey::KeyValue) -> Json {
    key_json(ty, v)
}
