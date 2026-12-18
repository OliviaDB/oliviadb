// SPDX-License-Identifier: Apache-2.0
//! Warnings of `oliviadb schema check`: declarations that pass the check and work, but have no
//! effect or cost more than the author may expect (issue 129). They never fail a check; what
//! cannot work at all is an error (`validate.rs`).

use crate::ir::*;

/// A fixed width above this many bytes is worth a warning: every node of the type stores it
/// in full, whatever the value holds.
pub const WIDE_FIELD: u32 = 4096;

/// The most nodes the server answers for one listing call (`MAX_LIST` of the native API).
pub const MAX_LIST_NODES: u64 = 1000;

fn types<'a>(n: &'a NodeType, at: String, out: &mut Vec<(String, &'a NodeType)>) {
    out.push((at.clone(), n));
    for c in &n.children {
        types(c, format!("{at}/{}", c.name), out);
    }
}

/// The warnings of a checked schema, one line each (`Where: what`).
pub fn warnings(sc: &Schema) -> Vec<String> {
    let mut out = vec![];
    let mut all = vec![];
    for a in &sc.aggregates {
        types(&a.root, a.name.clone(), &mut all);
    }
    for (tp, n) in &all {
        for f in n.all_fields() {
            let width = match f.ty {
                Type::String { len, .. } => Some(len),
                Type::Bytes(len) => Some(len),
                _ => None,
            };
            if let Some(w) = width.filter(|w| *w > WIDE_FIELD) {
                out.push(format!(
                    "{tp}.{}: a fixed width of {w} bytes is stored in full in every node of the type, whatever the value holds (about {} KiB per node); use `text` for long values",
                    f.name,
                    w.div_ceil(1024)
                ));
            }
        }
    }
    // Statements the documentation marks "recorded, not acted on" or "accepted" (schema-language.md,
    // "Statements of the aggregate"): they pass the check and change nothing a client sees.
    for ag in &sc.aggregates {
        if let Some(r) = &ag.residency {
            out.push(format!("{}: residency {r} is recorded and not acted on: data is not placed by it yet", ag.name));
        }
        if ag.placement.is_some() {
            out.push(format!("{}: placement has no effect on one node or an HA pair: records stay in key order", ag.name));
        }
        if ag.partition.is_some() {
            out.push(format!("{}: partition by range has no effect on one node or an HA pair: records stay in key order", ag.name));
        }
        let mut ts = vec![];
        types(&ag.root, ag.name.clone(), &mut ts);
        for (tp, n) in &ts {
            if let Some(t) = &n.tier {
                out.push(format!("{tp}: tier {} after {} is recorded and not acted on: records do not move", t.level, t.after));
            }
            if let Some(g) = &n.group
                && ag.ims.is_none()
                && ag.root.key_format == 2
            {
                out.push(format!("{tp}: group {g} has no effect on a native aggregate: storage groups are used by DL/I databases only"));
            }
        }
    }
    for i in &sc.indexes {
        if i.unique && i.asynchronous {
            out.push(format!(
                "index {}: async has no effect on a unique index: it is maintained in the writing transaction, so that a duplicate is refused when the write commits; drop `async`",
                i.name
            ));
        }
    }
    for p in &sc.profiles {
        if let Level::Follower { max_lag_ms: Some(0) } = p.consistency.level {
            out.push(format!(
                "profile {}: consistency follower max_lag 0s accepts a follower only when it is exactly at the leader's version, so reads are refused (503) on nearly every follower while the leader writes; use a lag the application can live with (`max_lag 1s`), or `consistency strong` to read at the leader only",
                p.name
            ));
        }
        for m in &p.masks {
            if let Some((_, n)) = all.iter().find(|(t, _)| *t == m.on)
                && n.key.iter().any(|k| k.name == m.field)
            {
                out.push(format!(
                    "profile {}: mask {}.{} has no effect: {} is part of the key of {}, which is in every path the profile shows",
                    p.name, m.on, m.field, m.field, m.on
                ));
            }
        }
        for g in &p.grants {
            if matches!(g.verb, Verb::List | Verb::Range)
                && let Some(l) = g.limit.filter(|l| *l > MAX_LIST_NODES)
            {
                out.push(format!(
                    "profile {}: {} {} limit {l}: the server answers at most {MAX_LIST_NODES} nodes per call, so the limit above that has no effect",
                    p.name,
                    g.verb.word(),
                    g.path
                ));
            }
            if g.verb == Verb::Insert && g.fields.is_some() {
                out.push(format!(
                    "profile {}: insert {} fields(...) has no effect: an insert gives every field of the type (`fields` limits what update, get and the others show or change)",
                    p.name, g.path
                ));
            }
            for e in &g.except {
                let Some((tp, field)) = e.rsplit_once('.') else { continue };
                if let Some((_, n)) = all.iter().find(|(t, _)| t == tp)
                    && n.key.iter().any(|k| k.name == field)
                {
                    out.push(format!("profile {}: except {e} has no effect: {field} is part of the key of {tp}, which every grant on the node shows", p.name));
                }
            }
        }
    }
    out
}
