// SPDX-License-Identifier: Apache-2.0
//! The SQL OliviaDB understands: a read-only subset of PostgreSQL's dialect.
//!
//! ```text
//! SELECT [DISTINCT] item, ... [FROM table [[AS] alias] {[INNER|LEFT [OUTER]|CROSS] JOIN table [alias] [ON cond]} | , table]
//!   [WHERE cond] [GROUP BY expr, ...] [HAVING cond] [ORDER BY expr [ASC|DESC], ...]
//!   [LIMIT n|ALL] [OFFSET n] [AS OF VERSION n | AS OF SOURCE n | AS OF TIMESTAMP 'text']
//! EXPLAIN select;  SET name {=|TO} value;  RESET name;  SHOW name;  BEGIN/COMMIT/ROLLBACK
//! ```
//!
//! Expressions: columns (`t.c`), literals, `$n` parameters, `+ - * / || %`, comparisons,
//! `AND OR NOT`, `IS [NOT] NULL`, `[NOT] IN (...)`, `[NOT] [I]LIKE`, `BETWEEN`, `CASE`,
//! casts (`::type`, `CAST(x AS type)`), functions (aggregates count, sum, min, max, avg;
//! scalar upper, lower, trim, length, coalesce, substr, ...). Any other statement is
//! refused; statements that write are refused as in a read-only transaction, unless the
//! source takes writes ([`parse_writes`]):
//!
//! ```text
//! INSERT INTO table [(col, ...)] VALUES (expr, ...), ...
//! UPDATE table [[AS] alias] SET col = expr, ... [WHERE cond]
//! DELETE FROM table [[AS] alias] [WHERE cond]
//! ```

use crate::value::{Dec, Val};

#[derive(Debug, Clone, PartialEq)]
pub enum Tok {
    Ident(String),
    /// A quoted identifier (case kept).
    QIdent(String),
    Str(String),
    Num(String),
    Param(usize),
    Op(String),
}

pub fn lex(s: &str) -> Result<Vec<Tok>, String> {
    let b: Vec<char> = s.chars().collect();
    let mut i = 0;
    let mut out = vec![];
    while i < b.len() {
        let c = b[i];
        if c.is_whitespace() {
            i += 1;
        } else if c == '-' && b.get(i + 1) == Some(&'-') {
            while i < b.len() && b[i] != '\n' {
                i += 1;
            }
        } else if c == '/' && b.get(i + 1) == Some(&'*') {
            i += 2;
            while i + 1 < b.len() && !(b[i] == '*' && b[i + 1] == '/') {
                i += 1;
            }
            i += 2;
        } else if c.is_alphabetic() || c == '_' {
            let st = i;
            while i < b.len() && (b[i].is_alphanumeric() || b[i] == '_' || b[i] == '$') {
                i += 1;
            }
            let w: String = b[st..i].iter().collect();
            // E'...' strings (escapes) and the like.
            if (w == "E" || w == "e") && b.get(i) == Some(&'\'') {
                let (t, n) = quoted(&b, i, '\'', true)?;
                out.push(Tok::Str(t));
                i = n;
            } else {
                out.push(Tok::Ident(w.to_lowercase()));
            }
        } else if c.is_ascii_digit() || (c == '.' && b.get(i + 1).is_some_and(|x| x.is_ascii_digit())) {
            let st = i;
            while i < b.len() && (b[i].is_ascii_digit() || b[i] == '.') {
                i += 1;
            }
            if i < b.len() && (b[i] == 'e' || b[i] == 'E') {
                return Err("42601:floating-point literals are not supported".into());
            }
            out.push(Tok::Num(b[st..i].iter().collect()));
        } else if c == '\'' {
            let (t, n) = quoted(&b, i, '\'', false)?;
            out.push(Tok::Str(t));
            i = n;
        } else if c == '"' {
            let (t, n) = quoted(&b, i, '"', false)?;
            out.push(Tok::QIdent(t));
            i = n;
        } else if c == '$' && b.get(i + 1).is_some_and(|x| x.is_ascii_digit()) {
            let st = i + 1;
            i += 1;
            while i < b.len() && b[i].is_ascii_digit() {
                i += 1;
            }
            let n: usize = b[st..i].iter().collect::<String>().parse().map_err(|_| "42601:bad parameter")?;
            // The protocol counts a statement's parameters in 16 bits (PostgreSQL 16 documentation, Appendix K,
            // "query parameters 65,535").
            if n > u16::MAX as usize {
                return Err("54000:a statement has at most 65535 parameters".into());
            }
            out.push(Tok::Param(n));
        } else {
            let two: String = b[i..(i + 2).min(b.len())].iter().collect();
            let three: String = b[i..(i + 3).min(b.len())].iter().collect();
            let op = if three == "!~*" {
                three
            } else if ["<=", ">=", "<>", "!=", "||", "::", "!~", "~*"].contains(&two.as_str()) {
                two
            } else {
                c.to_string()
            };
            if !"<=>!|:+-*/%(),.;[]~".contains(op.chars().next().unwrap()) {
                return Err(format!("42601:syntax error at or near \"{op}\""));
            }
            i += op.chars().count();
            out.push(Tok::Op(op));
        }
    }
    Ok(out)
}

fn quoted(b: &[char], start: usize, q: char, escapes: bool) -> Result<(String, usize), String> {
    let mut i = start + 1;
    let mut t = String::new();
    while i < b.len() {
        if b[i] == q {
            if b.get(i + 1) == Some(&q) {
                t.push(q);
                i += 2;
                continue;
            }
            return Ok((t, i + 1));
        }
        if escapes && b[i] == '\\' && i + 1 < b.len() {
            i += 1;
            t.push(match b[i] {
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                c => c,
            });
            i += 1;
            continue;
        }
        t.push(b[i]);
        i += 1;
    }
    Err("42601:unterminated quoted string".into())
}

#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Col(Option<String>, String),
    Lit(Val),
    Param(usize),
    Bin(String, Box<Expr>, Box<Expr>),
    Not(Box<Expr>),
    Neg(Box<Expr>),
    IsNull(Box<Expr>, bool),
    In(Box<Expr>, Vec<Expr>, bool),
    Like(Box<Expr>, Box<Expr>, bool, bool),
    Between(Box<Expr>, Box<Expr>, Box<Expr>, bool),
    /// name, args, DISTINCT, `*`
    Func(String, Vec<Expr>, bool, bool),
    Cast(Box<Expr>, String),
    Case(Option<Box<Expr>>, Vec<(Expr, Expr)>, Option<Box<Expr>>),
    /// A scalar subquery.
    Sub(Box<Select>),
    Exists(Box<Select>),
    /// `x [NOT] IN (SELECT ...)`
    InSub(Box<Expr>, Box<Select>, bool),
    /// `row_number() OVER (PARTITION BY ... ORDER BY ...)`
    RowNumber(Vec<Expr>, Vec<(Expr, bool)>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    Star(Option<String>),
    Expr(Expr, Option<String>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JoinKind {
    Inner,
    Left,
    Cross,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FromItem {
    pub schema: Option<String>,
    pub name: String,
    pub alias: Option<String>,
    pub join: Option<(JoinKind, Option<Expr>)>,
    /// A derived table: `(SELECT ...) alias`.
    pub sub: Option<Box<Select>>,
    /// `(VALUES (...), ...) alias(col, ...)`: the rows and the column names.
    pub values: Option<(Vec<Vec<Expr>>, Vec<String>)>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum AsOf {
    Version(u64),
    Source(u64),
    Timestamp(String),
    /// `AS OF TIMESTAMP $n`: the text of parameter n, bound when the statement runs.
    TimestampParam(usize),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Select {
    pub distinct: bool,
    pub items: Vec<Item>,
    pub from: Vec<FromItem>,
    pub where_: Option<Expr>,
    pub group_by: Vec<Expr>,
    pub having: Option<Expr>,
    pub order: Vec<(Expr, bool)>,
    /// `NULLS FIRST` (true) or `NULLS LAST` (false) of each ORDER BY item, when given; without
    /// it NULLs sort as larger than any value: last when ascending, first when descending
    /// (PostgreSQL, "Sorting Rows" in the SELECT reference).
    pub nulls: Vec<Option<bool>>,
    pub limit: Option<Expr>,
    pub offset: Option<Expr>,
    pub as_of: Option<AsOf>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Stmt {
    /// `BEGIN` or `START TRANSACTION`, with `READ ONLY` (`true`), `READ WRITE` (`false`) or neither.
    BeginAs(Option<bool>),
    /// `SET LOCAL name`: until the transaction ends.
    SetLocal(String, Option<String>),
    /// `COMMIT AND CHAIN` (`true`) or `ROLLBACK AND CHAIN`: the next block starts with the same characteristics.
    Chain(bool),
    /// `SAVEPOINT`, `RELEASE` or `ROLLBACK TO SAVEPOINT`, with the command tag and the savepoint's name.
    Savepoint {
        tag: &'static str,
        name: String,
    },
    Select(Box<Select>),
    Explain {
        select: Box<Select>,
        analyze: bool,
    },
    Set(String, Option<String>),
    /// `RESET name`, `RESET ALL`, `RESET TIME ZONE`: resets session settings and answers `RESET`
    /// (PostgreSQL 16 documentation, `RESET` and `src/include/tcop/cmdtaglist.h`).
    Reset(String),
    Show(String),
    Commit,
    Rollback,
    Insert(Box<Insert>),
    Update(Box<Update>),
    Delete(Box<Delete>),
    /// Accepted and ignored (DISCARD, DEALLOCATE, CLOSE, LISTEN ...).
    Ignored(String),
    /// `DISCARD ALL`: resets the session's settings and answers its own tag, as PostgreSQL does.
    DiscardAll,
    Empty,
}

/// `INSERT INTO schema.name (cols) VALUES (...), ...` (`cols` empty: every column in order).
#[derive(Debug, Clone, PartialEq)]
pub struct Insert {
    pub schema: Option<String>,
    pub name: String,
    pub cols: Vec<String>,
    pub rows: Vec<Vec<Expr>>,
}

/// `UPDATE schema.name [alias] SET col = expr, ... [WHERE cond]`.
#[derive(Debug, Clone, PartialEq)]
pub struct Update {
    pub schema: Option<String>,
    pub name: String,
    pub alias: Option<String>,
    pub sets: Vec<(String, Expr)>,
    pub where_: Option<Expr>,
}

/// `DELETE FROM schema.name [alias] [WHERE cond]`.
#[derive(Debug, Clone, PartialEq)]
pub struct Delete {
    pub schema: Option<String>,
    pub name: String,
    pub alias: Option<String>,
    pub where_: Option<Expr>,
}

const WRITES: &[&str] = &[
    "insert", "update", "delete", "merge", "create", "drop", "alter", "truncate", "grant", "revoke", "copy", "comment", "lock", "vacuum", "analyze", "reindex",
    "cluster", "refresh", "call", "do", "security",
];

/// `st`, unless it asks for an isolation level stronger than the one there is.
fn at_level(st: Stmt, strong: bool) -> Result<Stmt, String> {
    if strong { Err(crate::settings::ISOLATION.into()) } else { Ok(st) }
}

fn on_off(b: bool) -> String {
    if b { "on".into() } else { "off".into() }
}

/// Levels a statement may be nested: a parenthesis, a function's arguments, NOT, a sign or
/// CASE is one, a subquery `SUBQUERY_LEVELS`. The parser and the executor recurse once per
/// level. A statement is read on a thread of 16 MiB (a listener's sessions, memory_query), and the deepest one this
/// admits needs 0.8 MiB of it to parse in a release build (6 MiB in a debug build).
pub const MAX_NESTING: usize = 128;
/// Levels a subquery counts: its execution needs more stack than an expression's.
const SUBQUERY_LEVELS: usize = 4;
/// Operators other than AND and OR that build on each other's result (`a + b + c`,
/// `x::text::int`): each is one more level of the expression, evaluated in a loop. An array
/// subscript counts `SUBSCRIPT_LEVELS`.
pub const MAX_CHAINED: usize = 1000;
/// A subscript, and a column of a row value compared by order: the executor recurses for these.
const SUBSCRIPT_LEVELS: usize = 8;
/// AND and OR lists longer than this are built as a balanced tree, which is as deep as the
/// logarithm of their length, so their length is not limited.
const LONG_LIST: usize = 64;

/// Items of FROM, joins included, in one statement with its subqueries: the executor goes one level deeper for each.
pub const MAX_FROM_ITEMS: usize = 128;

pub struct Parser {
    t: Vec<Tok>,
    /// Items of FROM read so far.
    from_items: usize,
    i: usize,
    depth: usize,
    /// The longest chain of operators in what was read since the innermost [`Parser::chains`].
    chained: usize,
    /// INSERT, UPDATE, DELETE and READ WRITE are taken (the source takes writes).
    pub writes: bool,
}

const RESERVED: &[&str] = &[
    "from", "where", "group", "having", "order", "limit", "offset", "join", "inner", "left", "right", "full", "cross", "on", "as", "union", "and", "or", "not",
    "select", "outer", "is", "in", "like", "ilike", "between", "case", "when", "then", "else", "end", "asc", "desc", "nulls", "for", "fetch", "using",
];

impl Parser {
    pub fn new(t: Vec<Tok>) -> Parser {
        Parser { t, from_items: 0, i: 0, depth: 0, chained: 0, writes: false }
    }

    /// Run `f` that many levels deeper, or refuse the statement.
    fn deeper<T>(&mut self, levels: usize, f: impl FnOnce(&mut Self) -> Result<T, String>) -> Result<T, String> {
        if self.depth + levels > MAX_NESTING {
            return Err(format!("54001:the statement is nested too deeply (more than {MAX_NESTING} levels; a subquery counts {SUBQUERY_LEVELS})"));
        }
        self.depth += levels;
        let r = f(self);
        self.depth -= levels;
        r
    }

    /// Read something with `f`, measuring its chains apart from those of its neighbours.
    fn chains(&mut self, f: impl FnOnce(&mut Self) -> Result<Expr, String>) -> Result<Expr, String> {
        let before = std::mem::take(&mut self.chained);
        let r = f(self);
        self.chained = self.chained.max(before);
        r
    }

    /// `n` more levels on top of the longest chain read.
    fn chain(&mut self, n: usize) -> Result<(), String> {
        self.chained += n;
        if self.chained > MAX_CHAINED {
            return Err(format!("54001:the statement has too many operators in a row (more than {MAX_CHAINED})"));
        }
        Ok(())
    }

    fn peek(&self) -> Option<&Tok> {
        self.t.get(self.i)
    }

    fn peek_kw(&self, k: &str) -> bool {
        matches!(self.peek(), Some(Tok::Ident(w)) if w == k)
    }

    fn peek_kw_at(&self, n: usize, k: &str) -> bool {
        matches!(self.t.get(self.i + n), Some(Tok::Ident(w)) if w == k)
    }

    fn kw(&mut self, k: &str) -> bool {
        if self.peek_kw(k) {
            self.i += 1;
            true
        } else {
            false
        }
    }

    fn expect_kw(&mut self, k: &str) -> Result<(), String> {
        if self.kw(k) { Ok(()) } else { Err(self.syntax()) }
    }

    fn op(&mut self, o: &str) -> bool {
        if matches!(self.peek(), Some(Tok::Op(x)) if x == o) {
            self.i += 1;
            true
        } else {
            false
        }
    }

    fn peek_op(&self, o: &str) -> bool {
        matches!(self.peek(), Some(Tok::Op(x)) if x == o)
    }

    fn expect_op(&mut self, o: &str) -> Result<(), String> {
        if self.op(o) { Ok(()) } else { Err(self.syntax()) }
    }

    fn syntax(&self) -> String {
        match self.peek() {
            None => "42601:syntax error at end of input".into(),
            Some(t) => format!(
                "42601:syntax error at or near \"{}\"",
                match t {
                    Tok::Ident(s) | Tok::Num(s) | Tok::Op(s) => s.clone(),
                    Tok::QIdent(s) => format!("\"{s}\""),
                    Tok::Str(s) => format!("'{s}'"),
                    Tok::Param(n) => format!("${n}"),
                }
            ),
        }
    }

    fn ident(&mut self) -> Result<String, String> {
        match self.peek().cloned() {
            Some(Tok::Ident(w)) => {
                self.i += 1;
                Ok(w)
            }
            Some(Tok::QIdent(w)) => {
                self.i += 1;
                Ok(w)
            }
            _ => Err(self.syntax()),
        }
    }

    pub fn at_end(&self) -> bool {
        self.i >= self.t.len()
    }

    pub fn statement(&mut self) -> Result<Stmt, String> {
        if self.at_end() {
            return Ok(Stmt::Empty);
        }
        let first = match self.peek() {
            Some(Tok::Ident(w)) => w.clone(),
            Some(Tok::Op(o)) if o == "(" => "select".into(),
            _ => return Err(self.syntax()),
        };
        let st = match first.as_str() {
            "select" | "with" | "values" | "table" if first != "select" => return Err(format!("42601:{} is not supported", first.to_uppercase())),
            "select" => Stmt::Select(Box::new(self.select()?)),
            "explain" => {
                self.i += 1;
                // PostgreSQL EXPLAIN [ANALYZE] or EXPLAIN (ANALYZE [boolean]).
                let analyze = if self.op("(") {
                    if !self.kw("analyze") {
                        return Err("0A000:EXPLAIN supports only the ANALYZE option".into());
                    }
                    let on = if self.kw("false") || self.kw("off") {
                        false
                    } else {
                        self.kw("true") || self.kw("on") || matches!(self.peek(), Some(Tok::Op(o)) if o == ")")
                    };
                    if !self.op(")") {
                        return Err("0A000:EXPLAIN supports only the ANALYZE option".into());
                    }
                    on
                } else {
                    self.kw("analyze")
                };
                if !self.peek_kw("select") {
                    return Err("0A000:EXPLAIN takes a SELECT".into());
                }
                Stmt::Explain { select: Box::new(self.select()?), analyze }
            }
            "set" => {
                self.i += 1;
                if self.kw("session") {
                    if self.kw("characteristics") {
                        // SET SESSION CHARACTERISTICS AS TRANSACTION modes: the defaults of the transactions that
                        // follow (PostgreSQL 16 documentation, SET TRANSACTION).
                        if !(self.kw("as") && self.kw("transaction")) {
                            return Err(self.syntax());
                        }
                        let (read_only, strong) = self.modes()?;
                        let st = match read_only {
                            Some(ro) => Stmt::Set("default_transaction_read_only".into(), Some(on_off(ro))),
                            None => Stmt::Ignored("SET".into()),
                        };
                        return at_level(st, strong);
                    }
                    if self.peek_kw("authorization") {
                        return Err("0A000:SET SESSION AUTHORIZATION is not supported".into());
                    }
                }
                if self.kw("local") {
                    // The same forms as SET; the value lasts until the transaction ends.
                    let rest: Vec<Tok> = self.t.split_off(self.i);
                    let mut p = Parser::new([vec![Tok::Ident("set".into())], rest].concat());
                    p.writes = self.writes;
                    let st = p.statement()?;
                    self.i = self.t.len();
                    return Ok(match st {
                        Stmt::Set(n, v) => Stmt::SetLocal(n, v),
                        other => other,
                    });
                }
                // SET [SESSION | LOCAL] TIME ZONE { value | LOCAL | DEFAULT } is an alias for SET
                // timezone TO value, and SET NAMES value for SET client_encoding TO value
                // (PostgreSQL 16 documentation, SET, "Description").
                if self.peek_kw("time") && matches!(self.t.get(self.i + 1), Some(Tok::Ident(w)) if w == "zone") {
                    self.i += 2;
                    // value: 'name', a number of hours (`-7`, positive east of UTC), INTERVAL
                    // '-08:00' HOUR TO MINUTE, LOCAL or DEFAULT (PostgreSQL 16, SET).
                    let sign = if self.op("-") {
                        "-"
                    } else {
                        self.op("+");
                        ""
                    };
                    let mut v = match self.peek().cloned() {
                        Some(Tok::Str(s)) | Some(Tok::Num(s)) => s,
                        Some(Tok::Ident(w)) if w == "interval" && matches!(self.t.get(self.i + 1), Some(Tok::Str(_))) => {
                            self.i += 1;
                            match self.peek().cloned() {
                                Some(Tok::Str(s)) => s,
                                _ => return Err(self.syntax()),
                            }
                        }
                        Some(Tok::Ident(s)) => s,
                        _ => return Err(self.syntax()),
                    };
                    self.i += 1;
                    // The interval's field qualifier: HOUR TO MINUTE and the like.
                    while matches!(self.peek(), Some(Tok::Ident(w)) if matches!(w.as_str(), "hour" | "minute" | "second" | "to")) {
                        self.i += 1;
                    }
                    self.op(";");
                    if !self.at_end() {
                        return Err(self.syntax());
                    }
                    v = format!("{sign}{v}");
                    let v = if v.eq_ignore_ascii_case("default") || v.eq_ignore_ascii_case("local") { None } else { Some(v) };
                    return Ok(Stmt::Set("timezone".into(), v));
                }
                if self.peek_kw("names") {
                    self.i += 1;
                    let v = match self.peek().cloned() {
                        Some(Tok::Str(s)) | Some(Tok::Ident(s)) => s,
                        _ => return Err(self.syntax()),
                    };
                    self.i += 1;
                    self.op(";");
                    if !self.at_end() {
                        return Err(self.syntax());
                    }
                    let v = if v.eq_ignore_ascii_case("default") { None } else { Some(v) };
                    return Ok(Stmt::Set("client_encoding".into(), v));
                }
                if self.kw("transaction") {
                    let (read_only, strong) = self.modes()?;
                    let st = match read_only {
                        Some(ro) => Stmt::Set("transaction_read_only".into(), Some(on_off(ro))),
                        None => Stmt::Ignored("SET".into()),
                    };
                    return at_level(st, strong);
                }
                // SET [SESSION | LOCAL] ROLE role_name (PostgreSQL 16, SET ROLE) has no `=` or TO.
                if self.peek_kw("role") && !matches!(self.t.get(self.i + 1), Some(Tok::Ident(w) | Tok::Op(w)) if w == "to" || w == "=") {
                    self.i += 1;
                    let role = self.ident().or_else(|_| match self.peek().cloned() {
                        Some(Tok::Str(s)) => {
                            self.i += 1;
                            Ok(s)
                        }
                        _ => Err(self.syntax()),
                    })?;
                    self.op(";");
                    if !self.at_end() {
                        return Err(self.syntax());
                    }
                    return Ok(Stmt::Set("role".into(), Some(role)));
                }
                let mut name = self.ident()?;
                while self.op(".") {
                    name = format!("{name}.{}", self.ident()?);
                }
                if !self.op("=") {
                    self.expect_kw("to")?;
                }
                let mut parts = vec![];
                while !self.at_end() && !matches!(self.peek(), Some(Tok::Op(o)) if o == ";") {
                    parts.push(match self.t[self.i].clone() {
                        Tok::Ident(s) | Tok::QIdent(s) | Tok::Str(s) | Tok::Num(s) | Tok::Op(s) => s,
                        Tok::Param(n) => format!("${n}"),
                    });
                    self.i += 1;
                }
                let v = parts.join(" ").replace(" , ", ", ");
                // A sign belongs to its number: `-1` is one value, also in the refusal that names it.
                let v = match v.strip_prefix("- ") {
                    Some(n) => format!("-{n}"),
                    None => v,
                };
                let v = if v.eq_ignore_ascii_case("default") { None } else { Some(v) };
                Stmt::Set(name, v)
            }
            "reset" => {
                self.i += 1;
                // RESET TIME ZONE (PostgreSQL 16 documentation, RESET: the parameter TimeZone's
                // spelling `TIME ZONE` as in SET; command tag is `RESET`).
                if self.kw("time") {
                    self.expect_kw("zone")?;
                    self.op(";");
                    return Ok(Stmt::Reset("timezone".into()));
                }
                let mut name = self.ident()?;
                while self.op(".") {
                    name = format!("{name}.{}", self.ident()?);
                }
                Stmt::Reset(name)
            }
            "show" => {
                self.i += 1;
                // SHOW TRANSACTION ISOLATION LEVEL (what pgJDBC's getTransactionIsolation sends)
                // and SHOW TIME ZONE name the parameters transaction_isolation and TimeZone; the
                // SHOW page of the PostgreSQL 16 documentation lists only SHOW name and SHOW ALL.
                if self.kw("transaction") {
                    self.expect_kw("isolation")?;
                    self.expect_kw("level")?;
                    self.op(";");
                    return Ok(Stmt::Show("transaction_isolation".into()));
                }
                if self.kw("time") {
                    self.expect_kw("zone")?;
                    self.op(";");
                    return Ok(Stmt::Show("timezone".into()));
                }
                let mut name = self.ident()?;
                while self.op(".") {
                    name = format!("{name}.{}", self.ident()?);
                }
                Stmt::Show(name)
            }
            "begin" | "start" => {
                self.i += 1;
                if !(self.kw("transaction") || self.kw("work")) && first == "start" {
                    return Err(self.syntax());
                }
                let (read_only, strong) = self.modes()?;
                return at_level(Stmt::BeginAs(read_only), strong);
            }
            "commit" | "end" | "rollback" | "abort" => {
                self.i += 1;
                let commit = matches!(first.as_str(), "commit" | "end");
                if !self.kw("work") {
                    self.kw("transaction");
                }
                if !commit && self.kw("to") {
                    self.kw("savepoint");
                    Stmt::Savepoint { tag: "ROLLBACK", name: self.ident()? }
                } else if self.kw("and") {
                    let no = self.kw("no");
                    self.expect_kw("chain")?;
                    match (no, commit) {
                        (false, c) => Stmt::Chain(c),
                        (true, true) => Stmt::Commit,
                        (true, false) => Stmt::Rollback,
                    }
                } else if commit {
                    Stmt::Commit
                } else {
                    Stmt::Rollback
                }
            }
            "savepoint" => {
                self.i += 1;
                Stmt::Savepoint { tag: "SAVEPOINT", name: self.ident()? }
            }
            "release" => {
                self.i += 1;
                self.kw("savepoint");
                Stmt::Savepoint { tag: "RELEASE", name: self.ident()? }
            }
            "discard" => {
                self.i += 1;
                // PostgreSQL 16 `DISCARD` command tags (`src/include/tcop/cmdtaglist.h`):
                // `DISCARD ALL`, `DISCARD PLANS`, `DISCARD SEQUENCES`, `DISCARD TEMP`.
                if self.kw("all") {
                    Stmt::DiscardAll
                } else if self.kw("plans") {
                    Stmt::Ignored("DISCARD PLANS".into())
                } else if self.kw("sequences") {
                    Stmt::Ignored("DISCARD SEQUENCES".into())
                } else if self.kw("temporary") || self.kw("temp") {
                    Stmt::Ignored("DISCARD TEMP".into())
                } else {
                    return Err(self.syntax());
                }
            }
            "deallocate" | "close" | "listen" | "unlisten" => return self.rest_ignored(&first.to_uppercase()),
            "insert" if self.writes => Stmt::Insert(Box::new(self.insert()?)),
            "update" if self.writes => Stmt::Update(Box::new(self.update()?)),
            "delete" if self.writes => Stmt::Delete(Box::new(self.delete()?)),
            "copy" => return Err("0A000:COPY is not supported by the SQL projection (COPY ... TO STDOUT included); use SELECT".into()),
            w if WRITES.contains(&w) => {
                return Err(format!("25006:cannot execute {} in a read-only transaction (the SQL projection is read-only)", w.to_uppercase()));
            }
            w => return Err(format!("0A000:{} is not supported by the SQL projection", w.to_uppercase())),
        };
        self.op(";");
        if !self.at_end() {
            return Err(self.syntax());
        }
        Ok(st)
    }

    /// A table name, `[schema.]name`.
    fn table_name(&mut self) -> Result<(Option<String>, String), String> {
        let a = self.ident()?;
        if self.op(".") { Ok((Some(a), self.ident()?)) } else { Ok((None, a)) }
    }

    fn alias(&mut self) -> Result<Option<String>, String> {
        if self.kw("as") {
            return Ok(Some(self.ident()?));
        }
        Ok(match self.peek() {
            Some(Tok::Ident(w)) if !RESERVED.contains(&w.as_str()) && w != "set" => Some(self.ident()?),
            Some(Tok::QIdent(_)) => Some(self.ident()?),
            _ => None,
        })
    }

    /// What follows a write's last clause: RETURNING and ON CONFLICT are not taken.
    fn no_more(&self, what: &str) -> Result<(), String> {
        for k in ["returning", "on", "from", "using", "where"] {
            if self.peek_kw(k) {
                return Err(format!("0A000:{what} ... {} is not supported by the SQL projection", k.to_uppercase()));
            }
        }
        Ok(())
    }

    fn insert(&mut self) -> Result<Insert, String> {
        self.expect_kw("insert")?;
        self.expect_kw("into")?;
        let (schema, name) = self.table_name()?;
        let mut cols = vec![];
        if self.op("(") {
            loop {
                cols.push(self.ident()?);
                if !self.op(",") {
                    break;
                }
            }
            self.expect_op(")")?;
        }
        if !self.kw("values") {
            return Err(if self.peek_kw("select") || self.peek_kw("default") {
                "0A000:INSERT takes VALUES (...) in the SQL projection".into()
            } else {
                self.syntax()
            });
        }
        let mut rows = vec![];
        loop {
            self.expect_op("(")?;
            let mut r = vec![];
            loop {
                if self.peek_kw("default") {
                    return Err("0A000:DEFAULT is not supported: give every value (docs/sql.md, \"Writes as DL/I calls\")".into());
                }
                r.push(self.expr()?);
                if !self.op(",") {
                    break;
                }
            }
            self.expect_op(")")?;
            rows.push(r);
            if !self.op(",") {
                break;
            }
        }
        self.no_more("INSERT")?;
        Ok(Insert { schema, name, cols, rows })
    }

    fn update(&mut self) -> Result<Update, String> {
        self.expect_kw("update")?;
        self.kw("only");
        let (schema, name) = self.table_name()?;
        let alias = self.alias()?;
        self.expect_kw("set")?;
        let mut sets = vec![];
        loop {
            if self.op("(") {
                return Err("0A000:UPDATE ... SET (a, b) = ... is not supported: one column per assignment".into());
            }
            let c = self.ident()?;
            self.expect_op("=")?;
            if self.peek_kw("default") {
                return Err("0A000:DEFAULT is not supported: give every value (docs/sql.md, \"Writes as DL/I calls\")".into());
            }
            sets.push((c, self.expr()?));
            if !self.op(",") {
                break;
            }
        }
        if self.peek_kw("from") {
            return Err("0A000:UPDATE ... FROM is not supported by the SQL projection".into());
        }
        let where_ = if self.kw("where") { Some(self.expr()?) } else { None };
        self.no_more("UPDATE")?;
        Ok(Update { schema, name, alias, sets, where_ })
    }

    fn delete(&mut self) -> Result<Delete, String> {
        self.expect_kw("delete")?;
        self.expect_kw("from")?;
        self.kw("only");
        let (schema, name) = self.table_name()?;
        let alias = self.alias()?;
        if self.peek_kw("using") {
            return Err("0A000:DELETE ... USING is not supported by the SQL projection".into());
        }
        let where_ = if self.kw("where") { Some(self.expr()?) } else { None };
        self.no_more("DELETE")?;
        Ok(Delete { schema, name, alias, where_ })
    }

    fn rest_words(&mut self) -> String {
        let mut w = vec![];
        while let Some(t) = self.peek().cloned() {
            self.i += 1;
            if let Tok::Ident(s) = t {
                w.push(s);
            }
        }
        w.join(" ")
    }

    /// The pattern of `LIKE`, with its `ESCAPE` clause brought to the default backslash (PostgreSQL 16
    /// documentation, 9.7.1; Hibernate writes `escape ''` on every `like`).
    fn pattern(&mut self) -> Result<Expr, String> {
        let p = self.add()?;
        if !self.kw("escape") {
            return Ok(p);
        }
        Ok(Expr::Func("like_escape".into(), vec![p, self.add()?], false, false))
    }

    /// Transaction modes (PostgreSQL 16 documentation, SET TRANSACTION), to the end of the statement: whether it
    /// says READ ONLY or READ WRITE, and whether it asks
    /// for a level stronger than READ COMMITTED. Every statement reads the newest committed data, which is READ COMMITTED (and
    /// READ UNCOMMITTED, which PostgreSQL treats as it); a stronger level is refused. DEFERRABLE only matters to a
    /// serializable read-only transaction and so has no effect.
    fn modes(&mut self) -> Result<(Option<bool>, bool), String> {
        let (mut read_only, mut strong) = (None, false);
        loop {
            if self.kw("isolation") {
                self.expect_kw("level")?;
                if self.kw("read") {
                    if !(self.kw("committed") || self.kw("uncommitted")) {
                        return Err(self.syntax());
                    }
                } else if self.kw("serializable") || (self.kw("repeatable") && self.kw("read")) {
                    strong = true;
                } else {
                    return Err(self.syntax());
                }
            } else if self.kw("read") {
                if self.kw("only") {
                    read_only = Some(true);
                } else if self.kw("write") {
                    if !self.writes {
                        return Err("25006:the SQL projection is read-only: READ WRITE is not available".into());
                    }
                    read_only = Some(false);
                } else {
                    return Err(self.syntax());
                }
            } else if self.kw("not") {
                self.expect_kw("deferrable")?;
            } else if !(self.kw("deferrable") || self.op(",")) {
                self.op(";");
                if !self.at_end() {
                    return Err(self.syntax());
                }
                return Ok((read_only, strong));
            }
        }
    }

    fn rest_ignored(&mut self, tag: &str) -> Result<Stmt, String> {
        self.rest_words();
        Ok(Stmt::Ignored(tag.into()))
    }

    pub fn select(&mut self) -> Result<Select, String> {
        self.deeper(SUBQUERY_LEVELS, Self::select_body)
    }

    fn select_body(&mut self) -> Result<Select, String> {
        if self.op("(") {
            let s = self.select()?;
            self.expect_op(")")?;
            return Ok(s);
        }
        self.expect_kw("select")?;
        let distinct = self.kw("distinct");
        self.kw("all");
        let mut items = vec![];
        loop {
            if self.op("*") {
                items.push(Item::Star(None));
            } else if matches!((self.t.get(self.i), self.t.get(self.i + 1), self.t.get(self.i + 2)), (Some(Tok::Ident(_) | Tok::QIdent(_)), Some(Tok::Op(d)), Some(Tok::Op(s))) if d == "." && s == "*")
            {
                let q = self.ident()?;
                self.i += 2;
                items.push(Item::Star(Some(q)));
            } else {
                let e = self.expr()?;
                let alias = if self.kw("as") {
                    Some(self.ident()?)
                } else {
                    match self.peek() {
                        Some(Tok::Ident(w)) if !RESERVED.contains(&w.as_str()) => Some(self.ident()?),
                        Some(Tok::QIdent(_)) => Some(self.ident()?),
                        _ => None,
                    }
                };
                items.push(Item::Expr(e, alias));
            }
            if !self.op(",") {
                break;
            }
        }
        let mut from = vec![];
        if self.kw("from") {
            // A left-deep group of joins in parentheses, `(((a JOIN b ON ..) JOIN c ON ..) LEFT JOIN d ON ..)`
            // (ODBC's psqlodbc writes its column query so): the same joins in a row. Each `)` closes
            // after the ON of a join (PostgreSQL 16 documentation, "Joined Tables", 7.2.1.1).
            let mut groups = 0;
            while matches!(self.t.get(self.i), Some(Tok::Op(o)) if o == "(")
                && match self.t.get(self.i + 1) {
                    Some(Tok::Op(o)) => o == "(",
                    Some(Tok::Ident(w)) => !["select", "values", "with"].contains(&w.as_str()),
                    Some(Tok::QIdent(_)) => true,
                    _ => false,
                }
            {
                self.i += 1;
                groups += 1;
            }
            from.push(self.table_ref(None)?);
            loop {
                if groups > 0 && self.op(")") {
                    groups -= 1;
                    if self.peek_kw("as") {
                        return Err("0A000:an alias on a group of joins is not supported; alias each table".into());
                    }
                    continue;
                }
                if self.op(",") {
                    from.push(self.table_ref(Some((JoinKind::Cross, None)))?);
                    continue;
                }
                let kind = if self.kw("join") {
                    JoinKind::Inner
                } else if self.peek_kw("inner") && self.peek_kw_at(1, "join") {
                    self.i += 2;
                    JoinKind::Inner
                } else if self.peek_kw("left") {
                    self.i += 1;
                    self.kw("outer");
                    self.expect_kw("join")?;
                    JoinKind::Left
                } else if self.peek_kw("cross") {
                    self.i += 1;
                    self.expect_kw("join")?;
                    JoinKind::Cross
                } else if self.peek_kw("right") || self.peek_kw("full") || self.peek_kw("natural") {
                    return Err("0A000:only INNER, LEFT and CROSS joins are supported".into());
                } else {
                    break;
                };
                // A group on the right of a JOIN, `a JOIN (b JOIN c ON ..) ON ..`, is a different join order from the
                // left-deep groups above (issue 619): named, not a syntax error.
                if matches!(self.t.get(self.i), Some(Tok::Op(o)) if o == "(")
                    && !matches!(self.t.get(self.i + 1), Some(Tok::Ident(w)) if ["select", "values", "with"].contains(&w.as_str()))
                {
                    return Err("0A000:a parenthesized group of joins on the right of a JOIN is not supported; write the joins left to right".into());
                }
                let mut fi = self.table_ref(Some((kind, None)))?;
                if kind != JoinKind::Cross {
                    if self.kw("using") {
                        return Err("0A000:JOIN ... USING is not supported; use ON".into());
                    }
                    self.expect_kw("on")?;
                    fi.join = Some((kind, Some(self.expr()?)));
                }
                from.push(fi);
            }
            if groups > 0 {
                return Err(self.syntax());
            }
        }
        let where_ = if self.kw("where") { Some(self.expr()?) } else { None };
        let mut group_by = vec![];
        if self.kw("group") {
            self.expect_kw("by")?;
            loop {
                group_by.push(self.expr()?);
                if !self.op(",") {
                    break;
                }
            }
        }
        let having = if self.kw("having") { Some(self.expr()?) } else { None };
        let mut order = vec![];
        let mut nulls = vec![];
        if self.kw("order") {
            self.expect_kw("by")?;
            loop {
                let e = self.expr()?;
                let desc = if self.kw("desc") {
                    true
                } else {
                    self.kw("asc");
                    false
                };
                let place = if self.kw("nulls") {
                    if self.kw("first") {
                        Some(true)
                    } else {
                        self.expect_kw("last")?;
                        Some(false)
                    }
                } else {
                    None
                };
                order.push((e, desc));
                nulls.push(place);
                if !self.op(",") {
                    break;
                }
            }
        }
        let mut limit = None;
        let mut offset = None;
        loop {
            if self.kw("limit") {
                limit = if self.kw("all") { None } else { Some(self.expr()?) };
            } else if self.kw("offset") {
                offset = Some(self.expr()?);
                let _ = self.kw("rows") || self.kw("row");
            } else if self.kw("fetch") {
                let _ = self.kw("first") || self.kw("next");
                limit = Some(if self.peek_kw("row") || self.peek_kw("rows") { Expr::Lit(Val::Int(1)) } else { self.expr()? });
                let _ = self.kw("rows") || self.kw("row");
                self.expect_kw("only")?;
            } else {
                break;
            }
        }
        let mut as_of = None;
        if self.peek_kw("as") && self.peek_kw_at(1, "of") {
            self.i += 2;
            as_of = Some(if self.kw("version") {
                AsOf::Version(self.as_of_number("version")?)
            } else if self.kw("source") {
                AsOf::Source(self.as_of_number("source time")?)
            } else if self.kw("timestamp") {
                match self.peek().cloned() {
                    Some(Tok::Str(s)) => {
                        self.i += 1;
                        AsOf::Timestamp(s)
                    }
                    Some(Tok::Param(n)) => {
                        self.i += 1;
                        AsOf::TimestampParam(n)
                    }
                    _ => return Err(self.syntax()),
                }
            } else {
                return Err("42601:AS OF takes VERSION n, SOURCE n or TIMESTAMP 'text' or $n".into());
            });
        }
        if self.kw("for") {
            return Err("25006:SELECT ... FOR UPDATE/SHARE is not available: the SQL projection is read-only".into());
        }
        if self.peek_kw("union") || self.peek_kw("intersect") || self.peek_kw("except") {
            return Err("0A000:UNION, INTERSECT and EXCEPT are not supported".into());
        }
        Ok(Select { distinct, items, from, where_, group_by, having, order, nulls, limit, offset, as_of })
    }

    /// The number of `AS OF VERSION` / `AS OF SOURCE`: one that does not fit in 64 bits is out of
    /// range (22023, as a version still to come is), not a syntax error (issue 422).
    fn as_of_number(&mut self, what: &str) -> Result<u64, String> {
        if let Some(Tok::Num(n)) = self.peek()
            && !n.is_empty()
            && n.bytes().all(|c| c.is_ascii_digit())
            && n.parse::<u64>().is_err()
        {
            return Err(format!("22023:{what} {n} is out of range (a 64-bit number)"));
        }
        self.number()
    }

    fn number(&mut self) -> Result<u64, String> {
        match self.peek().cloned() {
            Some(Tok::Num(n)) => {
                self.i += 1;
                n.parse().map_err(|_| self.syntax())
            }
            Some(Tok::Str(n)) => {
                self.i += 1;
                n.trim().parse().map_err(|_| format!("22P02:invalid number {n}"))
            }
            _ => Err(self.syntax()),
        }
    }

    fn table_ref(&mut self, join: Option<(JoinKind, Option<Expr>)>) -> Result<FromItem, String> {
        self.from_items += 1;
        if self.from_items > MAX_FROM_ITEMS {
            return Err(format!("54001:the statement has too many tables and joins (more than {MAX_FROM_ITEMS} items of FROM)"));
        }
        if self.op("(") {
            if self.peek_kw("lateral") {
                return Err("0A000:LATERAL is not supported".into());
            }
            if self.kw("values") {
                // PostgreSQL 16 documentation, 7.7 "VALUES Lists": rows of expressions, used
                // in FROM with an alias and a column list (`s(name, tp, tpm)`).
                let mut rows = vec![];
                loop {
                    self.expect_op("(")?;
                    let mut r = vec![self.expr()?];
                    while self.op(",") {
                        r.push(self.expr()?);
                    }
                    self.expect_op(")")?;
                    if rows.first().is_some_and(|f: &Vec<Expr>| f.len() != r.len()) {
                        return Err("42601:VALUES lists must all be the same length".into());
                    }
                    rows.push(r);
                    if !self.op(",") {
                        break;
                    }
                }
                self.expect_op(")")?;
                self.kw("as");
                let alias = self.ident().map_err(|_| "42601:a VALUES list in FROM must have an alias".to_string())?;
                let mut names = vec![];
                if self.op("(") {
                    loop {
                        names.push(self.ident()?);
                        if !self.op(",") {
                            break;
                        }
                    }
                    self.expect_op(")")?;
                }
                for k in names.len()..rows[0].len() {
                    names.push(format!("column{}", k + 1));
                }
                if names.len() > rows[0].len() {
                    return Err(format!("42601:VALUES list \"{alias}\" has {} columns available but {} columns specified", rows[0].len(), names.len()));
                }
                return Ok(FromItem { schema: None, name: alias.clone(), alias: Some(alias), join, sub: None, values: Some((rows, names)) });
            }
            let q = self.select()?;
            self.expect_op(")")?;
            self.kw("as");
            let alias = self.ident().map_err(|_| "42601:a subquery in FROM must have an alias".to_string())?;
            return Ok(FromItem { schema: None, name: alias.clone(), alias: Some(alias), join, sub: Some(Box::new(q)), values: None });
        }
        let mut name = self.ident()?;
        let mut schema = None;
        if self.op(".") {
            schema = Some(name);
            name = self.ident()?;
            if self.op(".") {
                // database.schema.table: the database is ignored.
                schema = Some(name);
                name = self.ident()?;
            }
        }
        if self.op("(") {
            // `pg_get_keywords()` takes no argument and returns a fixed set: it is read as the
            // catalog of that name (PostgreSQL 16 documentation, 9.26.4).
            // `pg_available_extensions()` (psql 19's `\dx`) is the view of that name: the projection has
            // no extensions, so no rows (PostgreSQL 16, Chapter 54 "System Views", pg_available_extensions).
            if (name.eq_ignore_ascii_case("pg_get_keywords") || name.eq_ignore_ascii_case("pg_available_extensions")) && self.op(")") {
                name = name.to_ascii_lowercase();
            } else {
                return Err(format!("0A000:the function {name}() in FROM is not supported"));
            }
        }
        let alias = if self.peek_kw("as") && self.peek_kw_at(1, "of") {
            None
        } else if self.kw("as") {
            Some(self.ident()?)
        } else {
            match self.peek() {
                Some(Tok::Ident(w)) if !RESERVED.contains(&w.as_str()) && w != "natural" => Some(self.ident()?),
                Some(Tok::QIdent(_)) => Some(self.ident()?),
                _ => None,
            }
        };
        Ok(FromItem { schema, name, alias, join, sub: None, values: None })
    }

    pub fn expr(&mut self) -> Result<Expr, String> {
        self.deeper(1, Self::or)
    }

    fn or(&mut self) -> Result<Expr, String> {
        let first = self.and()?;
        if !self.peek_kw("or") {
            return Ok(first);
        }
        // The equalities on one column that the list begins with are one IN list.
        let (mut head, mut all) = match one_of(first) {
            Ok(head) => (Some(head), vec![]),
            Err(e) => (None, vec![e]),
        };
        while self.kw("or") {
            let r = self.and()?;
            if all.is_empty()
                && let Some((col, values)) = &mut head
            {
                match one_of(r) {
                    Ok((c, more)) if c == *col && more.len() == 1 => values.extend(more),
                    Ok((c, v)) => all.push(any_of(c, v)),
                    Err(r) => all.push(r),
                }
            } else {
                all.push(r);
            }
        }
        if let Some((c, v)) = head {
            all.insert(0, any_of(c, v));
        }
        Ok(join_all("or", all))
    }

    fn and(&mut self) -> Result<Expr, String> {
        let mut all = vec![self.not()?];
        while self.kw("and") {
            all.push(self.not()?);
        }
        Ok(join_all("and", all))
    }

    fn not(&mut self) -> Result<Expr, String> {
        if self.kw("not") {
            return Ok(Expr::Not(Box::new(self.deeper(1, Self::not)?)));
        }
        self.cmp()
    }

    fn cmp(&mut self) -> Result<Expr, String> {
        let l = self.add()?;
        if self.kw("is") {
            let neg = self.kw("not");
            if self.kw("null") {
                return Ok(Expr::IsNull(Box::new(l), neg));
            }
            let v = if self.kw("true") {
                true
            } else if self.kw("false") {
                false
            } else {
                return Err(self.syntax());
            };
            let e = Expr::Bin("=".into(), Box::new(l), Box::new(Expr::Lit(Val::Bool(v))));
            return Ok(if neg { Expr::Not(Box::new(e)) } else { e });
        }
        let neg = if self.peek_kw("not")
            && (self.peek_kw_at(1, "in") || self.peek_kw_at(1, "like") || self.peek_kw_at(1, "ilike") || self.peek_kw_at(1, "between"))
        {
            self.i += 1;
            true
        } else {
            false
        };
        if self.kw("in") {
            self.expect_op("(")?;
            if self.peek_kw("select") {
                if row_of(&l).is_some() {
                    return Err("0A000:a row value IN (subquery) is not supported".into());
                }
                let q = self.select()?;
                self.expect_op(")")?;
                return Ok(Expr::InSub(Box::new(l), Box::new(q), neg));
            }
            if let Some(lrow) = row_of(&l) {
                // (a, b) IN ((x, y), ...): the OR of the rows' equalities (PostgreSQL 16
                // documentation, 9.25.5 "Row and Array Comparisons").
                let lrow = lrow.to_vec();
                let mut any = vec![];
                loop {
                    let r = self.expr()?;
                    let rrow = row_of(&r).ok_or_else(|| "42601:the list of a row value IN holds rows of the same length".to_string())?;
                    any.push(row_cmp("=", &lrow, rrow)?);
                    if !self.op(",") {
                        break;
                    }
                }
                self.expect_op(")")?;
                let e = join_all("or", any);
                return Ok(if neg { Expr::Not(Box::new(e)) } else { e });
            }
            let mut list = vec![];
            loop {
                list.push(self.expr()?);
                if !self.op(",") {
                    break;
                }
            }
            self.expect_op(")")?;
            return Ok(Expr::In(Box::new(l), list, neg));
        }
        if self.kw("like") {
            return Ok(Expr::Like(Box::new(l), Box::new(self.pattern()?), neg, false));
        }
        if self.kw("ilike") {
            return Ok(Expr::Like(Box::new(l), Box::new(self.pattern()?), neg, true));
        }
        if self.kw("between") {
            let lo = self.add()?;
            self.expect_kw("and")?;
            let hi = self.add()?;
            return Ok(Expr::Between(Box::new(l), Box::new(lo), Box::new(hi), neg));
        }
        // OPERATOR(pg_catalog.~) and the like: the operator in its qualified form.
        if self.peek_kw("operator") && matches!(self.t.get(self.i + 1), Some(Tok::Op(o)) if o == "(") {
            self.i += 2;
            // The operator's tokens after the schema: `~~` lexes as two.
            let mut toks = vec![];
            while !self.op(")") {
                match self.peek().cloned() {
                    Some(Tok::Op(o)) if o == "." => toks.clear(),
                    Some(Tok::Op(o)) => toks.push(o),
                    Some(_) => toks.clear(),
                    None => return Err(self.syntax()),
                }
                self.i += 1;
            }
            let o = toks.concat();
            let r = self.add()?;
            return Ok(match o.as_str() {
                // LIKE in operator form (PostgreSQL's ~~, ~~* and their negations).
                "~~" => Expr::Like(Box::new(l), Box::new(r), false, false),
                "!~~" => Expr::Like(Box::new(l), Box::new(r), true, false),
                "~~*" => Expr::Like(Box::new(l), Box::new(r), false, true),
                "!~~*" => Expr::Like(Box::new(l), Box::new(r), true, true),
                "" => return Err(self.syntax()),
                "!=" => Expr::Bin("<>".into(), Box::new(l), Box::new(r)),
                _ => Expr::Bin(o, Box::new(l), Box::new(r)),
            });
        }
        for o in ["!~*", "~*", "!~", "~"] {
            if self.op(o) {
                let r = self.add()?;
                return Ok(Expr::Bin(o.into(), Box::new(l), Box::new(r)));
            }
        }
        for o in ["=", "<>", "!=", "<=", ">=", "<", ">"] {
            if self.op(o) {
                if self.peek_kw("any") || self.peek_kw("some") {
                    // x op ANY (array): the array in its text form `{a,b}`.
                    self.i += 1;
                    self.expect_op("(")?;
                    let r = self.expr()?;
                    self.expect_op(")")?;
                    let o = if o == "!=" { "<>" } else { o };
                    return Ok(Expr::Func("any".into(), vec![Expr::Lit(Val::Text(o.into())), l, r], false, false));
                }
                if self.peek_kw("all") {
                    // x op ALL (array): true when the comparison holds for every element
                    // (PostgreSQL 16 documentation, 9.25.4 "ALL (array)").
                    self.i += 1;
                    self.expect_op("(")?;
                    let r = self.expr()?;
                    self.expect_op(")")?;
                    let o = if o == "!=" { "<>" } else { o };
                    return Ok(Expr::Func("all".into(), vec![Expr::Lit(Val::Text(o.into())), l, r], false, false));
                }
                let r = self.add()?;
                let o = if o == "!=" { "<>" } else { o };
                if let Some(lrow) = row_of(&l) {
                    let rrow = row_of(&r).ok_or_else(|| "42601:a row value is compared with a row value".to_string())?;
                    if !matches!(o, "=" | "<>") {
                        // One level per column: `a < x OR (a = x AND (b < y OR ...))`.
                        self.chain(SUBSCRIPT_LEVELS * lrow.len())?;
                    }
                    return row_cmp(o, lrow, rrow);
                }
                if row_of(&r).is_some() {
                    return Err("42601:a row value is compared with a row value".into());
                }
                return Ok(Expr::Bin(o.into(), Box::new(l), Box::new(r)));
            }
        }
        Ok(l)
    }

    fn add(&mut self) -> Result<Expr, String> {
        self.chains(Self::sum)
    }

    fn sum(&mut self) -> Result<Expr, String> {
        let mut l = self.mul()?;
        loop {
            let o = if self.op("+") {
                "+"
            } else if self.op("-") {
                "-"
            } else if self.op("||") || self.qualified_op(&["||"]) {
                "||"
            } else {
                return Ok(l);
            };
            let right = self.mul()?;
            self.chain(1)?;
            l = Expr::Bin(o.into(), Box::new(l), Box::new(right));
        }
    }

    /// `OPERATOR(pg_catalog.||)`: the operator of `ops` in its qualified form (pgJDBC writes
    /// concatenation so). Consumed when the operator is one of `ops`; else nothing is.
    fn qualified_op(&mut self, ops: &[&str]) -> bool {
        if !(self.peek_kw("operator") && matches!(self.t.get(self.i + 1), Some(Tok::Op(o)) if o == "(")) {
            return false;
        }
        let mut j = self.i + 2;
        let mut text = String::new();
        while let Some(t) = self.t.get(j) {
            match t {
                Tok::Op(o) if o == ")" => break,
                Tok::Op(o) if o == "." => text.clear(),
                Tok::Op(o) => text.push_str(o),
                _ => text.clear(),
            }
            j += 1;
        }
        if self.t.get(j).is_some() && ops.contains(&text.as_str()) {
            self.i = j + 1;
            return true;
        }
        false
    }

    fn mul(&mut self) -> Result<Expr, String> {
        self.chains(Self::product)
    }

    fn product(&mut self) -> Result<Expr, String> {
        let mut l = self.unary()?;
        loop {
            let o = if self.op("*") {
                "*"
            } else if self.op("/") {
                "/"
            } else if self.op("%") {
                "%"
            } else {
                return Ok(l);
            };
            let right = self.unary()?;
            self.chain(1)?;
            l = Expr::Bin(o.into(), Box::new(l), Box::new(right));
        }
    }

    fn unary(&mut self) -> Result<Expr, String> {
        self.chains(Self::operand)
    }

    fn operand(&mut self) -> Result<Expr, String> {
        if self.op("-") {
            return Ok(Expr::Neg(Box::new(self.deeper(1, Self::unary)?)));
        }
        if self.op("+") {
            return self.deeper(1, Self::unary);
        }
        let mut e = self.primary()?;
        loop {
            if self.op("::") {
                self.chain(1)?;
                e = Expr::Cast(Box::new(e), self.type_name()?);
            } else if self.op("[") {
                // `(array)[n]`: an element, counting from 1 (PostgreSQL 16 documentation,
                // 8.15.3 "Accessing Arrays").
                let n = self.expr()?;
                self.expect_op("]")?;
                self.chain(SUBSCRIPT_LEVELS)?;
                e = Expr::Func("__subscript".into(), vec![e, n], false, false);
            } else if self.kw("collate") {
                // A collation: texts compare by code points whatever it names.
                self.ident()?;
                if self.op(".") {
                    self.ident()?;
                }
            } else {
                return Ok(e);
            }
        }
    }

    fn type_name(&mut self) -> Result<String, String> {
        let mut n = self.ident()?;
        if self.op(".") {
            n = self.ident()?;
        }
        // timestamp [with|without time zone]
        if n == "timestamp" || n == "time" {
            if self.kw("with") {
                self.expect_kw("time")?;
                self.expect_kw("zone")?;
                n = format!("{n}tz");
            } else if self.kw("without") {
                self.expect_kw("time")?;
                self.expect_kw("zone")?;
            }
        }
        if n == "character" || n == "double" {
            if self.kw("varying") {
                n = "varchar".into();
            } else if self.kw("precision") {
                n = "float8".into();
            }
        }
        let mut modifiers = vec![];
        if self.op("(") {
            while !self.op(")") {
                if self.at_end() {
                    return Err(self.syntax());
                }
                if let Some(Tok::Num(x)) = self.peek() {
                    modifiers.push(x.to_string());
                }
                self.i += 1;
            }
        }
        // `char` and `character` without a length are character(1).
        if n == "char" || n == "character" {
            n = "bpchar".into();
            if modifiers.is_empty() {
                modifiers.push("1".into());
            }
        }
        if self.op("[") {
            self.expect_op("]")?;
            n += "[]";
        } else if !modifiers.is_empty() && matches!(n.as_str(), "varchar" | "bpchar" | "numeric" | "decimal") {
            n = format!("{n}({})", modifiers.join(","));
        }
        Ok(n)
    }

    fn primary(&mut self) -> Result<Expr, String> {
        let t = self.peek().cloned().ok_or_else(|| self.syntax())?;
        self.i += 1;
        match t {
            Tok::Num(n) => Ok(Expr::Lit(if n.contains('.') {
                Val::Num(Dec::parse(&n).ok_or("22P02:bad number")?)
            } else {
                n.parse::<i64>().map(Val::Int).or_else(|_| Dec::parse(&n).map(Val::Num).ok_or("22P02:bad number"))?
            })),
            Tok::Str(s) => Ok(Expr::Lit(Val::Text(s))),
            Tok::Param(n) => Ok(Expr::Param(n)),
            Tok::Op(o) if o == "(" => {
                if self.peek_kw("select") {
                    let q = self.select()?;
                    self.expect_op(")")?;
                    return Ok(Expr::Sub(Box::new(q)));
                }
                let e = self.expr()?;
                if self.peek_op(",") {
                    // A row constructor `(a, b)`: only a comparison or IN reads it (`cmp`).
                    let mut items = vec![e];
                    while self.op(",") {
                        items.push(self.expr()?);
                    }
                    self.expect_op(")")?;
                    return Ok(Expr::Func("row".into(), items, false, false));
                }
                self.expect_op(")")?;
                Ok(e)
            }
            Tok::QIdent(w) => self.name_rest(w),
            Tok::Ident(w) => match w.as_str() {
                "null" => Ok(Expr::Lit(Val::Null)),
                "true" => Ok(Expr::Lit(Val::Bool(true))),
                "false" => Ok(Expr::Lit(Val::Bool(false))),
                "case" => {
                    let base = if self.peek_kw("when") { None } else { Some(Box::new(self.expr()?)) };
                    let mut arms = vec![];
                    while self.kw("when") {
                        let c = self.expr()?;
                        self.expect_kw("then")?;
                        arms.push((c, self.expr()?));
                    }
                    let els = if self.kw("else") { Some(Box::new(self.expr()?)) } else { None };
                    self.expect_kw("end")?;
                    Ok(Expr::Case(base, arms, els))
                }
                "cast" => {
                    self.expect_op("(")?;
                    let e = self.expr()?;
                    self.expect_kw("as")?;
                    let ty = self.type_name()?;
                    self.expect_op(")")?;
                    Ok(Expr::Cast(Box::new(e), ty))
                }
                // ARRAY[a, b, ...]: the array in its text form (PostgreSQL 16 documentation, 4.2.12
                // "Array Constructors"); one dimension.
                "array" if matches!(self.peek(), Some(Tok::Op(o)) if o == "[") => {
                    self.i += 1;
                    let mut items = vec![];
                    if !self.op("]") {
                        loop {
                            items.push(self.expr()?);
                            if self.op("]") {
                                break;
                            }
                            self.expect_op(",")?;
                        }
                    }
                    Ok(Expr::Func("array_lit".into(), items, false, false))
                }
                "array" if matches!(self.peek(), Some(Tok::Op(o)) if o == "(") && self.peek_kw_at(1, "select") => {
                    self.i += 1;
                    let q = self.select()?;
                    self.expect_op(")")?;
                    Ok(Expr::Func("array".into(), vec![Expr::Sub(Box::new(q))], false, false))
                }
                "exists" => {
                    self.expect_op("(")?;
                    let q = self.select()?;
                    self.expect_op(")")?;
                    Ok(Expr::Exists(Box::new(q)))
                }
                "current_user" | "session_user" | "user" | "current_catalog" | "current_schema" | "current_date" | "current_timestamp" | "localtimestamp"
                    if !matches!(self.peek(), Some(Tok::Op(o)) if o == "(") =>
                {
                    Ok(Expr::Func(w, vec![], false, false))
                }
                // `interval(0) '1.7 seconds'`: a precision on the interval type is not supported (issue 619).
                "interval"
                    if matches!(self.peek(), Some(Tok::Op(o)) if o == "(")
                        && matches!(self.t.get(self.i + 1), Some(Tok::Num(_)))
                        && matches!(self.t.get(self.i + 2), Some(Tok::Op(o)) if o == ")")
                        && matches!(self.t.get(self.i + 3), Some(Tok::Str(_))) =>
                {
                    Err("0A000:an interval precision (interval(p) '...') is not supported; write the literal as interval '...'".into())
                }
                // Typed literals: DATE '...', TIMESTAMP '...'.
                "date" | "timestamp" | "timestamptz" | "numeric" | "decimal" | "integer" | "int" | "bigint" | "smallint" | "float8" | "bool" | "boolean"
                | "text" | "varchar" | "interval"
                    if matches!(self.peek(), Some(Tok::Str(_))) || (w == "timestamp" && (self.peek_kw("with") || self.peek_kw("without"))) =>
                {
                    let w = if w == "timestamp" && (self.peek_kw("with") || self.peek_kw("without")) {
                        self.i -= 1;
                        self.type_name()?
                    } else {
                        w
                    };
                    let Some(Tok::Str(s)) = self.peek().cloned() else { return Err(self.syntax()) };
                    self.i += 1;
                    // `INTERVAL '3' DAY`: the field the number is in (PostgreSQL 16 documentation,
                    // 8.5.4 "Interval Input").
                    let mut s = s;
                    if w == "interval" {
                        // `INTERVAL '1-2' YEAR TO MONTH`: a field range is not supported (issue 619).
                        if ["year", "month", "day", "hour", "minute"].iter().any(|f| self.peek_kw(f)) && self.peek_kw_at(1, "to") {
                            return Err("0A000:an interval field range (YEAR TO MONTH, DAY TO SECOND and the like) is not supported; write the interval as text such as '1 year 2 months'".into());
                        }
                        for f in ["year", "month", "day", "hour", "minute", "second"] {
                            if self.kw(f) {
                                s = format!("{s} {f}");
                                break;
                            }
                        }
                    }
                    Ok(Expr::Cast(Box::new(Expr::Lit(Val::Text(s))), w))
                }
                _ => self.name_rest(w),
            },
            _ => {
                self.i -= 1;
                Err(self.syntax())
            }
        }
    }

    fn name_rest(&mut self, w: String) -> Result<Expr, String> {
        // EXTRACT(field FROM source): the field is a name or a string.
        if w == "extract"
            && matches!(self.peek(), Some(Tok::Op(o)) if o == "(")
            && self.t.get(self.i + 2).is_some_and(|t| matches!(t, Tok::Ident(k) if k == "from"))
        {
            self.i += 1;
            let field = match self.peek().cloned() {
                Some(Tok::Ident(f)) | Some(Tok::Str(f)) => f,
                _ => return Err(self.syntax()),
            };
            self.i += 2;
            let src = self.expr()?;
            self.expect_op(")")?;
            return Ok(Expr::Func("extract".into(), vec![Expr::Lit(Val::Text(field)), src], false, false));
        }
        // SUBSTRING(x FROM start [FOR count]) (PostgreSQL 16, 9.4 String Functions and Operators).
        if (w == "substring" || w == "substr") && matches!(self.peek(), Some(Tok::Op(o)) if o == "(") {
            let save = self.i;
            self.i += 1;
            let x = self.expr()?;
            if self.kw("from") {
                let from = self.expr()?;
                let mut args = vec![x, from];
                if self.kw("for") {
                    args.push(self.expr()?);
                }
                self.expect_op(")")?;
                return Ok(Expr::Func("substring".into(), args, false, false));
            }
            self.i = save;
        }
        if self.op("(") {
            let mut args = vec![];
            let mut star = false;
            let distinct = self.kw("distinct");
            if self.op("*") {
                star = true;
            } else if !matches!(self.peek(), Some(Tok::Op(o)) if o == ")") {
                loop {
                    args.push(self.expr()?);
                    if !self.op(",") {
                        break;
                    }
                }
            }
            // `string_agg(x, ',' ORDER BY y)`: the aggregate's own ORDER BY (PostgreSQL 16 documentation, 4.2.7
            // "Aggregate Expressions", https://www.postgresql.org/docs/16/sql-expressions.html#SYNTAX-AGGREGATES).
            // Kept as hidden trailing arguments `__aggorder(expr, desc)`, read by the aggregate in `exec`.
            if !star
                && matches!(w.as_str(), "string_agg" | "array_agg" | "count" | "sum" | "min" | "max" | "avg" | "bool_and" | "bool_or" | "every")
                && self.kw("order")
            {
                self.expect_kw("by")?;
                loop {
                    let e = self.expr()?;
                    let desc = self.kw("desc");
                    if !desc {
                        self.kw("asc");
                    }
                    args.push(Expr::Func("__aggorder".into(), vec![e, Expr::Lit(Val::Bool(desc))], false, false));
                    if !self.op(",") {
                        break;
                    }
                }
            }
            self.expect_op(")")?;
            // `agg(...) FILTER (WHERE cond)` (same section): kept as a hidden trailing argument `__filter(cond)`.
            if matches!(self.peek(), Some(Tok::Ident(k)) if k == "filter") && matches!(self.t.get(self.i + 1), Some(Tok::Op(o)) if o == "(") {
                self.i += 2;
                self.expect_kw("where")?;
                let c = self.expr()?;
                self.expect_op(")")?;
                args.push(Expr::Func("__filter".into(), vec![c], false, false));
            }
            if self.kw("over") {
                if w != "row_number" {
                    return Err(format!("0A000:the window function {w}() is not supported (row_number() is)"));
                }
                self.expect_op("(")?;
                let mut part = vec![];
                let mut order = vec![];
                if self.kw("partition") {
                    self.expect_kw("by")?;
                    loop {
                        part.push(self.expr()?);
                        if !self.op(",") {
                            break;
                        }
                    }
                }
                if self.kw("order") {
                    self.expect_kw("by")?;
                    loop {
                        let e = self.expr()?;
                        let desc = self.kw("desc");
                        if !desc {
                            self.kw("asc");
                        }
                        order.push((e, desc));
                        if !self.op(",") {
                            break;
                        }
                    }
                }
                self.expect_op(")")?;
                return Ok(Expr::RowNumber(part, order));
            }
            return Ok(Expr::Func(w, args, distinct, star));
        }
        if self.op(".") {
            let c = self.ident()?;
            if self.op(".") {
                // schema.table.column
                let c2 = self.ident()?;
                return Ok(Expr::Col(Some(c), c2));
            }
            if self.op("(") {
                // pg_catalog.function(...)
                self.i -= 1;
                return self.name_rest(c);
            }
            return Ok(Expr::Col(Some(w), c));
        }
        Ok(Expr::Col(None, w))
    }
}

/// Split a simple query into statements at top-level semicolons.
pub fn split(q: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut chars = q.chars().peekable();
    while let Some(c) = chars.next() {
        match quote {
            Some(qc) => {
                cur.push(c);
                if c == qc {
                    quote = None;
                }
            }
            None => match c {
                '\'' | '"' => {
                    quote = Some(c);
                    cur.push(c);
                }
                '-' if chars.peek() == Some(&'-') => {
                    for c2 in chars.by_ref() {
                        if c2 == '\n' {
                            break;
                        }
                    }
                    cur.push('\n');
                }
                ';' => {
                    out.push(std::mem::take(&mut cur));
                }
                c => cur.push(c),
            },
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur);
    }
    out.retain(|s| !s.trim().is_empty());
    out
}

pub fn parse(q: &str) -> Result<Stmt, String> {
    Parser::new(lex(q)?).statement()
}

/// [`parse`] for a session whose source takes writes when `writes`: INSERT, UPDATE and
/// DELETE are statements then, and READ WRITE is accepted.
pub fn parse_writes(q: &str, writes: bool) -> Result<Stmt, String> {
    let mut p = Parser::new(lex(q)?);
    p.writes = writes;
    p.statement()
}

/// `a OR b` where both sides test one column for equality with a value that is a literal or
/// a parameter (or one side is already such a list): `col IN (v1, v2, ...)`, which has the
/// same result (PostgreSQL 16 documentation, 9.25.1 `IN`: "equivalent to
/// `expression = value1 OR expression = value2 OR ...`"), so a statement on a key reads by
/// one lookup per value.
/// The parts of a row constructor `(a, b, ...)`.
fn row_of(e: &Expr) -> Option<&[Expr]> {
    match e {
        Expr::Func(n, items, false, false) if n == "row" => Some(items),
        _ => None,
    }
}

/// A comparison of two row values as the comparisons of their parts (PostgreSQL 16 documentation,
/// 9.25.5 "Row Constructor Comparison": `=` and `<>` compare the parts pairwise, `<`, `<=`, `>`
/// and `>=` the first pair that is not equal decides, a NULL part makes the answer NULL unless an
/// earlier or another pair decides it): `=` is the AND of the pairs' `=`, `<>` the OR of their
/// `<>`, an order is `a1 < b1 OR (a1 = b1 AND (rest))`, with the last pair compared by the
/// operator itself. An equality of key parts plans as a key lookup.
fn row_cmp(o: &str, l: &[Expr], r: &[Expr]) -> Result<Expr, String> {
    if l.len() != r.len() {
        return Err("42601:unequal number of entries in row expressions".into());
    }
    let b = |o: &str, x: &Expr, y: &Expr| Expr::Bin(o.into(), Box::new(x.clone()), Box::new(y.clone()));
    let join = |j: &str, a: Expr, c: Expr| Expr::Bin(j.into(), Box::new(a), Box::new(c));
    let n = l.len();
    Ok(match o {
        "=" => join_all("and", (0..n).map(|i| b("=", &l[i], &r[i])).collect()),
        "<>" => join_all("or", (0..n).map(|i| b("<>", &l[i], &r[i])).collect()),
        "<" | "<=" | ">" | ">=" => {
            let strict = if o.starts_with('<') { "<" } else { ">" };
            let mut acc = b(o, &l[n - 1], &r[n - 1]);
            for i in (0..n - 1).rev() {
                acc = join("or", b(strict, &l[i], &r[i]), join("and", b("=", &l[i], &r[i]), acc));
            }
            acc
        }
        _ => return Err(format!("42601:the operator {o} is not defined for row values")),
    })
}

/// A column's test for equality with literals or parameters: the column and the values.
fn one_of(e: Expr) -> Result<(Expr, Vec<Expr>), Expr> {
    fn simple(e: &Expr) -> bool {
        matches!(e, Expr::Lit(_) | Expr::Param(_))
    }
    match e {
        Expr::Bin(o, a, b) if o == "=" && matches!(*a, Expr::Col(..)) && simple(&b) => Ok((*a, vec![*b])),
        Expr::In(c, list, false) if matches!(*c, Expr::Col(..)) && list.iter().all(simple) => Ok((*c, list)),
        e => Err(e),
    }
}

fn any_of(col: Expr, mut values: Vec<Expr>) -> Expr {
    if values.len() == 1 {
        return Expr::Bin("=".into(), Box::new(col), Box::new(values.pop().expect("one value")));
    }
    Expr::In(Box::new(col), values, false)
}

/// The operands of an AND or OR list, in order, as one expression: from the left as written,
/// or balanced when the list is long. Both give the same value and evaluate from the left.
fn join_all(o: &str, mut all: Vec<Expr>) -> Expr {
    let two = |l, r| Expr::Bin(o.into(), Box::new(l), Box::new(r));
    if all.len() > LONG_LIST {
        let right = all.split_off(all.len() / 2);
        return two(join_all(o, all), join_all(o, right));
    }
    all.into_iter().reduce(two).expect("at least one operand")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_selects() {
        let Stmt::Select(s) = parse("SELECT c.cno, count(*) AS n FROM udb1.cust c LEFT JOIN udb1.acct a ON a.cust_cno = c.cno WHERE c.cno IN ('C00001', 'C00002') GROUP BY c.cno ORDER BY n DESC LIMIT 5 AS OF VERSION 7").unwrap() else { panic!() };
        assert_eq!(s.from.len(), 2);
        assert_eq!(s.from[1].join.as_ref().unwrap().0, JoinKind::Left);
        assert_eq!(s.as_of, Some(AsOf::Version(7)));
        assert!(s.order[0].1);
        assert!(parse("insert into t values (1)").unwrap_err().starts_with("25006:"));
        assert!(parse("SELECT * FROM t FOR UPDATE").unwrap_err().starts_with("25006:"));
        assert_eq!(parse("SET extra_float_digits = 3").unwrap(), Stmt::Set("extra_float_digits".into(), Some("3".into())));
        // pgJDBC sends SHOW TRANSACTION ISOLATION LEVEL; psycopg and ODBC drivers SET TIME ZONE / NAMES.
        assert_eq!(parse("SHOW TRANSACTION ISOLATION LEVEL").unwrap(), Stmt::Show("transaction_isolation".into()));
        assert_eq!(parse("show time zone").unwrap(), Stmt::Show("timezone".into()));
        assert_eq!(parse("SET TIME ZONE 'UTC'").unwrap(), Stmt::Set("timezone".into(), Some("UTC".into())));
        assert_eq!(parse("SET SESSION TIME ZONE LOCAL;").unwrap(), Stmt::Set("timezone".into(), None));
        assert_eq!(parse("SET NAMES 'UTF8'").unwrap(), Stmt::Set("client_encoding".into(), Some("UTF8".into())));
        assert!(parse("SET TIME ZONE").is_err());
        assert_eq!(split("SET a = 1; SELECT ';' ; "), vec!["SET a = 1", " SELECT ';' "]);
    }

    /// psqlodbc's column query puts the joins of its FROM in parentheses (left-deep groups); they
    /// are the same joins in a row, and a group that is not closed is a syntax error.
    #[test]
    fn parses_parenthesized_join_groups() {
        let Stmt::Select(s) = parse("SELECT 1 FROM (((a x INNER JOIN b y ON y.i operator(pg_catalog.=) x.i) INNER JOIN c z ON z.i = y.i) LEFT OUTER JOIN d w ON w.i = z.i) WHERE x.i > 0").unwrap() else { panic!() };
        assert_eq!(s.from.len(), 4);
        assert_eq!(s.from[3].join.as_ref().unwrap().0, JoinKind::Left);
        assert!(s.where_.is_some());
        assert!(parse("SELECT 1 FROM ((a x JOIN b y ON y.i = x.i)").is_err());
        // A derived table in parentheses is not a group.
        let Stmt::Select(d) = parse("SELECT 1 FROM (SELECT 1 AS i) t").unwrap() else { panic!() };
        assert!(d.from[0].sub.is_some());
    }

    /// Writes parse only for a source that takes them; refused otherwise exactly as before.
    #[test]
    fn parses_writes() {
        assert!(parse_writes("insert into t values (1)", false).unwrap_err().starts_with("25006:"));
        let Stmt::Insert(i) = parse_writes("INSERT INTO s.t (a, b) VALUES (1, 'x'), ($1, 'y')", true).unwrap() else { panic!() };
        assert_eq!((i.schema.as_deref(), i.name.as_str(), i.cols.len(), i.rows.len()), (Some("s"), "t", 2, 2));
        let Stmt::Update(u) = parse_writes("UPDATE s.t x SET b = b || 'z', c = 2 WHERE a = 1", true).unwrap() else { panic!() };
        assert_eq!((u.alias.as_deref(), u.sets.len(), u.where_.is_some()), (Some("x"), 2, true));
        let Stmt::Delete(d) = parse_writes("DELETE FROM t", true).unwrap() else { panic!() };
        assert!(d.where_.is_none());
        assert!(parse_writes("INSERT INTO t VALUES (1) RETURNING a", true).unwrap_err().starts_with("0A000:"));
        assert!(parse_writes("INSERT INTO t SELECT 1", true).unwrap_err().starts_with("0A000:"));
        assert_eq!(parse_writes("BEGIN READ WRITE", true).unwrap(), Stmt::BeginAs(Some(false)));
    }

    /// Issue 619: forms the projection does not support answer 0A000 naming the form, not a bare syntax error.
    #[test]
    fn unsupported_join_and_interval_forms_are_0a000() {
        for q in [
            "SELECT 1 FROM c JOIN (o JOIN l ON l.i = o.i) ON o.i = c.i",
            "SELECT 1 FROM (a JOIN b ON a.i = b.i) AS j",
            "SELECT interval '1-2' year to month",
            "SELECT interval '1 2:03:04' day to second",
            "SELECT interval(0) '1.7 seconds'",
        ] {
            let e = parse(q).unwrap_err();
            assert!(e.starts_with("0A000:"), "{q}: {e}");
        }
        // The left-deep group and the one-field qualifier still parse.
        assert!(parse("SELECT 1 FROM ((a JOIN b ON a.i = b.i) JOIN c ON c.i = a.i)").is_ok());
        assert!(parse("SELECT interval '3' day").is_ok());
    }

    #[test]
    fn an_as_of_version_beyond_64_bits_is_out_of_range_not_a_syntax_error() {
        // Issue 422: the same class as a version still to come (22023).
        let e = parse("SELECT a FROM t.t AS OF VERSION 99999999999999999999999").unwrap_err();
        assert!(e.starts_with("22023:"), "{e}");
        assert!(parse("SELECT a FROM t.t AS OF VERSION x").unwrap_err().starts_with("42601:"));
    }
}
