// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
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
            out.push(Tok::Param(b[st..i].iter().collect::<String>().parse().map_err(|_| "42601:bad parameter")?));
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
}

#[derive(Debug, Clone, PartialEq)]
pub enum AsOf {
    Version(u64),
    Source(u64),
    Timestamp(String),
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
    pub limit: Option<Expr>,
    pub offset: Option<Expr>,
    pub as_of: Option<AsOf>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Stmt {
    Select(Box<Select>),
    Explain(Box<Select>),
    Set(String, Option<String>),
    Show(String),
    Begin,
    Commit,
    Rollback,
    Insert(Box<Insert>),
    Update(Box<Update>),
    Delete(Box<Delete>),
    /// Accepted and ignored (DISCARD, DEALLOCATE, CLOSE, LISTEN ...).
    Ignored(String),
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

pub struct Parser {
    t: Vec<Tok>,
    i: usize,
    /// INSERT, UPDATE, DELETE and READ WRITE are taken (the source takes writes).
    pub writes: bool,
}

const RESERVED: &[&str] = &[
    "from", "where", "group", "having", "order", "limit", "offset", "join", "inner", "left", "right", "full", "cross", "on", "as", "union", "and", "or", "not",
    "select", "outer", "is", "in", "like", "ilike", "between", "case", "when", "then", "else", "end", "asc", "desc", "nulls", "for", "fetch", "using",
];

impl Parser {
    pub fn new(t: Vec<Tok>) -> Parser {
        Parser { t, i: 0, writes: false }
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
                // EXPLAIN [ANALYZE] [VERBOSE] or EXPLAIN (options)
                if self.op("(") {
                    while !self.op(")") {
                        if self.at_end() {
                            return Err(self.syntax());
                        }
                        self.i += 1;
                    }
                }
                self.kw("analyze");
                self.kw("verbose");
                if !self.peek_kw("select") {
                    return Err("0A000:EXPLAIN takes a SELECT".into());
                }
                Stmt::Explain(Box::new(self.select()?))
            }
            "set" => {
                self.i += 1;
                if self.kw("session") {
                    if self.kw("characteristics") {
                        return self.rest_ignored("SET");
                    }
                    if self.peek_kw("authorization") {
                        return Err("0A000:SET SESSION AUTHORIZATION is not supported".into());
                    }
                }
                self.kw("local");
                if self.peek_kw("transaction") {
                    let rest = self.rest_words();
                    if rest.contains("read write") && !self.writes {
                        return Err("25006:the SQL projection is read-only: READ WRITE is not available".into());
                    }
                    return Ok(Stmt::Ignored("SET".into()));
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
                let v = if v.eq_ignore_ascii_case("default") { None } else { Some(v) };
                Stmt::Set(name, v)
            }
            "reset" => {
                self.i += 1;
                let mut name = self.ident()?;
                while self.op(".") {
                    name = format!("{name}.{}", self.ident()?);
                }
                Stmt::Set(name, None)
            }
            "show" => {
                self.i += 1;
                let mut name = self.ident()?;
                while self.op(".") {
                    name = format!("{name}.{}", self.ident()?);
                }
                Stmt::Show(name)
            }
            "begin" | "start" => {
                let rest = self.rest_words();
                if rest.contains("read write") && !self.writes {
                    return Err("25006:the SQL projection is read-only: READ WRITE is not available".into());
                }
                return Ok(Stmt::Begin);
            }
            "commit" | "end" => return self.rest_ignored_as(Stmt::Commit),
            "rollback" | "abort" => return self.rest_ignored_as(Stmt::Rollback),
            "discard" | "deallocate" | "close" | "listen" | "unlisten" | "savepoint" | "release" => return self.rest_ignored(&first.to_uppercase()),
            "insert" if self.writes => Stmt::Insert(Box::new(self.insert()?)),
            "update" if self.writes => Stmt::Update(Box::new(self.update()?)),
            "delete" if self.writes => Stmt::Delete(Box::new(self.delete()?)),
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

    fn rest_ignored(&mut self, tag: &str) -> Result<Stmt, String> {
        self.rest_words();
        Ok(Stmt::Ignored(tag.into()))
    }

    fn rest_ignored_as(&mut self, s: Stmt) -> Result<Stmt, String> {
        self.rest_words();
        Ok(s)
    }

    pub fn select(&mut self) -> Result<Select, String> {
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
            from.push(self.table_ref(None)?);
            loop {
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
                if self.kw("nulls") && !self.kw("last") {
                    self.expect_kw("first")?;
                    return Err("0A000:NULLS FIRST is not supported".into());
                }
                order.push((e, desc));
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
                AsOf::Version(self.number()?)
            } else if self.kw("source") {
                AsOf::Source(self.number()?)
            } else if self.kw("timestamp") {
                match self.peek().cloned() {
                    Some(Tok::Str(s)) => {
                        self.i += 1;
                        AsOf::Timestamp(s)
                    }
                    _ => return Err(self.syntax()),
                }
            } else {
                return Err("42601:AS OF takes VERSION n, SOURCE n or TIMESTAMP 'text'".into());
            });
        }
        if self.kw("for") {
            return Err("25006:SELECT ... FOR UPDATE/SHARE is not available: the SQL projection is read-only".into());
        }
        if self.peek_kw("union") || self.peek_kw("intersect") || self.peek_kw("except") {
            return Err("0A000:UNION, INTERSECT and EXCEPT are not supported".into());
        }
        Ok(Select { distinct, items, from, where_, group_by, having, order, limit, offset, as_of })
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
        if self.op("(") {
            if self.peek_kw("lateral") {
                return Err("0A000:LATERAL is not supported".into());
            }
            let q = self.select()?;
            self.expect_op(")")?;
            self.kw("as");
            let alias = self.ident().map_err(|_| "42601:a subquery in FROM must have an alias".to_string())?;
            return Ok(FromItem { schema: None, name: alias.clone(), alias: Some(alias), join, sub: Some(Box::new(q)) });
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
            return Err(format!("0A000:the function {name}() in FROM is not supported"));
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
        Ok(FromItem { schema, name, alias, join, sub: None })
    }

    pub fn expr(&mut self) -> Result<Expr, String> {
        let mut l = self.and()?;
        while self.kw("or") {
            l = Expr::Bin("or".into(), Box::new(l), Box::new(self.and()?));
        }
        Ok(l)
    }

    fn and(&mut self) -> Result<Expr, String> {
        let mut l = self.not()?;
        while self.kw("and") {
            l = Expr::Bin("and".into(), Box::new(l), Box::new(self.not()?));
        }
        Ok(l)
    }

    fn not(&mut self) -> Result<Expr, String> {
        if self.kw("not") {
            return Ok(Expr::Not(Box::new(self.not()?)));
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
                let q = self.select()?;
                self.expect_op(")")?;
                return Ok(Expr::InSub(Box::new(l), Box::new(q), neg));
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
            return Ok(Expr::Like(Box::new(l), Box::new(self.add()?), neg, false));
        }
        if self.kw("ilike") {
            return Ok(Expr::Like(Box::new(l), Box::new(self.add()?), neg, true));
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
                    return Err("0A000:ALL comparisons are not supported".into());
                }
                let r = self.add()?;
                let o = if o == "!=" { "<>" } else { o };
                return Ok(Expr::Bin(o.into(), Box::new(l), Box::new(r)));
            }
        }
        Ok(l)
    }

    fn add(&mut self) -> Result<Expr, String> {
        let mut l = self.mul()?;
        loop {
            let o = if self.op("+") {
                "+"
            } else if self.op("-") {
                "-"
            } else if self.op("||") {
                "||"
            } else {
                return Ok(l);
            };
            l = Expr::Bin(o.into(), Box::new(l), Box::new(self.mul()?));
        }
    }

    fn mul(&mut self) -> Result<Expr, String> {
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
            l = Expr::Bin(o.into(), Box::new(l), Box::new(self.unary()?));
        }
    }

    fn unary(&mut self) -> Result<Expr, String> {
        if self.op("-") {
            return Ok(Expr::Neg(Box::new(self.unary()?)));
        }
        if self.op("+") {
            return self.unary();
        }
        let mut e = self.primary()?;
        loop {
            if self.op("::") {
                e = Expr::Cast(Box::new(e), self.type_name()?);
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
        if n == "character" || n == "double" {
            if self.kw("varying") {
                n = "varchar".into();
            } else if self.kw("precision") {
                n = "float8".into();
            }
        }
        if self.op("(") {
            while !self.op(")") {
                if self.at_end() {
                    return Err(self.syntax());
                }
                self.i += 1;
            }
        }
        if self.op("[") {
            self.expect_op("]")?;
            n += "[]";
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
                // Typed literals: DATE '...', TIMESTAMP '...'.
                "date" | "timestamp" | "numeric" | "decimal" | "integer" | "int" | "bigint" | "text" | "varchar"
                    if matches!(self.peek(), Some(Tok::Str(_))) =>
                {
                    let Some(Tok::Str(s)) = self.peek().cloned() else { unreachable!() };
                    self.i += 1;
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
            self.expect_op(")")?;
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
        assert_eq!(split("SET a = 1; SELECT ';' ; "), vec!["SET a = 1", " SELECT ';' "]);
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
        assert_eq!(parse_writes("BEGIN READ WRITE", true).unwrap(), Stmt::Begin);
    }
}
