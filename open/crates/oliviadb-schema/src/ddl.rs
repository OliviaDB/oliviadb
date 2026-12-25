// SPDX-License-Identifier: Apache-2.0
//! A proposal for an aggregate schema from relational DDL (OliviaDB/oliviadb#182): `CREATE TABLE`
//! with primary keys, foreign keys, unique constraints and enum-like `CHECK`s, `CREATE [UNIQUE]
//! INDEX`, and `ALTER TABLE ... ADD` of keys. The result is a review draft, never a deployment:
//! what cannot be carried is listed in [`Imported::refused`], not dropped silently.
//!
//! Rules (docs/guide-relational.md, "Convert the DDL"):
//!
//! * A table whose primary key starts with the columns of a foreign key to the *whole* primary
//!   key of another table is a child of that table; the rest of its primary key is the child's
//!   key (`child Orders [no: int32]`). Other tables are aggregates. A foreign key that is not
//!   the owner becomes a `ref` field when it is one column to a one-column primary key of an
//!   aggregate root, and stays a plain column (with a note) otherwise.
//! * `NOT NULL` and primary key columns are required, other columns `optional`. A `UNIQUE` or
//!   an index over an optional column is refused (an index part must be required).
//! * `CHECK (col IN ('a', 'b'))` over a text column becomes an `enum`; other checks are refused.
//! * Defaults, sequences, triggers, views and the rest are not carried and are listed.

use crate::ir::*;
use crate::lex::plain_name;
use std::collections::{HashMap, HashSet};

/// The import's options.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// The schema's name (default `imported`).
    pub name: Option<String>,
    /// What an unqualified `NUMERIC` becomes (precision, scale); without it such a column is refused.
    pub numeric: Option<(u8, u8)>,
}

/// The proposal.
#[derive(Debug, Clone)]
pub struct Imported {
    pub schema: Schema,
    /// The `.olv` text, the notes and refusals at its top as comments.
    pub olv: String,
    /// Choices the importer made that a reviewer should know.
    pub notes: Vec<String>,
    /// What the DDL says and the proposal does not carry or enforce.
    pub refused: Vec<String>,
}

// ---- tokens ----

#[derive(Debug, Clone, PartialEq)]
enum T {
    /// A word or identifier; `true` when it was quoted.
    W(String, bool),
    Num(String),
    S(String),
    P(char),
}

impl T {
    fn is(&self, kw: &str) -> bool {
        matches!(self, T::W(w, false) if w.eq_ignore_ascii_case(kw))
    }
    fn text(&self) -> String {
        match self {
            T::W(w, _) => w.clone(),
            T::Num(n) => n.clone(),
            T::S(s) => format!("'{s}'"),
            T::P(c) => c.to_string(),
        }
    }
}

fn lex(src: &str) -> Result<Vec<T>, String> {
    let c: Vec<char> = src.chars().collect();
    let mut out = vec![];
    let mut i = 0;
    while i < c.len() {
        let ch = c[i];
        if ch.is_whitespace() {
            i += 1;
        } else if ch == '-' && c.get(i + 1) == Some(&'-') {
            while i < c.len() && c[i] != '\n' {
                i += 1;
            }
        } else if ch == '/' && c.get(i + 1) == Some(&'*') {
            i += 2;
            while i + 1 < c.len() && !(c[i] == '*' && c[i + 1] == '/') {
                i += 1;
            }
            i += 2;
        } else if ch == '\'' {
            let mut s = String::new();
            i += 1;
            loop {
                match c.get(i) {
                    None => return Err("a string literal is not closed".into()),
                    Some('\'') if c.get(i + 1) == Some(&'\'') => {
                        s.push('\'');
                        i += 2;
                    }
                    Some('\'') => {
                        i += 1;
                        break;
                    }
                    Some(x) => {
                        s.push(*x);
                        i += 1;
                    }
                }
            }
            out.push(T::S(s));
        } else if ch == '$' && c.get(i + 1) == Some(&'$') {
            // A dollar-quoted body (a function): one string.
            i += 2;
            let mut s = String::new();
            while i < c.len() && !(c[i] == '$' && c.get(i + 1) == Some(&'$')) {
                s.push(c[i]);
                i += 1;
            }
            i += 2;
            out.push(T::S(s));
        } else if ch == '"' || ch == '`' || ch == '[' {
            let close = if ch == '[' { ']' } else { ch };
            let mut s = String::new();
            i += 1;
            while i < c.len() && c[i] != close {
                s.push(c[i]);
                i += 1;
            }
            if i >= c.len() {
                return Err("a quoted name is not closed".into());
            }
            i += 1;
            out.push(T::W(s, true));
        } else if ch.is_alphabetic() || ch == '_' {
            let mut s = String::new();
            while i < c.len() && (c[i].is_alphanumeric() || c[i] == '_' || c[i] == '$') {
                s.push(c[i]);
                i += 1;
            }
            out.push(T::W(s, false));
        } else if ch.is_ascii_digit() {
            let mut s = String::new();
            while i < c.len() && (c[i].is_ascii_digit() || c[i] == '.') {
                s.push(c[i]);
                i += 1;
            }
            out.push(T::Num(s));
        } else {
            out.push(T::P(ch));
            i += 1;
        }
    }
    Ok(out)
}

/// The statements: the tokens between semicolons outside parentheses.
fn statements(t: Vec<T>) -> Vec<Vec<T>> {
    let (mut out, mut cur, mut depth) = (vec![], vec![], 0i32);
    for x in t {
        match x {
            T::P('(') => {
                depth += 1;
                cur.push(x);
            }
            T::P(')') => {
                depth -= 1;
                cur.push(x);
            }
            T::P(';') if depth <= 0 => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
                depth = 0;
            }
            _ => cur.push(x),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Split at commas outside parentheses.
fn split_commas(t: &[T]) -> Vec<&[T]> {
    let (mut out, mut start, mut depth) = (vec![], 0, 0i32);
    for (i, x) in t.iter().enumerate() {
        match x {
            T::P('(') => depth += 1,
            T::P(')') => depth -= 1,
            T::P(',') if depth == 0 => {
                out.push(&t[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    if start < t.len() {
        out.push(&t[start..]);
    }
    out
}

/// The index of the `)` that closes the `(` at `open`.
fn close_of(t: &[T], open: usize) -> Option<usize> {
    let mut depth = 0;
    for (i, x) in t.iter().enumerate().skip(open) {
        match x {
            T::P('(') => depth += 1,
            T::P(')') => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// A parenthesized list of column names starting at `t[at]`: (names, index after the `)`).
fn name_list(t: &[T], at: usize) -> Option<(Vec<String>, usize)> {
    if t.get(at) != Some(&T::P('(')) {
        return None;
    }
    let end = close_of(t, at)?;
    let mut names = vec![];
    for part in split_commas(&t[at + 1..end]) {
        names.push(fold(part.first()?)?);
    }
    Some((names, end + 1))
}

fn fold(t: &T) -> Option<String> {
    match t {
        T::W(w, true) => Some(w.clone()),
        T::W(w, false) => Some(w.to_ascii_lowercase()),
        _ => None,
    }
}

// ---- the model of the DDL ----

#[derive(Debug, Clone, PartialEq)]
enum Sql {
    Int(u8),
    Bool,
    Text,
    Str(u32),
    Dec(u8, u8),
    Date,
    Timestamp,
    Float,
    Bytes(u32),
    Uuid,
    Json,
    /// Not carried, with why.
    No(String),
}

#[derive(Debug, Clone)]
struct Col {
    name: String,
    ty: Sql,
    not_null: bool,
    enum_values: Option<Vec<String>>,
    serial: bool,
    has_default: bool,
}

#[derive(Debug, Clone)]
struct Fk {
    cols: Vec<String>,
    table: String,
    tcols: Vec<String>,
    on_delete: String,
    on_delete_explicit: bool,
}

#[derive(Debug, Clone, Default)]
struct Table {
    name: String,
    cols: Vec<Col>,
    pk: Vec<String>,
    uniques: Vec<(Option<String>, Vec<String>)>,
    fks: Vec<Fk>,
    plain_indexes: Vec<(String, Vec<String>)>,
    unique_indexes: Vec<(String, Vec<String>)>,
}

struct Ctx<'a> {
    opts: &'a Options,
    tables: Vec<Table>,
    notes: Vec<String>,
    refused: Vec<String>,
}

fn pascal(s: &str) -> String {
    let mut o = String::new();
    let mut up = true;
    for ch in s.chars() {
        if ch == '_' || ch == ' ' || ch == '-' {
            up = true;
        } else if up {
            o.extend(ch.to_uppercase());
            up = false;
        } else {
            o.push(ch);
        }
    }
    o
}

fn type_of(words: &[String], args: &[u32], opts: &Options) -> (Sql, bool) {
    // (type, serial)
    let w = words.join(" ");
    let a0 = args.first().copied();
    let a1 = args.get(1).copied();
    let t = match w.as_str() {
        "integer" | "int" | "int4" | "mediumint" => Sql::Int(32),
        "smallint" | "int2" => Sql::Int(16),
        "tinyint" => Sql::Int(8),
        "bigint" | "int8" => Sql::Int(64),
        "serial" | "serial4" => return (Sql::Int(32), true),
        "bigserial" | "serial8" => return (Sql::Int(64), true),
        "smallserial" | "serial2" => return (Sql::Int(16), true),
        "boolean" | "bool" => Sql::Bool,
        "text" | "clob" | "longtext" | "mediumtext" | "ntext" | "tinytext" => Sql::Text,
        "varchar" | "character varying" | "nvarchar" | "varchar2" | "nvarchar2" | "char varying" => match a0 {
            Some(n) if n > 0 => Sql::Str(n),
            _ => Sql::Text,
        },
        "char" | "character" | "nchar" | "bpchar" => Sql::Str(a0.unwrap_or(1).max(1)),
        "numeric" | "decimal" | "number" | "dec" => match (a0, a1) {
            (Some(p), s) if p <= 38 && s.unwrap_or(0) <= p => Sql::Dec(p as u8, s.unwrap_or(0) as u8),
            (Some(p), _) => Sql::No(format!("NUMERIC({p},..) is out of the range of decimal(p,s)")),
            _ => match opts.numeric {
                Some((p, s)) => Sql::Dec(p, s),
                None => Sql::No("NUMERIC without precision and scale (give --numeric P,S for what it should become)".into()),
            },
        },
        "date" => Sql::Date,
        "timestamp" | "datetime" | "timestamptz" | "timestamp with time zone" | "timestamp without time zone" | "datetime2" => Sql::Timestamp,
        "real" | "float" | "float4" | "float8" | "double" | "double precision" => Sql::Float,
        "uuid" | "uniqueidentifier" => Sql::Uuid,
        "json" | "jsonb" | "xml" => Sql::Json,
        "bytea" | "blob" | "longblob" | "mediumblob" | "varbinary" | "binary" => match a0 {
            Some(n) if n > 0 => Sql::Bytes(n),
            _ => Sql::No(format!("{} without a length (bytes(n) is fixed length)", w.to_uppercase())),
        },
        other => Sql::No(format!("type {} has no OliviaDB type", other.to_uppercase())),
    };
    (t, false)
}

const COL_KW: [&str; 9] = ["not", "null", "primary", "unique", "references", "default", "check", "constraint", "generated"];

impl Ctx<'_> {
    fn table_mut(&mut self, name: &str) -> Option<&mut Table> {
        self.tables.iter_mut().find(|t| t.name == name)
    }

    fn statement(&mut self, s: &[T]) {
        let first = s.first().map(|t| t.text().to_ascii_lowercase()).unwrap_or_default();
        let second = s.get(1).map(|t| t.text().to_ascii_lowercase()).unwrap_or_default();
        match (first.as_str(), second.as_str()) {
            ("create", _) => {
                let rest: Vec<String> = s.iter().take(6).map(|t| t.text().to_ascii_lowercase()).collect();
                if rest.iter().any(|w| w == "table") && !rest.iter().any(|w| w == "index") {
                    self.create_table(s);
                } else if rest.iter().any(|w| w == "index") {
                    self.create_index(s);
                } else if second == "extension" || second == "schema" {
                    // Nothing to carry.
                } else {
                    self.refuse_statement(s);
                }
            }
            ("alter", "table") => self.alter_table(s),
            ("insert", _) | ("copy", _) => {
                let note = "INSERT/COPY statements: data is not part of the schema; load it with `oliviadb import`";
                if !self.notes.iter().any(|n| n == note) {
                    self.notes.push(note.into());
                }
            }
            ("set", _)
            | ("begin", _)
            | ("commit", _)
            | ("start", _)
            | ("pragma", _)
            | ("comment", _)
            | ("grant", _)
            | ("revoke", _)
            | ("select", _)
            | ("analyze", _)
            | ("vacuum", _)
            | ("use", _) => {}
            _ => self.refuse_statement(s),
        }
    }

    fn refuse_statement(&mut self, s: &[T]) {
        let head: Vec<String> = s.iter().take(4).map(|t| t.text()).collect();
        self.refused.push(format!("statement `{} ...` is not imported (views, sequences, triggers, functions and the like are not carried)", head.join(" ")));
    }

    fn table_name(t: &[T], mut i: usize) -> Option<(String, usize)> {
        // [schema.]name
        let mut name = fold(t.get(i)?)?;
        i += 1;
        while t.get(i) == Some(&T::P('.')) {
            name = fold(t.get(i + 1)?)?;
            i += 2;
        }
        Some((name, i))
    }

    fn create_table(&mut self, s: &[T]) {
        let Some(open) = s.iter().position(|t| *t == T::P('(')) else {
            self.refused.push("CREATE TABLE without a column list".into());
            return;
        };
        let mut i = s.iter().position(|t| t.is("table")).unwrap() + 1;
        while s.get(i).is_some_and(|t| t.is("if") || t.is("not") || t.is("exists")) {
            i += 1;
        }
        let Some((name, _)) = Self::table_name(s, i) else {
            self.refused.push("CREATE TABLE without a name".into());
            return;
        };
        let Some(end) = close_of(s, open) else {
            self.refused.push(format!("table {name}: parentheses do not match"));
            return;
        };
        let mut tb = Table { name: name.clone(), ..Table::default() };
        for item in split_commas(&s[open + 1..end]) {
            self.item(&mut tb, item);
        }
        self.tables.push(tb);
    }

    fn item(&mut self, tb: &mut Table, it: &[T]) {
        let Some(first) = it.first() else { return };
        let mut i = 0;
        let mut cname = None;
        if first.is("constraint") {
            cname = it.get(1).and_then(fold);
            i = 2;
        }
        let kw = it.get(i).map(|t| t.text().to_ascii_lowercase()).unwrap_or_default();
        match kw.as_str() {
            "primary" => {
                if let Some((cols, _)) = name_list(it, i + 2) {
                    tb.pk = cols;
                }
            }
            "unique" => {
                let at = if it.get(i + 1).is_some_and(|t| t.is("key") || t.is("index")) { i + 2 } else { i + 1 };
                let at = if matches!(it.get(at), Some(T::W(_, _))) { at + 1 } else { at };
                if let Some((cols, _)) = name_list(it, at) {
                    tb.uniques.push((cname, cols));
                }
            }
            "foreign" => {
                if let Some((cols, j)) = name_list(it, i + 2)
                    && it.get(j).is_some_and(|t| t.is("references"))
                {
                    self.references(tb, cols, &it[j + 1..]);
                }
            }
            "check" => self.check(tb, None, &it[i + 1..]),
            "key" | "index" | "fulltext" | "exclude" => {
                self.refused.push(format!("table {}: `{}` is not imported", tb.name, it.iter().take(3).map(T::text).collect::<Vec<_>>().join(" ")));
            }
            _ => self.column(tb, it),
        }
    }

    /// `REFERENCES t [(cols)] [ON DELETE x] ...` after the keyword.
    fn references(&mut self, tb: &mut Table, cols: Vec<String>, r: &[T]) {
        let Some((table, mut j)) = Self::table_name(r, 0) else { return };
        let mut tcols = vec![];
        if let Some((c, k)) = name_list(r, j) {
            tcols = c;
            j = k;
        }
        let mut on_delete = "no action".to_string();
        let mut on_delete_explicit = false;
        let mut k = j;
        while k < r.len() {
            if r[k].is("on") && r.get(k + 1).is_some_and(|t| t.is("delete")) {
                let mut w = vec![];
                let mut m = k + 2;
                while let Some(T::W(x, false)) = r.get(m) {
                    if x.eq_ignore_ascii_case("on")
                        || x.eq_ignore_ascii_case("deferrable")
                        || x.eq_ignore_ascii_case("not")
                        || x.eq_ignore_ascii_case("initially")
                        || x.eq_ignore_ascii_case("match")
                    {
                        break;
                    }
                    w.push(x.to_ascii_lowercase());
                    m += 1;
                }
                on_delete = w.join(" ");
                on_delete_explicit = true;
                k = m;
            } else {
                k += 1;
            }
        }
        tb.fks.push(Fk { cols, table, tcols, on_delete, on_delete_explicit });
    }

    fn column(&mut self, tb: &mut Table, it: &[T]) {
        let Some(name) = it.first().and_then(fold) else { return };
        let mut i = 1;
        let mut words = vec![];
        let mut args = vec![];
        while let Some(t) = it.get(i) {
            match t {
                T::W(w, false) if COL_KW.contains(&w.to_ascii_lowercase().as_str()) || w.eq_ignore_ascii_case("collate") => break,
                T::W(w, _) => {
                    words.push(w.to_ascii_lowercase());
                    i += 1;
                }
                T::P('(') => {
                    let Some(e) = close_of(it, i) else { break };
                    for a in &it[i + 1..e] {
                        if let T::Num(n) = a
                            && let Ok(v) = n.parse::<u32>()
                        {
                            args.push(v);
                        }
                    }
                    i = e + 1;
                }
                T::P('[') | T::P(']') => {
                    words.push("array".into());
                    i += 1;
                }
                _ => break,
            }
        }
        let unsigned = words.iter().any(|w| w == "unsigned");
        words.retain(|w| w != "unsigned" && w != "signed" && w != "zerofill" && w != "auto_increment" && w != "autoincrement");
        let (mut ty, serial) = if words.is_empty() { (Sql::No("a column without a type".into()), false) } else { type_of(&words, &args, self.opts) };
        if words.last().is_some_and(|w| w == "array") {
            ty = Sql::No("an array column".into());
        }
        if unsigned {
            self.notes.push(format!("{}.{name}: UNSIGNED read as the signed type of the same size; check the range", tb.name));
        }
        let mut col = Col { name: name.clone(), ty, not_null: false, enum_values: None, serial, has_default: false };
        if it.iter().any(|t| t.is("autoincrement") || t.is("auto_increment")) {
            col.serial = true;
        }
        // Constraints.
        while i < it.len() {
            let t = &it[i];
            if t.is("not") && it.get(i + 1).is_some_and(|x| x.is("null")) {
                col.not_null = true;
                i += 2;
            } else if t.is("null") {
                i += 1;
            } else if t.is("primary") {
                tb.pk = vec![name.clone()];
                col.not_null = true;
                i += 2;
            } else if t.is("unique") {
                tb.uniques.push((None, vec![name.clone()]));
                i += 1;
            } else if t.is("references") {
                self.references(tb, vec![name.clone()], &it[i + 1..]);
                // The rest of the clause belongs to the reference.
                i += 1;
                while i < it.len() && !COL_KW.contains(&it[i].text().to_ascii_lowercase().as_str()) {
                    i += 1;
                }
            } else if t.is("default") {
                col.has_default = true;
                i += 1;
                // One expression: a literal, a call or a cast of one.
                if matches!(it.get(i), Some(T::P('-'))) {
                    i += 1;
                }
                i += 1;
                if matches!(it.get(i), Some(T::P('('))) {
                    i = close_of(it, i).map_or(it.len(), |e| e + 1);
                }
                while matches!((it.get(i), it.get(i + 1)), (Some(T::P(':')), Some(T::P(':')))) {
                    i += 2;
                    while matches!(it.get(i), Some(T::W(w, _)) if !COL_KW.contains(&w.to_ascii_lowercase().as_str())) {
                        i += 1;
                    }
                    if matches!(it.get(i), Some(T::P('('))) {
                        i = close_of(it, i).map_or(it.len(), |e| e + 1);
                    }
                }
            } else if t.is("check") {
                if let Some(e) = close_of(it, i + 1) {
                    let body = it[i + 2..e].to_vec();
                    self.check(tb, Some(&mut col), &body);
                    i = e + 1;
                } else {
                    i += 1;
                }
            } else if t.is("constraint") {
                i += 2;
            } else if t.is("generated") {
                col.serial = true;
                i += 1;
                while i < it.len() && !COL_KW.contains(&it[i].text().to_ascii_lowercase().as_str()) {
                    i += 1;
                }
            } else {
                i += 1;
            }
        }
        tb.cols.push(col);
    }

    /// `CHECK ( col IN ('a','b') )`, or `col = 'a' OR col = 'b'`: an enum. `body` is what follows
    /// the keyword (with its parentheses, for a table-level check).
    fn check(&mut self, tb: &mut Table, col: Option<&mut Col>, body: &[T]) {
        let inner: Vec<T> =
            if body.first() == Some(&T::P('(')) && close_of(body, 0) == Some(body.len() - 1) { body[1..body.len() - 1].to_vec() } else { body.to_vec() };
        // Forms: NAME IN ( 's' , ... )   |   NAME = 's' OR NAME = 's' ...
        let mut target = None;
        let mut values = vec![];
        let mut ok = false;
        if inner.get(1).is_some_and(|t| t.is("in")) && inner.get(2) == Some(&T::P('(')) && close_of(&inner, 2) == Some(inner.len() - 1) {
            target = inner.first().and_then(fold);
            ok = true;
            for part in split_commas(&inner[3..inner.len() - 1]) {
                match part {
                    [T::S(s)] => values.push(s.clone()),
                    _ => ok = false,
                }
            }
        } else if inner.len() >= 3 {
            ok = true;
            let mut name = None;
            let mut i = 0;
            loop {
                match inner.get(i..i + 3) {
                    Some([n @ T::W(..), T::P('='), T::S(s)]) => {
                        let nm = fold(n);
                        if name.is_some() && name != nm {
                            ok = false;
                        }
                        name = nm;
                        values.push(s.clone());
                    }
                    _ => {
                        ok = false;
                        break;
                    }
                }
                i += 3;
                if i == inner.len() {
                    break;
                }
                if inner[i].is("or") {
                    i += 1;
                } else {
                    ok = false;
                    break;
                }
            }
            target = name;
        }
        ok = ok && !values.is_empty();
        let shown: String = body.iter().map(T::text).collect::<Vec<_>>().join(" ");
        if ok {
            let tname = target.clone().unwrap_or_default();
            let slot: Option<&mut Col> = match col {
                Some(c) if c.name == tname => Some(c),
                Some(c) => {
                    self.refused.push(format!("table {}: CHECK ({shown}) names another column than {}", tb.name, c.name));
                    return;
                }
                None => tb.cols.iter_mut().find(|c| c.name == tname),
            };
            if let Some(c) = slot {
                c.enum_values = Some(values);
                return;
            }
        }
        self.refused.push(format!(
            "table {}: CHECK ({shown}) is not carried (only `col IN ('a', 'b')` becomes an enum); enforce it in the application or a guard",
            tb.name
        ));
    }

    fn create_index(&mut self, s: &[T]) {
        let unique = s.iter().take(3).any(|t| t.is("unique"));
        let Some(ix) = s.iter().position(|t| t.is("index")) else { return };
        let mut i = ix + 1;
        while s.get(i).is_some_and(|t| t.is("concurrently") || t.is("if") || t.is("not") || t.is("exists")) {
            i += 1;
        }
        let Some(name) = s.get(i).and_then(fold) else { return };
        let Some(on) = s.iter().position(|t| t.is("on")) else {
            self.refused.push(format!("index {name}: no ON clause"));
            return;
        };
        let mut j = on + 1;
        if s.get(j).is_some_and(|t| t.is("only")) {
            j += 1;
        }
        let Some((table, mut j)) = Self::table_name(s, j) else { return };
        if s.get(j).is_some_and(|t| t.is("using")) {
            j += 2;
        }
        let Some(open) = s.iter().skip(j).position(|t| *t == T::P('(')).map(|p| p + j) else { return };
        let Some(end) = close_of(s, open) else { return };
        let mut cols = vec![];
        for part in split_commas(&s[open + 1..end]) {
            match part.first().and_then(fold) {
                Some(c) if part.len() == 1 || part.iter().skip(1).all(|t| t.is("asc") || t.is("desc")) => cols.push(c),
                _ => {
                    self.refused.push(format!("index {name}: an expression or option in the column list is not imported"));
                    return;
                }
            }
        }
        if s.iter().skip(end + 1).any(|t| t.is("where")) {
            self.refused.push(format!("index {name}: a partial index (WHERE) is not imported (OliviaDB/oliviadb#217)"));
            return;
        }
        match self.table_mut(&table) {
            Some(t) => {
                if unique {
                    t.unique_indexes.push((name, cols));
                } else {
                    t.plain_indexes.push((name, cols));
                }
            }
            None => self.refused.push(format!("index {name}: table {table} is not in the DDL")),
        }
    }

    fn alter_table(&mut self, s: &[T]) {
        let mut i = 2;
        if s.get(i).is_some_and(|t| t.is("only")) {
            i += 1;
        }
        let Some((table, j)) = Self::table_name(s, i) else { return };
        let mut tb = match self.tables.iter().position(|t| t.name == table) {
            Some(p) => self.tables.remove(p),
            None => {
                self.refused.push(format!("ALTER TABLE {table}: the table is not in the DDL"));
                return;
            }
        };
        let rest = &s[j..];
        if rest.first().is_some_and(|t| t.is("add")) {
            for item in split_commas(&rest[1..]) {
                let item = if item.first().is_some_and(|t| t.is("column")) { &item[1..] } else { item };
                self.item(&mut tb, item);
            }
        } else if rest.first().is_some_and(|t| t.is("owner")) {
            // Ownership is not part of the schema.
        } else {
            let head: Vec<String> = s.iter().take(5).map(T::text).collect();
            self.refused.push(format!("statement `{} ...` is not imported", head.join(" ")));
        }
        self.tables.push(tb);
        // Keep declaration order.
        let last = self.tables.len() - 1;
        if let Some(p) = self.tables.iter().position(|t| t.name == self.tables[last].name)
            && p != last
        {
            self.tables.swap(p, last);
        }
    }
}

// ---- from the model to the IR ----

/// The proposal for the DDL in `sql`.
pub fn import(sql: &str, opts: &Options) -> Result<Imported, String> {
    let toks = lex(sql)?;
    let mut cx = Ctx { opts, tables: vec![], notes: vec![], refused: vec![] };
    for s in statements(toks) {
        cx.statement(&s);
    }
    if cx.tables.is_empty() {
        return Err("no CREATE TABLE statement found".into());
    }
    let sc = build(&mut cx);
    let mut refused = std::mem::take(&mut cx.refused);
    for p in crate::validate::validate(&sc) {
        refused.push(format!("the proposal does not pass schema check: {}", p.msg));
    }
    let notes = std::mem::take(&mut cx.notes);
    let mut olv = String::new();
    olv.push_str("// Proposed from relational DDL by `oliviadb schema import-ddl`: a draft for review, not for deploy.\n");
    for n in &notes {
        olv.push_str(&format!("// note: {n}\n"));
    }
    for r in &refused {
        olv.push_str(&format!("// refused: {r}\n"));
    }
    olv.push_str(&crate::fmt::format_unnumbered(&sc));
    Ok(Imported { schema: sc, olv, notes, refused })
}

/// Where a table sits.
#[derive(Debug, Clone)]
struct Place {
    /// The owning table and the number of leading primary key columns the foreign key covers.
    owner: Option<(String, usize)>,
}

fn build(cx: &mut Ctx) -> Schema {
    let tables = cx.tables.clone();
    let by_name: HashMap<&str, &Table> = tables.iter().map(|t| (t.name.as_str(), t)).collect();

    // Primary keys; a table without one may use a unique key of required columns.
    let mut pks: HashMap<String, Vec<String>> = HashMap::new();
    let mut skipped: HashSet<String> = HashSet::new();
    for t in &tables {
        let mut pk = t.pk.clone();
        if pk.is_empty() {
            let cand = t
                .uniques
                .iter()
                .map(|(_, c)| c)
                .chain(t.unique_indexes.iter().map(|(_, c)| c))
                .find(|c| c.iter().all(|n| t.cols.iter().any(|x| &x.name == n && x.not_null)));
            match cand {
                Some(c) => {
                    cx.notes.push(format!("table {}: no primary key; the unique key ({}) of required columns is the key", t.name, c.join(", ")));
                    pk = c.clone();
                }
                None => {
                    cx.refused.push(format!(
                        "table {}: no primary key and no unique key of required columns; an aggregate needs a key (add a primary key to the DDL)",
                        t.name
                    ));
                    skipped.insert(t.name.clone());
                    continue;
                }
            }
        }
        if let Some(c) = pk.iter().find(|n| !t.cols.iter().any(|x| &x.name == *n)) {
            cx.refused.push(format!("table {}: the key names a column {c} that the table does not have", t.name));
            skipped.insert(t.name.clone());
            continue;
        }
        if let Some(c) = pk.iter().find_map(|n| t.cols.iter().find(|x| &x.name == n && matches!(x.ty, Sql::No(_)))) {
            cx.refused.push(format!(
                "table {}: key column {} has a type that is not carried ({}); the table is not imported",
                t.name,
                c.name,
                if let Sql::No(w) = &c.ty { w.as_str() } else { "" }
            ));
            skipped.insert(t.name.clone());
            continue;
        }
        pks.insert(t.name.clone(), pk);
    }

    // Ownership: the first foreign key that covers a leading part of the primary key and
    // references the whole primary key of another table.
    let mut place: HashMap<String, Place> = HashMap::new();
    for t in &tables {
        let Some(pk) = pks.get(&t.name) else { continue };
        let mut owner = None;
        for f in &t.fks {
            let Some(tpk) = pks.get(&f.table) else { continue };
            if f.table == t.name || skipped.contains(&f.table) {
                continue;
            }
            let tcols = if f.tcols.is_empty() { tpk.clone() } else { f.tcols.clone() };
            let k = f.cols.len();
            if k <= pk.len() && f.cols == pk[..k] && tcols == *tpk {
                if k == pk.len() {
                    cx.notes.push(format!(
                        "table {}: its key is the key of {} (one to one); it stays an aggregate of its own with that key, not a child",
                        t.name, f.table
                    ));
                    continue;
                }
                owner = Some((f.table.clone(), k));
                break;
            }
        }
        place.insert(t.name.clone(), Place { owner });
    }
    // A cycle of owners cannot be a tree: the table whose owner is below it becomes a root.
    let names: Vec<String> = place.keys().cloned().collect();
    for n in names {
        let mut seen = HashSet::new();
        let mut cur = n.clone();
        while let Some((o, _)) = place.get(&cur).and_then(|p| p.owner.clone()) {
            if !seen.insert(cur.clone()) || o == n {
                cx.notes.push(format!("table {n}: its owner chain is a cycle; it is a root aggregate and the foreign key a plain column"));
                place.get_mut(&n).unwrap().owner = None;
                break;
            }
            cur = o;
        }
    }

    let mut ctx = Build { by_name: &by_name, place: &place, pks: &pks, aggs_of: HashMap::new() };
    // Type paths of every table, so that references can name them.
    for t in &tables {
        if place.contains_key(&t.name) {
            let path = ctx.path_of(&t.name);
            ctx.aggs_of.insert(t.name.clone(), path);
        }
    }

    let mut sc = Schema {
        name: cx.opts.name.clone().unwrap_or_else(|| "imported".into()),
        version: 1,
        aggregates: vec![],
        indexes: vec![],
        profiles: vec![],
        views: vec![],
    };
    ctx.note_restrict_behind_cascade(cx, &tables);
    let mut index_names: HashSet<String> = HashSet::new();
    for t in &tables {
        let Some(p) = place.get(&t.name) else { continue };
        if p.owner.is_some() {
            continue;
        }
        let root = ctx.node(cx, t, &mut sc, &mut index_names);
        sc.aggregates.push(Aggregate {
            name: root.name.clone(),
            root,
            placement: None,
            partition: None,
            residency: None,
            history: None,
            subject: None,
            ims: None,
        });
    }
    sc
}

struct Build<'a> {
    by_name: &'a HashMap<&'a str, &'a Table>,
    place: &'a HashMap<String, Place>,
    pks: &'a HashMap<String, Vec<String>>,
    aggs_of: HashMap<String, String>,
}

impl Build<'_> {
    fn path_of(&self, table: &str) -> String {
        match self.place.get(table).and_then(|p| p.owner.clone()) {
            Some((o, _)) => format!("{}/{}", self.path_of(&o), pascal(table)),
            None => pascal(table),
        }
    }

    /// Whether table `n` is `top` or a child (of a child) of it.
    fn under<'s>(&'s self, mut n: &'s str, top: &str) -> bool {
        loop {
            if n == top {
                return true;
            }
            match self.place.get(n).and_then(|p| p.owner.as_ref()) {
                Some((o, _)) => n = o,
                None => return false,
            }
        }
    }

    /// A `restrict` reference refuses although a cascade would remove the referring record too
    /// (spec/schema.md 4.20); `NO ACTION` in the source let that delete through, and PostgreSQL
    /// may do so for `RESTRICT`. Say so where the tables allow it.
    fn note_restrict_behind_cascade(&self, cx: &mut Ctx, tables: &[Table]) {
        // Foreign keys that become refs, as `node` decides: (referrer, column, target, rule).
        let mut refs: Vec<(&str, &str, &str, &str)> = vec![];
        for t in tables {
            let Some(p) = self.place.get(&t.name) else { continue };
            for f in &t.fks {
                let owner = p.owner.as_ref().is_some_and(|(o, k)| *o == f.table && f.cols == self.pks[&t.name][..*k]);
                let root = self.place.get(&f.table).is_some_and(|q| q.owner.is_none())
                    && self.pks.get(&f.table).is_some_and(|k| k.len() == 1 && (f.tcols.is_empty() || f.tcols == *k));
                if !owner && root && f.cols.len() == 1 {
                    refs.push((&t.name, &f.cols[0], &f.table, &f.on_delete));
                }
            }
        }
        for &(referrer, column, target, rule) in &refs {
            if matches!(rule, "cascade" | "set null" | "set default") || self.under(referrer, target) {
                continue;
            }
            // A table whose rows, when deleted, take the target and, by a cascade, the referrer.
            let both = tables.iter().find(|s| {
                let mut gone: HashSet<&str> = tables.iter().filter(|t| self.under(&t.name, &s.name)).map(|t| t.name.as_str()).collect();
                if gone.contains(referrer) {
                    return false;
                }
                while let Some(&(r, ..)) = refs.iter().find(|(r, _, to, rule)| *rule == "cascade" && gone.contains(to) && !gone.contains(r)) {
                    gone.extend(tables.iter().filter(|t| self.under(&t.name, r)).map(|t| t.name.as_str()));
                }
                gone.contains(target) && gone.contains(referrer)
            });
            if let Some(s) = both {
                cx.notes.push(format!(
                    "column {referrer}.{column}: ON DELETE {} becomes `on delete restrict`, which also refuses a delete from {} that would remove the referring row by a cascade; the source database may let that delete through (use `cascade` or `keep`, or delete the referring rows first)",
                    rule.to_uppercase(),
                    s.name
                ));
            }
        }
    }

    fn node(&self, cx: &mut Ctx, t: &Table, sc: &mut Schema, index_names: &mut HashSet<String>) -> NodeType {
        let p = &self.place[&t.name];
        let mut n = NodeType::new(&pascal(&t.name));
        n.key_format = 2;
        n.twins = Twins::Unique;
        let owner_cols: Vec<String> = match &p.owner {
            Some((_, k)) => self.pks[&t.name][..*k].to_vec(),
            None => vec![],
        };
        let key_cols: Vec<String> = match &p.owner {
            Some((_, k)) => self.pks[&t.name][*k..].to_vec(),
            None => self.pks[&t.name].clone(),
        };
        // Foreign keys that are not the owner: a ref when one column to a root's one-column key.
        let mut ref_of: HashMap<String, (String, String)> = HashMap::new();
        for f in &t.fks {
            let owner_fk = p.owner.as_ref().is_some_and(|(o, _)| *o == f.table) && f.cols == owner_cols;
            if owner_fk {
                match f.on_delete.as_str() {
                    "cascade" => {}
                    "set null" | "set default" => {
                        cx.notes.push(format!(
                            "table {}: ON DELETE {} on the owning foreign key is not kept; a child goes with its parent",
                            t.name,
                            f.on_delete.to_uppercase()
                        ));
                    }
                    // PostgreSQL 17 Documentation, Section 5.5.5 "Foreign Keys"
                    // (https://www.postgresql.org/docs/current/ddl-constraints.html#DDL-CONSTRAINTS-FK):
                    // both `RESTRICT` and `NO ACTION` (the SQL default when `ON DELETE` is omitted)
                    // prevent deleting a referenced parent row while child rows still exist.
                    // Turning the table into a contained `child` deletes children with the parent
                    // instead, so emit a note naming what changes and how to keep the refusal
                    // (OliviaDB/oliviadb#880).
                    other => {
                        let clause = if f.on_delete_explicit {
                            format!("ON DELETE {}", other.to_uppercase())
                        } else {
                            "no ON DELETE clause (SQL default NO ACTION)".to_string()
                        };
                        let parent_name = pascal(&f.table);
                        let child_name = pascal(&t.name);
                        cx.notes.push(format!(
                            "table {} ({}): {clause} on the owning foreign key to {} refused deleting a parent while children existed, \
                             but as a contained child deleting {parent_name} now deletes its {child_name} children; \
                             the schema language has no `on delete restrict` on a contained `child` (proposed: `child {child_name} [...] on delete restrict`) — \
                             to keep the refusal today, make {child_name} its own root aggregate with `ref {parent_name} on delete restrict` \
                             or check for children in the transaction before deleting",
                            t.name,
                            f.cols.join(", "),
                            f.table,
                        ));
                    }
                }
                continue;
            }
            let target = self.by_name.get(f.table.as_str());
            let tpk = self.pks.get(&f.table);
            let single_root = f.cols.len() == 1
                && tpk.is_some_and(|k| k.len() == 1 && (f.tcols.is_empty() || f.tcols == *k))
                && self.place.get(&f.table).is_some_and(|q| q.owner.is_none());
            if single_root && target.is_some() {
                ref_of.insert(f.cols[0].clone(), (self.aggs_of[&f.table].clone(), f.on_delete.clone()));
            } else {
                cx.notes.push(format!(
                    "table {}: foreign key ({}) -> {} is not a ref (a ref is one column to the one-column key of an aggregate root); the column{} stay{} plain",
                    t.name,
                    f.cols.join(", "),
                    f.table,
                    if f.cols.len() > 1 { "s" } else { "" },
                    if f.cols.len() > 1 { "" } else { "s" }
                ));
            }
        }
        let col = |name: &str| t.cols.iter().find(|c| c.name == name).unwrap();
        let mut number = 0u32;
        for kc in &key_cols {
            let c = col(kc);
            let ty = self.ty(cx, t, c, true);
            if ref_of.contains_key(kc) {
                cx.notes.push(format!("table {}: key part {kc} refers to {}; a ref cannot be a key part, so it is a plain key part", t.name, ref_of[kc].0));
            }
            n.key.push(KeyPart { name: c.name.clone(), ty, desc: false, auto: false });
        }
        let mut dropped: HashSet<&str> = HashSet::new();
        for c in &t.cols {
            if key_cols.contains(&c.name) || owner_cols.contains(&c.name) {
                continue;
            }
            if let Sql::No(why) = &c.ty {
                cx.refused.push(format!("column {}.{}: {why}; the column is not imported", t.name, c.name));
                dropped.insert(&c.name);
                continue;
            }
            let ty = match ref_of.get(&c.name) {
                Some((target, rule)) => {
                    let on_delete = match rule.as_str() {
                        "cascade" => OnDelete::Cascade,
                        "set null" => {
                            cx.notes.push(format!("column {}.{}: ON DELETE SET NULL becomes `on delete keep`; the reference is not cleared", t.name, c.name));
                            OnDelete::Keep
                        }
                        "set default" => {
                            cx.refused.push(format!("column {}.{}: ON DELETE SET DEFAULT is not carried; `on delete restrict` is used", t.name, c.name));
                            OnDelete::Restrict
                        }
                        _ => OnDelete::Restrict,
                    };
                    Type::Ref { target: target.clone(), on_delete, on_erase: OnErase::Keep, by: None }
                }
                None => self.ty(cx, t, c, false),
            };
            number += 1;
            let required = c.not_null;
            if c.has_default {
                cx.notes.push(format!("column {}.{}: the DEFAULT is not carried; clients give the value", t.name, c.name));
            }
            if c.serial {
                cx.notes.push(format!(
                    "column {}.{}: auto-increment is not carried (`auto per_parent` counts per parent, not across the table); clients or the importer's data load give the value",
                    t.name, c.name
                ));
            }
            n.fields.push(Field {
                number,
                pin: Pin::Free,
                renamed_from: vec![],
                former: vec![],
                name: c.name.clone(),
                ty,
                optional: !required,
                backfill: None,
                auto_time: false,
                acyclic: false,
                pii: None,
                label: None,
                description: None,
                ims: None,
            });
        }
        for c in &t.cols {
            if (key_cols.contains(&c.name) || owner_cols.contains(&c.name)) && c.enum_values.is_some() {
                cx.refused.push(format!("column {}.{}: the CHECK that lists its values is not carried on a key part", t.name, c.name));
            }
        }
        // Indexes: unique constraints and indexes, plain indexes.
        let path = self.aggs_of[&t.name].clone();
        let mut add = |cx: &mut Ctx, name: Option<String>, cols: &[String], unique: bool| {
            if cols == key_cols.as_slice() && unique || cols == self.pks[&t.name].as_slice() {
                return;
            }
            let label = if unique { "UNIQUE" } else { "index" };
            for c in cols {
                if owner_cols.contains(c) {
                    cx.refused.push(format!(
                        "table {}: {label} ({}) includes the column {c} of the owning foreign key; an index covers all parents, so a per-parent rule is not an index (a child key is unique per parent)",
                        t.name,
                        cols.join(", ")
                    ));
                    return;
                }
                if dropped.contains(c.as_str()) || !t.cols.iter().any(|x| &x.name == c) {
                    cx.refused.push(format!("table {}: {label} ({}) uses the column {c}, which is not imported", t.name, cols.join(", ")));
                    return;
                }
                if !key_cols.contains(c) && !col(c).not_null {
                    cx.refused.push(format!(
                        "table {}: {label} ({}) over the nullable column {c} is not imported; an index part must be required (make the column NOT NULL, or OliviaDB/oliviadb#217 for partial indexes)",
                        t.name,
                        cols.join(", ")
                    ));
                    return;
                }
            }
            let mut name = name.unwrap_or_else(|| format!("{}_by_{}", t.name, cols.join("_")));
            while !index_names.insert(name.clone()) {
                name.push('_');
            }
            sc.indexes.push(Index {
                name,
                on: path.clone(),
                parts: cols.iter().map(|c| IndexPart { field: c.clone(), desc: false, func: None }).collect(),
                unique,
                asynchronous: false,
                vector: None,
                text: None,
                ims: None,
                cond: None,
            });
        };
        for (nm, cols) in &t.uniques {
            add(cx, nm.clone(), cols, true);
        }
        for (nm, cols) in &t.unique_indexes {
            add(cx, Some(nm.clone()), cols, true);
        }
        for (nm, cols) in &t.plain_indexes {
            add(cx, Some(nm.clone()), cols, false);
        }
        // Children.
        let mut kids: Vec<&Table> =
            self.place.iter().filter(|(_, q)| q.owner.as_ref().is_some_and(|(o, _)| *o == t.name)).map(|(k, _)| self.by_name[k.as_str()]).collect();
        // Declaration order.
        kids.sort_by_key(|k| cx.tables.iter().position(|x| x.name == k.name));
        for k in kids {
            let child = self.node(cx, k, sc, index_names);
            n.children.push(child);
        }
        n
    }

    fn ty(&self, cx: &mut Ctx, t: &Table, c: &Col, key: bool) -> Type {
        if let (Some(vals), false) = (&c.enum_values, key) {
            if matches!(c.ty, Sql::Text | Sql::Str(_)) {
                if vals.iter().all(|v| plain_name(v)) {
                    return Type::Enum(vals.iter().map(|v| EnumValue { name: v.clone(), value: v.clone(), label: None }).collect());
                }
                cx.refused.push(format!(
                    "column {}.{}: CHECK values {:?} cannot all be enum member names (letters, digits, underscore); the column is plain text",
                    t.name, c.name, vals
                ));
            } else {
                cx.refused.push(format!("column {}.{}: a CHECK over a non-text column is not carried", t.name, c.name));
            }
        }
        match &c.ty {
            Sql::Int(b) => Type::Int { bits: *b, signed: true },
            Sql::Bool => Type::Bool,
            Sql::Text if key => {
                cx.notes.push(format!("key {}.{}: TEXT in a key is string(64); change the length if values are longer", t.name, c.name));
                Type::String { len: 64, collation: None, chars: false }
            }
            Sql::Text => Type::Text,
            Sql::Str(n) => Type::String { len: *n, collation: None, chars: true },
            Sql::Dec(p, s) => Type::Decimal { precision: *p, scale: *s },
            Sql::Date => Type::Date,
            Sql::Timestamp => {
                if !cx.notes.iter().any(|x| x.starts_with("timestamps:")) {
                    cx.notes.push("timestamps: a timestamp is a UTC instant; a column without a time zone is read as UTC".into());
                }
                Type::Timestamp
            }
            Sql::Float => Type::Float64,
            Sql::Bytes(n) => Type::Bytes(*n),
            Sql::Uuid => Type::String { len: 36, collation: None, chars: false },
            Sql::Json => {
                cx.notes.push(format!("column {}.{}: JSON/XML is carried as text", t.name, c.name));
                Type::Text
            }
            Sql::No(_) => Type::Text,
        }
    }
}
