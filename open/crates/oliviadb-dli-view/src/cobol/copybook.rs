// SPDX-License-Identifier: Apache-2.0
//! A reader of COBOL data description entries, written for OliviaDB from the public language
//! references: the text of a copybook (after `text::expand`: reference format reduced, COPY
//! members in place) becomes the same `Record`s the semantic catalog gets from a syntax tree
//! of a whole program, so `oliviadb codegen` and the `dli.mapping` generation need no external
//! parse service.
//!
//! What is read, and where its rules are (IBM Enterprise COBOL Language Reference,
//! "Data division" chapter; GnuCOBOL Programmer's Guide, "Data division", for the same
//! clauses in the other dialects):
//!
//! * "Format 1" entries: level numbers 01-49 and 77, the entry name or FILLER (or no name),
//!   and the clauses PICTURE, USAGE (DISPLAY, DISPLAY-1, NATIONAL, BINARY, COMP, COMP-1 to
//!   COMP-5, PACKED-DECIMAL, INDEX, POINTER, PROCEDURE-POINTER, FUNCTION-POINTER, OBJECT
//!   REFERENCE), SIGN (LEADING or TRAILING, SEPARATE CHARACTER), SYNCHRONIZED (LEFT and RIGHT
//!   are accepted and mean the same), JUSTIFIED, BLANK WHEN ZERO, GLOBAL, EXTERNAL, OCCURS
//!   (fixed, `n TO m DEPENDING ON`, KEY and INDEXED BY phrases), REDEFINES and VALUE.
//! * "Format 2": level 66, `RENAMES a [THRU b]`. The renamed range is laid out
//!   (`Record::renames`); a renaming is not a field of the mapping.
//! * "Format 3": level 88 condition names with `VALUE`/`VALUES [IS|ARE]` and THRU ranges.
//!   A THRU range keeps its first value only: a range has no single label.
//! * Section headers, `DATA DIVISION.` and `PROGRAM-ID.` sentences are skipped, so a whole
//!   data division can be read; anything else that is not a data description entry is an
//!   error naming the line. A clause that is not known is an error too: nothing is skipped.
//!
//! Storage rules are those of `data.rs` (sizes by USAGE and PICTURE, SYNCHRONIZED slack,
//! REDEFINES and OCCURS placement).

use super::data::{Item, Record, Usage, layout};

/// One word of a sentence: a word or literal (with quotes), or the period that ends it.
#[derive(Debug, Clone)]
struct Tok {
    text: String,
    line: u32,
}

/// Words of `text` with their lines. Separators are blanks, and a comma or semicolon followed
/// by a blank; a period followed by a blank or the end of the text is a word of its own; a
/// literal (`'..'`, `".."`, with `X`, `N`, `NX`, `Z`, `B`, `H` prefixes, a doubled quote
/// inside) is one word.
fn tokens(text: &str) -> Result<Vec<Tok>, String> {
    let cs: Vec<char> = text.chars().collect();
    let mut out = vec![];
    let mut i = 0;
    let mut line = 1u32;
    while i < cs.len() {
        let c = cs[i];
        if c == '\n' {
            line += 1;
            i += 1;
            continue;
        }
        if c.is_whitespace() || ((c == ',' || c == ';') && cs.get(i + 1).is_none_or(|n| n.is_whitespace())) {
            i += 1;
            continue;
        }
        let start = i;
        let tline = line;
        let mut j = i;
        // Literal prefix.
        while j < cs.len() && j - i < 2 && matches!(cs[j].to_ascii_uppercase(), 'X' | 'N' | 'Z' | 'B' | 'H' | 'G') {
            j += 1;
        }
        if j < cs.len() && (cs[j] == '\'' || cs[j] == '"') {
            let q = cs[j];
            j += 1;
            loop {
                match cs.get(j) {
                    None => return Err(format!("line {tline}: a literal is not closed")),
                    Some('\n') => return Err(format!("line {tline}: a literal is not closed")),
                    Some(&x) if x == q => {
                        if cs.get(j + 1) == Some(&q) {
                            j += 2;
                        } else {
                            j += 1;
                            break;
                        }
                    }
                    Some(_) => j += 1,
                }
            }
            out.push(Tok { text: cs[start..j].iter().collect(), line: tline });
            i = j;
            continue;
        }
        j = i;
        while j < cs.len() && !cs[j].is_whitespace() {
            if (cs[j] == ',' || cs[j] == ';') && cs.get(j + 1).is_none_or(|n| n.is_whitespace()) {
                break;
            }
            // The period that ends a sentence.
            if cs[j] == '.' && cs.get(j + 1).is_none_or(|n| n.is_whitespace()) {
                break;
            }
            j += 1;
        }
        if j == i {
            // A lone period.
            out.push(Tok { text: ".".into(), line: tline });
            i += 1;
            continue;
        }
        out.push(Tok { text: cs[i..j].iter().collect(), line: tline });
        i = j;
    }
    Ok(out)
}

/// Sentences: the words up to a period.
fn sentences(toks: Vec<Tok>) -> Result<Vec<Vec<Tok>>, String> {
    let mut out = vec![];
    let mut cur = vec![];
    for t in toks {
        if t.text == "." {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
        } else {
            cur.push(t);
        }
    }
    if let Some(l) = cur.last() {
        return Err(format!("line {}: the last entry has no period", l.line));
    }
    Ok(out)
}

/// Words that start a clause of a data description entry (so that a name list ends before
/// them).
const CLAUSE_WORDS: &[&str] = &[
    "PIC",
    "PICTURE",
    "USAGE",
    "SIGN",
    "SYNC",
    "SYNCHRONIZED",
    "JUST",
    "JUSTIFIED",
    "BLANK",
    "GLOBAL",
    "EXTERNAL",
    "OCCURS",
    "REDEFINES",
    "VALUE",
    "VALUES",
    "RENAMES",
    "DEPENDING",
    "ASCENDING",
    "DESCENDING",
    "INDEXED",
    "DISPLAY",
    "DISPLAY-1",
    "NATIONAL",
    "BINARY",
    "COMP",
    "COMPUTATIONAL",
    "COMP-1",
    "COMP-2",
    "COMP-3",
    "COMP-4",
    "COMP-5",
    "COMPUTATIONAL-1",
    "COMPUTATIONAL-2",
    "COMPUTATIONAL-3",
    "COMPUTATIONAL-4",
    "COMPUTATIONAL-5",
    "PACKED-DECIMAL",
    "INDEX",
    "POINTER",
    "PROCEDURE-POINTER",
    "FUNCTION-POINTER",
    "OBJECT",
    "LEADING",
    "TRAILING",
    "SEPARATE",
];

fn is_clause(w: &str) -> bool {
    CLAUSE_WORDS.contains(&w.to_ascii_uppercase().as_str())
}

/// The characters a PICTURE string may hold (Language Reference, "PICTURE clause", symbols
/// table): A B E G N P S V X Z 9 0 / , . + - * $ and CR, DB, with repeat counts in
/// parentheses.
fn check_pic(p: &str, line: u32) -> Result<(), String> {
    let u = p.to_ascii_uppercase();
    let cs: Vec<char> = u.chars().collect();
    let mut i = 0;
    let mut any = false;
    while i < cs.len() {
        let c = cs[i];
        match c {
            '(' => {
                let close = cs[i..].iter().position(|&x| x == ')').ok_or_else(|| format!("line {line}: PICTURE {p}: the repeat count is not closed"))?;
                let n: String = cs[i + 1..i + close].iter().collect();
                if n.is_empty() || !n.chars().all(|d| d.is_ascii_digit()) {
                    return Err(format!("line {line}: PICTURE {p}: the repeat count ({n}) is not a number"));
                }
                i += close;
            }
            ')' => return Err(format!("line {line}: PICTURE {p}: a closing parenthesis without an opening one")),
            'C' if cs.get(i + 1) == Some(&'R') => {
                i += 1;
            }
            'D' if cs.get(i + 1) == Some(&'B') => {
                i += 1;
            }
            'A' | 'B' | 'E' | 'G' | 'N' | 'P' | 'S' | 'V' | 'X' | 'Z' | '9' | '0' | '/' | ',' | '.' | '+' | '-' | '*' | '$' => {}
            _ => return Err(format!("line {line}: PICTURE {p}: the symbol {c} is not supported")),
        }
        any = true;
        i += 1;
    }
    if !any {
        return Err(format!("line {line}: PICTURE is empty"));
    }
    Ok(())
}

/// The value of a VALUE clause: the literal without quotes (numeric literals as written),
/// or the figurative constant in upper case.
fn unquote(s: &str) -> String {
    let t = s.trim();
    let t = t.strip_prefix(['X', 'x']).filter(|r| r.starts_with('\'') || r.starts_with('"')).unwrap_or(t);
    for q in ['\'', '"'] {
        if t.len() >= 2 && t.starts_with(q) && t.ends_with(q) {
            let d: String = [q, q].iter().collect();
            return t[1..t.len() - 1].replace(&d, &q.to_string());
        }
    }
    t.to_ascii_uppercase()
}

/// A level-66 entry waiting for its record's layout: (unused, name, first item, last item, line).
type Rename = (usize, String, String, Option<String>, u32);

struct Entry {
    item: Item,
    /// Level 66: the name, the first and the last item renamed.
    renames: Option<(String, String, Option<String>)>,
}

fn level_of(t: &Tok) -> Result<u8, String> {
    let l: u8 = t.text.parse().map_err(|_| format!("line {}: {} is not a level number: not a data description entry", t.line, t.text))?;
    if matches!(l, 1..=49 | 66 | 77 | 88) { Ok(l) } else { Err(format!("line {}: the level number {l} is not valid (01-49, 66, 77 and 88)", t.line)) }
}

fn blank_item(level: u8, name: Option<String>, line: u32) -> Item {
    Item {
        level,
        name,
        pic: None,
        usage: Usage::Display,
        sign_separate: false,
        sync: false,
        redefines: None,
        occurs: 1,
        depending: false,
        value: None,
        conditions: vec![],
        offset: 0,
        len: 0,
        parent: None,
        line,
    }
}

fn entry(s: &[Tok]) -> Result<Entry, String> {
    let level = level_of(&s[0])?;
    let line = s[0].line;
    let up = |i: usize| s.get(i).map(|t| t.text.to_ascii_uppercase());
    let name_at = |i: usize| -> Option<String> {
        let t = s.get(i)?;
        if is_clause(&t.text) {
            return None;
        }
        Some(t.text.to_ascii_uppercase()).filter(|n| n != "FILLER")
    };
    let mut i = 1;
    let name = name_at(1);
    if s.get(1).is_some_and(|t| !is_clause(&t.text)) {
        i = 2;
    }
    if level == 88 {
        let nm = name.clone().ok_or_else(|| format!("line {line}: a level 88 entry needs a condition name"))?;
        if !matches!(up(i).as_deref(), Some("VALUE" | "VALUES")) {
            return Err(format!("line {line}: {nm}: a level 88 entry needs VALUE"));
        }
        i += 1;
        if matches!(up(i).as_deref(), Some("IS" | "ARE")) {
            i += 1;
        }
        let mut vals = vec![];
        let mut after_thru = false;
        while i < s.len() {
            let w = s[i].text.to_ascii_uppercase();
            match w.as_str() {
                "THRU" | "THROUGH" => after_thru = true,
                "ALL" => {}
                _ => {
                    if after_thru {
                        after_thru = false;
                    } else {
                        vals.push(unquote(&s[i].text));
                    }
                }
            }
            i += 1;
        }
        if vals.is_empty() {
            return Err(format!("line {line}: {nm}: VALUE names no value"));
        }
        let mut it = blank_item(88, name, line);
        it.conditions = vec![(String::new(), vals)];
        return Ok(Entry { item: it, renames: None });
    }
    if level == 66 {
        let nm = name.clone().ok_or_else(|| format!("line {line}: a level 66 entry needs a name"))?;
        if up(i).as_deref() != Some("RENAMES") {
            return Err(format!("line {line}: {nm}: a level 66 entry needs RENAMES"));
        }
        let from = s.get(i + 1).map(|t| t.text.to_ascii_uppercase()).ok_or_else(|| format!("line {line}: {nm}: RENAMES names nothing"))?;
        let thru = match up(i + 2).as_deref() {
            Some("THRU" | "THROUGH") => {
                Some(s.get(i + 3).map(|t| t.text.to_ascii_uppercase()).ok_or_else(|| format!("line {line}: {nm}: THRU names nothing"))?)
            }
            None => None,
            Some(w) => return Err(format!("line {line}: {nm}: {w} is not valid after RENAMES")),
        };
        return Ok(Entry { item: blank_item(66, name, line), renames: Some((nm, from, thru)) });
    }
    let mut it = blank_item(level, name, line);
    let nm = it.name.clone().unwrap_or_else(|| "FILLER".into());
    let mut usage_set = false;
    while i < s.len() {
        let w = s[i].text.to_ascii_uppercase();
        i += 1;
        let next_is = |k: usize, w: &str| s.get(k).is_some_and(|t| t.text.eq_ignore_ascii_case(w));
        match w.as_str() {
            "IS" | "ARE" | "GLOBAL" | "EXTERNAL" | "LEFT" | "RIGHT" | "TIMES" | "CHARACTER" | "ON" | "BY" | "KEY" => {}
            "PIC" | "PICTURE" => {
                if next_is(i, "IS") {
                    i += 1;
                }
                let p = s.get(i).ok_or_else(|| format!("line {line}: {nm}: PICTURE has no string"))?;
                check_pic(&p.text, p.line)?;
                it.pic = Some(p.text.clone());
                i += 1;
            }
            "USAGE" => {}
            "DISPLAY" | "DISPLAY-1" | "NATIONAL" | "BINARY" | "COMP" | "COMPUTATIONAL" | "COMP-1" | "COMP-2" | "COMP-3" | "COMP-4" | "COMP-5"
            | "COMPUTATIONAL-1" | "COMPUTATIONAL-2" | "COMPUTATIONAL-3" | "COMPUTATIONAL-4" | "COMPUTATIONAL-5" | "PACKED-DECIMAL" | "INDEX" | "POINTER"
            | "PROCEDURE-POINTER" | "FUNCTION-POINTER" => {
                if usage_set {
                    return Err(format!("line {line}: {nm}: USAGE is given twice"));
                }
                usage_set = true;
                it.usage = match w.as_str() {
                    "DISPLAY" => Usage::Display,
                    "DISPLAY-1" | "NATIONAL" => Usage::National,
                    "BINARY" | "COMP" | "COMPUTATIONAL" | "COMP-4" | "COMP-5" | "COMPUTATIONAL-4" | "COMPUTATIONAL-5" => Usage::Binary,
                    "COMP-1" | "COMPUTATIONAL-1" => Usage::Float,
                    "COMP-2" | "COMPUTATIONAL-2" => Usage::Double,
                    "COMP-3" | "COMPUTATIONAL-3" | "PACKED-DECIMAL" => Usage::Packed,
                    _ => Usage::Pointer,
                };
            }
            "OBJECT" => {
                // OBJECT REFERENCE [class-name]: an address.
                if !next_is(i, "REFERENCE") {
                    return Err(format!("line {line}: {nm}: OBJECT is not followed by REFERENCE"));
                }
                i += 1;
                usage_set = true;
                it.usage = Usage::Pointer;
                if s.get(i).is_some_and(|t| !is_clause(&t.text)) {
                    i += 1;
                }
            }
            "SIGN" => {
                if next_is(i, "IS") {
                    i += 1;
                }
                if !(next_is(i, "LEADING") || next_is(i, "TRAILING")) {
                    return Err(format!("line {line}: {nm}: SIGN needs LEADING or TRAILING"));
                }
                i += 1;
            }
            "LEADING" | "TRAILING" => {}
            "SEPARATE" => it.sign_separate = true,
            "SYNC" | "SYNCHRONIZED" => it.sync = true,
            "JUST" | "JUSTIFIED" | "BLANK" => {
                if w == "BLANK" {
                    if next_is(i, "WHEN") {
                        i += 1;
                    }
                    if !(next_is(i, "ZERO") || next_is(i, "ZEROS") || next_is(i, "ZEROES")) {
                        return Err(format!("line {line}: {nm}: BLANK WHEN ZERO expected"));
                    }
                    i += 1;
                }
            }
            "REDEFINES" => {
                let t = s.get(i).ok_or_else(|| format!("line {line}: {nm}: REDEFINES names nothing"))?;
                it.redefines = Some(t.text.to_ascii_uppercase());
                i += 1;
            }
            "OCCURS" => {
                let n: usize =
                    s.get(i).and_then(|t| t.text.parse().ok()).ok_or_else(|| format!("line {line}: {nm}: OCCURS needs a count (a number, not a name)"))?;
                i += 1;
                let mut max = n;
                if next_is(i, "TO") {
                    max = s.get(i + 1).and_then(|t| t.text.parse().ok()).ok_or_else(|| format!("line {line}: {nm}: OCCURS ... TO needs a number"))?;
                    i += 2;
                }
                it.occurs = max.max(n);
                // DEPENDING ON, KEY and INDEXED BY phrases follow in a fixed order, names after
                // each; they end at the next clause word.
                while i < s.len() {
                    let k = s[i].text.to_ascii_uppercase();
                    match k.as_str() {
                        "TIMES" | "ON" | "BY" | "IS" | "KEY" => i += 1,
                        "DEPENDING" => {
                            it.depending = true;
                            i += 1;
                            if next_is(i, "ON") {
                                i += 1;
                            }
                            if s.get(i).is_none() {
                                return Err(format!("line {line}: {nm}: DEPENDING ON names nothing"));
                            }
                            i += 1;
                        }
                        "ASCENDING" | "DESCENDING" | "INDEXED" => {
                            i += 1;
                            while i < s.len() && (!is_clause(&s[i].text) || matches!(s[i].text.to_ascii_uppercase().as_str(), "KEY")) {
                                i += 1;
                            }
                        }
                        _ => break,
                    }
                }
            }
            "VALUE" | "VALUES" => {
                if next_is(i, "IS") || next_is(i, "ARE") {
                    i += 1;
                }
                if next_is(i, "ALL") {
                    i += 1;
                }
                let t = s.get(i).ok_or_else(|| format!("line {line}: {nm}: VALUE names no value"))?;
                it.value = Some(unquote(&t.text));
                i += 1;
            }
            _ => return Err(format!("line {}: {nm}: the clause or word {} is not supported in a data description entry", s[i - 1].line, s[i - 1].text)),
        }
    }
    // PICTURE N and G (and DISPLAY-1) hold two bytes a character (Language Reference,
    // "PICTURE clause": DBCS and national items).
    if let Some(p) = &it.pic
        && it.usage == Usage::Display
        && p.to_ascii_uppercase().chars().any(|c| c == 'N' || c == 'G')
    {
        it.usage = Usage::National;
    }
    Ok(Entry { item: it, renames: None })
}

/// The records (level 01 and 77 items with everything below, in order) of data
/// description entries in `text`, layouts computed. `text` is reference-format-free (see
/// `text::expand`).
pub fn records(text: &str) -> Result<Vec<Record>, String> {
    let mut out: Vec<Record> = vec![];
    let mut cur: Option<Record> = None;
    let mut section = "WORKING-STORAGE".to_string();
    let mut skip_name = false;
    let mut pending_renames: Vec<Rename> = vec![];
    let mut done: Vec<(Record, Vec<Rename>)> = vec![];
    for s in sentences(tokens(text)?)? {
        if std::mem::take(&mut skip_name) {
            // The program name after `PROGRAM-ID.`.
            continue;
        }
        let first = s[0].text.to_ascii_uppercase();
        let last = s.last().map(|t| t.text.to_ascii_uppercase()).unwrap_or_default();
        if !first.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            // Headers of the data division (not entries).
            if last == "SECTION" {
                section = s[..s.len() - 1].iter().map(|t| t.text.to_ascii_uppercase()).collect::<Vec<_>>().join("-");
                if let Some(r) = cur.take() {
                    done.push((r, std::mem::take(&mut pending_renames)));
                }
                continue;
            }
            if first == "PROGRAM-ID" {
                skip_name = s.len() == 1;
                continue;
            }
            if last == "DIVISION" {
                continue;
            }
            return Err(format!("line {}: {} is not a data description entry", s[0].line, s[0].text));
        }
        let e = entry(&s)?;
        let it = e.item;
        match it.level {
            88 => {
                let r = cur.as_mut().ok_or_else(|| format!("line {}: a condition name before any data item", it.line))?;
                let last = r.items.last_mut().ok_or_else(|| format!("line {}: a condition name without an item", it.line))?;
                let (_, v) = it.conditions[0].clone();
                last.conditions.push((it.name.clone().unwrap_or_default(), v));
            }
            66 => {
                let r = cur.as_ref().ok_or_else(|| format!("line {}: RENAMES before any data item", it.line))?;
                let _ = r;
                let (n, a, b) = e.renames.unwrap();
                pending_renames.push((0, n, a, b, it.line));
            }
            1 | 77 => {
                if let Some(r) = cur.take() {
                    done.push((r, std::mem::take(&mut pending_renames)));
                }
                cur = Some(Record { items: vec![it], section: section.clone(), renames: vec![] });
            }
            _ => {
                let r = cur.as_mut().ok_or_else(|| format!("line {}: level {} entry before a level 01 entry", it.line, it.level))?;
                let mut p = r.items.len() - 1;
                loop {
                    if r.items[p].level < it.level {
                        break;
                    }
                    match r.items[p].parent {
                        Some(q) => p = q,
                        None => break,
                    }
                }
                if r.items[0].level == 77 {
                    return Err(format!("line {}: a level {} entry cannot follow level 77", it.line, it.level));
                }
                let mut it = it;
                it.parent = Some(p);
                // REDEFINES names an earlier entry of the same level under the same parent
                // (Language Reference, "REDEFINES clause").
                if let Some(t) = &it.redefines {
                    let found = (0..r.items.len())
                        .rev()
                        .find(|&j| r.items[j].parent == Some(p) && r.items[j].level == it.level && r.items[j].name.as_deref() == Some(t.as_str()));
                    if found.is_none() {
                        return Err(format!("line {}: REDEFINES {t}: no earlier entry of that name and level in the same group", it.line));
                    }
                }
                r.items.push(it);
            }
        }
    }
    if let Some(r) = cur.take() {
        done.push((r, pending_renames));
    }
    for (mut r, rn) in done {
        // A redefining level 01 is a second view of the record before it; as a record of its own
        // it starts at offset 0 as well.
        layout(&mut r).map_err(|e| format!("{}: {e}", r.name().unwrap_or("FILLER")))?;
        for (_, name, from, thru, line) in rn {
            let a = r.find(&from).ok_or_else(|| format!("line {line}: {name}: RENAMES {from}: no such item in the record"))?;
            let b = match &thru {
                Some(t) => r.find(t).ok_or_else(|| format!("line {line}: {name}: THRU {t}: no such item in the record"))?,
                None => a,
            };
            let (ia, ib) = (&r.items[a], &r.items[b]);
            let end = ib.offset + ib.len * ib.occurs;
            if end < ia.offset {
                return Err(format!("line {line}: {name}: THRU {} comes before {from}", thru.unwrap_or_default()));
            }
            let len = end - ia.offset;
            let off = ia.offset;
            r.renames.push((name, off, len));
        }
        out.push(r);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(text: &str) -> Record {
        let mut r = records(text).unwrap();
        assert_eq!(r.len(), 1, "{r:?}");
        r.remove(0)
    }

    fn at(r: &Record, n: &str) -> (usize, usize) {
        let i = r.find(n).unwrap_or_else(|| panic!("no {n}"));
        (r.items[i].offset, r.items[i].len)
    }

    // Sizes: Enterprise COBOL Language Reference, "PICTURE clause" and "USAGE clause"
    // (storage of DISPLAY, BINARY, PACKED-DECIMAL, COMP-1, COMP-2).
    #[test]
    fn usage_and_picture_sizes() {
        let r = one(
            "01 R.\n 05 A PIC S9(7)V99 COMP-3.\n 05 B PIC 9(5).\n 05 C PIC S9(4) COMP.\n 05 D PIC S9(9) BINARY.\n 05 E PIC S9(18) COMP-5.\n 05 F COMP-1.\n 05 G COMP-2.\n 05 H PIC S9(3) SIGN IS LEADING SEPARATE CHARACTER.\n 05 I PIC X(3) USAGE IS DISPLAY.\n 05 J PIC ZZ,ZZ9.99CR.\n 05 K PIC S9(4)P(3).\n 05 L PIC 9(3)V9(2) PACKED-DECIMAL.\n 05 M PIC N(4).\n 05 N PIC N(3) USAGE NATIONAL.\n 05 O USAGE POINTER.\n 05 P PIC 9(4) COMP-3.\n",
        );
        assert_eq!(at(&r, "A"), (0, 5));
        assert_eq!(at(&r, "B"), (5, 5));
        assert_eq!(at(&r, "C"), (10, 2));
        assert_eq!(at(&r, "D"), (12, 4));
        assert_eq!(at(&r, "E"), (16, 8));
        assert_eq!(at(&r, "F"), (24, 4));
        assert_eq!(at(&r, "G"), (28, 8));
        assert_eq!(at(&r, "H"), (36, 4));
        assert_eq!(at(&r, "I"), (40, 3));
        // ZZ,ZZ9.99CR: Z Z , Z Z 9 . 9 9 C R = 11 positions.
        assert_eq!(at(&r, "J"), (43, 11));
        // P positions take no storage.
        assert_eq!(at(&r, "K"), (54, 4));
        assert_eq!(at(&r, "L"), (58, 3));
        assert_eq!(at(&r, "M"), (61, 8));
        assert_eq!(at(&r, "N"), (69, 6));
        assert_eq!(at(&r, "O"), (75, 4));
        // 4 digits and the sign nibble: 3 bytes.
        assert_eq!(at(&r, "P"), (79, 3));
        assert_eq!(r.items[0].len, 82);
    }

    // SYNCHRONIZED: Language Reference, "SYNCHRONIZED clause" (slack bytes before the item).
    #[test]
    fn sync_slack() {
        let r = one(
            "01 R.\n 05 A PIC X.\n 05 B PIC S9(4) COMP SYNC.\n 05 C PIC X.\n 05 D PIC S9(9) COMP SYNCHRONIZED.\n 05 E PIC X.\n 05 F PIC S9(18) COMP SYNC RIGHT.\n 05 G COMP-2 SYNC.\n",
        );
        assert_eq!(at(&r, "B"), (2, 2));
        assert_eq!(at(&r, "D"), (8, 4));
        assert_eq!(at(&r, "F"), (16, 8));
        assert_eq!(at(&r, "G"), (24, 8));
        assert_eq!(r.items[0].len, 32);
    }

    #[test]
    fn sync_in_a_table_of_a_group_is_refused_when_slack_would_differ() {
        let e = records("01 R.\n 05 T OCCURS 3.\n  10 A PIC X.\n  10 B PIC S9(9) COMP SYNC.\n").unwrap();
        // Group length 8 (1 + 3 slack + 4) is a multiple of 4: every occurrence has the same slack.
        assert_eq!(e[0].items[1].len, 8);
        let e = records("01 R.\n 05 T OCCURS 3.\n  10 B PIC S9(9) COMP SYNC.\n  10 A PIC X.\n").unwrap_err();
        assert!(e.contains("T") && e.contains("SYNCHRONIZED"), "{e}");
    }

    #[test]
    fn occurs_redefines_odo_values_and_conditions() {
        let r = one(
            "01 R.\n 05 N PIC 9(2).\n 05 T PIC X(2) OCCURS 2 TO 5 TIMES DEPENDING ON N ASCENDING KEY IS T INDEXED BY IX.\n 05 S PIC X OCCURS 3.\n 05 ST PIC X VALUE 'O'.\n    88 OPEN-S VALUE 'O' 'P'.\n    88 CLOSED-S VALUES ARE 'C' THRU 'D'.\n 05 Z PIC 9(3) VALUE ZERO.\n 05 W PIC X(4) VALUE IS 'A''B'.\n 05 V REDEFINES W.\n    10 V1 PIC X(1).\n    10 V2 PIC X(3).\n 05 FILLER PIC X(2).\n 05 X2 PIC X.\n 66 RN RENAMES S THRU ST.\n",
        );
        let t = &r.items[r.find("T").unwrap()];
        assert!(t.depending);
        assert_eq!((t.occurs, t.len), (5, 2));
        assert_eq!(at(&r, "S"), (12, 1));
        assert_eq!(at(&r, "ST"), (15, 1));
        let st = &r.items[r.find("ST").unwrap()];
        assert_eq!(st.value.as_deref(), Some("O"));
        assert_eq!(st.conditions, vec![("OPEN-S".to_string(), vec!["O".to_string(), "P".to_string()]), ("CLOSED-S".to_string(), vec!["C".to_string()])]);
        assert_eq!(r.items[r.find("Z").unwrap()].value.as_deref(), Some("ZERO"));
        assert_eq!(r.items[r.find("W").unwrap()].value.as_deref(), Some("A'B"));
        assert_eq!(at(&r, "V"), at(&r, "W"));
        assert_eq!(at(&r, "V2"), (at(&r, "W").0 + 1, 3));
        assert_eq!(r.items[0].len, 26);
        // RENAMES S THRU ST: from S(1) to the end of ST.
        assert_eq!(r.renames, vec![("RN".to_string(), 12, 4)]);
    }

    #[test]
    fn levels_nest_and_groups_sum() {
        let r = one("01 REC.\n 05 G1.\n  10 A PIC X(2).\n  10 B PIC X(3).\n 05 G2.\n  10 C.\n   15 D PIC X(4).\n");
        assert_eq!(at(&r, "G1"), (0, 5));
        assert_eq!(at(&r, "G2"), (5, 4));
        // Level 77 starts a record of its own.
        let rs = records("77 A PIC 9(4) COMP.\n77 B PIC X(3).\n01 C.\n 05 D PIC X.\n").unwrap();
        assert_eq!(rs.len(), 3);
        assert_eq!(rs[0].items[0].len, 2);
    }

    #[test]
    fn data_division_headers_are_skipped() {
        let rs = records("IDENTIFICATION DIVISION.\nPROGRAM-ID. X.\nDATA DIVISION.\nWORKING-STORAGE SECTION.\n01 A PIC X.\nLINKAGE SECTION.\n01 B PIC X(2).\n")
            .unwrap();
        assert_eq!((rs[0].section.as_str(), rs[1].section.as_str()), ("WORKING-STORAGE", "LINKAGE"));
    }

    #[test]
    fn what_is_not_understood_fails_naming_the_line() {
        for (src, want) in [
            ("01 A PIC X.\n 05 B PIC Q(3).", "symbol Q"),
            ("01 A.\n 05 B PIC X FOO.", "FOO"),
            ("01 A.\n 05 B PIC X(3.", "not closed"),
            ("01 A.\n 05 B PIC X\n", "no period"),
            ("MOVE A TO B.", "not a data description entry"),
            ("01 A.\n 05 B PIC X.\n 05 C REDEFINES Q PIC X.", "REDEFINES Q"),
            ("50 A PIC X.", "level number 50"),
            ("01 A.\n 05 B PIC X VALUE 'ABC.\n", "not closed"),
            ("01 A.\n 66 R RENAMES NOPE.\n", "NOPE"),
            ("01 A PIC X COMP-3 BINARY.", "twice"),
        ] {
            let e = records(src).unwrap_err();
            assert!(e.contains(want), "{src:?}: {e}");
            assert!(e.contains("line"), "{e}");
        }
    }

    #[test]
    fn periods_inside_pictures_and_literals_do_not_end_entries() {
        let r = one("01 R.\n 05 A PIC ZZ9.99.\n 05 B PIC X(5) VALUE 'A. B'.\n 05 C PIC -(5)9.\n");
        assert_eq!(at(&r, "A"), (0, 6));
        assert_eq!(r.items[r.find("B").unwrap()].value.as_deref(), Some("A. B"));
        assert_eq!(at(&r, "C"), (11, 6));
    }
}
