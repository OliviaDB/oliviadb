// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Concrete syntax trees of COBOL programs from an external parse service.
//!
//! OliviaDB does not parse COBOL itself. It runs a parse service as a separate process (any
//! program that speaks this protocol; OliviaDB is tested with one that runs the ANTLR4 COBOL
//! grammar of the Eclipse Che4z COBOL language support, EPL-2.0, and is not part of OliviaDB):
//!
//! * request: `<grammar> <byte count>\n` and that many bytes of UTF-8 source text;
//! * response: `OK <byte count>\n<json>` or `ERR <byte count>\n<json>`; the OK document is
//!   `{"rules": [rule names], "vocab": [token type names], "n": [...], "x": [...],
//!   "p": [...]}` with the tree in pre-order in `n` (a rule node is two numbers, rule
//!   index and child count; a token is `-(type + 2)`), token texts in `x` and token line
//!   and column pairs in `p`; the ERR document is `{"errors": [...]}`.
//!
//! The command is taken from `OLIVIADB_COBOL_PARSER` (for instance `java -jar parse.jar serve`).

use serde_json::Value;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

/// A node of a concrete syntax tree.
#[derive(Debug, Clone, PartialEq)]
pub enum Cst {
    Rule { name: String, kids: Vec<Cst> },
    Tok { text: String, ty: String, line: u32 },
}

impl Cst {
    pub fn rule(&self) -> Option<&str> {
        match self {
            Cst::Rule { name, .. } => Some(name),
            Cst::Tok { .. } => None,
        }
    }

    pub fn is(&self, rule: &str) -> bool {
        self.rule() == Some(rule)
    }

    pub fn kids(&self) -> &[Cst] {
        match self {
            Cst::Rule { kids, .. } => kids,
            Cst::Tok { .. } => &[],
        }
    }

    /// The first descendant (or self) that is `rule`, in pre-order.
    pub fn find(&self, rule: &str) -> Option<&Cst> {
        if self.is(rule) {
            return Some(self);
        }
        self.kids().iter().find_map(|k| k.find(rule))
    }

    /// Every descendant that is `rule`, not looking inside matches.
    pub fn find_all<'a>(&'a self, rule: &str, out: &mut Vec<&'a Cst>) {
        if self.is(rule) {
            out.push(self);
            return;
        }
        for k in self.kids() {
            k.find_all(rule, out);
        }
    }

    pub fn all<'a>(&'a self, rule: &str) -> Vec<&'a Cst> {
        let mut v = vec![];
        self.find_all(rule, &mut v);
        v
    }

    /// The tokens under this node, in order.
    pub fn tokens<'a>(&'a self, out: &mut Vec<&'a Cst>) {
        match self {
            Cst::Tok { .. } => out.push(self),
            Cst::Rule { kids, .. } => kids.iter().for_each(|k| k.tokens(out)),
        }
    }

    pub fn texts(&self) -> Vec<String> {
        let mut v = vec![];
        self.tokens(&mut v);
        v.into_iter()
            .filter_map(|t| match t {
                Cst::Tok { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    /// The token texts joined without blanks (picture strings, names).
    pub fn text(&self) -> String {
        self.texts().concat()
    }

    pub fn line(&self) -> u32 {
        let mut v = vec![];
        self.tokens(&mut v);
        v.first()
            .map(|t| match t {
                Cst::Tok { line, .. } => *line,
                _ => 0,
            })
            .unwrap_or(0)
    }

    /// Decode the flat form of the protocol.
    pub fn from_flat(doc: &Value) -> Result<Cst, String> {
        let names = |k: &str| -> Result<Vec<String>, String> {
            Ok(doc[k].as_array().ok_or(format!("parse service: no {k}"))?.iter().map(|v| v.as_str().unwrap_or("").to_string()).collect())
        };
        let rules = names("rules")?;
        let vocab = names("vocab")?;
        let n: Vec<i64> = doc["n"].as_array().ok_or("parse service: no tree")?.iter().filter_map(|v| v.as_i64()).collect();
        let x: Vec<&str> = doc["x"].as_array().ok_or("parse service: no texts")?.iter().map(|v| v.as_str().unwrap_or("")).collect();
        let p: Vec<u32> = doc["p"].as_array().ok_or("parse service: no positions")?.iter().map(|v| v.as_u64().unwrap_or(0) as u32).collect();
        // Iterative pre-order decoding: a stack of (node, children still expected).
        let mut stack: Vec<(Cst, usize)> = vec![];
        let (mut i, mut ti) = (0, 0);
        let mut root = None;
        while i < n.len() {
            let node = if n[i] < 0 {
                let ty = (-n[i] - 2) as usize;
                let t = Cst::Tok {
                    text: x.get(ti).unwrap_or(&"").to_string(),
                    ty: vocab.get(ty).cloned().unwrap_or_default(),
                    line: p.get(2 * ti).copied().unwrap_or(0),
                };
                i += 1;
                ti += 1;
                Some(t)
            } else {
                let r = Cst::Rule { name: rules.get(n[i] as usize).cloned().unwrap_or_default(), kids: vec![] };
                let c = *n.get(i + 1).ok_or("parse service: truncated tree")? as usize;
                i += 2;
                if c > 0 {
                    stack.push((r, c));
                    None
                } else {
                    Some(r)
                }
            };
            let mut done = node;
            while let Some(d) = done.take() {
                match stack.last_mut() {
                    Some((Cst::Rule { kids, .. }, left)) => {
                        kids.push(d);
                        *left -= 1;
                        if *left == 0 {
                            done = stack.pop().map(|x| x.0);
                        }
                    }
                    _ => root = Some(d),
                }
            }
        }
        root.ok_or_else(|| "parse service: empty tree".to_string())
    }
}

/// A running parse service.
pub struct ParseService {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl ParseService {
    /// Start the service: `cmd` is a command line (program and arguments, separated by
    /// blanks).
    pub fn start(cmd: &str) -> Result<ParseService, String> {
        let mut parts = cmd.split_whitespace();
        let prog = parts.next().ok_or("empty parse service command")?;
        let mut child = Command::new(prog)
            .args(parts)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| format!("parse service {cmd}: {e}"))?;
        let stdin = child.stdin.take().ok_or("parse service: no stdin")?;
        let stdout = BufReader::new(child.stdout.take().ok_or("parse service: no stdout")?);
        Ok(ParseService { child, stdin, stdout })
    }

    /// The command from `OLIVIADB_COBOL_PARSER`, if set.
    pub fn from_env() -> Option<Result<ParseService, String>> {
        std::env::var("OLIVIADB_COBOL_PARSER").ok().filter(|c| !c.trim().is_empty()).map(|c| ParseService::start(&c))
    }

    /// Parse a program (source text after COPY expansion) with the COBOL grammar.
    pub fn parse(&mut self, text: &str) -> Result<Cst, String> {
        let b = text.as_bytes();
        writeln!(self.stdin, "che4z-cobol {}", b.len()).map_err(|e| e.to_string())?;
        self.stdin.write_all(b).map_err(|e| e.to_string())?;
        self.stdin.flush().map_err(|e| e.to_string())?;
        let mut head = String::new();
        self.stdout.read_line(&mut head).map_err(|e| e.to_string())?;
        let (status, len) = head.trim().split_once(' ').ok_or_else(|| format!("parse service: bad response {head:?}"))?;
        let len: usize = len.parse().map_err(|_| format!("parse service: bad length {len:?}"))?;
        let mut body = vec![0u8; len];
        self.stdout.read_exact(&mut body).map_err(|e| e.to_string())?;
        let doc: Value = serde_json::from_slice(&body).map_err(|e| format!("parse service: {e}"))?;
        if status != "OK" {
            let errs: Vec<String> =
                doc["errors"].as_array().map(|a| a.iter().take(5).filter_map(|e| e.as_str().map(String::from)).collect()).unwrap_or_default();
            return Err(format!("syntax errors: {}", errs.join("; ")));
        }
        Cst::from_flat(&doc)
    }
}

impl Drop for ParseService {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_tree_decodes() {
        // r0(r1(t5 t6) t7): rules a, b; tokens of types 3, 4, 5.
        let doc = serde_json::json!({"rules": ["a", "b"], "vocab": ["", "", "", "W", "X", "Y"], "n": [0, 2, 1, 2, -5, -6, -7], "x": ["p", "q", "r"], "p": [1, 0, 1, 2, 2, 0]});
        let t = Cst::from_flat(&doc).unwrap();
        assert!(t.is("a"));
        assert_eq!(t.kids().len(), 2);
        assert_eq!(t.find("b").unwrap().texts(), ["p", "q"]);
        assert_eq!(t.texts(), ["p", "q", "r"]);
        assert_eq!(t.kids()[1].line(), 2);
    }
}
