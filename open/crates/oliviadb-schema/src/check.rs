// SPDX-License-Identifier: Apache-2.0
//! `oliviadb profile check`: show each grant's plan. A path that would read a whole
//! aggregate without a cheap plan passes only when the grant says `scan`. A `search`
//! grant already explicitly opts into a ranked text scan.

use crate::ir::*;
use crate::path::GrantPath;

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
                if let Some(ix) = sc.indexes.iter().find(|i| i.vector.is_none() && i.on == tp && i.parts.first().is_some_and(|p| &p.field == by)) {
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
/// `list` or `range` grant): their number is not bounded by the schema, and a tree read of a
/// record whose subtree holds more than 1000 nodes is refused (docs/network-api.md, Reads).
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
        .filter(|t| p.grants.iter().any(|o| matches!(o.verb, Verb::List | Verb::Range) && GrantPath::parse(&o.path).is_ok_and(|x| &x.type_path() == t)))
        .map(|t| t[gp.aggregate.len() + 1..].to_string())
        .collect();
    if paged.is_empty() {
        return None;
    }
    Some(format!(
        "includes {}, which this profile also reads in pages (list or range), so it can grow without a bound: a tree read of a record with more than 1000 nodes is refused; read it with each=N or list it",
        paged.join(", ")
    ))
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
            });
            let grant =
                text.lines().find(|l| l.trim_start().starts_with(g.verb.word()) || l.trim_start().starts_with("propose")).unwrap_or("").trim().to_string();
            let plan = if scans && g.scan { format!("{plan} (declared)") } else { plan };
            let warn = unbounded_subtree(sc, p, g);
            out.push(PathPlan { profile: p.name.clone(), grant, plan, scans, fails: scans && !g.scan, warn });
        }
    }
    out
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
