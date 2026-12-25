// SPDX-License-Identifier: Apache-2.0
//! What the Python, Rust and TypeScript writers share: the names, the order of fields, the
//! dependents and keys of segments and the operations of each PSB, read from one [`Mapping`]
//! by the rules of [`crate::javagen`] (which keeps its own text).

pub mod python;
pub mod rust;
pub mod typescript;

use crate::mapping::{FieldMap, Mapping, PsbMap, SegMap};
use std::collections::{BTreeMap, BTreeSet};

/// The words of a COBOL name, lower case: `PA-ACCT-ID` is `pa`, `acct`, `id`;
/// `SUM-FLAG(1)` is `sum`, `flag1` (as the Java names are built).
pub fn words(cobol: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![String::new()];
    for c in cobol.to_lowercase().chars() {
        if matches!(c, '-' | '_' | ' ' | '#' | '@' | '$') {
            out.push(String::new());
        } else if c.is_alphanumeric() {
            out.last_mut().expect("never empty").push(c);
        }
    }
    out.retain(|w| !w.is_empty());
    out
}

pub fn snake(cobol: &str) -> String {
    let s = words(cobol).join("_");
    if s.chars().next().is_none_or(|c| c.is_ascii_digit()) { format!("f{s}") } else { s }
}

pub fn pascal(cobol: &str) -> String {
    let s: String = words(cobol)
        .iter()
        .map(|w| {
            let mut c = w.chars();
            c.next().map(|f| f.to_uppercase().chain(c).collect::<String>()).unwrap_or_default()
        })
        .collect();
    if s.chars().next().is_none_or(|c| c.is_ascii_digit()) { format!("S{s}") } else { s }
}

pub fn constant(cobol: &str) -> String {
    let s: String = cobol.to_uppercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    if s.chars().next().is_none_or(|c| c.is_ascii_digit()) { format!("V_{s}") } else { s }
}

/// `name`, or `name` with 2, 3 ... until it is new in `used`.
pub fn unique(used: &mut BTreeSet<String>, name: String) -> String {
    let mut n = name.clone();
    let mut i = 2;
    while !used.insert(n.clone()) {
        n = format!("{name}{i}");
        i += 1;
    }
    n
}

/// The components of a segment's record, in the order of the Java record.
pub fn ordered(s: &SegMap) -> Vec<&FieldMap> {
    let mut v: Vec<&FieldMap> = s.fields.iter().collect();
    v.sort_by_key(|f| (f.offset, f.when.is_some(), f.name.clone()));
    v
}

/// The field that holds the segment's sequence field.
pub fn key_field(s: &SegMap) -> Option<&FieldMap> {
    let k = s.key.as_ref()?;
    s.fields.iter().find(|f| f.when.is_none() && (f.dbd_name.as_ref() == Some(k) || &f.name == k))
}

/// The DBD name by which an SSA qualifies the segment's unique sequence field.
pub fn unique_key(s: &SegMap) -> Option<(&FieldMap, &str)> {
    if !s.unique {
        return None;
    }
    Some((key_field(s)?, s.key.as_deref()?))
}

/// Root first, `seg` last.
pub fn chain<'a>(segments: &'a [SegMap], seg: &'a SegMap) -> Vec<&'a SegMap> {
    let mut v = vec![seg];
    while let Some(p) = v[0].parent.as_ref().and_then(|p| segments.iter().find(|s| &s.name == p)) {
        v.insert(0, p);
    }
    v
}

/// One segment a PSB's PCB is sensitive to.
pub struct Access<'a> {
    pub dbd: &'a str,
    /// Which of the PSB's PCBs on this database, 0 the first.
    pub pcb: usize,
    /// Root first, the segment last: how a call addresses it.
    pub path: Vec<&'a SegMap>,
    pub operations: BTreeSet<String>,
    pub procopt: String,
    /// The I/O area of the segment when the PCB names fields (SENFLD): those fields at their
    /// START= places. `None`: the whole segment.
    pub view: Option<SegMap>,
}

impl Access<'_> {
    pub fn segment(&self) -> &SegMap {
        self.path[self.path.len() - 1]
    }

    /// What a call's I/O area holds.
    pub fn record(&self) -> &SegMap {
        self.view.as_ref().unwrap_or_else(|| self.segment())
    }

    /// Whether ISRT and REPL can be given the segment: a view must have the sequence field.
    pub fn writable(&self) -> bool {
        unique_key(self.segment()).is_none() || unique_key(self.record()).is_some()
    }
}

fn view(seg: &SegMap, fields: &[String], starts: &[usize]) -> Result<SegMap, String> {
    let mut out = vec![];
    for (name, start) in fields.iter().zip(starts) {
        let f = seg
            .fields
            .iter()
            .find(|f| &f.name == name && f.when.is_none())
            .ok_or_else(|| format!("{}: SENFLD NAME={name} is not a field of the segment", seg.name))?;
        out.push(FieldMap { offset: *start, ..f.clone() });
    }
    let has_key = key_field(seg).is_some_and(|k| out.iter().any(|f| f.name == k.name));
    Ok(SegMap {
        name: seg.name.clone(),
        parent: seg.parent.clone(),
        bytes: out.iter().map(|f| f.offset + f.length).max().unwrap_or(0),
        key: if has_key { seg.key.clone() } else { None },
        unique: has_key && seg.unique,
        copybook: None,
        record_bytes: None,
        fields: out,
    })
}

pub fn accesses<'a>(m: &'a Mapping, psb: &'a PsbMap) -> Result<Vec<Access<'a>>, String> {
    let mut seen: BTreeMap<&str, usize> = BTreeMap::new();
    let mut out = vec![];
    for pcb in &psb.pcbs {
        let n = seen.entry(pcb.dbd.as_str()).or_insert(0);
        let ordinal = *n;
        *n += 1;
        let Some(db) = m.databases.iter().find(|d| d.dbd == pcb.dbd) else { continue };
        for s in &pcb.segments {
            let Some(seg) = db.segments.iter().find(|x| x.name == s.name) else { continue };
            let view = if s.fields.is_empty() { None } else { Some(view(seg, &s.fields, &s.starts).map_err(|e| format!("PSB {}: {e}", psb.name))?) };
            out.push(Access {
                dbd: &pcb.dbd,
                pcb: ordinal,
                path: chain(&db.segments, seg),
                operations: s.operations.iter().cloned().collect(),
                procopt: s.procopt.clone(),
                view,
            });
        }
    }
    Ok(out)
}

/// A module or file name for a database or PSB.
pub fn module(name: &str) -> String {
    const RESERVED: &str = " psb runtime mod and as assert async await break class continue def del elif else except false finally for from global if import in is lambda none nonlocal not or pass raise return true try while with yield abstract become box const crate do dyn enum extern final fn impl let loop macro match move mut override priv pub ref self static struct super trait type typeof unsafe unsized use virtual where gen ";
    let s: String = name.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    if s.chars().next().is_none_or(|c| c.is_ascii_digit()) {
        format!("db{s}")
    } else if RESERVED.contains(&format!(" {s} ")) {
        // Names the generated tree has of its own, and words Python or Rust do not take for a module.
        format!("{s}_db")
    } else {
        s
    }
}
