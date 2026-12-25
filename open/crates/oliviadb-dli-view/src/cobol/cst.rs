// SPDX-License-Identifier: Apache-2.0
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
//! An answer is waited for `OLIVIADB_COBOL_PARSER_TIMEOUT` seconds (120 when unset); a service
//! that does not answer in time, or breaks the protocol, is stopped and started again for the
//! next program.

use serde_json::Value;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::Duration;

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

/// The longest answer taken from a service: far above the tree of any program.
const MAX_ANSWER: u64 = 1 << 30;

/// The status word and the body of one answer.
type Answer = Result<(String, Vec<u8>), String>;

/// A running parse service.
pub struct ParseService {
    cmd: String,
    timeout: Duration,
    /// `None` after a failure that leaves the pipes out of step: the next program starts anew.
    running: Option<Running>,
}

/// The process and the thread that talks to it: a read or a write that never ends must not
/// keep the caller.
struct Running {
    child: Child,
    requests: Sender<Vec<u8>>,
    answers: Receiver<Answer>,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// One request and its answer.
fn exchange(stdin: &mut ChildStdin, stdout: &mut BufReader<ChildStdout>, source: &[u8]) -> Answer {
    let sent = |e: std::io::Error| format!("the request could not be sent: {e}");
    writeln!(stdin, "che4z-cobol {}", source.len()).map_err(sent)?;
    stdin.write_all(source).map_err(sent)?;
    stdin.flush().map_err(sent)?;
    let mut head = String::new();
    // A status word and a length are far shorter; what has no end of line is not read further.
    stdout.by_ref().take(64).read_line(&mut head).map_err(|e| e.to_string())?;
    if head.is_empty() {
        return Err("it closed its output without an answer".into());
    }
    let (status, len) = head.trim().split_once(' ').ok_or_else(|| format!("bad response {head:?}"))?;
    let len: u64 = len.parse().map_err(|_| format!("bad length {len:?}"))?;
    if len > MAX_ANSWER {
        return Err(format!("an answer of {len} bytes is over the limit of {MAX_ANSWER}"));
    }
    // Grows with what arrives, not with what was announced.
    let mut body = vec![];
    stdout.by_ref().take(len).read_to_end(&mut body).map_err(|e| e.to_string())?;
    if body.len() as u64 != len {
        return Err(format!("the answer ended after {} of {len} bytes", body.len()));
    }
    Ok((status.to_string(), body))
}

fn spawn(cmd: &str) -> Result<Running, String> {
    let mut parts = cmd.split_whitespace();
    let prog = parts.next().ok_or("empty parse service command")?;
    let mut child = Command::new(prog)
        .args(parts)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|e| format!("parse service {cmd}: {e}"))?;
    let mut stdin = child.stdin.take().ok_or("parse service: no stdin")?;
    let mut stdout = BufReader::new(child.stdout.take().ok_or("parse service: no stdout")?);
    let (requests, todo) = channel::<Vec<u8>>();
    let (done, answers) = channel();
    std::thread::spawn(move || {
        for source in todo {
            if done.send(exchange(&mut stdin, &mut stdout, &source)).is_err() {
                return;
            }
        }
    });
    Ok(Running { child, requests, answers })
}

impl ParseService {
    /// Start the service: `cmd` is a command line (program and arguments, separated by
    /// blanks).
    pub fn start(cmd: &str) -> Result<ParseService, String> {
        let timeout = match std::env::var("OLIVIADB_COBOL_PARSER_TIMEOUT") {
            Ok(t) if !t.trim().is_empty() => match t.trim().parse() {
                Ok(n) if n > 0 => Duration::from_secs(n),
                _ => return Err(format!("OLIVIADB_COBOL_PARSER_TIMEOUT: a number of seconds from 1, not {t:?}")),
            },
            _ => Duration::from_secs(120),
        };
        Ok(ParseService { cmd: cmd.to_string(), timeout, running: Some(spawn(cmd)?) })
    }

    /// The command from `OLIVIADB_COBOL_PARSER`, if set.
    pub fn from_env() -> Option<Result<ParseService, String>> {
        std::env::var("OLIVIADB_COBOL_PARSER").ok().filter(|c| !c.trim().is_empty()).map(|c| ParseService::start(&c))
    }

    /// Parse a program (source text after COPY expansion) with the COBOL grammar.
    pub fn parse(&mut self, text: &str) -> Result<Cst, String> {
        let running = match self.running.take() {
            Some(r) => r,
            None => spawn(&self.cmd)?,
        };
        let sent = running.requests.send(text.as_bytes().to_vec()).is_ok();
        let answer = match running.answers.recv_timeout(self.timeout) {
            Ok(a) if sent => a,
            Err(RecvTimeoutError::Timeout) => Err(format!("no answer in {} s (OLIVIADB_COBOL_PARSER_TIMEOUT)", self.timeout.as_secs())),
            _ => Err("it stopped".into()),
        };
        // An error here drops `running`, which stops the process.
        let (status, body) = answer.map_err(|e| format!("parse service {}: {e}", self.cmd))?;
        self.running = Some(running);
        let doc: Value = serde_json::from_slice(&body).map_err(|e| format!("parse service: {e}"))?;
        if status != "OK" {
            let errs: Vec<String> =
                doc["errors"].as_array().map(|a| a.iter().take(5).filter_map(|e| e.as_str().map(String::from)).collect()).unwrap_or_default();
            return Err(format!("syntax errors: {}", errs.join("; ")));
        }
        Cst::from_flat(&doc)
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

    /// The services below are shell scripts: what a broken or silent one does to the caller.
    #[cfg(unix)]
    fn service(dir: &std::path::Path, body: &str) -> ParseService {
        let path = dir.join("svc.sh");
        std::fs::write(&path, body).unwrap();
        let mut s = ParseService::start(&format!("/bin/sh {}", path.display())).unwrap();
        s.timeout = Duration::from_secs(2);
        s
    }

    #[cfg(unix)]
    #[test]
    fn a_silent_or_broken_service_is_an_error_and_the_next_program_gets_a_new_one() {
        let dir = tempfile::tempdir().unwrap();
        for (body, says) in [
            ("sleep 60", "no answer in 2 s"),
            ("echo 'OK 4294967296000'; sleep 60", "over the limit"),
            ("read a b; echo 'OK 100000000'; echo x", "the answer ended after"),
            ("exit 0", "parse service"),
            ("yes a | tr -d '\\n' | head -c 100000; sleep 60", "bad response"),
        ] {
            let mut s = service(dir.path(), body);
            for _ in 0..2 {
                let start = std::time::Instant::now();
                let e = s.parse("       PROGRAM-ID. A.\n").unwrap_err();
                assert!(e.contains(says), "{body}: {e}");
                assert!(start.elapsed() < Duration::from_secs(20), "{body}");
            }
        }
    }
}
