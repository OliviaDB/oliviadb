// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! `oliviadb profile check`: every granted path must have a cheap plan (a key prefix, an
//! index, the text index or the change stream); a path that would read a whole
//! aggregate passes only when the grant says `scan`.

use crate::ir::*;
use crate::path::GrantPath;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathPlan {
    pub profile: String,
    /// The grant as written.
    pub grant: String,
    /// How it is served (`key`, `key prefix`, `index <name>`, ...), or why it scans.
    pub plan: String,
    /// The grant reads a whole aggregate (or type) without a key prefix or index.
    pub scans: bool,
    /// ... and does not declare `scan`: the check fails.
    pub fails: bool,
}

fn first_key_part(n: &NodeType) -> Option<&str> {
    n.key.first().map(|k| k.name.as_str())
}

fn plan_of(sc: &Schema, g: &Grant) -> (String, bool) {
    match g.verb {
        Verb::Lookup => return (format!("index {}", g.path), false),
        Verb::Search => return ("text index".into(), false),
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
            if keyed {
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
                if let Some(ix) = sc.indexes.iter().find(|i| i.on == tp && i.parts.first().is_some_and(|p| &p.field == by)) {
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
            out.push(PathPlan { profile: p.name.clone(), grant, plan, scans, fails: scans && !g.scan });
        }
    }
    out
}

pub fn to_text(v: &[PathPlan]) -> String {
    let mut s = String::new();
    for p in v {
        s.push_str(&format!("{} {}: {} -> {}\n", if p.fails { "FAIL" } else { "ok  " }, p.profile, p.grant, p.plan));
    }
    let n = v.iter().filter(|p| p.fails).count();
    s.push_str(&if n == 0 {
        format!("{} paths, all with a cheap plan or a declared scan\n", v.len())
    } else {
        format!("{n} of {} paths scan without declaring scan\n", v.len())
    });
    s
}
