// SPDX-License-Identifier: Apache-2.0
//! `oliviadb profile check`: show each grant's plan. A path that would read a whole
//! aggregate without a cheap plan passes only when the grant says `scan`. A `search`
//! grant already explicitly opts into a ranked text scan.

use crate::ir::*;
use crate::path::GrantPath;
use crate::validate::Problem;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathPlan {
    pub profile: String,
    /// The grant as written.
    pub grant: String,
    /// How it is served (`key`, `key prefix`, `index <name>`, ...), or why it scans.
    pub plan: String,
    /// The grant needs an explicit `scan` declaration (unlike a `search` grant).
    pub scans: bool,
    /// ... and does not declare `scan`: the check fails.
    pub fails: bool,
    /// A warning that does not fail the check: what the grant covers can outgrow a limit of a
    /// read (a subtree read above 1000 nodes is refused).
    pub warn: Option<String>,
}

fn first_key_part(n: &NodeType) -> Option<&str> {
    n.key.first().map(|k| k.name.as_str())
}

fn plan_of(sc: &Schema, g: &Grant) -> (String, bool) {
    match g.verb {
        Verb::Lookup => return (format!("index {}", g.path), false),
        // The ceiling is the server's (docs/network-api.md, Search): a schema author needs it at design time.
        Verb::Search => return ("BM25 scan (at most 100 000 nodes of the aggregate; 501 beyond)".into(), false),
        Verb::Watch => return ("change stream".into(), false),
        _ => {}
    }
    let Ok(gp) = GrantPath::parse(&g.path) else { return ("invalid path".into(), true) };
    let Ok((_, n)) = gp.resolve(sc) else { return ("unknown path".into(), true) };
    let keyed = gp.keyed_prefix();
    let tp = gp.type_path();
    match g.verb {
        Verb::Get | Verb::Update | Verb::Delete if gp.subtree() => {
            // The subtree under a node: a prefix when the node is named.
            if gp.steps.len() > 1 && keyed {
                ("key prefix (subtree)".into(), false)
            } else {
                (format!("scan: {} without a named key", if gp.steps.len() == 1 { "the whole aggregate" } else { "a subtree" }), true)
            }
        }
        Verb::Get | Verb::Update | Verb::Delete => {
            if keyed {
                ("key".into(), false)
            } else {
                ("scan: a key on the path is * (any)".into(), true)
            }
        }
        Verb::Insert => {
            if keyed && gp.steps.is_empty() {
                ("key (insert at the root)".into(), false)
            } else if keyed {
                ("key (insert under a named parent)".into(), false)
            } else {
                ("scan: a parent key on the path is * (any)".into(), true)
            }
        }
        Verb::List | Verb::Range => {
            let top = gp.steps.is_empty();
            if let (Verb::Range, Some(by)) = (g.verb, &g.by) {
                if keyed && first_key_part(n) == Some(by.as_str()) && !(top && g.limit.is_none()) {
                    return (format!("key prefix, range on {by}"), false);
                }
                if let Some(ix) = sc.indexes.iter().find(|i| i.ordered() && i.on == tp && i.parts.first().is_some_and(|p| &p.field == by && p.func.is_none())) {
                    return (format!("index {}", ix.name), false);
                }
                return (format!("scan: {by} is neither the first key part of {} nor the first field of an index on {tp}", n.name), true);
            }
            if !keyed {
                return ("scan: a key on the path is * (any)".into(), true);
            }
            if top {
                // Every record of the aggregate: bounded by a limit, it reads one page.
                return match g.limit {
                    Some(l) => (format!("key order, first {l}"), false),
                    None => ("scan: every record of the aggregate (give a limit or declare scan)".into(), true),
                };
            }
            ("key prefix".into(), false)
        }
        _ => ("key".into(), false),
    }
}

/// The child types a `get X/{id}/**` grant covers that the same profile also reads in pages (a
/// `list` or `range` grant) or adds nodes to (an `insert` grant: a child type declared without a
/// bound can only grow, issue 16): their number is not bounded by the schema, and a tree read of a
/// record whose subtree holds more than 1000 nodes is cut at 1000 (docs/network-api.md, Reads).
/// The aggregates a ref field of `n` or of its children points to.
fn ref_targets(n: &NodeType, out: &mut Vec<(String, String)>) {
    for f in n.all_fields() {
        if let Type::Ref { target, .. } = &f.ty {
            out.push((f.name.clone(), target.split('/').next().unwrap_or("").to_string()));
        }
    }
    for c in &n.children {
        ref_targets(c, out);
    }
}

/// A grant of an aggregate that refers to another aggregate the profile restricts with `rows`,
/// while the grant's own aggregate has no rows rule (issue 331): a `rows` rule applies to the type it
/// names, so the records that refer to a hidden one are shown unless `rows <type> via <field>` says
/// they follow it.
fn rows_reach(sc: &Schema, p: &Profile, g: &Grant) -> Option<String> {
    let agg = match g.verb {
        Verb::Lookup => g.target.clone()?,
        _ => g.path.split('/').next()?.to_string(),
    };
    let a = sc.aggregate(&agg)?;
    let in_agg = |on: &str| on.split('/').next() == Some(agg.as_str());
    if p.rows.iter().any(|r| in_agg(&r.on)) {
        return None;
    }
    let mut targets = vec![];
    ref_targets(&a.root, &mut targets);
    let (field, to) = targets.into_iter().find(|(_, t)| *t != agg && p.rows.iter().any(|r| r.on.split('/').next() == Some(t.as_str())))?;
    Some(format!(
        "rows on {to}, but {agg} (field {field} refers to {to}) has no rows rule: its records are shown whatever {to} node they refer to; write `rows {agg} via {field}` or a rule of its own"
    ))
}

fn unbounded_subtree(sc: &Schema, p: &Profile, g: &Grant) -> Option<String> {
    if g.verb != Verb::Get {
        return None;
    }
    let gp = GrantPath::parse(&g.path).ok()?;
    if !gp.subtree() || gp.steps.len() <= 1 || !gp.keyed_prefix() {
        return None;
    }
    let (_, n) = gp.resolve(sc).ok()?;
    fn below(n: &NodeType, at: &str, out: &mut Vec<String>) {
        for c in &n.children {
            let t = format!("{at}/{}", c.name);
            out.push(t.clone());
            below(c, &t, out);
        }
    }
    let mut all = vec![];
    below(n, &gp.type_path(), &mut all);
    let paged: Vec<String> = all
        .into_iter()
        .filter(|t| {
            p.grants.iter().any(|o| matches!(o.verb, Verb::List | Verb::Range | Verb::Insert) && GrantPath::parse(&o.path).is_ok_and(|x| &x.type_path() == t))
        })
        .map(|t| t[gp.aggregate.len() + 1..].to_string())
        .collect();
    if paged.is_empty() {
        return None;
    }
    Some(format!(
        "includes {}, which this profile also lists, ranges over or inserts into, so it can grow without a bound: a tree read of a record with more than 1000 nodes is cut at 1000; read it with each=N or list it",
        paged.join(", ")
    ))
}

/// A non-leaf primary-key listing skips a subtree with a seek per row. An index keeps
/// the listing keys together, which avoids those seeks when the index is ready.
fn listing_advice(sc: &Schema, g: &Grant) -> Option<String> {
    if g.verb != Verb::List {
        return None;
    }
    let gp = GrantPath::parse(&g.path).ok()?;
    let (_, node) = gp.resolve(sc).ok()?;
    if node.children.is_empty() || node.listing_index.is_some() {
        return None;
    }
    Some(format!("skips a subtree per row; consider a listing index on {} when child counts grow", gp.type_path(),))
}

/// The plan of every grant of every profile (of `only` when given).
pub fn check(sc: &Schema, only: Option<&str>) -> Vec<PathPlan> {
    let mut out = vec![];
    for p in sc.profiles.iter().filter(|p| only.is_none_or(|o| o == p.name)) {
        for g in &p.grants {
            let (plan, scans) = plan_of(sc, g);
            let text = crate::fmt::format(&Schema {
                name: String::new(),
                version: 1,
                aggregates: vec![],
                indexes: vec![],
                profiles: vec![Profile { grants: vec![g.clone()], ..Profile::new(&p.name, p.kind, &p.id) }],
                views: vec![],
            });
            let grant =
                text.lines().find(|l| l.trim_start().starts_with(g.verb.word()) || l.trim_start().starts_with("propose")).unwrap_or("").trim().to_string();
            let plan = if scans && g.scan { format!("{plan} (declared)") } else { plan };
            let warn = unbounded_subtree(sc, p, g).or_else(|| listing_advice(sc, g)).or_else(|| rows_reach(sc, p, g));
            out.push(PathPlan { profile: p.name.clone(), grant, plan, scans, fails: scans && !g.scan, warn });
        }
    }
    out
}

/// What a new or changed schema may not do (OliviaDB/oliviadb#258), one [`Problem`] each: what the
/// server cannot serve natively ([`crate::validate::unserved`]), and each grant that reads more than a
/// key or an index can serve and does not declare `scan` (what `profile check` fails). `schema check`
/// and `schema plan` refuse these. A server does not: it serves what an earlier release served, and
/// warns in its log and in `/v1/admin/check`.
pub fn deploy_problems(sc: &Schema) -> Vec<Problem> {
    let mut out = crate::validate::unserved(sc);
    out.extend(check(sc, None).iter().filter(|p| p.fails).map(|p| Problem {
        at: format!("profile/{}", p.profile),
        msg: format!("profile {}: {}: {}; declare `scan` on the grant or serve it by a key part or an index", p.profile, p.grant, p.plan),
    }));
    out
}

/// The lines of the profiles' scope and approval declarations, which have no path to plan but
/// which a reviewer of a profile needs to see (issue 129): `profile P: txn scope cross ...` and
/// `profile P: approve proposals of ...` (`scope` and `approve` were the labels before 0.6.4, which read as the
/// profile's name being a scope: OliviaDB/oliviadb#598).
pub fn declaration_lines(sc: &Schema, only: Option<&str>) -> String {
    let mut s = String::new();
    for p in sc.profiles.iter().filter(|p| only.is_none_or(|o| o == p.name)) {
        if p.cross_aggregate {
            let on = if p.txn_on.is_empty() { String::new() } else { format!(" on ({})", p.txn_on.join(", ")) };
            let max = p.txn_max_records.map(|n| format!(" max {n} records")).unwrap_or_default();
            let how = if p.txn_inferred { " (inferred from the write grants; say txn scope aggregate to keep one aggregate)" } else { "" };
            s.push_str(&format!("profile {}: txn scope cross{on}{max}{how}\n", p.name));
        }
        if !p.approves.is_empty() {
            s.push_str(&format!("profile {}: approve proposals of {}\n", p.name, p.approves.join(", ")));
        }
    }
    s
}

pub fn to_text(v: &[PathPlan]) -> String {
    let mut s = String::new();
    for p in v {
        s.push_str(&format!("{} {}: {} -> {}\n", if p.fails { "FAIL" } else { "ok  " }, p.profile, p.grant, p.plan));
        if let Some(w) = &p.warn {
            s.push_str(&format!("warn {}: {} {w}\n", p.profile, p.grant));
        }
    }
    let n = v.iter().filter(|p| p.fails).count();
    s.push_str(&if n == 0 {
        format!("{} paths, all with a cheap plan, a search grant or a declared scan\n", v.len())
    } else {
        format!("{n} of {} paths scan without declaring scan\n", v.len())
    });
    s
}
