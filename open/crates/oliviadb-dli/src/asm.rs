// SPDX-License-Identifier: Apache-2.0
//! Reader for the macro statements of database and program specification source
//! (assembler statement format, as described in the IMS "Database Utilities" and
//! "System Utilities" manuals for DBDGEN and PSBGEN input):
//!
//! * a statement is `[label] operation operands [remarks]`, fields separated by blanks;
//! * a line with `*` in column 1 is a comment;
//! * a non-blank character in column 72 continues the statement on the next line, whose
//!   text starts in column 16; columns 73-80 are ignored;
//! * operands are separated by commas; a value is a word, a quoted string or a
//!   parenthesized list of values; keyword operands are `KEYWORD=value`.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Word(String),
    List(Vec<Value>),
}

impl Value {
    pub fn word(&self) -> Option<&str> {
        match self {
            Value::Word(w) => Some(w),
            Value::List(_) => None,
        }
    }

    /// The `i`-th element of a list, or the value itself for `i == 0` when it is a word.
    pub fn item(&self, i: usize) -> Option<&Value> {
        match self {
            Value::List(v) => v.get(i),
            w if i == 0 => Some(w),
            _ => None,
        }
    }

    pub fn item_word(&self, i: usize) -> Option<&str> {
        self.item(i).and_then(|v| v.word()).filter(|w| !w.is_empty())
    }

    pub fn len(&self) -> usize {
        match self {
            Value::List(v) => v.len(),
            Value::Word(_) => 1,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Statement {
    pub line: usize,
    pub label: Option<String>,
    pub op: String,
    /// Positional operands have no keyword.
    pub operands: Vec<(Option<String>, Value)>,
    /// The operand text as written, with its quotes (the parsed values are without them).
    pub raw_ops: String,
}

impl Statement {
    pub fn get(&self, kw: &str) -> Option<&Value> {
        self.operands.iter().find(|(k, _)| k.as_deref() == Some(kw)).map(|(_, v)| v)
    }

    pub fn word(&self, kw: &str) -> Option<&str> {
        self.get(kw).and_then(|v| v.word())
    }

    /// The text of keyword operand `kw` as written (`C'N'`, quotes kept), up to the comma that ends it.
    pub fn raw(&self, kw: &str) -> Option<String> {
        let (mut depth, mut q) = (0usize, false);
        let mut start = 0;
        let ops = &self.raw_ops;
        let mut found: Option<usize> = None;
        for (i, c) in ops.char_indices() {
            match c {
                '\'' => q = !q,
                '(' if !q => depth += 1,
                ')' if !q => depth = depth.saturating_sub(1),
                ',' if !q && depth == 0 => {
                    if let Some(f) = found {
                        return Some(ops[f..i].to_string());
                    }
                    start = i + 1;
                }
                '=' if !q && depth == 0 && found.is_none() && ops[start..i].eq_ignore_ascii_case(kw) => found = Some(i + 1),
                _ => {}
            }
        }
        found.map(|f| ops[f..].to_string())
    }

    pub fn positional(&self, i: usize) -> Option<&Value> {
        self.operands.iter().filter(|(k, _)| k.is_none()).nth(i).map(|(_, v)| v)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    pub line: usize,
    pub msg: String,
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "line {}: {}", self.line, self.msg)
    }
}

impl std::error::Error for ParseError {}

/// Split source text into statements.
pub fn statements(src: &str) -> Result<Vec<Statement>, ParseError> {
    let lines: Vec<&str> = src.lines().collect();
    let mut out = vec![];
    let mut i = 0;
    while i < lines.len() {
        let first = i;
        let raw = lines[i];
        i += 1;
        if raw.starts_with('*') || raw.starts_with(".*") || raw.trim().is_empty() {
            continue;
        }
        let col = |s: &str, a: usize, b: usize| -> String { s.chars().skip(a).take(b.saturating_sub(a)).collect() };
        let mut text = col(raw, 0, 71);
        let mut cont = raw.chars().nth(71).is_some_and(|c| c != ' ');
        if cont {
            text = cut_remarks(&text, true);
        }
        while cont {
            let Some(next) = lines.get(i) else {
                return Err(ParseError { line: i, msg: "continuation past end of source".into() });
            };
            i += 1;
            cont = next.chars().nth(71).is_some_and(|c| c != ' ');
            let part = col(next, 15, 71);
            text.push_str(&if cont { cut_remarks(&part, false) } else { part.trim_end().to_string() });
        }
        out.push(statement(first + 1, &text)?);
    }
    Ok(out)
}

/// The lines (1-based) whose column 72 is non-blank and so continue on the next line, where that
/// next line starts with a statement of its own (a label or an operation in columns 1 to 15, none of
/// them blank): most likely a statement longer than 71 columns whose character in column 72 was part
/// of an operand, so that the line after it was read as its continuation. Per the HLASM Language
/// Reference (SC26-4940, "Continuation-indicator field", ibm.com/docs/en/SSLTBW_2.1.0/
/// com.ibm.zos.v2r1.asma400/asmr102134.htm): the standard position is column 72, and a non-space
/// character there says the statement continues on the next line, so the reading is the right one;
/// only the report names it.
pub fn suspect_continuations(src: &str) -> Vec<usize> {
    let lines: Vec<&str> = src.lines().collect();
    let mut out = vec![];
    for (i, l) in lines.iter().enumerate() {
        if l.starts_with('*') || l.starts_with(".*") || !l.chars().nth(71).is_some_and(|c| c != ' ') {
            continue;
        }
        if let Some(n) = lines.get(i + 1)
            && n.chars().take(15).any(|c| c != ' ')
        {
            out.push(i + 1);
        }
    }
    out
}

/// The lines (1-based) of which [`statements`] reads less than was written, or more than was
/// meant, and why: text past column 71 that is neither a remark nor a sequence number, and a
/// column 72 that no continuation line follows (columns 1 to 15 blank, text from column 16;
/// HLASM Language Reference, "Continuation-indicator field").
pub fn cut_lines(src: &str) -> Vec<(usize, String)> {
    let mut out = vec![];
    let mut lines = src.lines().enumerate().peekable();
    // Inside a statement: whether its operands have ended (what follows is remarks), and
    // whether a quoted value is open.
    let mut open: Option<Operands> = None;
    while let Some((i, raw)) = lines.next() {
        if open.is_none() && (raw.starts_with('*') || raw.starts_with(".*") || raw.trim().is_empty()) {
            continue;
        }
        let chars: Vec<char> = raw.trim_end().chars().collect();
        let marked = chars.get(71).is_some_and(|c| *c != ' ');
        let read: String = chars.iter().take(71).collect();
        let mut at = open.take().unwrap_or(Operands { ended: false, quoted: false, first: true });
        at.read(&read);
        let past = chars.get(72..).unwrap_or(&[]);
        // Columns 73 to 80, ending in digits.
        let numbered = chars.len() == 80 && past[4..].iter().all(char::is_ascii_digit);
        let n = i + 1;
        if !past.is_empty() && !numbered && !at.ended {
            out.push((n, format!("line {n} is longer than 71 columns: what follows column 71 is not read: shorten the line to 71 columns or less")));
        } else if marked {
            let goes_on = lines.peek().is_some_and(|(_, next)| {
                let text: String = next.chars().skip(15).take(56).collect();
                let word = text.split_whitespace().next().unwrap_or("");
                next.chars().take(15).all(|c| c == ' ')
                    && !text.trim().is_empty()
                    && (at.quoted || !text.starts_with(' '))
                    && !["PCB", "SENSEG", "SENFLD", "PSBGEN", "ROWS", "MASK", "PDATA", "END"].contains(&word)
            });
            if !goes_on {
                out.push((n, format!("column 72 of line {n} is not blank and no continuation line (text from column 16) follows: shorten the line to 71 columns or less, or continue it from column 16")));
            }
        }
        if marked {
            open = Some(Operands { first: false, ..at });
        }
    }
    out
}

struct Operands {
    ended: bool,
    quoted: bool,
    first: bool,
}

impl Operands {
    /// Columns 1 to 71 of a line of the statement.
    fn read(&mut self, line: &str) {
        let mut rest = line;
        if self.first {
            // Label (from column 1) and operation precede the operands.
            if !rest.starts_with(' ') {
                rest = rest.trim_start_matches(|c| c != ' ');
            }
            rest = rest.trim_start().trim_start_matches(|c| c != ' ').trim_start();
        } else {
            rest = rest.get(15..).unwrap_or("");
            // A line after a comma and remarks goes on with operands.
            self.ended = false;
        }
        for c in rest.chars() {
            match c {
                '\'' => self.quoted = !self.quoted,
                ' ' if !self.quoted => {
                    self.ended = true;
                    return;
                }
                _ => {}
            }
        }
    }
}

/// The text added to a "no PSBGEN statement" error when [`suspect_continuations`] finds lines: names
/// them and says what column 72 did. Empty when there are none.
pub fn continuation_hint(src: &str) -> String {
    let sus = suspect_continuations(src);
    if sus.is_empty() {
        return String::new();
    }
    let l: Vec<String> = sus.iter().map(|n| n.to_string()).collect();
    format!(
        " (column 72 of line {} is not blank, which continues the statement on the next line, and that line starts with a statement of its own: shorten the line to 71 columns or less)",
        l.join(", ")
    )
}

/// A line continued on the next one: its operands end at the first comma followed by a
/// blank (outside quotes); what follows is remarks (the assembler's rule for operands
/// continued after a comma). `first`: the line still holds label and operation.
fn cut_remarks(line: &str, first: bool) -> String {
    let chars: Vec<char> = line.chars().collect();
    let mut k = 0;
    if first {
        // Skip label, operation and the blanks before the operands.
        if chars.first().is_some_and(|c| *c != ' ') {
            while k < chars.len() && chars[k] != ' ' {
                k += 1;
            }
        }
        while k < chars.len() && chars[k] == ' ' {
            k += 1;
        }
        while k < chars.len() && chars[k] != ' ' && chars[k] != ',' {
            k += 1;
        }
        // An operation alone on the line: nothing to cut.
        while k < chars.len() && chars[k] == ' ' {
            k += 1;
        }
    }
    let mut q = false;
    for j in k..chars.len() {
        match chars[j] {
            '\'' => q = !q,
            ',' if !q && chars.get(j + 1).is_some_and(|c| *c == ' ') => return chars[..=j].iter().collect(),
            ' ' if !q && j > k && chars[j - 1] != ',' => return chars[..j].iter().collect(),
            _ => {}
        }
    }
    line.trim_end().to_string()
}

fn statement(line: usize, text: &str) -> Result<Statement, ParseError> {
    let err = |msg: String| ParseError { line, msg };
    let label = if text.starts_with(' ') { None } else { text.split_whitespace().next().map(String::from) };
    let rest = if label.is_some() { text.trim_start().split_once(char::is_whitespace).map(|x| x.1).unwrap_or("") } else { text };
    let rest = rest.trim_start();
    let (op, rest) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    if op.is_empty() {
        return Err(err("missing operation".into()));
    }
    // Operands end at the first blank outside quotes (the rest is remarks).
    let rest = rest.trim_start();
    let mut end = rest.len();
    let mut q = false;
    for (k, c) in rest.char_indices() {
        if c == '\'' {
            q = !q;
        } else if c == ' ' && !q {
            end = k;
            break;
        }
    }
    let ops = &rest[..end];
    let mut operands = vec![];
    if !ops.is_empty() {
        let chars: Vec<char> = ops.chars().collect();
        let mut p = 0;
        loop {
            let (kw, val) = operand(&chars, &mut p).map_err(err)?;
            operands.push((kw, val));
            if p >= chars.len() {
                break;
            }
            if chars[p] != ',' {
                return Err(err(format!("expected ',' at {:?}", chars[p..].iter().collect::<String>())));
            }
            p += 1;
        }
    }
    Ok(Statement { line, label, op: op.to_ascii_uppercase(), operands, raw_ops: ops.to_string() })
}

fn operand(c: &[char], p: &mut usize) -> Result<(Option<String>, Value), String> {
    // Keyword?
    let start = *p;
    let mut k = *p;
    while k < c.len() && (c[k].is_ascii_alphanumeric() || "#@$_".contains(c[k])) {
        k += 1;
    }
    if k < c.len() && c[k] == '=' && k > start {
        let kw: String = c[start..k].iter().collect::<String>().to_ascii_uppercase();
        *p = k + 1;
        return Ok((Some(kw), value(c, p)?));
    }
    Ok((None, value(c, p)?))
}

fn value(c: &[char], p: &mut usize) -> Result<Value, String> {
    if *p < c.len() && c[*p] == '(' {
        *p += 1;
        let mut items = vec![];
        loop {
            if *p >= c.len() {
                return Err("unclosed '('".into());
            }
            if c[*p] == ')' && items.is_empty() {
                *p += 1;
                return Ok(Value::List(items));
            }
            items.push(value(c, p)?);
            match c.get(*p) {
                Some(',') => *p += 1,
                Some(')') => {
                    *p += 1;
                    return Ok(Value::List(items));
                }
                _ => return Err("expected ',' or ')' in list".into()),
            }
        }
    }
    let mut s = String::new();
    let mut q = false;
    while *p < c.len() {
        let ch = c[*p];
        if ch == '\'' {
            if q && c.get(*p + 1) == Some(&'\'') {
                s.push('\'');
                *p += 2;
                continue;
            }
            q = !q;
            *p += 1;
            continue;
        }
        if !q && (ch == ',' || ch == ')' || ch == '(') {
            break;
        }
        s.push(ch);
        *p += 1;
    }
    Ok(Value::Word(s))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn continuation_lists_and_keywords() {
        let src = format!(
            "* comment\n{:<71}X\n               RMNAME=(MOD1,2,10,800)\n         SEGM  NAME=A,PARENT=0,BYTES=(40,10),RULES=(,LAST) REMARK\nLBL      PCB   TYPE=DB\n",
            "         DBD   NAME=DB1,ACCESS=(HDAM,VSAM),"
        );
        let src = src.as_str();
        let st = statements(src).unwrap();
        assert_eq!(st.len(), 3);
        assert_eq!(st[0].op, "DBD");
        assert_eq!(st[0].get("ACCESS").unwrap().item_word(0), Some("HDAM"));
        assert_eq!(st[0].get("RMNAME").unwrap().item_word(3), Some("800"));
        let segm = &st[1];
        assert_eq!(segm.get("BYTES").unwrap().item_word(1), Some("10"));
        assert_eq!(segm.get("RULES").unwrap().item_word(0), None);
        assert_eq!(segm.get("RULES").unwrap().item_word(1), Some("LAST"));
        assert_eq!(st[2].label.as_deref(), Some("LBL"));
    }

    #[test]
    fn nested_and_quoted() {
        let st = statements("         FIELD NAME=(F1,SEQ,U),BYTES=4,START=1,TYPE=C\n         X     A='IT''S, OK',B=((X,SNGL),(Y,DBLE))\n").unwrap();
        let f = &st[0];
        assert_eq!(f.get("NAME").unwrap().item_word(1), Some("SEQ"));
        assert_eq!(st[1].word("A"), Some("IT'S, OK"));
        assert_eq!(st[1].get("B").unwrap().item(1).unwrap().item_word(1), Some("DBLE"));
    }
}
