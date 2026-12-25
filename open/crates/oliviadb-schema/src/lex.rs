// SPDX-License-Identifier: Apache-2.0
//! Tokens of the `.olv` language. Positions are 1-based lines and columns (characters).

use oliviadb_core::json::Json;
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Tok {
    /// A name or a word (`aggregate`, `Customer`); `quoted` when written in backquotes
    /// (then never a keyword).
    Ident {
        text: String,
        quoted: bool,
    },
    Str(String),
    Int(u64),
    /// A number with a fraction (`0.05`), as written (only `check` rules use it).
    Num(String),
    /// A number with a unit (`7y`, `400d`, `1s`).
    Duration(String),
    /// `$user.<attribute>`.
    User(String),
    /// The JSON value after `ims`.
    Json(Json),
    /// One of `{ } ( ) [ ] , : = / . * -> != **`.
    P(&'static str),
    Eof,
}

impl fmt::Display for Tok {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Tok::Ident { text, .. } => write!(f, "{text:?}"),
            Tok::Str(s) => write!(f, "string \"{s}\""),
            Tok::Int(n) => write!(f, "number {n}"),
            Tok::Num(n) => write!(f, "number {n}"),
            Tok::Duration(d) => write!(f, "duration {d}"),
            Tok::User(u) => write!(f, "$user.{u}"),
            Tok::Json(_) => write!(f, "a JSON value"),
            Tok::P(p) => write!(f, "'{p}'"),
            Tok::Eof => write!(f, "the end of the text"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub tok: Tok,
    pub line: usize,
    pub col: usize,
}

/// An error at a place in the source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxError {
    pub line: usize,
    pub col: usize,
    pub msg: String,
}

impl fmt::Display for SyntaxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}: {}", self.line, self.col, self.msg)
    }
}

impl std::error::Error for SyntaxError {}

pub fn is_name_start(c: char) -> bool {
    c.is_ascii_alphabetic() || matches!(c, '_' | '#' | '@' | '$')
}

pub fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '#' | '@' | '$')
}

/// Whether a name can be written without backquotes.
pub fn plain_name(s: &str) -> bool {
    let c: Vec<char> = s.chars().collect();
    !c.is_empty()
        && is_name_start(c[0])
        && !s.starts_with("$user.")
        && s != "ims"
        && (0..c.len()).all(|i| is_name_char(c[i]) || (c[i] == '-' && i > 0 && c.get(i + 1).is_some_and(|n| n.is_ascii_alphanumeric())))
}

pub fn lex(src: &str) -> Result<Vec<Token>, SyntaxError> {
    let c: Vec<char> = src.chars().collect();
    let mut out: Vec<Token> = vec![];
    let (mut i, mut line, mut col) = (0usize, 1usize, 1usize);
    let err = |line, col, msg: String| SyntaxError { line, col, msg };
    // Advance over `n` characters, keeping the position.
    macro_rules! adv {
        ($n:expr) => {
            for _ in 0..$n {
                if c[i] == '\n' {
                    line += 1;
                    col = 1;
                } else {
                    col += 1;
                }
                i += 1;
            }
        };
    }
    while i < c.len() {
        let ch = c[i];
        if ch.is_whitespace() {
            adv!(1);
            continue;
        }
        if ch == '/' && c.get(i + 1) == Some(&'/') {
            while i < c.len() && c[i] != '\n' {
                adv!(1);
            }
            continue;
        }
        let (l0, c0) = (line, col);
        let push = |out: &mut Vec<Token>, tok| out.push(Token { tok, line: l0, col: c0 });
        // The JSON value of an `ims` extension.
        let is_word = |t: Option<&Token>, w: &str| matches!(t, Some(Token { tok: Tok::Ident { text, quoted: false }, .. }) if text == w);
        let after_ims = is_word(out.last(), "ims") || (is_word(out.last(), "aggregate") && is_word(out.len().checked_sub(2).and_then(|k| out.get(k)), "ims"));
        if after_ims && (ch == '{' || ch == '[') {
            let mut depth = 0i32;
            let mut j = i;
            let mut in_str = false;
            while j < c.len() {
                let x = c[j];
                if in_str {
                    if x == '\\' {
                        j += 1;
                    } else if x == '"' {
                        in_str = false;
                    }
                } else if x == '"' {
                    in_str = true;
                } else if x == '{' || x == '[' {
                    depth += 1;
                } else if x == '}' || x == ']' {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                j += 1;
            }
            if j >= c.len() {
                return Err(err(l0, c0, "unterminated JSON value after ims".into()));
            }
            let text: String = c[i..=j].iter().collect();
            let v = Json::parse(&text).map_err(|e| err(l0, c0, format!("ims: {e}")))?;
            adv!(j + 1 - i);
            push(&mut out, Tok::Json(v));
            continue;
        }
        if ch == '"' {
            let mut s = String::new();
            adv!(1);
            loop {
                let Some(&x) = c.get(i) else { return Err(err(l0, c0, "unterminated string".into())) };
                match x {
                    '"' => {
                        adv!(1);
                        break;
                    }
                    '\n' => return Err(err(l0, c0, "unterminated string (a line ends inside it)".into())),
                    '\\' => {
                        let e = c.get(i + 1).copied();
                        match e {
                            Some('"') => s.push('"'),
                            Some('\\') => s.push('\\'),
                            Some('n') => s.push('\n'),
                            Some('t') => s.push('\t'),
                            _ => return Err(err(line, col, format!("unknown escape \\{}", e.map(String::from).unwrap_or_default()))),
                        }
                        adv!(2);
                    }
                    x => {
                        s.push(x);
                        adv!(1);
                    }
                }
            }
            push(&mut out, Tok::Str(s));
            continue;
        }
        if ch == '`' {
            let mut s = String::new();
            adv!(1);
            loop {
                match c.get(i) {
                    None | Some('\n') => return Err(err(l0, c0, "unterminated quoted name".into())),
                    Some('`') => {
                        adv!(1);
                        break;
                    }
                    Some(&x) => {
                        s.push(x);
                        adv!(1);
                    }
                }
            }
            if s.is_empty() {
                return Err(err(l0, c0, "empty quoted name".into()));
            }
            push(&mut out, Tok::Ident { text: s, quoted: true });
            continue;
        }
        if ch.is_ascii_digit() {
            let mut j = i;
            while j < c.len() && c[j].is_ascii_digit() {
                j += 1;
            }
            if c.get(j) == Some(&'.') && c.get(j + 1).is_some_and(|x| x.is_ascii_digit()) {
                let mut m = j + 1;
                while m < c.len() && c[m].is_ascii_digit() {
                    m += 1;
                }
                let text: String = c[i..m].iter().collect();
                adv!(m - i);
                push(&mut out, Tok::Num(text));
                continue;
            }
            let mut k = j;
            while k < c.len() && c[k].is_ascii_alphabetic() {
                k += 1;
            }
            let text: String = c[i..k].iter().collect();
            if k > j {
                if crate::ir::duration_ms(&text).is_none() {
                    return Err(err(l0, c0, format!("{text}: not a duration (units ms, s, min, h, d, w, y)")));
                }
                push(&mut out, Tok::Duration(text));
            } else {
                let n = text.parse().map_err(|_| err(l0, c0, format!("{text}: number too large")))?;
                push(&mut out, Tok::Int(n));
            }
            adv!(k - i);
            continue;
        }
        let rest: String = c[i..c.len().min(i + 6)].iter().collect();
        if rest.starts_with("$user.") {
            let mut j = i + 6;
            while j < c.len() && is_name_char(c[j]) {
                j += 1;
            }
            if j == i + 6 {
                return Err(err(l0, c0, "$user. without an attribute name".into()));
            }
            let name: String = c[i + 6..j].iter().collect();
            adv!(j - i);
            push(&mut out, Tok::User(name));
            continue;
        }
        if is_name_start(ch) {
            let mut j = i;
            while j < c.len() && (is_name_char(c[j]) || (c[j] == '-' && c.get(j + 1).is_some_and(|n| n.is_ascii_alphanumeric()))) {
                j += 1;
            }
            let text: String = c[i..j].iter().collect();
            adv!(j - i);
            push(&mut out, Tok::Ident { text, quoted: false });
            continue;
        }
        let two: String = c[i..c.len().min(i + 2)].iter().collect();
        let p: &'static str = match two.as_str() {
            "->" => "->",
            "!=" => "!=",
            "**" => "**",
            "<=" => "<=",
            ">=" => ">=",
            _ => match ch {
                '<' => "<",
                '>' => ">",
                '+' => "+",
                '-' => "-",
                '{' => "{",
                '}' => "}",
                '(' => "(",
                ')' => ")",
                '[' => "[",
                ']' => "]",
                ',' => ",",
                ':' => ":",
                '=' => "=",
                '/' => "/",
                '.' => ".",
                '*' => "*",
                _ => return Err(err(l0, c0, format!("unexpected character {ch:?}"))),
            },
        };
        adv!(p.len());
        push(&mut out, Tok::P(p));
    }
    out.push(Token { tok: Tok::Eof, line, col });
    Ok(out)
}
