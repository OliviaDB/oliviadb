// SPDX-License-Identifier: Apache-2.0
//! Schema evolution checks (`spec/schema.md` 4.5): what a candidate schema changes
//! against the deployed one, which changes break stored data or callers (refused), and
//! the codes of node types added (a free code between their neighbours, so stored keys
//! do not move).

use crate::ir::*;
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    /// What changes (`aggregate A`, `node A/B`, `field A/B.f`, `index I`, `profile P`).
    pub what: String,
    pub change: String,
    /// Refused: the change breaks stored data or callers.
    pub breaking: bool,
    /// Accepted, but callers of the deployed version may be refused by it (a field added:
    /// their inserts do not give it, and an insert names every field).
    pub warning: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub changes: Vec<Change>,
    /// Indexes to build (new or redefined), online.
    pub build: Vec<String>,
    /// Profiles added, removed or changed.
    pub profiles: Vec<String>,
    /// The candidate with every node type's code filled in: what is deployed when the
    /// plan has no breaking change.
    pub deployed: Schema,
}

impl Plan {
    pub fn breaking(&self) -> bool {
        self.changes.iter().any(|c| c.breaking)
    }

    pub fn to_text(&self) -> String {
        let mut s = String::new();
        if self.changes.is_empty() {
            s.push_str("no changes\n");
        }
        for c in &self.changes {
            s.push_str(&format!(
                "{} {}: {}\n",
                if c.breaking {
                    "REFUSED"
                } else if c.warning {
                    "warn   "
                } else {
                    "ok     "
                },
                c.what,
                c.change
            ));
        }
        for b in &self.build {
            s.push_str(&format!("build   index {b} online\n"));
        }
        for p in &self.profiles {
            s.push_str(&format!("profile {p}\n"));
        }
        s.push_str(if self.breaking() { "plan refused: breaking changes\n" } else { "plan accepted\n" });
        s
    }
}

struct Ctx<'a> {
    changes: Vec<Change>,
    old: &'a Schema,
}

impl Ctx<'_> {
    fn add(&mut self, what: impl Into<String>, change: impl Into<String>, breaking: bool) {
        self.changes.push(Change { what: what.into(), change: change.into(), breaking, warning: false });
    }

    fn warn(&mut self, what: impl Into<String>, change: impl Into<String>) {
        self.changes.push(Change { what: what.into(), change: change.into(), breaking: false, warning: true });
    }
}

fn tys(t: &Type) -> String {
    crate::canon::type_json(t).canonical()
}

/// Node types of an aggregate by name (unique in an aggregate), with their parent's name
/// and their effective code (declared, or the engine's pre-order code).
fn index_nodes(a: &Aggregate) -> BTreeMap<String, (Option<String>, &NodeType, u16)> {
    let mut out = BTreeMap::new();
    let mut i = 0u16;
    fn walk<'a>(n: &'a NodeType, parent: Option<&str>, i: &mut u16, out: &mut BTreeMap<String, (Option<String>, &'a NodeType, u16)>) {
        *i += 1;
        let code = n.code.unwrap_or(oliviadb_core::schema::CODE_GAP.wrapping_mul(*i));
        out.insert(n.name.clone(), (parent.map(String::from), n, code));
        for c in &n.children {
            walk(c, Some(&n.name), i, out);
        }
    }
    walk(&a.root, None, &mut i, &mut out);
    out
}

/// Fields named by the old schema's profiles: (type path, field).
fn granted_fields(sc: &Schema) -> HashSet<(String, String)> {
    let mut s = HashSet::new();
    let split = |r: &str| r.rsplit_once('.').map(|(p, f)| (p.to_string(), f.to_string()));
    for p in &sc.profiles {
        for g in &p.grants {
            let Ok(gp) = crate::path::GrantPath::parse(&g.path) else { continue };
            let tp = gp.type_path();
            for f in g.fields.iter().flatten().chain(g.by.iter()) {
                s.insert((tp.clone(), f.clone()));
            }
            s.extend(g.except.iter().filter_map(|e| split(e)));
        }
        for r in &p.rows {
            if let Some(c) = &r.cond {
                s.insert((r.on.clone(), c.field.clone()));
            }
        }
        for m in &p.masks {
            s.insert((m.on.clone(), m.field.clone()));
        }
    }
    s
}

fn type_path_of(nodes: &BTreeMap<String, (Option<String>, &NodeType, u16)>, agg: &str, name: &str) -> String {
    let mut v = vec![name.to_string()];
    let mut cur = name.to_string();
    while let Some((Some(p), _, _)) = nodes.get(&cur) {
        v.push(p.clone());
        cur = p.clone();
    }
    v.pop();
    v.reverse();
    let mut s = agg.to_string();
    for x in v {
        s.push('/');
        s.push_str(&x);
    }
    s
}

fn compare_fields(cx: &mut Ctx, what: &str, tp: &str, o: &NodeType, n: &NodeType, granted: &HashSet<(String, String)>) {
    let on: HashMap<u32, &Field> = o.all_fields().map(|f| (f.number, f)).collect();
    let nn: HashMap<u32, &Field> = n.all_fields().map(|f| (f.number, f)).collect();
    let mut nums: Vec<u32> = on.keys().chain(nn.keys()).copied().collect::<HashSet<_>>().into_iter().collect();
    nums.sort();
    for k in nums {
        match (on.get(&k), nn.get(&k)) {
            (Some(a), None) => {
                let g = granted.contains(&(tp.to_string(), a.name.clone()));
                cx.add(
                    format!("field {what}.{}", a.name),
                    if g {
                        format!("removed, but a profile grants it (number {k})")
                    } else {
                        format!("removed (number {k}; stored versions keep their bytes)")
                    },
                    g,
                );
            }
            (None, Some(b)) => cx.warn(
                format!("field {what}.{}", b.name),
                format!("added (number {k}; older versions read without it); inserts that do not give it are refused, so clients of the older version cannot insert until they are regenerated"),
            ),
            (Some(a), Some(b)) => {
                if a.ty != b.ty {
                    let widened = match (&a.ty, &b.ty) {
                        (Type::Enum(x), Type::Enum(y)) => x.iter().all(|m| y.iter().any(|z| z.name == m.name && z.value == m.value)),
                        _ => false,
                    };
                    if widened {
                        cx.add(format!("field {what}.{}", b.name), "enum widened", false);
                    } else {
                        let msg = if a.name == b.name {
                            format!(
                                "type change {} -> {} is not allowed (only an enum gains members); add a new field with a new number and copy the values (number {k})",
                                tys(&a.ty),
                                tys(&b.ty)
                            )
                        } else {
                            format!("number {k} reused with another type: {} -> {}", tys(&a.ty), tys(&b.ty))
                        };
                        cx.add(format!("field {what}.{}", b.name), msg, true);
                    }
                }
                if a.name != b.name {
                    let g = granted.contains(&(tp.to_string(), a.name.clone()));
                    cx.add(
                        format!("field {what}.{}", a.name),
                        if g { format!("renamed to {}, but a profile grants it by name", b.name) } else { format!("renamed to {} (number {k} kept)", b.name) },
                        g,
                    );
                }
                if a.ims != b.ims {
                    cx.add(format!("field {what}.{}", b.name), "IMS definition changed (offset or length)", true);
                }
            }
            (None, None) => {}
        }
    }
    // Variants: the discriminator, and which fields each value selects.
    for (i, ov) in o.variants.iter().enumerate() {
        let Some(nv) = n.variants.get(i) else {
            cx.add(format!("node {what}"), format!("variant on field {} removed", ov.discriminator), true);
            continue;
        };
        if nv.discriminator != ov.discriminator {
            cx.add(format!("node {what}"), format!("a variant's discriminator changes from field {} to {}", ov.discriminator, nv.discriminator), true);
            continue;
        }
        for oc in &ov.cases {
            let of: HashSet<u32> = oc.fields.iter().map(|f| f.number).collect();
            for v in &oc.values {
                match nv.cases.iter().find(|c| c.values.contains(v)) {
                    None => cx.add(format!("node {what}"), format!("discriminator value {v:?} no longer selects a case"), true),
                    Some(nc) => {
                        let nf: HashSet<u32> = nc.fields.iter().map(|f| f.number).collect();
                        if !of.is_subset(&nf) {
                            cx.add(format!("node {what}"), format!("discriminator value {v:?} moves to another case"), true);
                        }
                    }
                }
            }
        }
    }
    if n.variants.len() > o.variants.len() {
        cx.add(format!("node {what}"), "variant added", false);
    }
}

fn compare_node(cx: &mut Ctx, agg: &str, tp: &str, o: &NodeType, n: &NodeType, granted: &HashSet<(String, String)>) {
    let what = tp.to_string();
    if o.key_format != n.key_format {
        cx.add(format!("node {what}"), format!("key format {} -> {}", o.key_format, n.key_format), true);
    }
    if o.key.len() != n.key.len() {
        cx.add(format!("node {what}"), format!("key has {} parts, was {}", n.key.len(), o.key.len()), true);
    } else {
        for (a, b) in o.key.iter().zip(&n.key) {
            if a.ty != b.ty || a.desc != b.desc {
                cx.add(format!("node {what}"), format!("key part {}: type, collation or direction changes ({} -> {})", a.name, tys(&a.ty), tys(&b.ty)), true);
            } else if a.name != b.name {
                cx.add(format!("node {what}"), format!("key part {} renamed to {}", a.name, b.name), false);
            }
        }
    }
    if o.twins != n.twins {
        cx.add(format!("node {what}"), format!("twins {} -> {}", o.twins.word(), n.twins.word()), true);
    }
    let len = |t: &NodeType| t.ims.as_ref().and_then(|j| j.get("bytes")).and_then(|b| b.as_int());
    if let (Some(a), Some(b)) = (len(o), len(n))
        && b < a
    {
        cx.add(format!("node {what}"), format!("fixed length shrinks from {a} to {b} bytes"), true);
    }
    for r in &o.refs {
        match n.refs.iter().find(|x| x.name == r.name) {
            None => cx.add(format!("node {what}"), format!("ref {} removed", r.name), true),
            Some(x) if x.target != r.target => cx.add(format!("node {what}"), format!("ref {} now leads to {}", r.name, x.target), true),
            Some(x) if x.on_delete != r.on_delete || x.ims != r.ims => cx.add(format!("node {what}"), format!("ref {} delete rule changes", r.name), false),
            _ => {}
        }
    }
    for r in &n.refs {
        if !o.refs.iter().any(|x| x.name == r.name) {
            cx.add(format!("node {what}"), format!("ref {} added", r.name), false);
        }
    }
    if o.tier != n.tier {
        cx.add(format!("node {what}"), "tiering changes", false);
    }
    if o.listing_index != n.listing_index {
        // The entries are built online before the index is read (spec/schema.md 4.8).
        cx.add(format!("node {what}"), "listing index changes (built online)", false);
    }
    compare_fields(cx, &what, tp, o, n, granted);
    let _ = agg;
}

/// Fill in the codes of a candidate aggregate: types already deployed keep theirs; a new
/// type takes a free code between its siblings' codes.
fn assign_codes(cx: &mut Ctx, agg: &str, new: &mut NodeType, old: &BTreeMap<String, (Option<String>, &NodeType, u16)>, used: &mut HashSet<u16>) {
    fn go(cx: &mut Ctx, agg: &str, n: &mut NodeType, old: &BTreeMap<String, (Option<String>, &NodeType, u16)>, used: &mut HashSet<u16>) {
        // Children: existing ones fixed first, then the new ones between them.
        let fixed: Vec<Option<u16>> = n.children.iter().map(|c| old.get(&c.name).map(|x| x.2)).collect();
        for (i, c) in n.children.iter_mut().enumerate() {
            if let Some(k) = fixed[i] {
                c.code = Some(k);
            }
        }
        for i in 0..n.children.len() {
            if n.children[i].code.is_some() {
                continue;
            }
            let lo = n.children[..i].iter().rev().find_map(|c| c.code).unwrap_or(0) as u32;
            let hi = n.children[i + 1..].iter().find_map(|c| c.code).map_or(0x1_0000u32, |c| c as u32);
            let mid = (lo + hi) / 2;
            let pick = (lo + 1..hi).filter(|c| !used.contains(&(*c as u16))).min_by_key(|c| (*c as i64 - mid as i64).abs());
            match pick {
                Some(c) => {
                    used.insert(c as u16);
                    n.children[i].code = Some(c as u16);
                }
                None => cx.add(format!("node {agg}/.../{}", n.children[i].name), format!("no free code between {lo:#06x} and {hi:#06x}"), true),
            }
        }
        for c in &mut n.children {
            go(cx, agg, c, old, used);
        }
    }
    new.code = Some(old.get(&new.name).map_or(oliviadb_core::schema::CODE_GAP, |x| x.2));
    used.insert(new.code.unwrap());
    go(cx, agg, new, old, used);
}

/// The plan of deploying `new` where `old` is deployed (`old` empty for a first
/// deployment).
pub fn plan(old: &Schema, new: &Schema) -> Plan {
    let mut cx = Ctx { changes: vec![], old };
    let granted = granted_fields(cx.old);
    let mut deployed = new.clone();
    for oa in &old.aggregates {
        if new.aggregate(&oa.name).is_none() {
            cx.add(format!("aggregate {}", oa.name), "removed (its stored data would be orphaned)", true);
        }
    }
    for na in deployed.aggregates.iter_mut() {
        let Some(oa) = old.aggregate(&na.name) else {
            // A first deployment keeps the engine's pre-order codes (no code written).
            cx.add(format!("aggregate {}", na.name), "added", false);
            continue;
        };
        let on = index_nodes(oa);
        let nn = index_nodes(na);
        if oa.root.name != na.root.name {
            cx.add(format!("aggregate {}", na.name), format!("root type {} -> {}", oa.root.name, na.root.name), true);
        }
        if oa.placement != na.placement {
            cx.add(format!("aggregate {}", na.name), "placement changes (stored records would move)", true);
        }
        if oa.partition != na.partition {
            cx.add(format!("aggregate {}", na.name), "partitioning changes", true);
        }
        if oa.ims != na.ims {
            cx.add(format!("aggregate {}", na.name), "IMS definition changes (access method, randomizer or data sets)", true);
        }
        for (k, what) in [(&oa.history, "history"), (&oa.residency, "residency"), (&oa.subject, "subject")] {
            let nv = match what {
                "history" => &na.history,
                "residency" => &na.residency,
                _ => &na.subject,
            };
            if k != nv {
                cx.add(
                    format!("aggregate {}", na.name),
                    format!("{what} {} -> {}", k.as_deref().unwrap_or("-"), nv.as_deref().unwrap_or("-")),
                    what == "subject",
                );
            }
        }
        for (name, (op, ot, oc)) in &on {
            let tp = type_path_of(&on, &oa.name, name);
            match nn.get(name) {
                None => cx.add(format!("node {tp}"), "removed (its stored nodes would be orphaned)", true),
                Some((np, nt, _)) => {
                    if op != np {
                        cx.add(format!("node {tp}"), format!("parent changes to {}", np.as_deref().unwrap_or("(root)")), true);
                    }
                    if let Some(c) = nt.code
                        && c != *oc
                    {
                        cx.add(format!("node {tp}"), format!("code {oc:#06x} -> {c:#06x}"), true);
                    }
                    compare_node(&mut cx, &oa.name, &tp, ot, nt, &granted);
                }
            }
        }
        for name in nn.keys() {
            if !on.contains_key(name) {
                cx.add(format!("node {}", type_path_of(&nn, &na.name, name)), "added (a new type in a code gap: online)", false);
            }
        }
        let mut used: HashSet<u16> = on.values().map(|x| x.2).collect();
        let name = na.name.clone();
        assign_codes(&mut cx, &name, &mut na.root, &on, &mut used);
    }
    let mut build = vec![];
    for oi in &old.indexes {
        match new.index(&oi.name) {
            None => cx.add(format!("index {}", oi.name), "removed", false),
            Some(ni) if ni != oi => {
                if ni.vector.is_some() != oi.vector.is_some() {
                    cx.add(format!("index {}", oi.name), "changes between ordered and vector; use a new name", true);
                } else if ni.unique && !oi.unique {
                    cx.add(format!("index {}", oi.name), "becomes unique (existing duplicates would fail)", true);
                } else {
                    cx.add(format!("index {}", oi.name), "redefined: rebuilt online", false);
                    build.push(ni.name.clone());
                }
            }
            _ => {}
        }
    }
    for ni in &new.indexes {
        if old.index(&ni.name).is_none() {
            cx.add(format!("index {}", ni.name), format!("added ({})", if ni.asynchronous { "async" } else { "sync" }), false);
            build.push(ni.name.clone());
        }
    }
    let mut profiles = vec![];
    for op in &old.profiles {
        match new.profile(&op.name) {
            None => profiles.push(format!("{} removed (its callers are refused)", op.name)),
            Some(np) if np != op => profiles.push(format!("{} changed", op.name)),
            _ => {}
        }
    }
    for np in &new.profiles {
        if old.profile(&np.name).is_none() {
            profiles.push(format!("{} added", np.name));
        }
    }
    if new.version <= old.version && !cx.changes.is_empty() {
        cx.add("schema", format!("version {} is not above the deployed {}", new.version, old.version), true);
    }
    Plan { changes: cx.changes, build, profiles, deployed }
}
