// SPDX-License-Identifier: Apache-2.0
//! Source text for the parse service: fixed-form reference format (sequence area in
//! columns 1-6, indicator in column 7, areas A and B in columns 8-72; Enterprise COBOL
//! Language Reference, "Reference format") reduced to the program text, and COPY
//! statements replaced by their members (with REPLACING of text words or parts of them).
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

/// Whether the comma, semicolon or period at `i` is a separator: a blank or the end of the line
/// follows it (Enterprise COBOL Language Reference, "Separators").
fn separates(b: &[u8], i: usize) -> bool {
    b.get(i + 1).is_none_or(u8::is_ascii_whitespace)
}

/// Words of a line with their byte offsets (separators: blanks, commas and semicolons; a
/// period ends a word when followed by a blank or the end of the line).
fn words(line: &str) -> Vec<(usize, String)> {
    let mut v = vec![];
    let b = line.as_bytes();
    let gap = |i: usize| b[i] == b' ' || (matches!(b[i], b',' | b';') && separates(b, i));
    let mut i = 0;
    while i < b.len() {
        while i < b.len() && gap(i) {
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
            while i < b.len() && !gap(i) {
                i += 1;
            }
        }
        if i > s {
            v.push((s, line[s..i].to_string()));
        }
    }
    v
}

/// A text word of COPY REPLACING: its bytes in the text, and whether it is a literal.
#[derive(Debug, Clone, Copy)]
struct Word {
    start: usize,
    end: usize,
    literal: bool,
}

/// The text words of `s` (Enterprise COBOL Language Reference, glossary "text word", and
/// "Separators"): a literal, a parenthesis, a colon, a separator period, and any other run of
/// characters between separators. Blanks, line ends and separator commas and semicolons are
/// between words; other punctuation is part of its word (a PICTURE string).
fn text_words(s: &str) -> Vec<Word> {
    let b = s.as_bytes();
    let ends = |i: usize| b[i].is_ascii_whitespace() || matches!(b[i], b'(' | b')' | b':') || (matches!(b[i], b',' | b';' | b'.') && separates(b, i));
    let quote = |i: usize| matches!(b.get(i), Some(b'\'' | b'"'));
    let mut v = vec![];
    let mut i = 0;
    while i < b.len() {
        let start = i;
        if b[i].is_ascii_whitespace() || (matches!(b[i], b',' | b';') && separates(b, i)) {
            i += 1;
            continue;
        }
        // The opening delimiter of a literal may have letters before the quote (X, Z, N, NX, UX).
        let prefix = b[i..].iter().take(2).take_while(|c| matches!(c.to_ascii_uppercase(), b'X' | b'Z' | b'N' | b'G' | b'U' | b'B')).count();
        let open = (0..=prefix).find(|&n| quote(i + n));
        let literal = open.is_some();
        if let Some(n) = open {
            let q = b[i + n];
            i += n + 1;
            // A doubled quote stands for one.
            while i < b.len() && b[i] != b'\n' {
                if b[i] != q {
                    i += 1;
                } else if b.get(i + 1) == Some(&q) {
                    i += 2;
                } else {
                    i += 1;
                    break;
                }
            }
        } else if ends(i) {
            i += 1;
        } else {
            while i < b.len() && !ends(i) {
                i += 1;
            }
        }
        v.push(Word { start, end: i, literal });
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

/// Why a REPLACING pair cannot be applied.
fn refused(from: &str, mode: Mode) -> Option<&'static str> {
    match text_words(from).len() {
        0 => Some("an operand that is empty or a comma or semicolon alone is not supported"),
        1 => None,
        _ if mode == Mode::Whole => None,
        _ => Some("a LEADING or TRAILING operand is one text word"),
    }
}

/// `text` (a whole member) with its text words replaced (Language Reference, "COPY statement",
/// "Comparison and replacement rules"): from the leftmost word, each pair in turn is compared
/// with as many words as its operand has; what is put in is not compared again. Literals are
/// equal character for character, other words without regard to case. The lines of the text
/// keep their number.
fn replace(text: &str, reps: &[Rep]) -> String {
    let pats: Vec<(&Rep, Vec<Word>)> = reps.iter().filter(|r| refused(&r.0, r.2).is_none()).map(|r| (r, text_words(&r.0))).collect();
    let ws = text_words(text);
    let mut out = String::new();
    let (mut i, mut copied) = (0, 0);
    while i < ws.len() {
        let w = ws[i];
        let have = &text[w.start..w.end];
        // The words used and the text that takes their place.
        let found = pats.iter().find_map(|((from, to, mode), pat)| {
            let to = to.trim();
            match mode {
                Mode::Whole => {
                    let same = ws.get(i..i + pat.len())?.iter().zip(pat).all(|(t, p)| {
                        let (t_text, p_text) = (&text[t.start..t.end], &from[p.start..p.end]);
                        if t.literal || p.literal { t_text == p_text } else { t_text.eq_ignore_ascii_case(p_text) }
                    });
                    same.then(|| (pat.len(), to.to_string()))
                }
                Mode::Leading | Mode::Trailing => {
                    let part = &from[pat[0].start..pat[0].end];
                    let at = if *mode == Mode::Leading { 0 } else { have.len().checked_sub(part.len())? };
                    let hit = !w.literal && have.get(at..at + part.len()).is_some_and(|x| x.eq_ignore_ascii_case(part));
                    hit.then(|| (1, format!("{}{to}{}", &have[..at], &have[at + part.len()..])))
                }
            }
        });
        match found {
            Some((n, new)) => {
                let end = ws[i + n - 1].end;
                out += &text[copied..w.start];
                out += &new;
                out.extend(text[w.start..end].matches('\n'));
                copied = end;
                i += n;
            }
            None => i += 1,
        }
    }
    out + &text[copied..]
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
            // A period on its own ends the statement (it is a word of its own after a literal).
            if ended || i >= ws.len() || ws[i] == "." {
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
    let replaced: Vec<String>;
    let lines = if reps.is_empty() {
        lines
    } else {
        replaced = replace(&lines.join("\n"), reps).split('\n').map(String::from).collect();
        &replaced
    };
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i].clone();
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
            all.extend(words(&lines[j]).into_iter().map(|x| x.1));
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
                for (from, _, mode) in &r {
                    if let Some(why) = refused(from, *mode) {
                        ex.errors.push(format!("COPY {m} REPLACING =={from}==: {why}"));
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
        // A line end is a space between text words (same section); GnuCOBOL 3.2 agrees.
        let ex = expand("       COPY M REPLACING ==R. 05== BY ==S. 05==.\n", &mem);
        assert!(ex.errors.is_empty() && ex.text.contains("01  S. 05") && ex.text.contains("A PIC"), "{:?} {}", ex.errors, ex.text);
    }

    /// REPLACING compares text words (Enterprise COBOL 6.4 Language Reference, "Comparison and
    /// replacement rules"; glossary "text word": parentheses, the colon and a literal are text
    /// words; punctuation in a PICTURE string is part of it). Each result was also printed by
    /// `cobc -std=ibm -E` (GnuCOBOL 3.2) where it is not said otherwise.
    #[test]
    fn replacing_compares_text_words() {
        let member = ">>SOURCE FORMAT FREE\n05 A PIC X(2).\n05 E PIC X(2),  F PIC X; G PIC X.\n05 :P:-D PIC X VALUE '2 A'.\n05 I PIC X VALUE ':P:'.\n05 J PIC 9,999.99.\n05 K PIC ZZ.9(2).\n05 (Q)-H PIC X.";
        let with = |operands: &str| {
            let ex = expand(&format!(">>SOURCE FORMAT FREE\nCOPY M REPLACING {operands}.\n"), &|n| (n == "M").then(|| member.to_string()));
            assert!(ex.errors.is_empty(), "{operands}: {:?}", ex.errors);
            ex.text.split_whitespace().collect::<Vec<_>>().join(" ")
        };
        let t = with("==2== BY ==7==");
        assert!(t.contains("A PIC X(7).") && t.contains("ZZ.9(7).") && t.contains("VALUE '2 A'") && t.contains("9,999.99"), "{t}");
        let t = with("==A== BY ==Z==");
        assert!(t.contains("05 Z PIC X(2).") && t.contains("VALUE '2 A'"), "{t}");
        let t = with("==:P:== BY ==WS==");
        assert!(t.contains("05 WS-D PIC") && t.contains("VALUE ':P:'"), "{t}");
        assert!(with("==(Q)== BY ==W==").contains("05 W-H PIC X."));
        assert!(with("==PIC X (2)== BY ==PIC X(5)==").contains("05 A PIC X(5)."));
        assert!(with("==E PIC X(2) F== BY ==K==").contains("05 K PIC X; G"));
        // `,999` and `.99` are not text words of 9,999.99 (Language Reference, "Separators":
        // punctuation in a PICTURE string is part of it).
        assert!(with("==.99== BY ==.00== ==999== BY ==888==").contains("9,999.99."));
        // One pass over the member: what was put in is not compared again.
        assert!(with("==A== BY ==E== ==E== BY ==G==").contains("05 E PIC X(2). 05 G PIC X(2),"));
        // Literals are equal character for character.
        assert!(with("=='2 a'== BY =='3'==").contains("VALUE '2 A'"));
        assert!(with("=='2 A'== BY =='3'==").contains("VALUE '3'."));
    }

    /// A partial word is one text word (Language Reference, "COPY statement": "partial-word-1
    /// consists of one text word"; GnuCOBOL 3.2 refuses `LEADING ==:A:==`), and an operand that is
    /// a comma or semicolon alone is not supported: both are refused by name.
    #[test]
    fn replacing_operands_that_are_refused() {
        let mem = |n: &str| (n == "M").then(|| "       01  R.".to_string());
        for (ops, want) in [("LEADING ==:A:== BY ==B==", "one text word"), ("==,== BY ==AND==", "comma or semicolon")] {
            let ex = expand(&format!("       COPY M REPLACING {ops}.\n"), &mem);
            assert!(ex.errors.len() == 1 && ex.errors[0].contains(want), "{ops}: {:?}", ex.errors);
        }
    }

    #[test]
    fn replacing_leading_trailing_and_unreadable_copy() {
        let mem = |n: &str| (n == "M").then(|| ">>SOURCE FORMAT FREE\n01 OLD-REC.\n   05 F-END PIC X.".to_string());
        let ex = expand(">>SOURCE FORMAT FREE\nCOPY M REPLACING LEADING ==OLD== BY ==WS== TRAILING ==END== BY ==ONE==.\n", &mem);
        assert!(ex.errors.is_empty(), "{:?}", ex.errors);
        assert!(ex.text.contains("01 WS-REC.") && ex.text.contains("05 F-ONE PIC X."), "{}", ex.text);
        // A REPLACING pair without BY is an error, not a skipped COPY.
        let ex = expand(">>SOURCE FORMAT FREE\nCOPY M REPLACING ==X== ==Y==.\n", &mem);
        assert_eq!(ex.errors.len(), 1, "{:?}", ex.errors);
    }

    #[test]
    fn replacing_is_one_pass_over_the_text() {
        let mem = |n: &str| match n {
            "SUB" => Some(fixed(&["     05  AA PIC X(5).", "     05  BB PIC X(7)."])),
            "S2" => Some(fixed(&["     05  AA PIC X(5).", "     05  BB PIC X(2)."])),
            "S3" => Some(fixed(&["     05  AA PIC X(5) VALUE 'AA-:P:'."])),
            _ => None,
        };
        let text = |copy: &str| {
            let ex = expand(&fixed(&[copy]), &mem);
            assert!(ex.errors.is_empty(), "{:?}", ex.errors);
            ex.text.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("|")
        };
        assert_eq!(text("     COPY SUB REPLACING ==X(5)== BY ==X(7)== ==X(7)== BY ==X(1)==."), "05  AA PIC X(7).|05  BB PIC X(1).");
        assert_eq!(text("     COPY S2 REPLACING AA BY BB BB BY CC."), "05  BB PIC X(5).|05  CC PIC X(2).");
        assert_eq!(text("     COPY S2 REPLACING ==AA== BY ==BB== ==BB== BY ==AA==."), "05  BB PIC X(5).|05  AA PIC X(2).");
        // The first operand that matches at a place wins.
        assert_eq!(text("     COPY S2 REPLACING AA BY X1 AA BY X2."), "05  X1 PIC X(5).|05  BB PIC X(2).");
        assert_eq!(text("     COPY S3 REPLACING AA BY CC ==:P:== BY ==Q==."), "05  CC PIC X(5) VALUE 'AA-:P:'.");
    }

    /// A literal is a REPLACING operand too, also as the last one, where the statement's period
    /// follows it (`cobc -E -std=ibm`, GnuCOBOL 3.2, prints `05 F PIC X(5) VALUE 'ABCDE'.`).
    #[test]
    fn replacing_a_literal_operand() {
        let mem = |n: &str| (n == "M").then(|| fixed(&["     05  F PIC X(5) VALUE 'AB'."]));
        for ops in ["'AB' BY 'ABCDE'", "F BY G 'AB' BY 'ABCDE'", "'AB' BY 'ABCDE' F BY G"] {
            let ex = expand(&fixed(&[&format!("     COPY M REPLACING {ops}.")]), &mem);
            assert!(ex.errors.is_empty(), "{ops}: {:?}", ex.errors);
            assert!(ex.text.contains("VALUE 'ABCDE'."), "{ops}: {}", ex.text);
        }
    }

    /// The end of a line counts as a space (Enterprise COBOL Language Reference, "COPY
    /// statement", "Comparison and replacement rules"): an operand that crosses a line break is
    /// replaced, also when it matches within one line elsewhere. `:TAG:` is a word of its own
    /// wherever it stands ("the colons serve as separators"); the names are GnuCOBOL 3.2's.
    #[test]
    fn replacing_across_a_line_break_and_inside_words() {
        let run = |member: &[&str], ops: &str| {
            let mem = fixed(member);
            let ex = expand(&fixed(&[&format!("     COPY M REPLACING {ops}.")]), &|n| (n == "M").then(|| mem.clone()));
            assert!(ex.errors.is_empty(), "{ops}: {:?}", ex.errors);
            ex.text.split_whitespace().collect::<Vec<_>>().join(" ")
        };
        let t = run(&["     05  AA PIC", "         X(5).", "     05  BB PIC X(5)."], "==PIC X(5)== BY ==PIC 9(5)==");
        assert!(t.contains("05 AA PIC 9(5)") && t.contains("05 BB PIC 9(5)"), "{t}");
        let names = ["X-:P:-Y", "A:P:", "X-:P:", ":P:-A-:P:", ":P:-ID", ":P:"];
        let member: Vec<String> = names.iter().map(|n| format!("     05  {n} PIC X.")).collect();
        let member: Vec<&str> = member.iter().map(String::as_str).collect();
        let t = run(&member, "==:P:== BY ==WS==");
        for n in ["X-WS-Y", "AWS", "X-WS", "WS-A-WS", "WS-ID", "WS"] {
            assert!(t.contains(&format!("05 {n} PIC X.")), "{n}: {t}");
        }
    }
}
