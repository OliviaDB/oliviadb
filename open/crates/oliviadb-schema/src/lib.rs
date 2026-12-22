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
pub mod ordered;
pub mod parse;
pub mod path;
pub mod plan;
pub mod validate;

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
    let (sc, spans) = if text.trim_start().starts_with('{') {
        (canon::parse_json(text).map_err(|e| vec![Diagnostic { line: 0, col: 0, msg: e }])?, parse::Spans::new())
    } else {
        parse::parse_spans(text).map_err(|e| vec![Diagnostic { line: e.line, col: e.col, msg: e.msg }])?
    };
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

/// Errors as text, one per line, prefixed with a file name.
pub fn report(file: &str, d: &[Diagnostic]) -> String {
    d.iter().map(|x| if x.line > 0 { format!("{file}:{x}\n") } else { format!("{file}: {x}\n") }).collect()
}
