// SPDX-License-Identifier: Apache-2.0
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
    /// COPY statements that could not be read (the member and the line, with the reason).
    pub errors: Vec<String>,
    /// The text of each member read, by name, as the library gave it.
    pub members: std::collections::BTreeMap<String, String>,
}

/// The quote character of a literal that is still open at the end of `s`, if any.
fn open_literal(s: &str) -> Option<char> {
    let mut q: Option<char> = None;
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match q {
            Some(o) if c == o => q = None,
            Some(_) => {}
            None if c == '\'' || c == '"' => q = Some(c),
            // A floating comment (`*>`) ends the text of the line (Enterprise COBOL Language
            // Reference, "Floating comment indicators").
            None if c == '*' && it.peek() == Some(&'>') => break,
            None => {}
        }
    }
    q
}

/// `s` without a floating comment (`*>` to the end of the line) outside literals.
fn strip_floating(s: &str) -> String {
    let mut q: Option<char> = None;
    let cs: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < cs.len() {
        let c = cs[i];
        match q {
            Some(o) if c == o => q = None,
            Some(_) => {}
            None if c == '\'' || c == '"' => q = Some(c),
            None if c == '*' && cs.get(i + 1) == Some(&'>') => return cs[..i].iter().collect(),
            None => {}
        }
        i += 1;
    }
    s.to_string()
}

/// Whether `src` is free-form: a `>>SOURCE FORMAT` directive says so; without one the text is
/// fixed-form while every line has an indicator (blank, `*`, `/`, `-`, `D`) in column 7 or is
/// shorter than that (Enterprise COBOL Language Reference, "Reference format" and
/// "SOURCE FORMAT" compiler-directing statement).
fn is_free(src: &str) -> bool {
    for raw in src.lines() {
        let t = raw.trim().to_ascii_uppercase();
        if t.starts_with(">>") || raw.get(6..).is_some_and(|r| r.trim_start().starts_with(">>")) {
            let d = t.trim_start_matches(|c: char| c != '>');
            if d.starts_with(">>") && d.contains("SOURCE") {
                return d.contains("FREE");
            }
        }
    }
    !src.lines().all(|raw| {
        let cs: Vec<char> = expand_tabs(raw).chars().collect();
        cs.len() < 7 || matches!(cs[6], ' ' | '*' | '/' | '-' | 'D' | 'd')
    })
}

/// A line with its tabs as blanks, to the next column that is a multiple of 8, plus one.
fn expand_tabs(line: &str) -> String {
    let mut out = String::new();
    for c in line.chars() {
        if c == '\t' {
            let n = 8 - out.chars().count() % 8;
            out.extend(std::iter::repeat_n(' ', n));
        } else {
            out.push(c);
        }
    }
    out
}

/// The program text of fixed-form source: columns 8-72; comment and debugging lines
/// become empty lines; a continuation line (`-` in column 7) is joined to the line
/// before it. A literal left open at column 72 continues with the characters after the
/// quote that opens the continuation line, the blanks up to column 72 being part of it; a
/// word continues after a blank (Language Reference, "Continuation lines"). Free-form text
/// (see `is_free`) is the lines as they are, floating comments removed.
fn reduce(src: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut free = is_free(src);
    for raw in src.lines() {
        let raw = &expand_tabs(raw);
        let chars: Vec<char> = raw.chars().collect();
        // Compiler-directing statement >>SOURCE FORMAT.
        let dir_text: String = if free { raw.trim().to_string() } else { chars.iter().skip(7).collect::<String>().trim().to_string() };
        if dir_text.starts_with(">>") {
            let u = dir_text.to_ascii_uppercase();
            if u.contains("SOURCE") {
                free = u.contains("FREE");
            }
            out.push(String::new());
            continue;
        }
        if free {
            let t = strip_floating(raw);
            let u = t.trim().to_ascii_uppercase();
            if matches!(u.trim_end_matches('.'), "EJECT" | "SKIP1" | "SKIP2" | "SKIP3") {
                out.push(String::new());
            } else {
                out.push(format!(" {}", t.trim_end()));
            }
            continue;
        }
        let ind = chars.get(6).copied().unwrap_or(' ');
        let mut body: String = chars.iter().skip(7).take(65).collect();
        match ind {
            '*' | '/' | 'D' | 'd' => out.push(String::new()),
            '-' => {
                let t = body.trim_start();
                let prev_idx = out.iter().rposition(|l| !l.trim().is_empty());
                let open = prev_idx.is_some_and(|k| open_literal(&out[k]).is_some());
                let joined = if open {
                    // The continuation line's first quote reopens the literal.
                    t.strip_prefix('\'').or_else(|| t.strip_prefix('"')).unwrap_or(t).to_string()
                } else {
                    t.to_string()
                };
                if let Some(k) = prev_idx {
                    let p = if open { out[k].clone() } else { out[k].trim_end().to_string() };
                    out[k] = p + &strip_floating(&joined);
                }
                out.push(String::new());
            }
            _ => {
                // A literal that runs to column 72 keeps its trailing blanks.
                while body.chars().count() < 65 && open_literal(&body).is_some() {
                    body.push(' ');
                }
                let body = if open_literal(&body).is_some() { body } else { body.trim_end().to_string() };
                let body = strip_floating(&body);
                let u = body.trim().to_ascii_uppercase();
                // Compiler-directing lines the grammar does not need.
                if matches!(u.trim_end_matches('.'), "EJECT" | "SKIP1" | "SKIP2" | "SKIP3") {
                    out.push(String::new());
                } else {
                    out.push(format!(" {body}"));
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

/// How a REPLACING operand matches (Language Reference, "COPY statement": REPLACING with
/// LEADING and TRAILING replaces the leading or trailing characters of a word).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Whole,
    Leading,
    Trailing,
}

/// One REPLACING pair.
type Rep = (String, String, Mode);

/// Where the words of `from` are in `text`, in order, with any blanks between them: the
/// start and the end of the match (both texts in upper case).
fn find_words(text: &str, from: &str) -> Option<(usize, usize)> {
    let mut words = from.split_whitespace();
    let first = words.next()?;
    let mut at = 0;
    'start: while let Some(p) = text[at..].find(first) {
        let start = at + p;
        let mut end = start + first.len();
        for w in words.clone() {
            let rest = &text[end..];
            let gap = rest.len() - rest.trim_start().len();
            if gap == 0 || !rest[gap..].starts_with(w) {
                at = start + first.chars().next().map_or(1, char::len_utf8);
                continue 'start;
            }
            end += gap + w.len();
        }
        return Some((start, end));
    }
    None
}

/// Replace whole words (`(from, to)`, case-insensitive) or pseudo-text in a member.
fn replace(text: &str, reps: &[Rep]) -> String {
    if reps.is_empty() {
        return text.to_string();
    }
    let mut out = String::new();
    for line in text.split('\n') {
        let mut l = line.to_string();
        for (from, to, mode) in reps {
            let f = from.trim();
            if f.is_empty() {
                continue;
            }
            let mut res = String::new();
            let mut rest = l.as_str();
            let up_f = f.to_ascii_uppercase();
            loop {
                let up = rest.to_ascii_uppercase();
                let Some((pos, end)) = find_words(&up, &up_f) else {
                    res += rest;
                    break;
                };
                let before = rest[..pos].chars().last();
                let after = rest[end..].chars().next();
                let word = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
                // Pseudo-text with its own punctuation matches anywhere; a word only whole.
                let whole = match mode {
                    Mode::Whole => !word(before) && !(word(after) && f.chars().last().is_some_and(|c| c.is_ascii_alphanumeric())),
                    Mode::Leading => !word(before),
                    Mode::Trailing => !word(after),
                };
                res += &rest[..pos];
                res += if whole { to.trim() } else { &rest[pos..end] };
                rest = &rest[end..];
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
type CopyOperands = (String, Vec<Rep>, usize);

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
            let mode = if ws.get(i).is_some_and(|w| w.eq_ignore_ascii_case("LEADING")) {
                i += 1;
                Mode::Leading
            } else if ws.get(i).is_some_and(|w| w.eq_ignore_ascii_case("TRAILING")) {
                i += 1;
                Mode::Trailing
            } else {
                Mode::Whole
            };
            let Some(from) = take(&mut i) else { break };
            if !ws.get(i).is_some_and(|w| w.eq_ignore_ascii_case("BY")) {
                return None;
            }
            i += 1;
            let Some(to) = take(&mut i) else { break };
            let end = ws.get(i - 1).is_some_and(|w| w.ends_with('.'));
            reps.push((from, to, mode));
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

fn expand_into(lines: &[String], name: Option<&str>, member: &dyn Fn(&str) -> Option<String>, depth: usize, ex: &mut Expanded, reps: &[Rep]) {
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
            ex.errors.push(format!(
                "{}line {}: COPY statement not understood: COPY {}",
                name.map(|n| format!("{n} ")).unwrap_or_default(),
                i + 1,
                all.join(" ")
            ));
            i = j + 1;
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
                // Pseudo-text of several words is matched within one line only.
                let lines_of = reduce(&text);
                let joined = lines_of.join(" ").to_ascii_uppercase();
                for (from, _, _) in &r {
                    let f = from.trim().to_ascii_uppercase();
                    if f.split_whitespace().count() > 1
                        && find_words(&joined, &f).is_some()
                        && !lines_of.iter().any(|l| find_words(&l.to_ascii_uppercase(), &f).is_some())
                    {
                        ex.errors.push(format!("COPY {m} REPLACING =={from}==: pseudo-text that spans lines of the member is not supported"));
                    }
                }
                let mut rr: Vec<Rep> = r;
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
        // The literal runs to column 72 (the blanks are part of it); the next line reopens it
        // (Language Reference, "Continuation lines").
        let first = format!("{:<66}", "     MOVE 'ABC");
        let src = fixed(&[&first, "-    'DEF' TO X."]);
        let ex = expand(&src, &|_| None);
        let want = format!("MOVE 'ABC{}DEF' TO X.", " ".repeat(66 - "     MOVE 'ABC".len()));
        assert!(ex.text.contains(&want), "{}", ex.text);
        // A literal that ends before column 72 is not padded; a continued word joins its first
        // part with no blank between (Language Reference, "Continuation lines").
        let src = fixed(&["     MOVE 'ABC' TO XY", "-    Z."]);
        assert!(expand(&src, &|_| None).text.contains("MOVE 'ABC' TO XYZ."));
        // Floating comments and free format.
        let ex = expand("05 A PIC X. *> note 'x\n*> all comment\n05 B PIC X.\n", &|_| None);
        assert!(!ex.text.contains("note") && ex.text.contains("05 B PIC X."), "{}", ex.text);
    }

    #[test]
    fn tabs_and_blanks_in_pseudo_text() {
        // A tab goes to the next column that is a multiple of 8, plus one (GnuCOBOL's default).
        assert!(expand("\t05 A PIC X.\n       05 B PIC X.\n", &|_| None).text.contains(" 05 A PIC X."));
        let mem = |n: &str| (n == "M").then(|| "       01  R.\n           05  A PIC    X(2).".to_string());
        // Pseudo-text matches word by word, however many blanks separate the words
        // (Language Reference, "COPY statement", comparison rules).
        let ex = expand("       COPY M REPLACING ==PIC X(2)== BY ==PIC X(4)==.\n", &mem);
        assert!(ex.text.contains("PIC X(4)."), "{}", ex.text);
        let ex = expand("       COPY M REPLACING ==A PIC== BY ==B PIC==.\n", &mem);
        assert!(ex.text.contains("05  B PIC"), "{}", ex.text);
        // Across lines it is not matched, and that is said.
        let ex = expand("       COPY M REPLACING ==R. 05== BY ==S. 05==.\n", &mem);
        assert_eq!(ex.errors.len(), 1, "{:?}", ex.errors);
    }

    #[test]
    fn replacing_leading_trailing_and_unreadable_copy() {
        let mem = |n: &str| (n == "M").then(|| ">>SOURCE FORMAT FREE\n01 :A:-REC.\n   05 F-:B: PIC X.".to_string());
        let ex = expand(">>SOURCE FORMAT FREE\nCOPY M REPLACING LEADING ==:A:== BY ==WS== TRAILING ==:B:== BY ==ONE==.\n", &mem);
        assert!(ex.errors.is_empty(), "{:?}", ex.errors);
        assert!(ex.text.contains("01 WS-REC.") && ex.text.contains("05 F-ONE PIC X."), "{}", ex.text);
        // A REPLACING pair without BY is an error, not a skipped COPY.
        let ex = expand(">>SOURCE FORMAT FREE\nCOPY M REPLACING ==X== ==Y==.\n", &mem);
        assert_eq!(ex.errors.len(), 1, "{:?}", ex.errors);
    }
}
