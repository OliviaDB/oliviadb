// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! What a program's PROCEDURE DIVISION tells about its data: the DL/I calls it makes
//! (function, segment, I/O area), and the conditions under which it uses each data item
//! (for the discriminators of REDEFINES).
//!
//! DL/I calls are `CALL 'CBLTDLI' USING [count] function pcb io-area [ssa...]` (also
//! `AIBTDLI` with the AIB in place of the PCB, and `CEETDLI`); IMS Application
//! Programming APIs, "DL/I calls for database management". The segment a call reads or
//! writes is the one its last SSA names (the first 8 bytes of an SSA are the segment
//! name). The function and SSA values are found as data flow allows: the last literal
//! moved (or strung) to the item earlier in the same paragraph, else every literal moved
//! to it anywhere, else its initial VALUE.

use super::cst::Cst;
use super::data::Record;
use std::collections::{BTreeSet, HashMap};

/// A test in a condition: `field` has one of `values` (literals, or the values of an
/// 88-level condition name of `field`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Test {
    pub field: String,
    pub values: Vec<String>,
}

/// One DL/I call site.
#[derive(Debug, Clone, PartialEq)]
pub struct DliCall {
    pub paragraph: String,
    pub line: u32,
    /// Possible function codes (blank-trimmed), as far as data flow tells.
    pub funcs: BTreeSet<String>,
    /// The PCB (or AIB) argument.
    pub pcb: Option<String>,
    /// The I/O area item and the offset a reference modification adds (`AREA (5:)` → 4).
    pub io: Option<(String, usize)>,
    /// Segment named by the last SSA, if found.
    pub segment: Option<String>,
}

/// A use of a data item under the tests that hold where it is used.
#[derive(Debug, Clone, PartialEq)]
pub struct Use {
    pub item: String,
    pub tests: Vec<Test>,
}

#[derive(Debug, Clone, Default)]
pub struct ProcFacts {
    pub calls: Vec<DliCall>,
    pub uses: Vec<Use>,
}

fn unquote(s: &str) -> Option<String> {
    let t = s.trim();
    ((t.starts_with('\'') && t.ends_with('\'') || t.starts_with('"') && t.ends_with('"')) && t.len() >= 2).then(|| t[1..t.len() - 1].replace("''", "'"))
}

fn ident(c: &Cst) -> Option<String> {
    // The data name of a generalIdentifier / qualifiedDataName (qualifiers ignored).
    c.find("variableUsageName").or_else(|| c.find("cobolWord")).map(|w| w.text().to_ascii_uppercase())
}

struct Walker<'a> {
    records: &'a [Record],
    /// 88-level name → (field, values).
    conds: HashMap<String, (String, Vec<String>)>,
    /// Item → literals moved to it anywhere.
    moved_any: HashMap<String, BTreeSet<String>>,
    /// Item → last literal in the current paragraph.
    moved_here: HashMap<String, String>,
    paragraph: String,
    stack: Vec<Vec<Test>>,
    facts: ProcFacts,
}

impl Walker<'_> {
    fn item_value(&self, name: &str) -> Option<String> {
        for r in self.records {
            if let Some(i) = r.find(name) {
                let t = r.initial_text(i);
                return (!t.trim().is_empty()).then_some(t);
            }
        }
        None
    }

    fn values_of(&self, name: &str) -> BTreeSet<String> {
        if let Some(v) = self.moved_here.get(name) {
            return BTreeSet::from([v.clone()]);
        }
        if let Some(v) = self.moved_any.get(name).filter(|s| !s.is_empty()) {
            return v.clone();
        }
        self.item_value(name).into_iter().collect()
    }

    /// Tests of a condition: `F = lit [OR lit]`, `F EQUAL [TO] lit`, an 88-level name;
    /// anything with NOT gives none.
    fn tests(&self, c: &Cst) -> Vec<Test> {
        let t: Vec<String> = c.texts().iter().map(|x| x.to_ascii_uppercase()).collect();
        if t.iter().any(|w| w == "NOT") {
            return vec![];
        }
        let mut out = vec![];
        let mut i = 0;
        while i < t.len() {
            let w = &t[i];
            if let Some((f, v)) = self.conds.get(w) {
                out.push(Test { field: f.clone(), values: v.clone() });
                i += 1;
                continue;
            }
            let is_name = w.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) && !["AND", "OR", "IS", "EQUAL", "TO", "=", "EQUALS"].contains(&w.as_str());
            if is_name {
                let mut j = i + 1;
                while j < t.len() && ["IS", "EQUAL", "EQUALS", "TO", "="].contains(&t[j].as_str()) {
                    j += 1;
                }
                if j > i + 1 {
                    let mut vals = vec![];
                    while let Some(v) = t.get(j).and_then(|x| unquote(x).or_else(|| x.parse::<f64>().ok().map(|_| x.clone()))) {
                        vals.push(v);
                        if t.get(j + 1).map(|x| x.as_str()) == Some("OR") && t.get(j + 2).is_some_and(|x| unquote(x).is_some()) {
                            j += 2;
                        } else {
                            break;
                        }
                    }
                    if !vals.is_empty() {
                        out.push(Test { field: w.clone(), values: vals });
                        i = j + 1;
                        continue;
                    }
                }
            }
            i += 1;
        }
        out
    }

    fn current(&self) -> Vec<Test> {
        self.stack.iter().flatten().cloned().collect()
    }

    fn note_uses(&mut self, c: &Cst) {
        let mut ids = vec![];
        c.find_all("generalIdentifier", &mut ids);
        let tests = self.current();
        for i in ids {
            if let Some(n) = ident(i) {
                self.facts.uses.push(Use { item: n, tests: tests.clone() });
            }
        }
    }

    fn walk(&mut self, c: &Cst) {
        match c.rule() {
            // A section or paragraph header (the statements follow as siblings).
            Some("sectionOrParagraph") | Some("paragraph") | Some("procedureSectionHeader") => {
                self.paragraph = c.kids().first().map(|p| p.text().to_ascii_uppercase()).unwrap_or_default();
                self.moved_here.clear();
                return;
            }
            Some("ifStatement") => {
                let tests = c.find("condition").map(|x| self.tests(x)).unwrap_or_default();
                for k in c.kids() {
                    match k.rule() {
                        Some("ifThen") => {
                            self.stack.push(tests.clone());
                            self.walk(k);
                            self.stack.pop();
                        }
                        Some("ifElse") => self.walk(k),
                        _ => {}
                    }
                }
                return;
            }
            Some("evaluateStatement") => {
                let subject = c.find("evaluateSelect").map(|s| s.texts().iter().map(|x| x.to_ascii_uppercase()).collect::<Vec<_>>()).unwrap_or_default();
                for ph in c.kids().iter().filter(|k| k.is("evaluateWhenPhrase")) {
                    let mut tests = vec![];
                    for w in ph.kids().iter().filter(|k| k.is("evaluateWhen")) {
                        let vt: Vec<String> = w.find("evaluateCondition").map(|x| x.texts()).unwrap_or_default();
                        if subject.len() == 1 && subject[0] != "TRUE" {
                            if let Some(v) = vt.first().and_then(|x| unquote(x).or_else(|| x.parse::<f64>().ok().map(|_| x.clone()))).filter(|_| vt.len() == 1)
                            {
                                match tests.iter_mut().find(|t: &&mut Test| t.field == subject[0]) {
                                    Some(t) => t.values.push(v),
                                    None => tests.push(Test { field: subject[0].clone(), values: vec![v] }),
                                }
                            }
                        } else if subject.first().map(|s| s.as_str()) == Some("TRUE")
                            && let Some(cn) = w.find("evaluateCondition")
                        {
                            tests.extend(self.tests(cn));
                        }
                    }
                    self.stack.push(tests);
                    for k in ph.kids().iter().filter(|k| !k.is("evaluateWhen")) {
                        self.walk(k);
                    }
                    self.stack.pop();
                }
                for k in c.kids().iter().filter(|k| k.is("evaluateWhenOther")) {
                    self.walk(k);
                }
                return;
            }
            Some("moveStatement") => {
                self.note_uses(c);
                let lit = c.find("moveToSendingArea").and_then(|s| s.find("literal")).and_then(|l| unquote(&l.text()));
                if let Some(l) = lit
                    && let Some(r) = c.find("moveToStatement")
                {
                    let mut ids = vec![];
                    r.find_all("generalIdentifier", &mut ids);
                    // Receivers come after the sending literal.
                    for i in ids {
                        if let Some(n) = ident(i) {
                            self.moved_here.insert(n.clone(), l.clone());
                            self.moved_any.entry(n).or_default().insert(l.clone());
                        }
                    }
                }
                return;
            }
            Some("stringStatement") => {
                self.note_uses(c);
                let first = c.find("literal").and_then(|l| unquote(&l.text()));
                if let (Some(l), Some(into)) = (first, c.find("stringIntoPhrase").and_then(ident)) {
                    self.moved_here.insert(into.clone(), l.clone());
                    self.moved_any.entry(into).or_default().insert(l);
                }
                return;
            }
            Some("callStatement") => {
                self.note_uses(c);
                let target = c.kids().get(1).map(|t| t.text()).and_then(|t| unquote(&t)).unwrap_or_default().to_ascii_uppercase();
                if ["CBLTDLI", "AIBTDLI", "CEETDLI"].contains(&target.as_str()) {
                    self.dli_call(c);
                }
                return;
            }
            Some("statement") if !self.stack.is_empty() => self.note_uses(c),
            _ => {}
        }
        for k in c.kids() {
            self.walk(k);
        }
    }

    fn dli_call(&mut self, c: &Cst) {
        let params: Vec<&Cst> = c.all("callUsingParameter");
        let mut args: Vec<(String, usize)> = vec![];
        for p in params {
            let mut ids = vec![];
            p.find_all("generalIdentifier", &mut ids);
            for i in ids {
                let Some(n) = ident(i) else { continue };
                // Reference modification (start:length): the offset it adds.
                let t = i.texts();
                let off = t.iter().position(|x| x == "(").and_then(|k| t.get(k + 1)).and_then(|s| s.parse::<usize>().ok()).map_or(0, |s| s.saturating_sub(1));
                let off = if t.iter().any(|x| x == ":") { off } else { 0 };
                args.push((n, off));
            }
        }
        // A leading parameter count (a binary item, or a VALUE that is a number).
        if args.first().is_some_and(|(a, _)| self.item_value(a).is_some_and(|v| v.trim().parse::<i64>().is_ok()) || self.is_binary(a)) {
            args.remove(0);
        }
        let funcs: BTreeSet<String> =
            args.first().map(|(f, _)| self.values_of(f).into_iter().map(|v| v.trim().to_string()).filter(|v| !v.is_empty()).collect()).unwrap_or_default();
        let segment = if args.len() > 3 {
            let (ssa, _) = &args[args.len() - 1];
            self.values_of(ssa)
                .into_iter()
                .chain(self.segment_by_subfield(ssa))
                .map(|v| v.chars().take(8).collect::<String>().trim().trim_end_matches(['(', '*']).trim().to_string())
                .find(|s| !s.is_empty() && s.len() <= 8 && s.chars().all(|c| c.is_ascii_alphanumeric() || "#@$".contains(c)))
        } else {
            None
        };
        self.facts.calls.push(DliCall {
            paragraph: self.paragraph.clone(),
            line: c.line(),
            funcs,
            pcb: args.get(1).map(|a| a.0.clone()),
            io: args.get(2).cloned(),
            segment,
        });
    }

    fn is_binary(&self, name: &str) -> bool {
        self.records.iter().any(|r| r.find(name).is_some_and(|i| r.items[i].usage == super::data::Usage::Binary))
    }

    /// Values moved to the first 8 bytes of an SSA through a subordinate item.
    fn segment_by_subfield(&self, ssa: &str) -> Vec<String> {
        let mut out = vec![];
        for r in self.records {
            let Some(g) = r.find(ssa) else { continue };
            for (k, it) in r.items.iter().enumerate() {
                if k != g
                    && r.under(k, g)
                    && it.offset == r.items[g].offset
                    && it.len <= 8
                    && let Some(n) = &it.name
                {
                    let up = n.to_ascii_uppercase();
                    if let Some(v) = self.moved_here.get(&up) {
                        out.push(v.clone());
                    }
                    out.extend(self.moved_any.get(&up).into_iter().flatten().cloned());
                }
            }
        }
        out
    }
}

/// The facts of a program's PROCEDURE DIVISION.
pub fn analyze(tree: &Cst, records: &[Record]) -> ProcFacts {
    let mut conds = HashMap::new();
    for r in records {
        for it in &r.items {
            if let Some(n) = &it.name {
                for (c, v) in &it.conditions {
                    conds.insert(c.to_ascii_uppercase(), (n.to_ascii_uppercase(), v.clone()));
                }
            }
        }
    }
    let mut w =
        Walker { records, conds, moved_any: HashMap::new(), moved_here: HashMap::new(), paragraph: String::new(), stack: vec![], facts: ProcFacts::default() };
    // First pass: literals moved anywhere (for calls before the moves that feed them).
    if let Some(pd) = tree.find("procedureDivision") {
        w.walk(pd);
        let any = std::mem::take(&mut w.moved_any);
        w = Walker {
            records,
            conds: w.conds,
            moved_any: any,
            moved_here: HashMap::new(),
            paragraph: String::new(),
            stack: vec![],
            facts: ProcFacts::default(),
        };
        w.walk(pd);
    }
    w.facts
}
