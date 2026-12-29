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

/// Two child types of one node where the list of one has the name of the other: the path class
/// would have two methods of one name (OliviaDB/oliviadb#922). `plurals` as `codegen --plural`
/// gives them.
pub fn overloads(sc: &Schema, plurals: &std::collections::BTreeMap<String, String>) -> Vec<String> {
    let mut all = vec![];
    for a in &sc.aggregates {
        types(&a.root, a.name.clone(), &mut all);
    }
    let mut out = vec![];
    for (tp, n) in &all {
        for a in &n.children {
            for b in &n.children {
                let list = plurals.get(&b.name).cloned().unwrap_or_else(|| crate::codegen::dsl::plural(&b.name));
                if crate::codegen::snake(&a.name) == crate::codegen::snake(&list) {
                    out.push(format!(
                        "{tp}: the list of the child type {} has the name of the child type {}; `codegen` refuses this for Rust, TypeScript and Python (give the list another name with --plural {}=WORD); Java overloads the two, and 0.8.0 will refuse them there too",
                        b.name, a.name, b.name
                    ));
                }
            }
        }
    }
    out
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
                Type::String { len, chars, .. } => Some(if chars { len.saturating_mul(4) } else { len }),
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
    // A field under the plural of a child type: generated typed models have the field and the list
    // of the children under one name (OliviaDB/oliviadb#922).
    for (tp, n) in &all {
        for c in &n.children {
            let plural = crate::codegen::dsl::plural(&c.name);
            if let Some(f) = n.all_fields().find(|f| crate::codegen::snake(&f.name) == crate::codegen::snake(&plural)) {
                out.push(format!(
                    "{tp}.{}: has the name of the list of the child type {} in generated typed code; `codegen` refuses it for a profile that reads both: generate with --plural {}=WORD, or rename the field",
                    f.name, c.name, c.name
                ));
            }
        }
    }
    out.extend(overloads(sc, &Default::default()));
    // A child that other aggregates refer to (OliviaDB/oliviadb#463). From the schema alone this is a
    // guess, so it is only said where the evidence is a reference from another aggregate to the
    // child, and `owned "reason"` in the child silences it.
    for (tp, n) in all.iter().filter(|(tp, _)| tp.contains('/')) {
        if n.owned.is_some() {
            continue;
        }
        let home = tp.split('/').next().unwrap_or("");
        let mut from: Vec<String> = vec![];
        for (sp, m) in &all {
            if sp.split('/').next() == Some(home) {
                continue;
            }
            let hits = m.all_fields().filter(|f| matches!(&f.ty, Type::Ref { target, .. } if target == tp)).map(|f| format!("{sp}.{}", f.name));
            let stmts = m.refs.iter().filter(|r| r.target == *tp).map(|r| format!("{sp} ref {}", r.name));
            from.extend(hits.chain(stmts));
        }
        if !from.is_empty() {
            out.push(format!(
                "{tp}: {} refer to this child type. A thing other records refer to is usually an aggregate of its own: as a child it exists only under one parent (a part used by two projects is stored twice, so a rename reaches one copy; it cannot be stored before a project uses it; it goes when its parent is deleted). Declare it as an aggregate, or write `owned \"reason\"` in the child if it belongs to its parent on purpose (docs/design-pitfalls.md, \"A child that is a thing of its own\")",
                from.join(", ")
            ));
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
    // The server keeps the longest history of the aggregates it serves for every aggregate, and at
    // least a day (docs/schema-language.md, "Data protection, history and storage").
    let hist: Vec<(&str, &str, u64)> =
        sc.aggregates.iter().filter_map(|a| a.history.as_deref().and_then(|h| duration_ms(h).map(|ms| (a.name.as_str(), h, ms)))).collect();
    if let Some(&(longest, lh, lms)) = hist.iter().max_by_key(|x| x.2) {
        for &(name, h, ms) in &hist {
            let mut why = vec![];
            if ms < lms {
                why.push(format!("the server keeps the longest history of the aggregates it serves ({lh} of {longest}) for every aggregate"));
            }
            if ms < 86_400_000 {
                why.push("the server keeps at least a day".to_string());
            }
            if !why.is_empty() {
                out.push(format!("{name}: history {h} is not kept as written: {}", why.join("; and ")));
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
        guessable(p, &all, &mut out);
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
        }
    }
    out
}

/// A `check` rule that joins a field the profile does not see with one it may update: a refused write says
/// that the rule does not hold, so the profile finds the hidden value by trying values (spec/schema.md 4.13).
fn guessable(p: &Profile, all: &[(String, &NodeType)], out: &mut Vec<String>) {
    for (tp, n) in all {
        let updates: Vec<&Grant> = p.grants.iter().filter(|g| g.verb == Verb::Update && covers(&g.path, tp)).collect();
        if updates.is_empty() {
            continue;
        }
        let may_update =
            |f: &str| updates.iter().any(|g| g.fields.as_ref().is_none_or(|l| l.iter().any(|x| x == f)) && !g.except.iter().any(|e| *e == format!("{tp}.{f}")));
        let hidden =
            |f: &str| p.masks.iter().any(|m| m.on == *tp && m.field == f) || p.grants.iter().any(|g| g.except.iter().any(|e| *e == format!("{tp}.{f}")));
        for c in &n.checks {
            let Ok(expr) = crate::rule::parse_text(&c.expr) else { continue };
            let mut used: Vec<&str> = expr.names().into_iter().filter(|x| n.field(x).is_some()).collect();
            used.sort_unstable();
            used.dedup();
            for secret in used.iter().filter(|f| hidden(f)) {
                if let Some(other) = used.iter().find(|f| *f != secret && may_update(f)) {
                    out.push(format!(
                        "profile {}: check {} of {tp} joins {secret}, which the profile does not see, with {other}, which it may update: a refused write tells whether the rule holds, so trying values of {other} gives {secret} away",
                        p.name, c.name
                    ));
                }
            }
        }
    }
}

/// Whether a grant's path (`A/{id}/B/{n}`, `**` last for the subtree) names the node type `tp` (`A/B`).
fn covers(path: &str, tp: &str) -> bool {
    let types: Vec<&str> = path.split('/').filter(|s| !s.starts_with('{') && !s.starts_with('*')).collect();
    let types = types.join("/");
    tp == types || path.ends_with("/**") && tp.starts_with(&format!("{types}/"))
}
