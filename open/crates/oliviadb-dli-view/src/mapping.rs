// SPDX-License-Identifier: Apache-2.0
//! The segment mapping of an IMS estate: for every segment of its DBDs the layout of the data
//! (from the DBD's FIELD statements and, when the segment's I/O area is described by a COBOL
//! copybook, from the copybook), and for every PSB the segments its PCBs are sensitive to with
//! the operations their PROCOPT allows. `oliviadb codegen java` turns it into Java; a server
//! reads the same document (`dli.mapping`) to answer with every field of a segment, not only
//! its key (`docs/dli-codegen-java.md` has the schema).
//!
//! * Copybook layout: PICTURE and USAGE give the encoding (the rules of [`crate::layout`]),
//!   OCCURS gives one field per occurrence (`NAME(1)` ...), 88-level condition names give value
//!   labels, a REDEFINES variant is mapped only when the map file says which field selects it
//!   (`when`) or tells that it is ignored; anything else is refused naming the item.
//! * PROCOPT letters: see [`operations`] (`G`, `R`, `I`, `D`, `A`, `GO`, `L` and `P` are defined; `E`, `N` and
//!   `T` change nothing; `K`, and `O` without `G`, are refused naming the letter).

use crate::cobol::data::{Item, Record, Usage, pic};
use crate::cobol::text;
use crate::layout::{Cond, Enc, FieldLayout, SegLayout};
use oliviadb_dli::dbd::Dbd;
use oliviadb_dli::psb::Psb;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::Path;

/// The schema name written to the mapping JSON.
pub const SCHEMA: &str = "oliviadb-dli-mapping/1";

/// Most occurrences of a table that are mapped one by one.
pub const MAX_OCCURS: usize = 100;

#[derive(Debug, Clone, PartialEq)]
pub struct FieldMap {
    /// The name of the field: the copybook item (`PA-ACCT-ID`, `PA-ACCOUNT-STATUS(2)`) or the
    /// DBD FIELD name.
    pub name: String,
    /// The DBD FIELD that covers exactly these bytes (the key `ACCNTID` of `PA-ACCT-ID`).
    pub dbd_name: Option<String>,
    pub offset: usize,
    pub length: usize,
    pub enc: Enc,
    /// From a copybook (else from the DBD).
    pub copybook: bool,
    pub when: Option<Cond>,
    /// 88-level meanings: (value, condition name).
    pub labels: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SegMap {
    pub name: String,
    pub parent: Option<String>,
    pub bytes: usize,
    /// The DBD's sequence field.
    pub key: Option<String>,
    pub unique: bool,
    /// The copybook member and the record of it that describes the I/O area.
    pub copybook: Option<(String, String)>,
    /// The copybook record's length (less than `bytes` for a shorter copybook the map file allows);
    /// `None` without a copybook, and in a mapping made before 0.6.7 where the lengths agree.
    pub record_bytes: Option<usize>,
    pub fields: Vec<FieldMap>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DbMap {
    pub dbd: String,
    pub segments: Vec<SegMap>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SenMap {
    pub name: String,
    pub procopt: String,
    pub operations: Vec<String>,
    pub fields: Vec<String>,
    /// Where each of `fields` is in the I/O area (SENFLD START=, 0-based). Not in the JSON.
    pub starts: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PcbMap {
    pub dbd: String,
    pub procopt: String,
    pub segments: Vec<SenMap>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PsbMap {
    pub name: String,
    pub lang: String,
    pub pcbs: Vec<PcbMap>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Mapping {
    pub databases: Vec<DbMap>,
    pub psbs: Vec<PsbMap>,
    /// What [`Mapping::build`] took with a warning; not part of the document.
    pub warnings: Vec<String>,
}

/// The operations a PROCOPT allows, in the order get, replace, insert, delete.
///
/// G reads; R and D include G; A is G, I, R and D; GO is G read without locks; L (load) inserts;
/// P allows path calls (command code D) and adds no operation of its own. K (key sensitivity)
/// and O without G are not defined here: they are refused, naming the letter, never guessed.
pub fn operations(procopt: &str) -> Result<Vec<String>, String> {
    let u = procopt.to_ascii_uppercase();
    let has = |c: char| u.contains(c);
    if has('K') {
        return Err(format!("PROCOPT={procopt}: the letter K (key sensitivity) is not defined; the segment's operations are not guessed"));
    }
    if has('O') && !has('G') {
        return Err(format!("PROCOPT={procopt}: the letter O without G is not defined; the segment's operations are not guessed"));
    }
    let all = has('A');
    let mut v = vec![];
    if all || has('G') || has('R') || has('D') {
        v.push("get");
    }
    if all || has('R') {
        v.push("replace");
    }
    if all || has('I') || has('L') {
        v.push("insert");
    }
    if all || has('D') {
        v.push("delete");
    }
    Ok(v.into_iter().map(String::from).collect())
}

/// A rule of the copybook map file for one segment.
#[derive(Debug, Clone, Default)]
pub struct SegRule {
    pub copybook: Option<String>,
    /// The 01 record to use when the copybook holds several.
    pub record: Option<String>,
    /// Redefining item to the field and values that select it.
    pub when: BTreeMap<String, Cond>,
    /// Items (and what is under them) that are not mapped.
    pub ignore: Vec<String>,
    /// The copybook is allowed to be shorter than the segment.
    pub shorter: bool,
    /// Which compiler's slack bytes a table has, where they differ: `ibm` or `gnucobol`.
    pub slack: Option<String>,
}

/// Where the copybooks are and which segment each describes: the rules of the map file, else
/// a member named like the segment.
#[derive(Debug, Default)]
pub struct CopySource {
    pub dirs: Vec<std::path::PathBuf>,
    /// Keyed `SEGMENT` or `DBD.SEGMENT`.
    pub rules: BTreeMap<String, SegRule>,
}

const EXTENSIONS: [&str; 8] = ["", "cpy", "copy", "cbl", "cob", "cobol", "inc", "cpb"];

impl CopySource {
    /// The map file's JSON: `{"segments": {"PAUTSUM0": {"copybook": "CIPAUSMY", "record": "..",
    /// "when": {"ITEM": {"field": "F", "values": ["A"]}}, "ignore": ["ITEM"]}}}`.
    pub fn with_map(mut self, text: &str) -> Result<CopySource, String> {
        let v: Value = serde_json::from_str(text).map_err(|e| format!("copybook map: {e}"))?;
        let o = v.as_object().ok_or("copybook map: an object is required")?;
        for k in o.keys() {
            if k != "segments" {
                return Err(format!("copybook map: unknown member {k:?} (only \"segments\")"));
            }
        }
        for (seg, r) in v["segments"].as_object().ok_or("copybook map: \"segments\" is required")? {
            let ro = r.as_object().ok_or_else(|| format!("copybook map: segments.{seg}: an object is required"))?;
            let mut rule = SegRule::default();
            for (k, x) in ro {
                match k.as_str() {
                    "copybook" => rule.copybook = Some(x.as_str().ok_or_else(|| format!("copybook map: {seg}.copybook is a string"))?.to_string()),
                    "record" => rule.record = Some(x.as_str().ok_or_else(|| format!("copybook map: {seg}.record is a string"))?.to_ascii_uppercase()),
                    "shorter" => rule.shorter = x.as_bool().ok_or_else(|| format!("copybook map: {seg}.shorter is true or false"))?,
                    "slack" => {
                        rule.slack = Some(match x.as_str() {
                            Some(v @ ("ibm" | "gnucobol")) => v.to_string(),
                            _ => return Err(format!("copybook map: {seg}.slack is \"ibm\" or \"gnucobol\"")),
                        })
                    }
                    "ignore" => {
                        rule.ignore = x
                            .as_array()
                            .and_then(|a| a.iter().map(|s| s.as_str().map(|s| s.to_ascii_uppercase())).collect())
                            .ok_or_else(|| format!("copybook map: {seg}.ignore is a list of item names"))?
                    }
                    "when" => {
                        for (item, c) in x.as_object().ok_or_else(|| format!("copybook map: {seg}.when is an object"))? {
                            let field = c["field"].as_str().ok_or_else(|| format!("copybook map: {seg}.when.{item}.field is required"))?.to_ascii_uppercase();
                            let values = c["values"]
                                .as_array()
                                .and_then(|a| a.iter().map(|s| s.as_str().map(String::from)).collect())
                                .ok_or_else(|| format!("copybook map: {seg}.when.{item}.values is a list of strings"))?;
                            rule.when.insert(item.to_ascii_uppercase(), Cond { field, values });
                        }
                    }
                    other => return Err(format!("copybook map: segments.{seg}: unknown member {other:?}")),
                }
            }
            self.rules.insert(seg.to_ascii_uppercase(), rule);
        }
        Ok(self)
    }

    fn rule(&self, dbd: &str, seg: &str) -> Option<&SegRule> {
        self.rules.get(&format!("{dbd}.{seg}")).or_else(|| self.rules.get(seg))
    }

    fn member(&self, name: &str) -> Option<(String, String)> {
        for d in &self.dirs {
            let Ok(rd) = std::fs::read_dir(d) else { continue };
            let mut files: Vec<_> = rd.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.is_file()).collect();
            files.sort();
            for ext in EXTENSIONS {
                for f in &files {
                    let stem = f.file_stem().and_then(|s| s.to_str()).unwrap_or("");
                    let e = f.extension().and_then(|s| s.to_str()).unwrap_or("");
                    let full = f.file_name().and_then(|s| s.to_str()).unwrap_or("");
                    let hit = if ext.is_empty() { full.eq_ignore_ascii_case(name) } else { stem.eq_ignore_ascii_case(name) && e.eq_ignore_ascii_case(ext) };
                    if hit && let Ok(t) = std::fs::read_to_string(f) {
                        return Some((full.to_string(), t));
                    }
                }
            }
        }
        None
    }
}

fn mapped_enc(it: &Item, has_kids: bool) -> Enc {
    if has_kids {
        return Enc::Char;
    }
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

/// The text of a value as the field's decoded text shows it (the form [`SegLayout::decode`]
/// gives), for the labels of 88-level names.
fn label_value(enc: &Enc, v: &str) -> String {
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

/// Whether a PCB of `psbs` may replace or insert segment `seg` of `dbd`.
fn writable(psbs: &[Psb], dbd: &str, seg: &str) -> Result<bool, String> {
    for p in psbs {
        for c in p.pcbs.iter().filter(|c| c.dbd == dbd) {
            for s in c.sensegs.iter().filter(|s| s.name == seg) {
                let ops = operations(s.procopt.as_deref().unwrap_or(&c.procopt))?;
                if ops.iter().any(|o| o == "replace" || o == "insert") {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

/// The first level number of a copybook (either reference format).
fn first_level(text: &str) -> Option<u8> {
    let reduced = text::expand(text, &|_| None).text;
    reduced.split_whitespace().next()?.trim_end_matches('.').parse().ok()
}

/// The fields of the copybook `member` for segment `seg`: leaf items, one per OCCURS
/// occurrence, with the REDEFINES variants that `rule` maps.
fn copybook_fields(
    seg: &str,
    member: &str,
    body: &str,
    rule: Option<&SegRule>,
    dirs_member: &dyn Fn(&str) -> Option<String>,
    writes: bool,
    warnings: &mut Vec<String>,
) -> Result<(String, usize, Vec<FieldMap>), String> {
    // A level-77 entry is a record of its own, not an item that needs a level-01 entry above it.
    let wrap = first_level(body).is_none_or(|l| l > 1 && l != 77);
    let stem = member.rsplit_once('.').map_or(member, |(s, _)| s);
    let src = format!("{}       COPY {stem}.\n", if wrap { "       01  OLV-REC.\n" } else { "" });
    let text_of = |n: &str| if n.eq_ignore_ascii_case(stem) || n.eq_ignore_ascii_case(member) { Some(body.to_string()) } else { dirs_member(n) };
    let ex = text::expand(&src, &text_of);
    if !ex.missing.is_empty() {
        return Err(format!("{seg}: copybook {member}: COPY member(s) not found: {}", ex.missing.join(", ")));
    }
    if !ex.errors.is_empty() {
        return Err(format!("{seg}: copybook {member}: {}", ex.errors.join("; ")));
    }
    let records = crate::cobol::copybook::records(&ex.text).map_err(|e| format!("{seg}: copybook {member}: {e}"))?;
    let r: &Record = match (&rule.and_then(|r| r.record.clone()), records.as_slice()) {
        (_, []) => return Err(format!("{seg}: copybook {member}: no data description entries")),
        (Some(n), rs) => {
            rs.iter().find(|r| r.name().is_some_and(|x| x.eq_ignore_ascii_case(n))).ok_or_else(|| format!("{seg}: copybook {member}: no record {n}"))?
        }
        (None, [one]) => one,
        (None, all) if all.iter().filter(|r| r.items[0].level != 77).count() == 1 => all.iter().find(|r| r.items[0].level != 77).unwrap(),
        (None, all) => {
            let many: Vec<&Record> = all.iter().filter(|r| r.items[0].level != 77).collect();
            let names: Vec<&str> = many.iter().filter_map(|r| r.name()).collect();
            return Err(format!(
                "{seg}: copybook {member} holds {} level-01 records ({}): name the one that is the segment's I/O area (\"record\" in the copybook map)",
                many.len(),
                names.join(", ")
            ));
        }
    };
    let r = &with_slack(r, seg, rule).map_err(|e| format!("{seg}: copybook {member}: {e}"))?;
    warnings.extend(r.warnings.iter().map(|w| format!("{seg}: copybook {member} {w}")));
    let n = r.items.len();
    let has_kids = |k: usize| (k + 1..n).any(|j| r.items[j].parent == Some(k));
    let ignored = |k: usize| rule.is_some_and(|ru| (0..n).any(|a| r.under(k, a) && r.items[a].name.as_ref().is_some_and(|x| ru.ignore.contains(x))));
    // What follows an OCCURS DEPENDING ON table has no fixed place, whatever "ignore" says.
    for (i, it) in r.items.iter().enumerate().filter(|(_, x)| x.depending) {
        if r.items.iter().enumerate().any(|(k, x)| k != i && !r.under(k, i) && x.offset >= it.offset + it.len * it.occurs) {
            let nm = it.name.as_deref().unwrap_or("FILLER");
            return Err(format!(
                "{seg}: copybook {member} line {}: {nm}: items after an OCCURS DEPENDING ON table (their place varies) are not mapped",
                it.line
            ));
        }
    }
    // The variant (redefining item) an item is under, and the redefined item's name.
    let mut out: Vec<FieldMap> = vec![];
    let mut used_when: Vec<String> = vec![];
    for k in 1..n {
        let it = &r.items[k];
        // Refusals first: what is not mapped fails naming the item.
        if ignored(k) {
            continue;
        }
        let nm = it.name.clone().unwrap_or_else(|| "FILLER".into());
        if it.depending {
            return Err(format!(
                "{seg}: copybook {member} line {}: {nm} OCCURS DEPENDING ON is not mapped (its length is the segment's, not the item's)",
                it.line
            ));
        }
        if it.pic.as_deref().map(pic).is_some_and(|p| p.numeric && it.pic.as_deref().is_some_and(|x| x.to_ascii_uppercase().contains('P'))) {
            return Err(format!("{seg}: copybook {member} line {}: {nm}: PICTURE P (a scaling position) is not mapped", it.line));
        }
        if r.justified.contains(&k) {
            let what = format!("{seg}: copybook {member} line {}: {nm} is JUSTIFIED: a value written through the mapping is left-aligned", it.line);
            if writes {
                return Err(format!("{what}, and a PCB allows writing the segment (ignore the item in the copybook map, or give the PCB PROCOPT=G)"));
            }
            warnings.push(what);
        }
        if it.usage == Usage::Pointer || it.usage == Usage::National {
            if it.name.is_some() && !has_kids(k) {
                return Err(format!("{seg}: copybook {member} line {}: {nm}: USAGE POINTER/INDEX/NATIONAL is not mapped", it.line));
            }
            continue;
        }
        // REDEFINES: the variant's fields need a rule.
        let variant_of: Option<usize> =
            std::iter::successors(Some(k), |&x| r.items[x].parent).take_while(|&x| x != 0).find(|&x| r.items[x].redefines.is_some());
        let mut cond: Option<Cond> = None;
        if let Some(v) = variant_of {
            let vn = r.items[v].name.clone().unwrap_or_default();
            match rule.and_then(|ru| ru.when.get(&vn)) {
                Some(c) => {
                    cond = Some(c.clone());
                    if !used_when.contains(&vn) {
                        used_when.push(vn);
                    }
                }
                None => {
                    return Err(format!(
                        "{seg}: copybook {member} line {}: {nm} is under {vn}, which REDEFINES {}: say which field selects it (\"when\") or ignore it (\"ignore\") in the copybook map",
                        r.items[v].line,
                        r.items[v].redefines.clone().unwrap_or_default()
                    ));
                }
            }
        }
        let Some(name) = it.name.clone() else { continue };
        if has_kids(k) && it.conditions.is_empty() {
            continue;
        }
        let tables: Vec<usize> = std::iter::successors(Some(k), |&x| r.items[x].parent).take_while(|&x| x != 0).filter(|&x| r.items[x].occurs > 1).collect();
        if tables.len() > 1 {
            return Err(format!("{seg}: copybook {member} line {}: {name} is in nested OCCURS tables, which are not mapped", it.line));
        }
        let reps: Vec<(String, usize)> = match tables.first() {
            Some(&t) if r.items[t].occurs > MAX_OCCURS => {
                return Err(format!(
                    "{seg}: copybook {member} line {}: {name} is in a table of {} occurrences (the most mapped is {MAX_OCCURS})",
                    it.line, r.items[t].occurs
                ));
            }
            Some(&t) => (0..r.items[t].occurs).map(|o| (format!("{name}({})", o + 1), o * r.items[t].len)).collect(),
            None => vec![(name.clone(), 0)],
        };
        let kids = has_kids(k);
        let enc = mapped_enc(it, kids);
        let labels: Vec<(String, String)> = it.conditions.iter().flat_map(|(cn, vs)| vs.iter().map(move |v| (label_value(&enc, v), cn.clone()))).collect();
        for (fname, add) in reps {
            if kids {
                continue;
            }
            if out.iter().any(|f| f.name == fname) {
                return Err(format!("{seg}: copybook {member} line {}: the name {fname} is used twice (qualify it in the copybook)", it.line));
            }
            out.push(FieldMap {
                name: fname,
                dbd_name: None,
                offset: it.offset + add,
                length: it.len,
                enc,
                copybook: true,
                when: cond.clone(),
                labels: labels.clone(),
            });
        }
    }
    if let Some(ru) = rule {
        for k in ru.when.keys() {
            if !used_when.contains(k) {
                return Err(format!("{seg}: copybook map: \"when\" names {k}, which is not a REDEFINES item of {member}"));
            }
        }
        // A rule's discriminator must be a mapped field.
        for (k, c) in &ru.when {
            if !out.iter().any(|f| f.name == c.field && f.when.is_none()) {
                return Err(format!("{seg}: copybook map: the field {} that selects {k} is not a mapped field of {member}", c.field));
            }
        }
    }
    Ok((if wrap { String::new() } else { r.name().unwrap_or("").to_string() }, r.items[0].len, out))
}

/// The record laid out by the compiler the copybook map names, where a SYNCHRONIZED table is
/// laid out differently by IBM (the record as read) and GnuCOBOL (`Record::gnucobol`).
fn with_slack(r: &Record, seg: &str, rule: Option<&SegRule>) -> Result<Record, String> {
    let mut out = r.clone();
    let Some(gnu) = &r.gnucobol else { return Ok(out) };
    let named = |i: usize| r.items[i].name.as_deref().unwrap_or("FILLER");
    let entry = |v: &str| format!(r#"copybooks.json in a copybook directory, or the file of --copybook-map: {{"segments": {{"{seg}": {{"slack": "{v}"}}}}}}"#);
    match rule.and_then(|x| x.slack.as_deref()) {
        Some("ibm") => Ok(out),
        _ if gnu.is_empty() => Err(format!(
            "record {}: a table with SYNCHRONIZED items and a group inside needs padding, where GnuCOBOL's slack bytes are not known; if IBM COBOL programs wrote the data, say so in the copybook map ({}); for data of GnuCOBOL programs this record cannot be mapped",
            named(0),
            entry("ibm")
        )),
        Some(_) => {
            for (it, (offset, len)) in out.items.iter_mut().zip(gnu) {
                (it.offset, it.len) = (*offset, *len);
            }
            Ok(out)
        }
        None => {
            let (i, (offset, len)) = gnu
                .iter()
                .enumerate()
                .find(|&(i, g)| (i == 0 || r.items[i].name.is_some()) && (r.items[i].offset, r.items[i].len) != *g)
                .map(|(i, g)| (i, *g))
                .ok_or("no difference")?;
            let it = &r.items[i];
            let nm = if it.occurs > 1 || i == 0 { named(i).to_string() } else { format!("{}(1)", named(i)) };
            Err(format!(
                "{nm}: the slack bytes of the SYNCHRONIZED table differ: offset {}, length {} with IBM COBOL (Language Reference, \"Slack bytes within records\"), offset {offset}, length {len} with GnuCOBOL. Add to the copybook map ({}): \"ibm\" if IBM COBOL programs wrote the data, \"gnucobol\" if GnuCOBOL programs did",
                it.offset,
                it.len,
                entry("ibm")
            ))
        }
    }
}

fn dbd_enc(t: u8) -> Enc {
    match t {
        b'P' => Enc::Packed { scale: 0, signed: true },
        b'Z' => Enc::Zoned { scale: 0, signed: true, leading: false, separate: false },
        b'H' | b'F' => Enc::Binary { scale: 0, signed: true, native: false },
        b'X' => Enc::Hex,
        _ => Enc::Char,
    }
}

impl Mapping {
    /// The mapping of `dbds` and `psbs`; a segment's copybook is found by `src` and read by
    /// `cobol::copybook` (no external parse service).
    pub fn build(dbds: &[Dbd], psbs: &[Psb], src: &CopySource) -> Result<Mapping, String> {
        let mut out = Mapping::default();
        let member = |n: &str| src.member(n).map(|(_, t)| t);
        for d in dbds {
            let mut segs = vec![];
            for s in &d.segments {
                let rule = src.rule(&d.name, &s.name);
                let named = rule.and_then(|r| r.copybook.clone());
                let found = match &named {
                    Some(n) => Some(src.member(n).ok_or_else(|| format!("{}.{}: copybook {n} not found in {}", d.name, s.name, dirs(&src.dirs)))?),
                    None => src.member(&s.name),
                };
                let mut fields: Vec<FieldMap> = vec![];
                let mut copybook = None;
                let mut record_bytes = None;
                if let Some((file, body)) = found {
                    let before = out.warnings.len();
                    let (rec, len, f) = copybook_fields(&s.name, &file, &body, rule, &member, writable(psbs, &d.name, &s.name)?, &mut out.warnings)?;
                    if len != s.bytes {
                        let both = format!("{}.{}: copybook {file} describes {len} bytes, the DBD's BYTES= is {}", d.name, s.name, s.bytes);
                        if len > s.bytes {
                            // The warnings on this copybook often say why the lengths differ (#895).
                            let why: String = out.warnings[before..].iter().map(|w| format!("\n  warning: {w}")).collect();
                            return Err(format!("{both}{why}"));
                        }
                        if !rule.is_some_and(|r| r.shorter) {
                            return Err(format!(
                                "{both}; if the rest of the segment is not described on purpose, set \"shorter\": true for it in the copybook map"
                            ));
                        }
                    }
                    record_bytes = Some(len);
                    copybook = Some((file, rec));
                    fields = f;
                }
                let key = s.seq_field().map(|f| f.name.clone());
                for f in s.fields.iter().filter(|f| !f.name.starts_with('/')) {
                    let enc = dbd_enc(f.ftype);
                    let cover = fields.iter_mut().find(|c| c.when.is_none() && c.offset == f.start && c.length == f.len && c.dbd_name.is_none());
                    match cover {
                        Some(c) => c.dbd_name = Some(f.name.clone()),
                        None => {
                            if let Some(c) = fields.iter().find(|c| c.name == f.name) {
                                return Err(format!(
                                    "{}.{}: the DBD FIELD {} and the copybook item of that name are not the same bytes ({}..{} and {}..{})",
                                    d.name,
                                    s.name,
                                    f.name,
                                    f.start,
                                    f.start + f.len,
                                    c.offset,
                                    c.offset + c.length
                                ));
                            }
                            // A key over a group of the copybook is bytes, not text.
                            let enc = if copybook.is_some() && Some(&f.name) == key.as_ref() && enc == Enc::Char { Enc::Hex } else { enc };
                            fields.push(FieldMap {
                                name: f.name.clone(),
                                dbd_name: None,
                                offset: f.start,
                                length: f.len,
                                enc,
                                copybook: false,
                                when: None,
                                labels: vec![],
                            });
                        }
                    }
                }
                fields.sort_by_key(|f| (f.offset, f.copybook, f.name.clone()));
                segs.push(SegMap {
                    name: s.name.clone(),
                    parent: s.parent.map(|p| d.segments[p].name.clone()),
                    bytes: s.bytes,
                    key,
                    unique: s.unique_key(),
                    copybook,
                    record_bytes,
                    fields,
                });
            }
            out.databases.push(DbMap { dbd: d.name.clone(), segments: segs });
        }
        for p in psbs {
            let mut pcbs = vec![];
            for pcb in &p.pcbs {
                if pcb.kind != oliviadb_dli::psb::PcbKind::Db {
                    continue;
                }
                let db = out
                    .databases
                    .iter()
                    .find(|d| d.dbd == pcb.dbd)
                    .ok_or_else(|| format!("PSB {}: PCB DBDNAME={} names no DBD of the library", p.name, pcb.dbd))?;
                let mut sensegs = vec![];
                for ss in &pcb.sensegs {
                    let seg = db
                        .segments
                        .iter()
                        .find(|s| s.name == ss.name)
                        .ok_or_else(|| format!("PSB {}: SENSEG NAME={} is not a segment of {}", p.name, ss.name, pcb.dbd))?;
                    let procopt = ss.procopt.clone().unwrap_or_else(|| pcb.procopt.clone());
                    let mut fields = vec![];
                    for f in &ss.senflds {
                        let hit = seg.fields.iter().find(|x| x.dbd_name.as_deref().unwrap_or(&x.name) == f.name || x.name == f.name);
                        fields.push(hit.map_or_else(|| f.name.clone(), |x| x.name.clone()));
                    }
                    sensegs.push(SenMap {
                        name: ss.name.clone(),
                        operations: operations(&procopt).map_err(|e| format!("PSB {}: SENSEG {}: {e}", p.name, ss.name))?,
                        procopt,
                        fields,
                        starts: ss.senflds.iter().map(|f| f.start).collect(),
                    });
                }
                pcbs.push(PcbMap { dbd: pcb.dbd.clone(), procopt: pcb.procopt.clone(), segments: sensegs });
            }
            out.psbs.push(PsbMap { name: p.name.clone(), lang: p.lang.clone(), pcbs });
        }
        Ok(out)
    }

    pub fn segment(&self, dbd: &str, seg: &str) -> Option<&SegMap> {
        self.databases.iter().find(|d| d.dbd == dbd)?.segments.iter().find(|s| s.name == seg)
    }

    pub fn to_json(&self) -> Value {
        let dbs: Vec<Value> = self
            .databases
            .iter()
            .map(|d| {
                let segs: Vec<Value> = d
                    .segments
                    .iter()
                    .map(|s| {
                        let mut o = Map::new();
                        o.insert("name".into(), json!(s.name));
                        o.insert("parent".into(), json!(s.parent));
                        o.insert("bytes".into(), json!(s.bytes));
                        o.insert("key".into(), json!(s.key));
                        o.insert("unique".into(), json!(s.unique));
                        o.insert("copybook".into(), s.copybook.as_ref().map_or(Value::Null, |(m, r)| json!({"member": m, "record": r})));
                        if let Some(n) = s.record_bytes {
                            o.insert("record_bytes".into(), json!(n));
                        }
                        o.insert("fields".into(), Value::Array(s.fields.iter().map(field_json).collect()));
                        Value::Object(o)
                    })
                    .collect();
                json!({"dbd": d.dbd, "segments": segs})
            })
            .collect();
        let psbs: Vec<Value> = self
            .psbs
            .iter()
            .map(|p| {
                let pcbs: Vec<Value> = p
                    .pcbs
                    .iter()
                    .map(|c| {
                        let segs: Vec<Value> =
                            c.segments.iter().map(|s| json!({"name": s.name, "procopt": s.procopt, "operations": s.operations, "fields": s.fields})).collect();
                        json!({"dbd": c.dbd, "procopt": c.procopt, "segments": segs})
                    })
                    .collect();
                json!({"name": p.name, "lang": p.lang, "pcbs": pcbs})
            })
            .collect();
        json!({"schema": SCHEMA, "databases": dbs, "psbs": psbs})
    }

    /// Read a mapping document back (what `oliviadb codegen java --emit-json` wrote).
    pub fn from_json(text: &str) -> Result<Mapping, String> {
        let v: Value = serde_json::from_str(text).map_err(|e| format!("mapping: {e}"))?;
        if v["schema"] != SCHEMA {
            return Err(format!("mapping: schema is {}, expected {SCHEMA:?}", v["schema"]));
        }
        let s = |x: &Value, what: &str| x.as_str().map(String::from).ok_or_else(|| format!("mapping: {what} is a string"));
        let n = |x: &Value, what: &str| x.as_u64().map(|n| n as usize).ok_or_else(|| format!("mapping: {what} is a number"));
        let arr = |x: &Value, what: &str| x.as_array().cloned().ok_or_else(|| format!("mapping: {what} is a list"));
        let mut m = Mapping::default();
        for d in arr(&v["databases"], "databases")? {
            let dbd = s(&d["dbd"], "dbd")?;
            let mut segs = vec![];
            for g in arr(&d["segments"], "segments")? {
                let name = s(&g["name"], "segment name")?;
                let mut fields = vec![];
                for f in arr(&g["fields"], "fields")? {
                    let enc = match f["encoding"].as_str() {
                        Some("char") => Enc::Char,
                        Some("hex") => Enc::Hex,
                        Some(k @ ("packed" | "zoned" | "binary")) => {
                            let scale = f["scale"].as_u64().unwrap_or(0) as u8;
                            let signed = f["signed"].as_bool().unwrap_or(true);
                            match k {
                                "packed" => Enc::Packed { scale, signed },
                                "zoned" => Enc::Zoned {
                                    scale,
                                    signed,
                                    leading: f["sign_leading"].as_bool().unwrap_or(false),
                                    separate: f["sign_separate"].as_bool().unwrap_or(false),
                                },
                                _ => Enc::Binary { scale, signed, native: f["native"].as_bool().unwrap_or(false) },
                            }
                        }
                        e => return Err(format!("mapping: {dbd}.{name}: encoding {e:?}")),
                    };
                    let when = match &f["when"] {
                        Value::Null => None,
                        w => Some(Cond {
                            field: s(&w["field"], "when.field")?,
                            values: arr(&w["values"], "when.values")?.iter().filter_map(|x| x.as_str().map(String::from)).collect(),
                        }),
                    };
                    fields.push(FieldMap {
                        name: s(&f["name"], "field name")?,
                        dbd_name: f["dbd_name"].as_str().map(String::from),
                        offset: n(&f["offset"], "offset")?,
                        length: n(&f["length"], "length")?,
                        enc,
                        copybook: f["origin"] == "copybook",
                        when,
                        labels: f["labels"]
                            .as_array()
                            .map(|a| a.iter().filter_map(|l| Some((l[0].as_str()?.to_string(), l[1].as_str()?.to_string()))).collect())
                            .unwrap_or_default(),
                    });
                }
                segs.push(SegMap {
                    name,
                    parent: g["parent"].as_str().map(String::from),
                    bytes: n(&g["bytes"], "bytes")?,
                    key: g["key"].as_str().map(String::from),
                    unique: g["unique"].as_bool().unwrap_or(false),
                    copybook: g["copybook"]
                        .as_object()
                        .map(|c| (c["member"].as_str().unwrap_or("").to_string(), c["record"].as_str().unwrap_or("").to_string())),
                    record_bytes: g["record_bytes"].as_u64().map(|n| n as usize),
                    fields,
                });
            }
            m.databases.push(DbMap { dbd, segments: segs });
        }
        for p in arr(&v["psbs"], "psbs")? {
            let mut pcbs = vec![];
            for c in arr(&p["pcbs"], "pcbs")? {
                let mut segments = vec![];
                for g in arr(&c["segments"], "pcb segments")? {
                    segments.push(SenMap {
                        name: s(&g["name"], "sensitive segment")?,
                        procopt: s(&g["procopt"], "procopt")?,
                        operations: arr(&g["operations"], "operations")?.iter().filter_map(|x| x.as_str().map(String::from)).collect(),
                        fields: arr(&g["fields"], "fields")?.iter().filter_map(|x| x.as_str().map(String::from)).collect(),
                        starts: vec![],
                    });
                }
                pcbs.push(PcbMap { dbd: s(&c["dbd"], "pcb dbd")?, procopt: s(&c["procopt"], "pcb procopt")?, segments });
            }
            m.psbs.push(PsbMap { name: s(&p["name"], "psb name")?, lang: s(&p["lang"], "lang")?, pcbs });
        }
        Ok(m)
    }
}

fn dirs(d: &[std::path::PathBuf]) -> String {
    d.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ")
}

fn field_json(f: &FieldMap) -> Value {
    let (kind, scale, signed) = match f.enc {
        Enc::Char => ("char", None, None),
        Enc::Hex => ("hex", None, None),
        Enc::Packed { scale, signed } => ("packed", Some(scale), Some(signed)),
        Enc::Zoned { scale, signed, .. } => ("zoned", Some(scale), Some(signed)),
        Enc::Binary { scale, signed, .. } => ("binary", Some(scale), Some(signed)),
    };
    let mut o = Map::new();
    o.insert("name".into(), json!(f.name));
    o.insert("dbd_name".into(), json!(f.dbd_name));
    o.insert("origin".into(), json!(if f.copybook { "copybook" } else { "dbd" }));
    o.insert("offset".into(), json!(f.offset));
    o.insert("length".into(), json!(f.length));
    o.insert("encoding".into(), json!(kind));
    if let Some(s) = scale {
        o.insert("scale".into(), json!(s));
    }
    if let Some(s) = signed {
        o.insert("signed".into(), json!(s));
    }
    o.insert("when".into(), f.when.as_ref().map_or(Value::Null, |c| json!({"field": c.field, "values": c.values})));
    // Written only when set, so a mapping without them is as before.
    if let Enc::Zoned { leading: true, .. } = f.enc {
        o.insert("sign_leading".into(), json!(true));
    }
    if let Enc::Zoned { separate: true, .. } = f.enc {
        o.insert("sign_separate".into(), json!(true));
    }
    if let Enc::Binary { native: true, .. } = f.enc {
        o.insert("native".into(), json!(true));
    }
    o.insert("labels".into(), json!(f.labels.iter().map(|(v, n)| json!([v, n])).collect::<Vec<_>>()));
    Value::Object(o)
}

/// The layout a server reads a segment with: every field of the mapping that applies to every
/// record (a REDEFINES variant's fields, which apply under a condition, are not in it), named
/// as the copybook names it and, where a DBD FIELD covers the same bytes, also under the DBD's
/// name.
pub fn seg_layout(s: &SegMap) -> SegLayout {
    layout(s, false)
}

/// [`seg_layout`] with the fields of the REDEFINES variants, each carrying its condition
/// (`cond`: the discriminator field and the values that select the variant).
pub fn seg_layout_with_variants(s: &SegMap) -> SegLayout {
    layout(s, true)
}

fn layout(s: &SegMap, variants: bool) -> SegLayout {
    let mut fields = vec![];
    for f in s.fields.iter().filter(|f| variants || f.when.is_none()) {
        let lay = |name: &str| FieldLayout {
            name: name.to_string(),
            offset: f.offset,
            len: f.length,
            enc: f.enc,
            description: None,
            labels: f.labels.clone(),
            cond: f.when.clone(),
        };
        fields.push(lay(&f.name));
        if let Some(d) = &f.dbd_name
            && *d != f.name
        {
            fields.push(lay(d));
        }
    }
    SegLayout { fields, derived: vec![], description: None }
}

/// Read a copybook map file next to `dir`: `DIR/copybooks.json` when it exists.
pub fn read_map(dir: &Path) -> Result<Option<String>, String> {
    let p = dir.join("copybooks.json");
    if p.is_file() { std::fs::read_to_string(&p).map(Some).map_err(|e| format!("{}: {e}", p.display())) } else { Ok(None) }
}

#[cfg(test)]
mod procopt_tests {
    use super::operations;

    fn ops(p: &str) -> Vec<String> {
        operations(p).unwrap()
    }

    #[test]
    fn each_letter_maps_to_its_operations() {
        assert_eq!(ops("G"), ["get"]);
        assert_eq!(ops("R"), ["get", "replace"]);
        assert_eq!(ops("D"), ["get", "delete"]);
        assert_eq!(ops("I"), ["insert"]);
        assert_eq!(ops("A"), ["get", "replace", "insert", "delete"]);
        assert_eq!(ops("GO"), ["get"]);
        // Load mode inserts; P allows path calls and adds no operation of its own.
        assert_eq!(ops("L"), ["insert"]);
        assert_eq!(ops("LS"), ["insert"]);
        assert_eq!(ops("GP"), ["get"]);
        assert!(ops("P").is_empty());
        assert_eq!(ops("AP"), ["get", "replace", "insert", "delete"]);
    }

    #[test]
    fn what_is_not_defined_is_refused_naming_the_letter() {
        let e = operations("GK").unwrap_err();
        assert!(e.contains("PROCOPT=GK") && e.contains("letter K"), "{e}");
        let e = operations("O").unwrap_err();
        assert!(e.contains("PROCOPT=O") && e.contains("letter O"), "{e}");
    }
}

#[cfg(test)]
mod first_level_tests {
    #[test]
    fn both_reference_formats() {
        assert_eq!(super::first_level("      * c\n       01  R.\n"), Some(1));
        assert_eq!(super::first_level("000100     05  A PIC X.\n"), Some(5));
        assert_eq!(super::first_level(">>SOURCE FORMAT FREE\n01 R.\n  05 A PIC X.\n"), Some(1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The mapping of a root segment `ROOT` of `bytes` bytes with this copybook.
    fn build(tag: &str, bytes: usize, copybook: &str) -> Result<Mapping, String> {
        let dir = std::env::temp_dir().join(format!("oliviadb-mapping-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let text: String = copybook.lines().map(|l| format!("           {l}\n")).collect();
        std::fs::write(dir.join("ROOT.cpy"), text).unwrap();
        let dbd = Dbd::parse(&format!(
            "         DBD   NAME=TDB,ACCESS=(HIDAM,VSAM)\n         SEGM  NAME=ROOT,PARENT=0,BYTES={bytes}\n         DBDGEN\n         FINISH\n         END\n"
        ))
        .unwrap();
        let src = CopySource { dirs: vec![dir.clone()], rules: Default::default() };
        let out = Mapping::build(&[dbd], &[], &src);
        std::fs::remove_dir_all(&dir).unwrap();
        out
    }

    // OliviaDB/oliviadb#895: a 77 entry is not a record.
    #[test]
    fn a_level_77_entry_before_the_record_is_not_a_record() {
        let m = build("l77", 2, "77 X PIC X(3).\n01 R.\n    05 A PIC X(2).").unwrap();
        assert!(m.warnings.is_empty(), "{:?}", m.warnings);
    }

    // OliviaDB/oliviadb#895: a length that does not fit is explained by the warnings, which are not lost.
    #[test]
    fn a_refused_length_says_what_the_warnings_say() {
        let e = build("sync", 11, "01 R SYNC.\n    05 A PIC X.\n    05 B PIC S9(4) COMP.\n    05 C PIC X(8).").unwrap_err();
        assert!(e.contains("BYTES= is 11") && e.contains("level-01"), "{e}");
        let e = build("comp5", 1, "01 R.\n    05 A PIC 9 COMP-5.").unwrap_err();
        assert!(e.contains("BYTES= is 1") && e.contains("COMP-5 with 1 digits"), "{e}");
    }
}
