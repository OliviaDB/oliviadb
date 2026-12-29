// SPDX-License-Identifier: Apache-2.0
//! Language server of the OliviaDB schema language (`.olv`, `spec/schema.md` 7), over the
//! Language Server Protocol 3.17 (JSON-RPC 2.0 with `Content-Length` framing on stdin and
//! stdout; <https://microsoft.github.io/language-server-protocol/specifications/lsp/3.17/specification/>).
//!
//! * diagnostics: the syntax error, or every check that fails, at the line and column
//!   `oliviadb_schema::load` gives (`textDocument/publishDiagnostics` on open and change);
//! * completion: the statements the enclosing block takes, the types after `:`, and the
//!   names the text declares (aggregates, node types, indexes);
//! * hover: what a keyword means with its IMS equivalent (the table of `spec/schema.md`
//!   2), and what a declared name is;
//! * go to definition: aggregates, node types, fields, indexes, profiles;
//! * formatting: `oliviadb schema fmt`'s layout, refused for a text with comments (the
//!   formatter writes the schema, not the comments).
//!
//! Positions: the protocol counts UTF-16 code units, the schema's diagnostics characters;
//! both are converted with the line's text.

use oliviadb_schema::Schema;
use oliviadb_schema::parse::Spans;
use serde_json::{Value, json};
use std::collections::HashMap;

/// Keywords with what they declare and their IMS equivalent (`spec/schema.md` 2, "Terms
/// and their IMS equivalents").
pub const TERMS: &[(&str, &str, &str)] = &[
    ("schema", "Declares the schema's name and version (`schema NAME version N`).", "none"),
    ("aggregate", "One tree of node types; the root type's key identifies a database record.", "DBD (physical database)"),
    ("database", "Another word for `aggregate`.", "DBD (physical database)"),
    ("child", "A node type under its parent.", "SEGM with PARENT="),
    ("key", "The key parts of the root type.", "FIELD with SEQ (U or M)"),
    ("unique", "At most one node per key under a parent.", "SEQ,U"),
    ("duplicate", "Several nodes (twins) may have the same key.", "SEQ,M"),
    ("ordered", "No key: twins in the order inserted.", "no SEQ field, RULES=(,FIRST|LAST|HERE)"),
    ("variant", "Fields that depend on a declared discriminator field.", "REDEFINES in a copybook"),
    ("enum", "A field whose values are named members with stored values.", "88-level condition names"),
    ("ref", "A reference to another node, with what a delete of the target does.", "logical child; insert/replace/delete rules P, L, V"),
    ("placement", "How records are placed: `hash(...) buckets n`; default key order.", "HDAM/PHDAM randomizing module"),
    ("partition", "Range partitioning of the records.", "HALDB partitions"),
    ("index", "An index on fields of a node type, in the same unit of work or `async`.", "LCHILD/XDFLD (secondary index)"),
    ("async", "The index is maintained after the commit, with a freshness mark.", "LCHILD/XDFLD (secondary index)"),
    ("profile", "An access profile bound to an identity (service, agent, program).", "PSB"),
    ("psb", "Another word for `profile`.", "PSB"),
    ("get", "Read a node (`/**`: and what is under it).", "PCB + SENSEG + PROCOPT G"),
    ("list", "List the nodes under a path.", "PCB + SENSEG + PROCOPT G"),
    ("range", "List a range by the first key part (`by`), within `limit`.", "PCB + SENSEG + PROCOPT G"),
    ("insert", "Insert nodes of the type the path ends with.", "PCB + SENSEG + PROCOPT I"),
    ("update", "Change the fields `fields(...)` names.", "PCB + SENSEG + PROCOPT R"),
    ("delete", "Delete a node and its subtree.", "PCB + SENSEG + PROCOPT D"),
    ("fields", "The fields a grant shows or may change.", "SENFLD"),
    ("except", "Fields taken out of every grant of the profile.", "SENFLD"),
    ("lookup", "Entry through an index to the aggregate's records.", "PROCSEQ"),
    ("rows", "Hide nodes whose field does not match.", "none (OliviaDB's agent PSB statement ROWS)"),
    ("mask", "Mask a field's value (redact, token, partial).", "none (OliviaDB's agent PSB statement MASK)"),
    ("pii", "Personal data (a class), masked under `pii masked`.", "none (OliviaDB's agent PSB statement PDATA)"),
    ("consistency", "How fresh the profile's reads must be: `strong` (the leader only) or `follower` with a `max_lag`.", "none"),
    (
        "txn",
        "`txn scope aggregate` (the default): a transaction writes one aggregate record. `txn scope cross`, optionally `on (A, B)` or `max N records`: any records the profile may write.",
        "none (a PSB's units of work are the program's sync points)",
    ),
    ("quota", "How many calls the profile may make: `quota N calls / s`, `min` or `h`; beyond it a call is refused (429, retryable).", "none"),
    (
        "tier",
        "`tier LEVEL after DURATION` on a node type: nodes older than the duration belong to a colder level. Recorded; the core does not act on it yet.",
        "none",
    ),
    (
        "expires",
        "`expires at FIELD` or `expires DURATION after FIELD` on a node type: the node expires at the timestamp in FIELD (plus the duration); from then on reads do not return it and the server removes it with its subtree.",
        "none",
    ),
    (
        "condition",
        "`condition NAME: [after] EXPRESSION` in a node type: a condition a write asks for with `require`; the expression is that of `check`, `after` means on the node the write leaves.",
        "none",
    ),
    (
        "check",
        "`check NAME: EXPRESSION` in a node type: a rule every write must satisfy, over the node's fields and key parts (`and`, `or`, `not`, `implies`, comparisons, `+ - *`, `is null`, `coalesce`, `part(ref, n)`). It is false only when it is false: null passes, as in SQL. A write that breaks it is refused with 422 naming the rule.",
        "none",
    ),
    (
        "owned",
        "`owned \"REASON\"` in a child type: it belongs to its parent on purpose. `schema check` then does not suggest an aggregate of its own for it.",
        "none",
    ),
    ("history", "`history DURATION` on an aggregate: how long old versions are kept for reads as of a past version and the change stream.", "none"),
    (
        "subject",
        "`subject FIELD` on an aggregate: the root key identifies a data subject; its records are sealed under the subject's key, and erasing the key erases them.",
        "none",
    ),
    ("residency", "`residency NAME` on an aggregate: where its data must live (a label). Recorded; the core does not act on it yet.", "none"),
    ("identity", "Binds the profile to an identity of the server's authentication.", "PSB bound to a program"),
    ("mode", "`mode enforce` (the default) or `mode observe`: observe lets an undeclared call through and records it.", "none"),
    ("purpose", "Why the profile reads: recorded with every audited call.", "none"),
    ("propose", "A write grant that only proposes: applied after simulation and a person's approval (agent profiles).", "none"),
    ("approve", "`approve proposals of P`: this profile lists, inspects, approves and rejects the proposals of agent profile P.", "none"),
    ("search", "Ranked text search over an aggregate, within a token budget.", "none"),
    ("watch", "A stream of changes under a path.", "none"),
    ("code", "The component code of a node type, fixed at the first deployment.", "SEGM code"),
    ("scan", "Declares that a grant reads without a key prefix or index, so `profile check` accepts it.", "none"),
];

fn term(w: &str) -> Option<&'static (&'static str, &'static str, &'static str)> {
    TERMS.iter().find(|t| t.0 == w)
}

/// The field types and what they hold (docs/schema-language.md, "Types"; `spec/schema.md`).
pub const TYPE_HELP: &[(&str, &str)] = &[
    (
        "string",
        "`string(n)`: text of at most `n` bytes in UTF-8, stored in a fixed width of `n` bytes, blank-padded (CHAR semantics); an optional collation after `n`.",
    ),
    ("text", "Text of any length."),
    ("int8", "A signed whole number of 8 bits."),
    ("int16", "A signed whole number of 16 bits."),
    ("int32", "A signed whole number of 32 bits."),
    ("int64", "A signed whole number of 64 bits."),
    ("uint8", "An unsigned whole number of 8 bits."),
    ("uint16", "An unsigned whole number of 16 bits."),
    ("uint32", "An unsigned whole number of 32 bits."),
    ("uint64", "An unsigned whole number of 64 bits."),
    (
        "decimal",
        "`decimal(p,s)`: an exact decimal number of `p` digits (1 to 63), `s` of them after the point (`s` at most `p`); `decimal(p)` has no fraction.",
    ),
    ("date", "A calendar date."),
    ("timestamp", "A point in time."),
    ("bool", "`true` or `false`."),
    ("float64", "A binary floating-point number (IEEE 754 double)."),
    ("bytes", "`bytes(n)`: exactly `n` bytes."),
];

const TOP: &[&str] = &["schema", "aggregate", "index", "profile"];
const NODE: &[&str] = &[
    "key",
    "child",
    "ordered",
    "placement",
    "partition",
    "residency",
    "history",
    "subject",
    "variant",
    "ref",
    "tier",
    "expires",
    "owned",
    "check",
    "condition",
    "code",
    "ims",
];
const PROFILE: &[&str] = &[
    "identity",
    "mode",
    "consistency",
    "txn",
    "purpose",
    "rows",
    "mask",
    "pii",
    "quota",
    "propose",
    "get",
    "list",
    "range",
    "insert",
    "update",
    "delete",
    "search",
    "watch",
    "lookup",
];
const TYPES: &[&str] = &[
    "string(",
    "bytes(",
    "int8",
    "int16",
    "int32",
    "int64",
    "uint8",
    "uint16",
    "uint32",
    "uint64",
    "decimal(",
    "date",
    "timestamp",
    "bool",
    "float64",
    "text",
    "enum",
    "ref",
];

/// A document's text, what it parses to (when it does) and where each name is declared.
struct Doc {
    text: String,
    parsed: Option<(Schema, Spans)>,
}

/// The server's state: the open documents.
#[derive(Default)]
pub struct Server {
    docs: HashMap<String, Doc>,
    shutdown: bool,
    initialized: bool,
}

/// What a message asks the main loop to do besides answering.
#[derive(Debug, PartialEq, Eq)]
pub enum Next {
    Go,
    /// `exit`: with the process exit code (0 after `shutdown`).
    Exit(i32),
}

fn line_of(text: &str, line: usize) -> &str {
    text.split('\n').nth(line).map(|l| l.strip_suffix('\r').unwrap_or(l)).unwrap_or("")
}

/// UTF-16 offset of character column `col` (0-based) in `line`.
fn utf16_of(line: &str, col: usize) -> usize {
    line.chars().take(col).map(char::len_utf16).sum()
}

/// Character column of UTF-16 offset `u`.
fn char_of(line: &str, u: usize) -> usize {
    let mut n = 0;
    let mut acc = 0;
    for c in line.chars() {
        if acc >= u {
            break;
        }
        acc += c.len_utf16();
        n += 1;
    }
    n
}

fn is_name(c: char) -> bool {
    oliviadb_schema::lex::is_name_char(c)
}

/// The range of the token at 1-based (line, col) in characters: a name, or one character.
fn token_range(text: &str, line: usize, col: usize) -> Value {
    if line == 0 {
        return json!({"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 0}});
    }
    let l = line_of(text, line - 1);
    let chars: Vec<char> = l.chars().collect();
    let s = col.saturating_sub(1).min(chars.len());
    let mut e = s;
    if chars.get(s) == Some(&'"') {
        // A quoted member: up to its closing quote.
        e = chars[s + 1..].iter().position(|c| *c == '"').map_or(chars.len(), |n| s + n + 2);
    } else {
        while e < chars.len() && is_name(chars[e]) {
            e += 1;
        }
    }
    if e == s && s < chars.len() {
        e = s + 1;
    }
    json!({"start": {"line": line - 1, "character": utf16_of(l, s)}, "end": {"line": line - 1, "character": utf16_of(l, e)}})
}

/// Diagnostics of a text, as `publishDiagnostics` items.
pub fn diagnostics(text: &str) -> Vec<Value> {
    diagnostics_with(text, &Default::default())
}

/// Find the best source span for a lint warning (`Where: message`) using parsed spans.
fn lint_span(spans: &Spans, msg: &str) -> (usize, usize) {
    let prefix = msg.split(':').next().unwrap_or("").trim();
    if let Some(name) = prefix.strip_prefix("index ")
        && let Some(&pos) = spans.get(&format!("index/{name}"))
    {
        return pos;
    }
    if let Some((tp, field)) = prefix.rsplit_once('.')
        && let Some(&pos) = spans.get(&format!("field/{tp}/{field}"))
    {
        return pos;
    }
    for key in [format!("node/{prefix}"), format!("aggregate/{prefix}"), format!("profile/{prefix}")] {
        if let Some(&pos) = spans.get(&key) {
            return pos;
        }
    }
    (1, 1)
}

/// [`diagnostics`] with the field numbers of the lock beside the file (spec/schema.md 4.22).
/// Includes `schema check` errors (severity 1), `profile check` refusals (severity 1), and
/// `schema check` lint warnings (severity 2) (Refs OliviaDB/oliviadb#921).
fn diagnostics_with(text: &str, lock: &oliviadb_schema::numbers::Lock) -> Vec<Value> {
    let mut out = vec![];
    let sc_opt = match oliviadb_schema::load_new(text, lock) {
        Ok(sc) => Some(sc),
        Err(ds) => {
            for d in &ds {
                out.push(json!({"range": token_range(text, d.line, d.col), "severity": 1, "source": "oliviadb", "message": d.msg}));
            }
            oliviadb_schema::load_with(text, lock).ok()
        }
    };
    if let Some(sc) = sc_opt {
        let spans = oliviadb_schema::parse::parse_spans(text).map(|(_, s)| s).unwrap_or_default();
        for p in oliviadb_schema::check::check(&sc, None) {
            if let Some(warn) = p.warn {
                let (line, col) = spans.get(&format!("profile/{}", p.profile)).copied().unwrap_or((1, 1));
                out.push(json!({
                    "range": token_range(text, line, col),
                    "severity": 2,
                    "source": "oliviadb",
                    "message": format!("profile {}: {}: {warn}", p.profile, p.grant)
                }));
            }
        }
        for w in oliviadb_schema::lint::warnings(&sc) {
            let (line, col) = lint_span(&spans, &w);
            out.push(json!({
                "range": token_range(text, line, col),
                "severity": 2,
                "source": "oliviadb",
                "message": w
            }));
        }
    }
    out
}

/// The path of a `file:` URI.
fn file_of(uri: &str) -> Option<std::path::PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let (mut out, mut it) = (vec![], rest.bytes());
    while let Some(b) = it.next() {
        if b == b'%' {
            let hex = [it.next()?, it.next()?];
            out.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
        } else {
            out.push(b);
        }
    }
    String::from_utf8(out).ok().map(Into::into)
}

/// The word at an LSP position, with its character columns.
fn word_at(text: &str, line: usize, character: usize) -> Option<(String, usize, usize)> {
    let l = line_of(text, line);
    let chars: Vec<char> = l.chars().collect();
    let c = char_of(l, character).min(chars.len());
    let mut s = c;
    while s > 0 && is_name(chars[s - 1]) {
        s -= 1;
    }
    let mut e = c;
    while e < chars.len() && is_name(chars[e]) {
        e += 1;
    }
    if s == e {
        return None;
    }
    Some((chars[s..e].iter().collect(), s, e))
}

/// Where `name` is declared: the span's line, at the first occurrence of the name on it
/// at or after the span's column.
fn declared(text: &str, spans: &Spans, key: &str, name: &str) -> Option<Value> {
    let &(line, col) = spans.get(key)?;
    let l = line_of(text, line - 1);
    let chars: Vec<char> = l.chars().collect();
    let n: Vec<char> = name.chars().collect();
    let mut at = col.saturating_sub(1);
    let found = loop {
        if at + n.len() > chars.len() {
            break None;
        }
        let before = at == 0 || !is_name(chars[at - 1]);
        let after = at + n.len() == chars.len() || !is_name(chars[at + n.len()]);
        if chars[at..at + n.len()] == n[..] && before && after {
            break Some(at);
        }
        at += 1;
    };
    let s = found.unwrap_or(col.saturating_sub(1));
    let e = if found.is_some() { s + n.len() } else { s };
    Some(json!({"start": {"line": line - 1, "character": utf16_of(l, s)}, "end": {"line": line - 1, "character": utf16_of(l, e)}}))
}

/// The declarations `name` may be, most specific kinds first.
fn candidates<'a>(spans: &'a Spans, name: &str) -> Vec<&'a String> {
    let mut v: Vec<&String> = spans
        .keys()
        .filter(|k| {
            let mut it = k.splitn(2, '/');
            let (kind, rest) = (it.next().unwrap_or(""), it.next().unwrap_or(""));
            match kind {
                "aggregate" | "index" | "profile" => rest == name,
                "node" | "field" => rest.rsplit('/').next() == Some(name),
                _ => false,
            }
        })
        .collect();
    let rank = |k: &str| match k.split('/').next() {
        Some("aggregate") => 0,
        Some("node") => 1,
        Some("index") => 2,
        Some("profile") => 3,
        _ => 4,
    };
    v.sort_by(|a, b| rank(a).cmp(&rank(b)).then(a.cmp(b)));
    v
}

/// What the enclosing blocks are at a byte offset: the first word of the statement that
/// opened each `{` still open (comments, strings and backquoted names skipped).
fn blocks(text: &str, upto: usize) -> Vec<String> {
    let mut stack = vec![];
    let mut stmt_first: Option<String> = None;
    let mut word = String::new();
    let b: Vec<char> = text[..upto].chars().collect();
    let mut i = 0;
    let flush = |word: &mut String, first: &mut Option<String>| {
        if !word.is_empty() && first.is_none() {
            *first = Some(word.clone());
        }
        word.clear();
    };
    while i < b.len() {
        let c = b[i];
        if c == '/' && b.get(i + 1) == Some(&'/') {
            while i < b.len() && b[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '"' || c == '`' {
            flush(&mut word, &mut stmt_first);
            i += 1;
            while i < b.len() && b[i] != c {
                i += 1;
            }
            i += 1;
            continue;
        }
        if is_name(c) {
            word.push(c);
        } else {
            flush(&mut word, &mut stmt_first);
            match c {
                '{' => {
                    stack.push(stmt_first.take().unwrap_or_default());
                }
                '}' => {
                    stack.pop();
                    stmt_first = None;
                }
                '\n' => stmt_first = None,
                _ => {}
            }
        }
        i += 1;
    }
    stack
}

fn offset_of(text: &str, line: usize, character: usize) -> usize {
    let mut off = 0;
    for (n, l) in text.split('\n').enumerate() {
        if n == line {
            let c = char_of(l.strip_suffix('\r').unwrap_or(l), character);
            return off + l.char_indices().nth(c).map(|(i, _)| i).unwrap_or(l.len());
        }
        off += l.len() + 1;
    }
    text.len()
}

fn names(sc: &Schema) -> Vec<(String, &'static str)> {
    fn nodes(n: &oliviadb_schema::ir::NodeType, out: &mut Vec<(String, &'static str)>) {
        for c in &n.children {
            out.push((c.name.clone(), "node type"));
            nodes(c, out);
        }
    }
    let mut out = vec![];
    for a in &sc.aggregates {
        out.push((a.name.clone(), "aggregate"));
        nodes(&a.root, &mut out);
    }
    for i in &sc.indexes {
        out.push((i.name.clone(), "index"));
    }
    out.sort();
    out.dedup();
    out
}

/// Completion items at a position.
pub fn completion(text: &str, parsed: Option<&Schema>, line: usize, character: usize) -> Vec<Value> {
    let off = offset_of(text, line, character);
    let l = line_of(text, line);
    let before: String = l.chars().take(char_of(l, character)).collect();
    let typed = before.trim_end_matches(is_name).trim_end();
    let mut items = vec![];
    let kw = |w: &str, items: &mut Vec<Value>| {
        let mut it = json!({"label": w, "kind": 14});
        if let Some(t) = term(w) {
            it["detail"] = json!(format!("IMS: {}", t.2));
            it["documentation"] = json!(t.1);
        }
        items.push(it);
    };
    if typed.ends_with(':') {
        for t in TYPES {
            items.push(json!({"label": t, "kind": 25, "detail": "type"}));
        }
    } else {
        let st = blocks(text, off);
        let words: &[&str] = match st.last().map(String::as_str) {
            // The schema line is declared once (a second one is an error in `schema check`).
            None => {
                let has_schema =
                    text.lines().enumerate().any(|(i, l)| i != line && l.split_whitespace().next() == Some("schema") && !l.starts_with([' ', '\t']));
                for w in TOP.iter().filter(|w| !(has_schema && **w == "schema")) {
                    kw(w, &mut items);
                }
                &[]
            }
            Some("profile" | "psb") => PROFILE,
            Some("aggregate" | "database" | "child") => NODE,
            Some(_) => &[],
        };
        for w in words {
            kw(w, &mut items);
        }
    }
    // Declared names go where a name can: not between declarations, where only a declaration
    // (`aggregate`, `index`, `profile`) can start (issue 137).
    let at_top = !typed.ends_with(':') && blocks(text, off).is_empty();
    if let Some(sc) = parsed.filter(|_| !at_top) {
        for (n, what) in names(sc) {
            let kind = match what {
                "aggregate" => 7,
                "index" => 18,
                _ => 22,
            };
            items.push(json!({"label": n, "kind": kind, "detail": what}));
        }
    }
    items
}

/// Hover text (Markdown) at a position.
pub fn hover(text: &str, parsed: Option<&(Schema, Spans)>, line: usize, character: usize) -> Option<Value> {
    let (w, s, e) = word_at(text, line, character)?;
    let l = line_of(text, line);
    let range = json!({"start": {"line": line, "character": utf16_of(l, s)}, "end": {"line": line, "character": utf16_of(l, e)}});
    // A declared name wins over a keyword spelled the same (names may be keywords).
    if let Some((_, spans)) = parsed
        && let Some(k) = candidates(spans, &w).first()
    {
        let &(dl, _) = &spans[k.as_str()];
        let decl = line_of(text, dl - 1).trim();
        let kind = k.split('/').next().unwrap_or("");
        let ims = match kind {
            "aggregate" => Some("DBD (physical database)"),
            "node" => Some("SEGM"),
            "index" => Some("LCHILD/XDFLD (secondary index)"),
            "profile" => Some("PSB"),
            _ => None,
        };
        let mut md = format!("**{w}**: {} `{}`\n\n```olv\n{decl}\n```", if kind == "node" { "node type" } else { kind }, &k[kind.len() + 1..]);
        if let Some(i) = ims {
            md.push_str(&format!("\n\nIMS equivalent: {i}"));
        }
        return Some(json!({"contents": {"kind": "markdown", "value": md}, "range": range}));
    }
    if let Some((n, what)) = TYPE_HELP.iter().find(|t| t.0 == w) {
        return Some(json!({"contents": {"kind": "markdown", "value": format!("**{n}**: field type. {what}")}, "range": range}));
    }
    let t = term(&w)?;
    Some(json!({"contents": {"kind": "markdown", "value": format!("**{}**: {}\n\nIMS equivalent: {}", t.0, t.1, t.2)}, "range": range}))
}

/// Where the name at a position is declared.
pub fn definition(text: &str, parsed: Option<&(Schema, Spans)>, uri: &str, line: usize, character: usize) -> Option<Value> {
    let (w, _, _) = word_at(text, line, character)?;
    let (_, spans) = parsed?;
    let k = candidates(spans, &w).into_iter().next()?;
    Some(json!({"uri": uri, "range": declared(text, spans, k, &w)?}))
}

/// The formatted text, or why not.
pub fn format(text: &str) -> Result<String, String> {
    if oliviadb_schema::fmt::comment_line(text).is_some() {
        return Err("not formatted: the formatter writes the schema without its // comments".into());
    }
    let sc = oliviadb_schema::load(text).map_err(|d| format!("not formatted: {}", d.first().map(|x| x.to_string()).unwrap_or_default()))?;
    Ok(oliviadb_schema::fmt::format(&sc))
}

fn end_of(text: &str) -> Value {
    let lines: Vec<&str> = text.split('\n').collect();
    let last = lines.len() - 1;
    json!({"line": last, "character": lines[last].encode_utf16().count()})
}

fn response(id: &Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn error(id: &Value, code: i64, msg: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": msg}})
}

impl Server {
    pub fn new() -> Server {
        Server::default()
    }

    fn set(&mut self, uri: &str, text: String) -> Value {
        let parsed = oliviadb_schema::parse::parse_spans(&text).ok();
        let diags = match file_of(uri).map(|p| oliviadb_schema::read_lock(&p)) {
            Some(Ok(lock)) => diagnostics_with(&text, &lock),
            // A lock that cannot be read is shown at the top of the schema.
            Some(Err(e)) => vec![json!({"range": token_range(&text, 1, 1), "severity": 1, "source": "oliviadb", "message": e})],
            None => diagnostics(&text),
        };
        // Keep the last text that parsed for names while the text is being edited.
        let parsed = parsed.or_else(|| self.docs.remove(uri).and_then(|d| d.parsed));
        self.docs.insert(uri.to_string(), Doc { text, parsed });
        json!({"jsonrpc": "2.0", "method": "textDocument/publishDiagnostics", "params": {"uri": uri, "diagnostics": diags}})
    }

    /// Handle one message; the messages to send back (responses and notifications).
    pub fn handle(&mut self, msg: &Value) -> (Vec<Value>, Next) {
        let method = msg["method"].as_str().unwrap_or("");
        let id = &msg["id"];
        let p = &msg["params"];
        // A request before `initialize` is refused (LSP 3.17, "Initialize Request": ServerNotInitialized,
        // -32002); notifications are dropped, except `exit`.
        if !self.initialized && method != "initialize" && method != "exit" {
            return (if id.is_null() { vec![] } else { vec![error(id, -32002, "the server is not initialized")] }, Next::Go);
        }
        // Invalid params (JSON-RPC 2.0, -32602): the document and position every text document
        // request names.
        if matches!(method, "textDocument/completion" | "textDocument/hover" | "textDocument/definition" | "textDocument/formatting") && !id.is_null() {
            let uri_ok = p["textDocument"]["uri"].is_string();
            let pos_ok = method == "textDocument/formatting" || (p["position"]["line"].is_u64() && p["position"]["character"].is_u64());
            if !uri_ok || !pos_ok {
                return (
                    vec![error(
                        id,
                        -32602,
                        &format!(
                            "{method}: params need textDocument.uri{}",
                            if method == "textDocument/formatting" { "" } else { " and position {line, character}" }
                        ),
                    )],
                    Next::Go,
                );
            }
        }
        let uri = p["textDocument"]["uri"].as_str().unwrap_or("").to_string();
        let pos = (p["position"]["line"].as_u64().unwrap_or(0) as usize, p["position"]["character"].as_u64().unwrap_or(0) as usize);
        let doc = self.docs.get(&uri);
        let out = match method {
            "initialize" => {
                self.initialized = true;
                vec![response(
                    id,
                    json!({"capabilities": {
                    "textDocumentSync": {"openClose": true, "change": 1},
                    "completionProvider": {"triggerCharacters": [":", " "]},
                    "hoverProvider": true,
                    "definitionProvider": true,
                    "documentFormattingProvider": true,
                    "positionEncoding": "utf-16"},
                    "serverInfo": {"name": "oliviadb-lsp", "version": env!("CARGO_PKG_VERSION")}}),
                )]
            }
            "initialized" | "$/cancelRequest" | "$/setTrace" | "workspace/didChangeConfiguration" => vec![],
            "shutdown" => {
                self.shutdown = true;
                vec![response(id, Value::Null)]
            }
            "exit" => return (vec![], Next::Exit(if self.shutdown { 0 } else { 1 })),
            "textDocument/didOpen" if p["textDocument"]["uri"].is_string() => {
                vec![self.set(&uri, p["textDocument"]["text"].as_str().unwrap_or("").to_string())]
            }
            "textDocument/didChange" if p["textDocument"]["uri"].is_string() => match p["contentChanges"].as_array().and_then(|c| c.last()) {
                Some(c) => vec![self.set(&uri, c["text"].as_str().unwrap_or("").to_string())],
                None => vec![],
            },
            "textDocument/didOpen" | "textDocument/didChange" if !id.is_null() => vec![error(id, -32602, &format!("{method}: params need textDocument.uri"))],
            "textDocument/didOpen" | "textDocument/didChange" => vec![],
            "textDocument/didClose" => {
                self.docs.remove(&uri);
                vec![json!({"jsonrpc": "2.0", "method": "textDocument/publishDiagnostics", "params": {"uri": uri, "diagnostics": []}})]
            }
            "textDocument/completion" => match doc {
                Some(d) => vec![response(id, json!(completion(&d.text, d.parsed.as_ref().map(|x| &x.0), pos.0, pos.1)))],
                None => vec![response(id, json!([]))],
            },
            "textDocument/hover" => vec![response(id, doc.and_then(|d| hover(&d.text, d.parsed.as_ref(), pos.0, pos.1)).unwrap_or(Value::Null))],
            "textDocument/definition" => {
                vec![response(id, doc.and_then(|d| definition(&d.text, d.parsed.as_ref(), &uri, pos.0, pos.1)).unwrap_or(Value::Null))]
            }
            "textDocument/formatting" => match doc.map(|d| (format(&d.text), &d.text)) {
                Some((Ok(f), t)) if &f == t => vec![response(id, json!([]))],
                Some((Ok(f), t)) => {
                    vec![response(id, json!([{"range": {"start": {"line": 0, "character": 0}, "end": end_of(t)}, "newText": f}]))]
                }
                // RequestFailed (LSP 3.17, "Response Message").
                Some((Err(e), _)) => vec![error(id, -32803, &e)],
                None => vec![error(id, -32803, "unknown document")],
            },
            _ if id.is_null() => vec![],
            // MethodNotFound (JSON-RPC 2.0, -32601) for every unsupported request, including
            // unimplemented `textDocument/*` requests so editors distinguish "not supported"
            // from "nothing found" (Refs OliviaDB/oliviadb#921).
            m => vec![error(id, -32601, &format!("{m}: not supported"))],
        };
        (out, Next::Go)
    }
}

/// The most bytes of one message body the server reads: a larger `Content-Length` ends the
/// connection (the stream cannot be read on from it) instead of allocating it.
pub const MAX_MESSAGE: usize = 64 << 20;

/// What one frame holds.
#[derive(Debug)]
pub enum Frame {
    /// A JSON value.
    Message(Value),
    /// A well-framed body that is not JSON (invalid UTF-8, malformed JSON, a lone surrogate): the
    /// server answers -32700 and reads on (JSON-RPC 2.0, "Error object").
    Parse(String),
}

/// Read one frame (`Content-Length: n` headers, a blank line, n bytes). An `Err` is a broken
/// frame (no length, a length above [`MAX_MESSAGE`], a short body): the stream is lost.
pub fn read_frame(r: &mut impl std::io::BufRead) -> std::io::Result<Option<Frame>> {
    use std::io::{BufRead, Error, ErrorKind, Read};
    let mut len = None;
    loop {
        let mut h = String::new();
        let mut raw = vec![];
        if r.by_ref().take(8192).read_until(b'\n', &mut raw)? == 0 {
            return Ok(None);
        }
        h.push_str(&String::from_utf8_lossy(&raw));
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':')
            && k.eq_ignore_ascii_case("content-length")
        {
            len = v.trim().parse::<usize>().ok();
        }
    }
    let Some(n) = len else { return Err(Error::new(ErrorKind::InvalidData, "no Content-Length")) };
    if n > MAX_MESSAGE {
        return Err(Error::new(ErrorKind::InvalidData, format!("Content-Length {n} is above the {MAX_MESSAGE} bytes this server reads")));
    }
    let mut b = vec![];
    let got = r.by_ref().take(n as u64).read_to_end(&mut b)?;
    if got < n {
        return Err(Error::new(ErrorKind::UnexpectedEof, "the message ends before its Content-Length"));
    }
    Ok(Some(match serde_json::from_slice(&b) {
        Ok(v) => Frame::Message(v),
        Err(e) => Frame::Parse(e.to_string()),
    }))
}

/// Read one framed message; a body that is not JSON is an `InvalidData` error here (the server's
/// loop uses [`read_frame`] and answers it).
pub fn read_message(r: &mut impl std::io::BufRead) -> std::io::Result<Option<Value>> {
    match read_frame(r)? {
        Some(Frame::Message(v)) => Ok(Some(v)),
        Some(Frame::Parse(e)) => Err(std::io::Error::new(std::io::ErrorKind::InvalidData, e)),
        None => Ok(None),
    }
}

/// The answer to a body that is not JSON: -32700 with a null id.
pub fn parse_error(detail: &str) -> Value {
    error(&Value::Null, -32700, &format!("parse error: {detail}"))
}

/// Write one framed message.
pub fn write_message(w: &mut impl std::io::Write, v: &Value) -> std::io::Result<()> {
    let b = v.to_string();
    write!(w, "Content-Length: {}\r\n\r\n{b}", b.len())?;
    w.flush()
}
