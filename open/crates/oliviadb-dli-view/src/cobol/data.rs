// SPDX-License-Identifier: Apache-2.0
//! Data description entries of a program and their storage layout.
//!
//! Sizes follow the Enterprise COBOL Language Reference ("PICTURE clause", "USAGE
//! clause") and Programming Guide ("Computational data representation"): DISPLAY one
//! byte per character position (plus one for SIGN SEPARATE), PACKED-DECIMAL (COMP-3)
//! digits / 2 + 1 bytes, BINARY (COMP, COMP-4, COMP-5) 2, 4 or 8 bytes for 1-4, 5-9 and
//! 10-18 digits, COMP-1 4 and COMP-2 8 bytes, POINTER 4 bytes; a group is the sum of its
//! subordinate items, REDEFINES shares the storage of the item redefined, OCCURS repeats.

use super::cst::Cst;

#[derive(Debug, Clone, PartialEq)]
pub enum Usage {
    Display,
    Packed,
    Binary,
    /// COMP-1 (4 bytes).
    Float,
    /// COMP-2 (8 bytes).
    Double,
    Pointer,
    National,
}

/// One data description entry (levels 01-49 and 77; 88-level condition names are kept
/// on the item they belong to).
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub level: u8,
    /// `None` for FILLER.
    pub name: Option<String>,
    pub pic: Option<String>,
    pub usage: Usage,
    pub sign_separate: bool,
    /// SYNCHRONIZED: the item starts on its natural boundary.
    pub sync: bool,
    pub redefines: Option<String>,
    pub occurs: usize,
    /// OCCURS ... DEPENDING ON: `occurs` is the maximum.
    pub depending: bool,
    /// Initial value (literal text without quotes; numeric literals as written).
    pub value: Option<String>,
    /// 88-level condition names: (name, values).
    pub conditions: Vec<(String, Vec<String>)>,
    /// Computed: offset in the record and length of one occurrence.
    pub offset: usize,
    pub len: usize,
    /// Index of the parent item in the record's item list.
    pub parent: Option<usize>,
    pub line: u32,
}

impl Item {
    pub fn is_group(&self) -> bool {
        self.pic.is_none() && !matches!(self.usage, Usage::Packed | Usage::Binary | Usage::Float | Usage::Double | Usage::Pointer)
    }
}

/// A record: a level-01 (or 77) item and everything subordinate, in order.
#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    pub items: Vec<Item>,
    /// The section it is in (WORKING-STORAGE, LINKAGE, FILE, LOCAL-STORAGE).
    pub section: String,
    /// Level-66 RENAMES entries: (name, offset, length). They are not part of `items`.
    pub renames: Vec<(String, usize, usize)>,
    /// What the copybook reader takes but not every compiler reads the same way (copybooks
    /// only; empty for records from a syntax tree).
    pub warnings: Vec<String>,
    /// JUSTIFIED items (copybooks only): a value written left-aligned is not what COBOL would
    /// have stored.
    pub justified: Vec<usize>,
}

impl Record {
    pub fn name(&self) -> Option<&str> {
        self.items[0].name.as_deref()
    }

    pub fn find(&self, name: &str) -> Option<usize> {
        self.items.iter().position(|i| i.name.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(name)))
    }

    /// Whether item `i` is `anc` or below it.
    pub fn under(&self, mut i: usize, anc: usize) -> bool {
        loop {
            if i == anc {
                return true;
            }
            match self.items[i].parent {
                Some(p) => i = p,
                None => return false,
            }
        }
    }

    /// Bytes of the initial value of the item at `i` as characters (VALUE clauses of the
    /// item or its elementary subordinates; blanks where there is none).
    pub fn initial_text(&self, i: usize) -> String {
        let base = self.items[i].offset;
        let mut buf = vec![' '; self.items[i].len];
        for (k, it) in self.items.iter().enumerate() {
            if !self.under(k, i) || it.redefines.is_some() {
                continue;
            }
            if let Some(v) = &it.value {
                let s = if v.eq_ignore_ascii_case("SPACES") || v.eq_ignore_ascii_case("SPACE") { String::new() } else { v.clone() };
                for (j, c) in s.chars().enumerate().take(it.len) {
                    if let Some(b) = buf.get_mut(it.offset - base + j) {
                        *b = c;
                    }
                }
            }
        }
        buf.into_iter().collect()
    }
}

/// Character positions, digits and scale of a PICTURE string.
pub struct Pic {
    pub positions: usize,
    pub digits: usize,
    pub scale: u8,
    pub signed: bool,
    pub numeric: bool,
    pub edited: bool,
}

pub fn pic(s: &str) -> Pic {
    let u = s.to_ascii_uppercase();
    let mut expanded = String::new();
    let cs: Vec<char> = u.chars().collect();
    let mut i = 0;
    while i < cs.len() {
        let c = cs[i];
        if cs.get(i + 1) == Some(&'(') {
            let close = cs[i + 2..].iter().position(|&x| x == ')').map(|p| p + i + 2);
            if let Some(cl) = close {
                let n: usize = cs[i + 2..cl].iter().collect::<String>().parse().unwrap_or(1);
                expanded.extend(std::iter::repeat_n(c, n));
                i = cl + 1;
                continue;
            }
        }
        expanded.push(c);
        i += 1;
    }
    let mut p = Pic { positions: 0, digits: 0, scale: 0, signed: false, numeric: true, edited: false };
    let mut after_v = false;
    let e: Vec<char> = expanded.chars().collect();
    let mut k = 0;
    while k < e.len() {
        match e[k] {
            'S' => p.signed = true,
            'V' => after_v = true,
            'P' => {}
            '9' => {
                p.positions += 1;
                p.digits += 1;
                if after_v {
                    p.scale += 1;
                }
            }
            'X' | 'A' | 'N' | 'G' => {
                p.positions += 1;
                p.numeric = false;
            }
            'C' if e.get(k + 1) == Some(&'R') => {
                p.positions += 2;
                p.edited = true;
                k += 1;
            }
            'D' if e.get(k + 1) == Some(&'B') => {
                p.positions += 2;
                p.edited = true;
                k += 1;
            }
            '.' if k + 1 == e.len() => {}
            _ => {
                p.positions += 1;
                p.edited = true;
            }
        }
        k += 1;
    }
    if p.edited {
        p.numeric = false;
    }
    p
}

fn usage_of(words: &[String]) -> Usage {
    for w in words {
        match w.to_ascii_uppercase().as_str() {
            "COMP-3" | "COMPUTATIONAL-3" | "PACKED-DECIMAL" => return Usage::Packed,
            "COMP" | "COMPUTATIONAL" | "COMP-4" | "COMPUTATIONAL-4" | "COMP-5" | "COMPUTATIONAL-5" | "BINARY" => return Usage::Binary,
            "COMP-1" | "COMPUTATIONAL-1" => return Usage::Float,
            "COMP-2" | "COMPUTATIONAL-2" => return Usage::Double,
            "POINTER" | "PROCEDURE-POINTER" | "FUNCTION-POINTER" | "INDEX" => return Usage::Pointer,
            "NATIONAL" => return Usage::National,
            _ => {}
        }
    }
    Usage::Display
}

fn unquote(s: &str) -> String {
    let t = s.trim();
    let t = t.strip_prefix(['X', 'x']).filter(|r| r.starts_with('\'') || r.starts_with('"')).unwrap_or(t);
    if (t.starts_with('\'') && t.ends_with('\'') && t.len() >= 2) || (t.starts_with('"') && t.ends_with('"') && t.len() >= 2) {
        t[1..t.len() - 1].replace("''", "'")
    } else {
        t.to_string()
    }
}

/// Literal values of a VALUE clause (THRU ranges keep their first value only).
fn values(v: &Cst) -> Vec<String> {
    let mut out = vec![];
    let mut lits = vec![];
    v.find_all("literal", &mut lits);
    for l in lits {
        out.push(unquote(&l.texts().join(" ")));
    }
    if out.is_empty() {
        // Figurative constants (SPACES, ZERO, ...).
        let t = v.texts();
        if let Some(f) = t.iter().skip(1).find(|w| !w.eq_ignore_ascii_case("IS") && !w.eq_ignore_ascii_case("ARE")) {
            out.push(f.to_ascii_uppercase());
        }
    }
    out
}

fn entry(e: &Cst) -> Option<Item> {
    let f = e.kids().first()?;
    let line = f.line();
    let name = f.find("entryName").map(|n| n.text().to_ascii_uppercase()).filter(|n| !n.eq_ignore_ascii_case("FILLER"));
    match f.rule()? {
        "dataDescriptionEntryFormat1" | "dataDescriptionEntryFormat2" => {
            let level: u8 = f.find("levelNumber").map(|l| l.text()).and_then(|l| l.parse().ok())?;
            let pic_s = f.find("dataPictureClause").and_then(|p| p.find("pictureString")).map(|p| p.text());
            let usage = f.find("dataUsageClause").map(|u| usage_of(&u.texts())).unwrap_or(Usage::Display);
            let sign_separate = f.find("dataSignClause").is_some_and(|s| s.texts().iter().any(|w| w.eq_ignore_ascii_case("SEPARATE")));
            let redefines = f.find("dataRedefinesClause").and_then(|r| r.find("dataName")).map(|d| d.text().to_ascii_uppercase());
            let occurs = f.find("dataOccursClause").and_then(|o| o.texts().iter().find_map(|w| w.parse::<usize>().ok().filter(|_| true))).unwrap_or(1);
            let occurs = f.find("dataOccursClause").map(|o| {
                // OCCURS n TO m: the maximum.
                let nums: Vec<usize> = o.texts().iter().filter_map(|w| w.parse().ok()).collect();
                nums.iter().copied().max().unwrap_or(occurs)
            });
            let value = f.find("dataValueClause").map(values).and_then(|v| v.into_iter().next());
            Some(Item {
                level,
                name,
                pic: pic_s,
                usage,
                sign_separate,
                sync: f.find("dataSynchronizedClause").is_some(),
                redefines,
                occurs: occurs.unwrap_or(1).max(1),
                depending: f.find("dataOccursClause").is_some_and(|o| o.texts().iter().any(|w| w.eq_ignore_ascii_case("DEPENDING"))),
                value,
                conditions: vec![],
                offset: 0,
                len: 0,
                parent: None,
                line,
            })
        }
        "dataDescriptionEntryFormat3" => {
            let vals = f.find("dataValueClause").map(values).unwrap_or_default();
            Some(Item {
                level: 88,
                name,
                pic: None,
                usage: Usage::Display,
                sign_separate: false,
                sync: false,
                redefines: None,
                occurs: 1,
                depending: false,
                value: None,
                conditions: vec![(String::new(), vals)],
                offset: 0,
                len: 0,
                parent: None,
                line,
            })
        }
        _ => None,
    }
}

/// The records of a program's DATA DIVISION, with their layout computed.
pub fn records(tree: &Cst) -> Vec<Record> {
    let mut out: Vec<Record> = vec![];
    let Some(dd) = tree.find("dataDivision") else { return out };
    for sec in dd.all("dataDivisionSection") {
        let sname = sec.kids().first().and_then(|s| s.kids().first()).map(|t| t.text().to_ascii_uppercase()).unwrap_or_default();
        let mut cur: Option<Record> = None;
        let mut entries = vec![];
        sec.find_all("dataDescriptionEntry", &mut entries);
        for e in entries {
            let Some(it) = entry(e) else { continue };
            if it.level == 88 {
                if let Some(r) = cur.as_mut()
                    && let Some(last) = r.items.last_mut()
                {
                    let (_, v) = it.conditions[0].clone();
                    last.conditions.push((it.name.clone().unwrap_or_default(), v));
                }
                continue;
            }
            if it.level == 66 {
                continue;
            }
            if it.level == 1 || it.level == 77 {
                if let Some(r) = cur.take() {
                    out.push(r);
                }
                cur = Some(Record { items: vec![it], section: sname.clone(), renames: vec![], warnings: vec![], justified: vec![] });
                continue;
            }
            let Some(r) = cur.as_mut() else { continue };
            // The parent: the nearest preceding item with a lower level.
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
            let mut it = it;
            it.parent = Some(p);
            r.items.push(it);
        }
        if let Some(r) = cur.take() {
            out.push(r);
        }
    }
    for r in out.iter_mut() {
        // Items made from a syntax tree are never SYNCHRONIZED over a table, so no refusal.
        let _ = layout(r);
    }
    out
}

fn elementary_len(it: &Item) -> usize {
    let p = it.pic.as_deref().map(pic);
    match it.usage {
        Usage::Packed => p.map_or(1, |p| p.digits / 2 + 1),
        Usage::Binary => match p.map_or(9, |p| p.digits) {
            0..=4 => 2,
            5..=9 => 4,
            _ => 8,
        },
        Usage::Float => 4,
        Usage::Double => 8,
        Usage::Pointer => 4,
        Usage::National => p.map_or(0, |p| p.positions * 2),
        Usage::Display => p.map_or(0, |p| p.positions + usize::from(it.sign_separate)),
    }
}

/// Natural boundary of a SYNCHRONIZED elementary item: halfword, fullword or doubleword for
/// BINARY of 2, 4 or 8 bytes, fullword for COMP-1 and pointers, doubleword for COMP-2
/// (Enterprise COBOL Language Reference, "SYNCHRONIZED clause"). Other usages are not
/// aligned.
fn alignment(it: &Item, most: usize) -> usize {
    if !it.sync {
        return 1;
    }
    match it.usage {
        Usage::Binary => elementary_len(it).clamp(1, most),
        Usage::Float | Usage::Double | Usage::Pointer => elementary_len(it).clamp(1, 8),
        _ => 1,
    }
}

/// Offsets and lengths: children in order, REDEFINES at the redefined item's offset,
/// slack bytes before SYNCHRONIZED items. Fails for a table (OCCURS) of a group whose
/// SYNCHRONIZED items would need different slack in each occurrence.
pub(super) fn layout(r: &mut Record) -> Result<(), String> {
    layout_aligned(r, 8)
}

/// [`layout`] with no SYNCHRONIZED binary item aligned on more than `most` bytes.
pub(super) fn layout_aligned(r: &mut Record, most: usize) -> Result<(), String> {
    /// Lays out item `i` at `off`; returns its length and the largest alignment inside it.
    fn size(r: &mut Record, i: usize, off: usize, most: usize) -> Result<(usize, usize), String> {
        r.items[i].offset = off;
        let kids: Vec<usize> = (i + 1..r.items.len()).filter(|&k| r.items[k].parent == Some(i)).collect();
        let (len, maxal) = if kids.is_empty() {
            (elementary_len(&r.items[i]), alignment(&r.items[i], most))
        } else {
            let mut at = off;
            let mut end = off;
            let mut maxal = 1;
            for k in kids {
                // Only an elementary item is aligned: a group starts where the item before it ends, and the
                // slack bytes before its items count in its length.
                let group = r.items.iter().any(|x| x.parent == Some(k));
                let al = if group { 1 } else { alignment(&r.items[k], most) };
                let start = match &r.items[k].redefines {
                    Some(t) => (i + 1..k)
                        .find(|&j| r.items[j].parent == Some(i) && r.items[j].name.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(t)))
                        .map(|j| r.items[j].offset)
                        .unwrap_or(at),
                    None => at.div_ceil(al) * al,
                };
                let (one, inner) = size(r, k, start, most)?;
                maxal = maxal.max(inner);
                let n = one * r.items[k].occurs;
                if r.items[k].redefines.is_none() {
                    at = start + n;
                }
                end = end.max(start + n);
            }
            (end - off, maxal)
        };
        r.items[i].len = len;
        if r.items[i].occurs > 1 && maxal > 1 && len % maxal != 0 && !r.items[i].pic.is_some() && (i + 1..r.items.len()).any(|k| r.items[k].parent == Some(i)) {
            return Err(format!(
                "line {}: {} is a table of a group with SYNCHRONIZED items whose length ({len}) is not a multiple of {maxal}: the slack bytes differ in each occurrence",
                r.items[i].line,
                r.items[i].name.as_deref().unwrap_or("FILLER")
            ));
        }
        Ok((len, maxal))
    }
    if !r.items.is_empty() {
        size(r, 0, 0, most)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures() {
        let p = pic("S9(7)V99");
        assert_eq!((p.positions, p.digits, p.scale, p.signed, p.numeric), (9, 9, 2, true, true));
        assert_eq!(pic("X(10)").positions, 10);
        assert!(pic("ZZ9.99").edited);
        assert_eq!(pic("ZZ9.99").positions, 6);
        assert_eq!(unquote("'GU  '"), "GU  ");
    }
}
