// SPDX-License-Identifier: Apache-2.0
//! The semantic catalog: field-level meaning of the replica's segments, built by static
//! analysis of the COBOL programs that use them.
//!
//! * Binding: a DL/I call whose last SSA names segment S and whose I/O area is item A
//!   binds S to A's layout (A's subordinate items, shifted by A's offset and a reference
//!   modification), with the copybook A comes from.
//! * Types: PICTURE and USAGE give the encoding (zoned, packed, binary, characters) with
//!   scale and sign; 88-level condition names give value meanings (a derived field
//!   `FIELD:meaning` shows the name for the value).
//! * REDEFINES: a variant's fields apply when a discriminator field has given values,
//!   inferred from the conditions (IF, EVALUATE, 88-level names) under which programs use
//!   the variant's fields; a value claimed by two variants drops the rule. The rule is
//!   checked against the replica's data ([`SemanticCatalog::check`]).
//! * Usage: which programs read (GU, GN, GNP and their hold forms) and change (ISRT,
//!   REPL, DLET) each segment.

use crate::cobol::Program;
use crate::cobol::data::{Record, Usage, pic};
use crate::layout::{Cond, Derived, Enc, FieldLayout, SegLayout};
use crate::replica::{Layouts, SegUse};
use oliviadb_dli::dbd::Dbd;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

/// A discriminator rule of a REDEFINES variant.
#[derive(Debug, Clone, PartialEq)]
pub struct Discriminator {
    /// The item the variant redefines (or the redefined item itself, for its own rule).
    pub variant: String,
    pub field: String,
    pub values: Vec<String>,
    /// Uses of the variant's fields under a test of `field` (the evidence).
    pub evidence: usize,
    /// From [`SemanticCatalog::check`]: occurrences the rule selected, and how many of
    /// them hold valid data in the variant's numeric fields.
    pub checked: Option<(usize, usize)>,
}

#[derive(Debug, Clone)]
pub struct SegmentEntry {
    pub layout: SegLayout,
    /// Where the layout came from: program, record, copybook.
    pub source: String,
    /// The copybook's text when the record comes from one (kept with the layout in the
    /// registry, `spec/schema.md` 4.2).
    pub source_text: Option<String>,
    pub read_by: BTreeSet<String>,
    pub written_by: BTreeSet<String>,
    pub discriminators: Vec<Discriminator>,
}

#[derive(Debug, Clone, Default)]
pub struct SemanticCatalog {
    /// (DBD, segment) → entry.
    pub segments: BTreeMap<(String, String), SegmentEntry>,
    /// What the analysis could not decide.
    pub notes: Vec<String>,
}

const READS: [&str; 6] = ["GU", "GN", "GNP", "GHU", "GHN", "GHNP"];
const WRITES: [&str; 3] = ["ISRT", "REPL", "DLET"];

/// A literal as the field's decoded text shows it (trailing blanks off for characters,
/// numbers with the field's scale).
fn normal(enc: &Enc, v: &str) -> String {
    let u = v.to_ascii_uppercase();
    let fig = match u.as_str() {
        "SPACE" | "SPACES" => Some(""),
        "ZERO" | "ZEROS" | "ZEROES" => Some("0"),
        _ => None,
    };
    match enc {
        Enc::Char => fig.map(String::from).unwrap_or_else(|| v.trim_end().to_string()),
        Enc::Packed { scale, .. } | Enc::Zoned { scale, .. } | Enc::Binary { scale, .. } => {
            let t = fig.unwrap_or(v).trim();
            let (neg, t) = t.strip_prefix('-').map_or((false, t.trim_start_matches('+')), |r| (true, r));
            let (i, f) = t.split_once('.').unwrap_or((t, ""));
            if !i.chars().chain(f.chars()).all(|c| c.is_ascii_digit()) {
                return v.to_string();
            }
            let s = *scale as usize;
            let f = format!("{f:0<s$}");
            let i = i.trim_start_matches('0');
            let i = if i.is_empty() { "0" } else { i };
            let body = if s == 0 { i.to_string() } else { format!("{i}.{}", &f[..s]) };
            if neg && body.chars().any(|c| c.is_ascii_digit() && c != '0') { format!("-{body}") } else { body }
        }
        Enc::Hex => v.to_string(),
    }
}

fn enc_of(it: &crate::cobol::data::Item) -> Enc {
    let p = it.pic.as_deref().map(pic);
    let (scale, signed, numeric) = p.as_ref().map_or((0, false, false), |p| (p.scale, p.signed, p.numeric));
    match it.usage {
        Usage::Packed => Enc::Packed { scale, signed },
        Usage::Binary => Enc::Binary { scale, signed, native: it.native },
        Usage::Float | Usage::Double | Usage::Pointer | Usage::National => Enc::Hex,
        Usage::Display if numeric && (signed || !it.sign_separate) => {
            Enc::Zoned { scale, signed, leading: it.sign_leading && signed, separate: it.sign_separate }
        }
        Usage::Display => Enc::Char,
    }
}

/// The layout of the bytes `[base, base + len)` of record `r` under item `io`.
fn layout_from(r: &Record, io: usize, base: usize, len: usize, member: Option<&str>, prog: &str) -> (SegLayout, Vec<(usize, Vec<usize>)>) {
    let mut fields = vec![];
    // Variant groups: (redefined item, [redefining items]).
    let mut groups: Vec<(usize, Vec<usize>)> = vec![];
    let n = r.items.len();
    let has_kids = |k: usize| (k + 1..n).any(|j| r.items[j].parent == Some(k));
    let mut names: HashMap<String, usize> = HashMap::new();
    for k in 0..n {
        if k == io || !r.under(k, io) {
            continue;
        }
        let it = &r.items[k];
        if let Some(t) = &it.redefines
            && let Some(p) = it.parent
            && let Some(b) = (p + 1..k).find(|&j| r.items[j].parent == Some(p) && r.items[j].name.as_deref().is_some_and(|x| x.eq_ignore_ascii_case(t)))
        {
            match groups.iter_mut().find(|g| g.0 == b) {
                Some(g) => g.1.push(k),
                None => groups.push((b, vec![k])),
            }
        }
        let Some(name) = it.name.clone() else { continue };
        if has_kids(k) && it.conditions.is_empty() {
            continue;
        }
        // Inside an OCCURS: one field per occurrence (the nearest table only).
        let table = std::iter::successors(Some(k), |&x| r.items[x].parent).take_while(|&x| x != io).find(|&x| r.items[x].occurs > 1);
        let reps: Vec<(String, usize)> = match table {
            Some(t) if r.items[t].occurs <= 50 => (0..r.items[t].occurs).map(|o| (format!("{name}({})", o + 1), o * r.items[t].len)).collect(),
            Some(_) => continue,
            None => vec![(name.clone(), 0)],
        };
        let enc = if has_kids(k) { Enc::Char } else { enc_of(it) };
        for (fname, add) in reps {
            let off = it.offset + add;
            if off < base || off + it.len > base + len {
                continue;
            }
            let c = names.entry(fname.clone()).or_insert(0);
            *c += 1;
            let fname = if *c > 1 { format!("{fname}({})", r.items[it.parent.unwrap_or(0)].name.clone().unwrap_or_default()) } else { fname };
            let labels: Vec<(String, String)> =
                it.conditions.iter().flat_map(|(cn, vs)| vs.iter().map(move |v| (v.clone(), cn.clone()))).map(|(v, cn)| (normal(&enc, &v), cn)).collect();
            let mut desc = match &it.pic {
                Some(p) => format!(
                    "PIC {p}{}",
                    match it.usage {
                        Usage::Packed => " COMP-3",
                        Usage::Binary => " BINARY",
                        Usage::Float => " COMP-1",
                        Usage::Double => " COMP-2",
                        _ => "",
                    }
                ),
                None => "group".to_string(),
            };
            desc += &format!(
                "; {} of {}",
                r.items[io].name.clone().unwrap_or_default(),
                member.map_or_else(|| format!("program {prog}"), |m| format!("copybook {m}"))
            );
            fields.push(FieldLayout { name: fname, offset: off - base, len: it.len, enc, description: Some(desc), labels, cond: None });
        }
    }
    let derived = fields.iter().filter(|f| !f.labels.is_empty()).map(|f| Derived { name: format!("{}:meaning", f.name), from: f.name.clone() }).collect();
    (SegLayout { fields, derived, description: None }, groups)
}

impl SemanticCatalog {
    /// Build the catalog from analysed programs, for the segments of `dbds`.
    pub fn build(programs: &[Program], dbds: &[Arc<Dbd>]) -> SemanticCatalog {
        let mut cat = SemanticCatalog::default();
        let mut sizes: HashMap<(String, String), usize> = HashMap::new();
        for p in programs {
            for call in &p.facts.calls {
                let Some(seg) = &call.segment else {
                    if !call.funcs.is_empty() {
                        cat.notes.push(format!(
                            "{} line {}: {} without a segment name found",
                            p.name,
                            call.line,
                            call.funcs.iter().cloned().collect::<Vec<_>>().join("/")
                        ));
                    }
                    continue;
                };
                let owners: Vec<&Arc<Dbd>> = dbds.iter().filter(|d| d.segment(seg).is_some()).collect();
                // A segment of no database given is kept under an empty database name
                // (its length then comes from the I/O area).
                let dbd = match owners.as_slice() {
                    [d] => Some(*d),
                    [] => None,
                    _ => {
                        cat.notes.push(format!("{} line {}: segment {seg} is in several databases", p.name, call.line));
                        continue;
                    }
                };
                let key = (dbd.map(|d| d.name.clone()).unwrap_or_default(), seg.clone());
                let e = cat.segments.entry(key.clone()).or_insert_with(|| SegmentEntry {
                    layout: SegLayout::default(),
                    source: String::new(),
                    source_text: None,
                    read_by: BTreeSet::new(),
                    written_by: BTreeSet::new(),
                    discriminators: vec![],
                });
                if call.funcs.iter().any(|f| READS.contains(&f.as_str())) {
                    e.read_by.insert(p.name.clone());
                }
                if call.funcs.iter().any(|f| WRITES.contains(&f.as_str())) {
                    e.written_by.insert(p.name.clone());
                }
                // The layout: from the I/O area, the binding with the most fields wins.
                let Some((io, refoff)) = &call.io else { continue };
                let Some((r, i)) = p.record_of(io) else { continue };
                let base = r.items[i].offset + refoff;
                let len = match dbd {
                    Some(d) => d.segments[d.segment(seg).unwrap()].bytes,
                    None => r.items[i].len.saturating_sub(*refoff),
                };
                let member = p.member_of(r);
                let (mut lay, groups) = layout_from(r, i, base, len, member.as_deref(), &p.name);
                if lay.fields.len() <= sizes.get(&key).copied().unwrap_or(0) {
                    continue;
                }
                let disc = discriminators(p, r, i, &groups, &mut lay);
                sizes.insert(key, lay.fields.len());
                e.source_text = member.as_deref().and_then(|m| p.member_text(m)).map(String::from);
                e.source = format!("program {}, record {}{}", p.name, r.name().unwrap_or("?"), member.map(|m| format!(", copybook {m}")).unwrap_or_default());
                lay.description = Some(format!("layout from {}", e.source));
                e.layout = lay;
                e.discriminators = disc;
            }
        }
        cat
    }

    /// Layouts and usage for [`crate::replica::ReplicaSource::with_layouts`].
    pub fn layouts(&self) -> (Layouts, HashMap<(String, String), SegUse>) {
        let mut l = Layouts::new();
        let mut u = HashMap::new();
        for (k, e) in &self.segments {
            if !e.layout.fields.is_empty() {
                l.insert(k.clone(), e.layout.clone());
            }
            u.insert(k.clone(), SegUse { read_by: e.read_by.iter().cloned().collect(), written_by: e.written_by.iter().cloned().collect() });
        }
        (l, u)
    }

    /// Put the catalog's copybook layouts into the store's layout registry and bind each to
    /// the programs that write the segment: DL/I writes by those programs then record the
    /// copybook's layout with every version (`spec/schema.md` 4.3). Returns (DBD, segment,
    /// local number) per registered layout.
    pub fn register_layouts(&self, sys: &mut oliviadb_dli::System, rt: oliviadb_dli::Runtime) -> Result<Vec<(String, String, u32)>, String> {
        let mut out = vec![];
        for ((dbd, seg), e) in &self.segments {
            if e.layout.fields.is_empty() {
                continue;
            }
            let st = sys.store(dbd).map_err(|x| x.to_string())?;
            let Some(si) = st.dbd.segment(seg) else { continue };
            let len = st.dbd.segments[si].bytes;
            let json = e.layout.to_registry_json(dbd, seg, len, rt, Some(("copybook", &e.source, e.source_text.as_deref())))?;
            let n = sys.register_layout(dbd, &json).map_err(|x| x.to_string())?.number;
            for p in &e.written_by {
                sys.bind_layout(p, dbd, seg, n).map_err(|x| x.to_string())?;
            }
            out.push((dbd.clone(), seg.clone(), n));
        }
        Ok(out)
    }

    /// Check the discriminator rules against the replica's data: for each occurrence a
    /// rule selects, whether the variant's numeric fields hold valid values.
    pub fn check(&mut self, sys: &mut oliviadb_dli::System, rt: oliviadb_dli::Runtime) -> Result<(), String> {
        for ((dbd, seg), e) in self.segments.iter_mut() {
            if e.discriminators.is_empty() {
                continue;
            }
            let st = sys.store(dbd).map_err(|x| x.to_string())?;
            let Some(si) = st.dbd.segment(seg) else { continue };
            let db = sys.db_at(st.db_ix);
            let mut it = db.iter(u64::MAX);
            it.seek(&st.prefix()).map_err(|x| x.to_string())?;
            let mut counts = vec![(0usize, 0usize); e.discriminators.len()];
            let mut comps = vec![];
            while it.valid() && it.key().starts_with(&st.prefix()) {
                if st.split(it.key(), &mut comps) && comps.last().is_some_and(|c| c.ty == si) {
                    let v = st.data(it.value());
                    let data = &v[..st.data_len(si, v, rt.big_endian).min(v.len())];
                    let dec = |f: &FieldLayout| data.get(f.offset..f.offset + f.len).map(|b| crate::layout::decode(f, b, rt));
                    for (n, d) in e.discriminators.iter().enumerate() {
                        let Some(df) = e.layout.field(&d.field) else { continue };
                        if !dec(df).is_some_and(|x| d.values.contains(&x)) {
                            continue;
                        }
                        counts[n].0 += 1;
                        let numeric_ok = e
                            .layout
                            .fields
                            .iter()
                            .filter(|f| f.cond.as_ref().is_some_and(|c| c.field == d.field && c.values == d.values))
                            .filter(|f| !matches!(f.enc, Enc::Char | Enc::Hex))
                            .all(|f| dec(f).is_some_and(|x| !x.starts_with("x:")));
                        if numeric_ok {
                            counts[n].1 += 1;
                        }
                    }
                }
                it.next().map_err(|x| x.to_string())?;
            }
            for (d, c) in e.discriminators.iter_mut().zip(counts) {
                d.checked = Some(c);
            }
        }
        Ok(())
    }
}

/// Infer discriminator rules for the variant groups of a record and set the conditions of
/// the variants' fields in `lay`.
fn discriminators(p: &Program, r: &Record, io: usize, groups: &[(usize, Vec<usize>)], lay: &mut SegLayout) -> Vec<Discriminator> {
    let mut out = vec![];
    let up = |k: usize| r.items[k].name.clone().unwrap_or_default().to_ascii_uppercase();
    for (base, reds) in groups {
        let variants: Vec<usize> = std::iter::once(*base).chain(reds.iter().copied()).collect();
        let in_group = |k: usize| variants.iter().any(|&v| r.under(k, v));
        // Votes: variant → field → (values, uses).
        let mut votes: Vec<HashMap<String, (BTreeSet<String>, usize)>> = vec![HashMap::new(); variants.len()];
        for u in &p.facts.uses {
            let Some(k) = r.find(&u.item) else { continue };
            let Some(vi) = variants.iter().position(|&v| r.under(k, v)) else { continue };
            for t in &u.tests {
                let Some(fk) = r.find(&t.field) else { continue };
                if in_group(fk) || !r.under(fk, io) {
                    continue;
                }
                let e = votes[vi].entry(t.field.clone()).or_default();
                e.0.extend(t.values.iter().cloned());
                e.1 += 1;
            }
        }
        let mut rules: Vec<Option<Discriminator>> = votes
            .iter()
            .enumerate()
            .map(|(vi, m)| {
                m.iter().max_by_key(|(f, (_, n))| (*n, std::cmp::Reverse((*f).clone()))).map(|(f, (vals, n))| Discriminator {
                    variant: up(variants[vi]),
                    field: f.clone(),
                    values: vals.iter().cloned().collect(),
                    evidence: *n,
                    checked: None,
                })
            })
            .collect();
        // A value claimed by two variants on the same field: neither rule holds.
        for a in 0..rules.len() {
            for b in a + 1..rules.len() {
                if let (Some(x), Some(y)) = (&rules[a], &rules[b])
                    && x.field == y.field
                    && x.values.iter().any(|v| y.values.contains(v))
                {
                    rules[a] = None;
                    rules[b] = None;
                }
            }
        }
        for (vi, rule) in rules.into_iter().enumerate() {
            let Some(mut rule) = rule else { continue };
            // Values as the discriminator field decodes them.
            if let Some(df) = lay.field(&rule.field).cloned() {
                rule.values = rule.values.iter().map(|v| normal(&df.enc, v)).collect();
            } else {
                continue;
            }
            let cond = Cond { field: rule.field.clone(), values: rule.values.clone() };
            let v = variants[vi];
            for k in 0..r.items.len() {
                if r.under(k, v)
                    && let Some(n) = &r.items[k].name
                {
                    for f in lay.fields.iter_mut().filter(|f| f.name == *n || f.name.starts_with(&format!("{n}("))) {
                        f.cond = Some(cond.clone());
                    }
                }
            }
            out.push(rule);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literals_as_decoded() {
        assert_eq!(normal(&Enc::Char, "C "), "C");
        assert_eq!(normal(&Enc::Zoned { scale: 0, signed: false, leading: false, separate: false }, "01"), "1");
        assert_eq!(normal(&Enc::Packed { scale: 2, signed: true }, "-1.5"), "-1.50");
        assert_eq!(normal(&Enc::Zoned { scale: 0, signed: false, leading: false, separate: false }, "ZERO"), "0");
        assert_eq!(normal(&Enc::Char, "SPACES"), "");
    }
}
