// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Source text for the parse service: fixed-form reference format (sequence area in
//! columns 1-6, indicator in column 7, areas A and B in columns 8-72; Enterprise COBOL
//! Language Reference, "Reference format") reduced to the program text, and COPY
//! statements replaced by their members (with REPLACING of whole words or pseudo-text).
//! Each output line remembers where it came from.

/// Where an output line came from: the member (`None`: the program itself) and its line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    pub member: Option<String>,
    pub line: usize,
}

/// Program text and the origin of each line (index = line number - 1).
#[derive(Debug, Clone, Default)]
pub struct Expanded {
    pub text: String,
    pub origins: Vec<Origin>,
    /// Members that could not be found.
    pub missing: Vec<String>,
    /// The text of each member read, by name, as the library gave it.
    pub members: std::collections::BTreeMap<String, String>,
}

/// The program text of fixed-form source: columns 8-72; comment and debugging lines
/// become empty lines; a continuation line (`-` in column 7) is joined to the line
/// before it (a continued literal resumes after its quote).
fn reduce(src: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for raw in src.lines() {
        let chars: Vec<char> = raw.chars().collect();
        let ind = chars.get(6).copied().unwrap_or(' ');
        let body: String = chars.iter().skip(7).take(65).collect();
        match ind {
            '*' | '/' | 'D' | 'd' => out.push(String::new()),
            '-' => {
                let t = body.trim_start();
                // Continued literal: the continuation starts with a quote.
                let t = t.strip_prefix('\'').or_else(|| t.strip_prefix('"')).unwrap_or(t);
                if let Some(prev) = out.iter_mut().rev().find(|l| !l.trim().is_empty()) {
                    let p = prev.trim_end().to_string();
                    *prev = p + t;
                }
                out.push(String::new());
            }
            _ => {
                let t = body.trim_end();
                let u = t.trim().to_ascii_uppercase();
                // Compiler-directing lines the grammar does not need.
                if matches!(u.trim_end_matches('.'), "EJECT" | "SKIP1" | "SKIP2" | "SKIP3") {
                    out.push(String::new());
                } else {
                    out.push(format!(" {t}"));
                }
            }
        }
    }
    out
}

/// Words of a line with their byte offsets (separators: blanks, commas, semicolons; a
/// period ends a word when followed by a blank or the end of the line).
fn words(line: &str) -> Vec<(usize, String)> {
    let mut v = vec![];
    let b = line.as_bytes();
    let mut i = 0;
    while i < b.len() {
        while i < b.len() && (b[i] == b' ' || b[i] == b',' || b[i] == b';') {
            i += 1;
        }
        let s = i;
        if i < b.len() && (b[i] == b'\'' || b[i] == b'"') {
            let q = b[i];
            i += 1;
            while i < b.len() && b[i] != q {
                i += 1;
            }
            i = (i + 1).min(b.len());
        } else {
            while i < b.len() && b[i] != b' ' && b[i] != b',' && b[i] != b';' {
                i += 1;
            }
        }
        if i > s {
            v.push((s, line[s..i].to_string()));
        }
    }
    v
}

/// Replace whole words (`(from, to)`, case-insensitive) or pseudo-text in a member.
fn replace(text: &str, reps: &[(String, String)]) -> String {
    if reps.is_empty() {
        return text.to_string();
    }
    let mut out = String::new();
    for line in text.split('\n') {
        let mut l = line.to_string();
        for (from, to) in reps {
            let f = from.trim();
            if f.is_empty() {
                continue;
            }
            let mut res = String::new();
            let mut rest = l.as_str();
            let up_f = f.to_ascii_uppercase();
            loop {
                let up = rest.to_ascii_uppercase();
                let Some(pos) = up.find(&up_f) else {
                    res += rest;
                    break;
                };
                let before = rest[..pos].chars().last();
                let after = rest[pos + f.len()..].chars().next();
                let word = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
                // Pseudo-text with its own punctuation matches anywhere; a word only whole.
                let whole = !word(before) && !(word(after) && f.chars().last().is_some_and(|c| c.is_ascii_alphanumeric()));
                res += &rest[..pos];
                res += if whole { to.trim() } else { &rest[pos..pos + f.len()] };
                rest = &rest[pos + f.len()..];
            }
            l = res;
        }
        out += &l;
        out.push('\n');
    }
    out.pop();
    out
}

/// Parse the operands of a COPY statement starting at word `k` (the member name):
/// the member, and the REPLACING pairs; returns also how many words it used.
/// A member name, its REPLACING pairs, the words used.
type CopyOperands = (String, Vec<(String, String)>, usize);

fn copy_operands(ws: &[String]) -> Option<CopyOperands> {
    let strip = |s: &str| s.trim_end_matches('.').trim_matches(|c| c == '\'' || c == '"').to_string();
    let name = strip(ws.first()?);
    let mut i = 1;
    if ws.get(i).is_some_and(|w| w.eq_ignore_ascii_case("OF") || w.eq_ignore_ascii_case("IN")) {
        i += 2;
    }
    let mut reps = vec![];
    if ws.get(i).is_some_and(|w| w.eq_ignore_ascii_case("SUPPRESS")) {
        i += 1;
    }
    if ws.get(i).is_some_and(|w| w.eq_ignore_ascii_case("REPLACING")) {
        i += 1;
        // Operand ==...== or a word, BY, operand.
        let take = |i: &mut usize| -> Option<String> {
            let w = ws.get(*i)?;
            if w.starts_with("==") {
                let mut parts = vec![w.clone()];
                while !parts.last()?.trim_end_matches('.').ends_with("==") || (parts.len() == 1 && parts[0].trim_end_matches('.') == "==") {
                    *i += 1;
                    parts.push(ws.get(*i)?.clone());
                }
                *i += 1;
                let s = parts.join(" ");
                Some(s.trim_end_matches('.').trim_start_matches("==").trim_end_matches("==").trim().to_string())
            } else {
                *i += 1;
                Some(w.trim_end_matches('.').to_string())
            }
        };
        loop {
            let ended = i > 0 && ws.get(i - 1).is_some_and(|w| w.ends_with('.') && !w.ends_with("=="));
            if ended || i >= ws.len() {
                break;
            }
            let Some(from) = take(&mut i) else { break };
            if !ws.get(i).is_some_and(|w| w.eq_ignore_ascii_case("BY")) {
                break;
            }
            i += 1;
            let Some(to) = take(&mut i) else { break };
            let end = ws.get(i - 1).is_some_and(|w| w.ends_with('.'));
            reps.push((from, to));
            if end {
                break;
            }
        }
    }
    Some((name, reps, i))
}

/// The program text with COPY statements expanded (members from `member`, nested up to
/// a depth of 8).
pub fn expand(src: &str, member: &dyn Fn(&str) -> Option<String>) -> Expanded {
    let mut ex = Expanded::default();
    expand_into(&reduce(src), None, member, 0, &mut ex, &[]);
    ex
}

fn expand_into(lines: &[String], name: Option<&str>, member: &dyn Fn(&str) -> Option<String>, depth: usize, ex: &mut Expanded, reps: &[(String, String)]) {
    let mut i = 0;
    while i < lines.len() {
        let line = replace(&lines[i], reps);
        let ws = words(&line);
        let at = ws.iter().position(|(_, w)| w.eq_ignore_ascii_case("COPY"));
        let Some(at) = at.filter(|_| depth < 8) else {
            ex.text += &line;
            ex.text.push('\n');
            ex.origins.push(Origin { member: name.map(String::from), line: i + 1 });
            i += 1;
            continue;
        };
        // Gather the statement's words up to its period (it may span lines).
        let mut all: Vec<String> = ws[at + 1..].iter().map(|x| x.1.clone()).collect();
        let mut j = i;
        while !all.last().is_some_and(|w| w.ends_with('.')) && j + 1 < lines.len() && all.len() < 64 {
            j += 1;
            all.extend(words(&replace(&lines[j], reps)).into_iter().map(|x| x.1));
        }
        let Some((m, r, _)) = copy_operands(&all) else {
            i += 1;
            continue;
        };
        // Text before COPY on the same line stays.
        let head = &line[..ws[at].0];
        if !head.trim().is_empty() {
            ex.text += head;
            ex.text.push('\n');
            ex.origins.push(Origin { member: name.map(String::from), line: i + 1 });
        }
        match member(&m) {
            Some(text) => {
                ex.members.entry(m.clone()).or_insert_with(|| text.clone());
                let mut rr: Vec<(String, String)> = r;
                rr.extend(reps.iter().cloned());
                expand_into(&reduce(&text), Some(&m), member, depth + 1, ex, &rr);
            }
            None => {
                if !ex.missing.contains(&m) {
                    ex.missing.push(m);
                }
            }
        }
        // The lines the statement used stay as empty lines (line numbers are kept).
        for k in i..=j {
            ex.text.push('\n');
            ex.origins.push(Origin { member: name.map(String::from), line: k + 1 });
        }
        i = j + 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixed(lines: &[&str]) -> String {
        lines.iter().map(|l| format!("000100{l}")).collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn reference_format_and_copy() {
        let prog = fixed(&[
            " WORKING-STORAGE SECTION.",
            "*A COMMENT",
            "     COPY CUSTREC REPLACING ==:P:== BY ==WS==.",
            " 01  X PIC X.                                                       SEQ00001",
        ]);
        let mem = |n: &str| (n == "CUSTREC").then(|| fixed(&[" 01  :P:-CUST.", "     05  :P:-NO   PIC X(4)."]));
        let ex = expand(&prog, &mem);
        let lines: Vec<&str> = ex.text.lines().map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
        assert_eq!(lines, ["WORKING-STORAGE SECTION.", "01  WS-CUST.", "05  WS-NO   PIC X(4).", "01  X PIC X."]);
        let at = ex.text.lines().position(|l| l.contains("WS-NO")).unwrap();
        assert_eq!(ex.origins[at], Origin { member: Some("CUSTREC".into()), line: 2 });
        assert!(ex.missing.is_empty());
        // The member's text is kept as the library gave it (before REPLACING).
        assert_eq!(ex.members.get("CUSTREC"), mem("CUSTREC").as_ref());
        let ex = expand(&fixed(&["     COPY NOPE."]), &mem);
        assert_eq!(ex.missing, ["NOPE"]);
    }

    #[test]
    fn continued_literal() {
        let src = fixed(&["     MOVE 'ABC", "-    'DEF' TO X."]);
        let ex = expand(&src, &|_| None);
        assert!(ex.text.contains("MOVE 'ABCDEF' TO X."), "{}", ex.text);
    }
}
