// SPDX-License-Identifier: Apache-2.0
//! Internal crate of OliviaDB; no stability guarantee. Use `oliviadb-embedded` (Rust) or a client library.
//!
//! OliviaDB schemas and access profiles (`spec/schema.md`).
//!
//! * [`ir`]: the intermediate representation every input produces and every consumer
//!   reads; [`canon`]: its canonical JSON (`spec/schema/oliviadb-schema.schema.json`).
//! * [`parse`] and [`fmt`]: the `.olv` language (`aggregate`, the analogue of a DBD;
//!   `profile`, the analogue of a PSB) and its formatter.
//! * [`validate`]: what a schema must satisfy; [`core`]: the engine's tree schema of an
//!   aggregate; [`plan`]: what a new schema version changes and which changes break;
//!   [`check`]: whether every granted path has a cheap plan; [`guard`]: enforcement of
//!   a profile on calls; [`codegen`]: typed clients (Rust, TypeScript) of a profile.
//!
//! Importers of IMS definitions (DBDGEN, PSBGEN) are in the enterprise layer.

pub mod canon;
pub mod check;
pub mod codec;
pub mod codegen;
pub mod core;
pub mod ddl;
pub mod expr;
pub mod fmt;
pub mod guard;
pub mod ir;
pub mod lex;
pub mod lint;
pub mod numbers;
pub mod ordered;
pub mod parse;
pub mod path;
pub mod plan;
pub mod rule;
pub mod validate;
pub mod view;

pub use ir::Schema;
pub use lex::SyntaxError;

/// A problem with a schema text: where (line and column, when known) and what.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub line: usize,
    pub col: usize,
    pub msg: String,
}

impl std::fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.line > 0 { write!(f, "{}:{}: {}", self.line, self.col, self.msg) } else { write!(f, "{}", self.msg) }
    }
}

/// Read a schema from `.olv` text or its JSON form (text starting with `{`), and check
/// it. Errors carry the position of the element they are about.
pub fn load(text: &str) -> Result<Schema, Vec<Diagnostic>> {
    load_with(text, &numbers::Lock::default())
}

/// The lock file of the schema at `path`: the same name with the extension `lock`.
pub fn lock_path(path: &std::path::Path) -> std::path::PathBuf {
    path.with_extension("lock")
}

/// The lock beside the schema at `path`; an empty one when there is no file.
pub fn read_lock(path: &std::path::Path) -> Result<numbers::Lock, String> {
    let p = lock_path(path);
    match std::fs::read_to_string(&p) {
        Ok(t) => numbers::Lock::parse(&t).map_err(|e| format!("{}: {e}", p.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Default::default()),
        Err(e) => Err(format!("{}: {e}", p.display())),
    }
}

/// A schema file with the lock beside it; errors as `file:line:col: message` lines.
pub fn load_file(path: &std::path::Path) -> Result<Schema, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let lock = read_lock(path)?;
    load_with(&text, &lock).map_err(|d| report(&path.display().to_string(), &d))
}

/// [`load`] with the field numbers of a lock file (spec/schema.md 4.22).
pub fn load_with(text: &str, lock: &numbers::Lock) -> Result<Schema, Vec<Diagnostic>> {
    let (mut sc, spans) = if text.trim_start().starts_with('{') {
        (canon::parse_json(text).map_err(|e| vec![Diagnostic { line: 0, col: 0, msg: e }])?, parse::Spans::new())
    } else {
        parse::parse_spans(text).map_err(|e| vec![Diagnostic { line: e.line, col: e.col, msg: e.msg }])?
    };
    path::expand_gaps(&mut sc);
    numbers::assign(&mut sc, lock, None, &|_| 0).map_err(|r| {
        r.into_iter()
            .map(|p| {
                let (line, col) = spans.get(&p.at).copied().unwrap_or((0, 0));
                Diagnostic { line, col, msg: p.msg }
            })
            .collect::<Vec<_>>()
    })?;
    let probs = validate::validate(&sc);
    if probs.is_empty() {
        return Ok(sc);
    }
    Err(probs
        .into_iter()
        .map(|p| {
            let (line, col) = spans.get(&p.at).copied().unwrap_or((0, 0));
            Diagnostic { line, col, msg: p.msg }
        })
        .collect())
}

/// [`load_with`] for a new or changed schema (`schema check`, the editor): also refuses
/// [`check::deploy_problems`]. A server, and whatever reads a deployed schema, uses [`load_with`].
pub fn load_new(text: &str, lock: &numbers::Lock) -> Result<Schema, Vec<Diagnostic>> {
    let sc = load_with(text, lock)?;
    let probs = check::deploy_problems(&sc);
    if probs.is_empty() {
        return Ok(sc);
    }
    let spans = if text.trim_start().starts_with('{') { Default::default() } else { parse::parse_spans(text).map(|(_, s)| s).unwrap_or_default() };
    Err(probs
        .into_iter()
        .map(|p| {
            let (line, col) = spans.get(&p.at).copied().unwrap_or((0, 0));
            Diagnostic { line, col, msg: p.msg }
        })
        .collect())
}

/// Errors as text, one per line, prefixed with a file name.
pub fn report(file: &str, d: &[Diagnostic]) -> String {
    d.iter().map(|x| if x.line > 0 { format!("{file}:{x}\n") } else { format!("{file}: {x}\n") }).collect()
}
