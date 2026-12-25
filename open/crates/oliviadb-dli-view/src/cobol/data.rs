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
    /// SIGN IS LEADING (of the item or its group).
    pub sign_leading: bool,
    /// USAGE COMP-5 (of the item or its group): binary in the machine's byte order.
    pub native: bool,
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
    /// (offset, length) of each item as GnuCOBOL places it, when that differs from `items` in
    /// a named item or the record's length: SYNCHRONIZED in a table (see the copybook map's
    /// "slack"). Empty when GnuCOBOL's placement is not known.
    pub gnucobol: Option<Vec<(usize, usize)>>,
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
            let sign = |word: &str| f.find("dataSignClause").is_some_and(|s| s.texts().iter().any(|w| w.eq_ignore_ascii_case(word)));
            let sign_separate = sign("SEPARATE");
            let sign_leading = sign("LEADING");
            let native = f
                .find("dataUsageClause")
                .is_some_and(|u| u.texts().iter().any(|w| w.eq_ignore_ascii_case("COMP-5") || w.eq_ignore_ascii_case("COMPUTATIONAL-5")));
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
                sign_leading,
                native,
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
                sign_leading: false,
                native: false,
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
        // Per item of `cur`: whether its entry has a USAGE clause and a SIGN clause of its own.
        let mut own: Vec<(bool, bool)> = vec![];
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
            let has = |clause: &str| e.find(clause).is_some();
            let clauses = (has("dataUsageClause"), has("dataSignClause"));
            if it.level == 1 || it.level == 77 {
                if let Some(mut r) = cur.take() {
                    inherit(&mut r.items, &own);
                    out.push(r);
                }
                own = vec![clauses];
                cur = Some(Record { items: vec![it], section: sname.clone(), renames: vec![], warnings: vec![], justified: vec![], gnucobol: None });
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
            own.push(clauses);
        }
        if let Some(mut r) = cur.take() {
            inherit(&mut r.items, &own);
            out.push(r);
        }
    }
    for r in out.iter_mut() {
        // Items made from a syntax tree are never SYNCHRONIZED, so no padding.
        layout(r);
    }
    out
}

/// A group's USAGE clause applies to each elementary item in it, and its SIGN clause to the signed numeric ones of
/// usage DISPLAY or NATIONAL; a clause of a subordinate group or item takes precedence (IBM Enterprise COBOL 6.4
/// Language Reference, SC27-8713-03, "USAGE clause" and "SIGN clause",
/// <https://publibfp.dhe.ibm.com/epubs/pdf/igy6lr40.pdf>). `own` says which entries have each clause.
fn inherit(items: &mut [Item], own: &[(bool, bool)]) {
    for i in 0..items.len() {
        let Some(p) = items[i].pic.as_deref().map(pic) else { continue };
        let above = |of: fn(&(bool, bool)) -> bool| std::iter::successors(items[i].parent, |&a| items[a].parent).find(|&a| of(&own[a]));
        let (usage, sign) = (above(|c| c.0), above(|c| c.1));
        if let Some(a) = usage.filter(|_| !own[i].0) {
            (items[i].usage, items[i].native) = (items[a].usage.clone(), items[a].native);
        }
        if let Some(a) = sign.filter(|_| !own[i].1)
            && p.numeric
            && p.signed
            && !p.edited
            && matches!(items[i].usage, Usage::Display | Usage::National)
        {
            (items[i].sign_leading, items[i].sign_separate) = (items[a].sign_leading, items[a].sign_separate);
        }
    }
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

/// Where the bytes go that pad each occurrence of a table of a group whose length is not a
/// multiple of its largest boundary.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Pad {
    /// At the end of the occurrence (Language Reference, "SYNCHRONIZED clause", "Slack bytes
    /// within records").
    End,
    /// GnuCOBOL 3.2: before the group's last item (`tools/copybook_oracle.py`). Where the group
    /// holds another group, GnuCOBOL's placement is not known here.
    BeforeLast,
}

/// Offsets and lengths: children in order, REDEFINES at the redefined item's offset,
/// slack bytes before SYNCHRONIZED elementary items, padded occurrences. Returns whether an
/// occurrence needed padding (the compilers then differ), and whether one of those holds a
/// group.
pub(super) fn layout(r: &mut Record) -> (bool, bool) {
    layout_aligned(r, 8, Pad::End)
}

/// [`layout`] with no SYNCHRONIZED binary item aligned on more than `most` bytes.
pub(super) fn layout_aligned(r: &mut Record, most: usize, pad: Pad) -> (bool, bool) {
    /// Lays out item `i` at `off`; returns its length and the largest alignment inside it.
    fn size(r: &mut Record, i: usize, off: usize, most: usize, pad: Pad, padded: &mut (bool, bool)) -> (usize, usize) {
        r.items[i].offset = off;
        let kids: Vec<usize> = (i + 1..r.items.len()).filter(|&k| r.items[k].parent == Some(i)).collect();
        let last = kids.last().copied();
        let (mut len, maxal) = if kids.is_empty() {
            (elementary_len(&r.items[i]), alignment(&r.items[i], most))
        } else {
            let mut at = off;
            let mut end = off;
            let mut maxal = 1;
            for k in kids {
                // A group is not aligned: its items are.
                let group = r.items.iter().any(|x| x.parent == Some(k));
                let al = if group { 1 } else { alignment(&r.items[k], most) };
                let start = match &r.items[k].redefines {
                    Some(t) => (i + 1..k)
                        .find(|&j| r.items[j].parent == Some(i) && r.items[j].name.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(t)))
                        .map(|j| r.items[j].offset)
                        .unwrap_or(at),
                    None => at.div_ceil(al) * al,
                };
                let (one, inner) = size(r, k, start, most, pad, padded);
                maxal = maxal.max(inner);
                let n = one * r.items[k].occurs;
                if r.items[k].redefines.is_none() {
                    at = start + n;
                }
                end = end.max(start + n);
            }
            (end - off, maxal)
        };
        if r.items[i].occurs > 1 && r.items[i].pic.is_none() && len % maxal != 0 && last.is_some() {
            padded.0 = true;
            let slack = maxal - len % maxal;
            if let Some(k) = last {
                if (i + 1..r.items.len()).any(|x| r.items[x].parent != Some(i) && r.under(x, i)) {
                    padded.1 = true;
                } else if pad == Pad::BeforeLast {
                    r.items[k].offset += slack;
                }
            }
            len += slack;
        }
        r.items[i].len = len;
        (len, maxal)
    }
    let mut padded = (false, false);
    if !r.items.is_empty() {
        size(r, 0, 0, most, pad, &mut padded);
    }
    padded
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

    fn rule(name: &str, kids: Vec<Cst>) -> Cst {
        Cst::Rule { name: name.into(), kids }
    }

    fn word(text: &str) -> Cst {
        Cst::Tok { text: text.into(), ty: "WORD".into(), line: 1 }
    }

    /// One data description entry as the parse service gives it.
    fn description(level: &str, name: &str, clauses: &[(&str, &str)]) -> Cst {
        let mut kids = vec![rule("levelNumber", vec![word(level)]), rule("entryName", vec![word(name)])];
        for (clause, words) in clauses {
            let words = words.split(' ').map(word).collect();
            let inner = if *clause == "dataPictureClause" { vec![rule("pictureString", words)] } else { words };
            kids.push(rule(clause, inner));
        }
        rule("dataDescriptionEntry", vec![rule("dataDescriptionEntryFormat1", kids)])
    }

    /// Group USAGE and SIGN clauses (Language Reference, "USAGE clause" and "SIGN clause"): sizes and encodings of
    /// the items under them.
    #[test]
    fn a_groups_usage_and_sign_clauses_apply_to_the_items_under_it() {
        const PIC: &str = "dataPictureClause";
        const USE: &str = "dataUsageClause";
        const SIGN: &str = "dataSignClause";
        let entries = vec![
            word("WORKING-STORAGE"),
            description("01", "R", &[]),
            description("05", "P", &[(USE, "COMP-3")]),
            description("10", "A", &[(PIC, "S9(5)")]),
            description("05", "N", &[(USE, "COMP-5")]),
            description("10", "B", &[(PIC, "S9(4)")]),
            description("05", "L", &[(SIGN, "SIGN IS LEADING")]),
            description("10", "C", &[(PIC, "S9(3)")]),
            description("10", "D", &[(PIC, "S9(3)"), (SIGN, "SIGN IS TRAILING")]),
            description("10", "E", &[(PIC, "9(3)")]),
            description("05", "S", &[(SIGN, "SIGN IS TRAILING SEPARATE")]),
            description("10", "F", &[(PIC, "S9(3)")]),
            description("10", "G", &[(PIC, "X(2)")]),
        ];
        let tree = rule("dataDivision", vec![rule("dataDivisionSection", vec![rule("section", entries)])]);
        let r = &records(&tree)[0];
        let item = |n: &str| &r.items[r.find(n).unwrap()];
        assert_eq!((item("A").usage.clone(), item("A").len), (Usage::Packed, 3));
        assert_eq!((item("B").usage.clone(), item("B").native, item("B").len), (Usage::Binary, true, 2));
        assert_eq!(["C", "D", "E"].map(|n| item(n).sign_leading), [true, false, false]);
        assert_eq!((item("F").len, item("G").len), (4, 2));
    }
}
