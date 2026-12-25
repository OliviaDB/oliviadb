// SPDX-License-Identifier: Apache-2.0
//! Several profiles in one unit (`spec/sdk-dsl.md` 1.1, OliviaDB/oliviadb#355): the typed model of
//! each profile, and which read models and patch types are one type for them all. The writers put
//! the shared ones beside the modules and everything that holds a grant into the profile's module.

use super::dsl::{DField, DNode, Dsl, DslOptions, dsl_model};
use super::{Lang, snake};
use crate::ir::*;
use std::collections::{BTreeMap, BTreeSet};

/// The name the unit itself uses for the shared types' module (and names a unit cannot have).
const RESERVED: &[&str] = &["shared", "prelude", "lib", "mod"];

/// Several profiles' models and what they share, by type path.
#[derive(Debug)]
pub struct Unit {
    /// (profile, module name, its model), in the order the profiles were given.
    pub modules: Vec<(String, String, Dsl)>,
    pub models: BTreeSet<String>,
    pub patches: BTreeSet<String>,
    /// Why a type two profiles have is not shared, one line each.
    pub notes: Vec<String>,
}

impl Unit {
    /// Every shared model once: (the model of the first profile that reads it, its node there).
    pub fn shared_models(&self) -> Vec<(&Dsl, usize)> {
        self.firsts(&self.models, reads)
    }

    /// Every shared patch type once.
    pub fn shared_patches(&self) -> Vec<(&Dsl, usize)> {
        self.firsts(&self.patches, |n| n.update.is_some())
    }

    fn firsts(&self, shared: &BTreeSet<String>, has: impl Fn(&DNode) -> bool) -> Vec<(&Dsl, usize)> {
        let mut done = BTreeSet::new();
        let mut out = vec![];
        for (_, _, m) in &self.modules {
            for (i, n) in m.nodes.iter().enumerate() {
                if shared.contains(&n.tpath) && has(n) && done.insert(n.tpath.clone()) {
                    out.push((m, i));
                }
            }
        }
        out
    }

    /// Whether profile `m` takes the model of `n` from the shared types.
    pub fn takes_model(&self, n: &DNode) -> bool {
        reads(n) && self.models.contains(&n.tpath)
    }

    pub fn takes_patch(&self, n: &DNode) -> bool {
        n.update.is_some() && self.patches.contains(&n.tpath)
    }
}

/// The profile reads nodes of the type: it has a model of them.
fn reads(n: &DNode) -> bool {
    !n.fields.is_empty() || !n.variants.is_empty()
}

/// The node type a `ref` of a field of `n` names, when the profile's code has it.
fn ref_node(m: &Dsl, n: &DNode, target: &str) -> Option<String> {
    let mut rest = target;
    let mut at = None;
    let mut start = m.nodes.iter().position(|x| x.tpath == n.tpath);
    while let Some(r) = rest.strip_prefix("../") {
        rest = r;
        start = start.and_then(|i| m.nodes[i].parent);
        at = start;
    }
    let mut parts = rest.split('/').filter(|s| !s.is_empty());
    let mut cur = match at {
        Some(i) => i,
        None => {
            let a = parts.next()?;
            m.nodes.iter().position(|x| x.tpath == a)?
        }
    };
    for p in parts {
        cur = *m.nodes[cur].children.iter().find(|c| m.nodes[**c].tpath.rsplit('/').next() == Some(p))?;
    }
    Some(m.nodes[cur].tpath.clone())
}

/// Each reference field of the model and the type it becomes.
fn refs(m: &Dsl, n: &DNode) -> BTreeMap<String, Option<String>> {
    let keys = n.key.iter().map(|(k, t)| (k, t));
    let cases = n.variants.iter().chain(&n.new_variants).flat_map(|v| v.cases.iter().flat_map(|c| &c.fields));
    let fields = n.fields.iter().chain(&n.new_fields).chain(cases).map(|f| (&f.name, &f.ty));
    keys.chain(fields)
        .filter_map(|(name, t)| match t {
            Type::Ref { target, .. } => Some((name.clone(), ref_node(m, n, target))),
            _ => None,
        })
        .collect()
}

fn children(m: &Dsl, n: &DNode) -> BTreeSet<String> {
    n.tree_children.iter().map(|c| m.nodes[*c].tpath.clone()).collect()
}

/// The first difference between two lists of fields, naming profile `b`.
fn field_difference(a: &[DField], b: &[DField], pa: &str, pb: &str) -> Option<String> {
    for (x, only) in a.iter().map(|x| (x, pb)).chain(b.iter().map(|x| (x, pa))) {
        let other = if only == pb { b } else { a };
        let Some(y) = other.iter().find(|y| y.name == x.name) else { return Some(format!("field {} is not shown to {only}", x.name)) };
        if x.masked != y.masked {
            return Some(format!("field {} is masked for {}", x.name, if x.masked == (only == pb) { pa } else { pb }));
        }
        if format!("{x:?}") != format!("{y:?}") {
            return Some(format!("field {} differs", x.name));
        }
    }
    (format!("{a:?}") != format!("{b:?}")).then(|| "the fields differ".into())
}

/// The first difference between the read models two profiles have of one type.
fn model_difference(a: (&Dsl, &DNode, &str), b: (&Dsl, &DNode, &str)) -> Option<String> {
    let ((ma, x, pa), (mb, y, pb)) = (a, b);
    if x.name != y.name {
        return Some(format!("it is named {} for {pa} and {} for {pb}", x.name, y.name));
    }
    if let Some(d) = field_difference(&x.fields, &y.fields, pa, pb) {
        return Some(d);
    }
    if format!("{:?}", x.variants) != format!("{:?}", y.variants) {
        return Some("the fields of a variant's cases differ".into());
    }
    if children(ma, x) != children(mb, y) {
        return Some("a tree read lists other child types".into());
    }
    let (ra, rb) = (refs(ma, x), refs(mb, y));
    ra.iter().find(|(f, t)| rb.get(*f) != Some(t)).map(|(f, _)| format!("the reference {f} has a type for one profile only"))
}

/// The models of the profiles of `opts.profiles` and what they share.
pub fn unit(sc: &Schema, lang: Lang, opts: &DslOptions) -> Result<Unit, String> {
    let mut modules: Vec<(String, String, Dsl)> = vec![];
    for p in &opts.profiles {
        let name = snake(p);
        // A Java package drops the underscores.
        let flat = |x: &str| if lang == Lang::Java { x.replace('_', "") } else { x.to_string() };
        if let Some((other, ..)) = modules.iter().find(|x| flat(&x.1) == flat(&name)) {
            return Err(format!("the profiles {other} and {p} both give the module {name}; generate one of them on its own"));
        }
        if RESERVED.contains(&name.as_str()) {
            return Err(format!("the profile {p} gives the module {name}, a name the generated unit uses itself"));
        }
        super::dsl::check_package(lang, &name).map_err(|_| format!("the profile {p} gives the module {name}, which {lang:?} does not take as a name"))?;
        let one = DslOptions { profile: Some(p.clone()), profiles: vec![], ..opts.clone() };
        modules.push((p.clone(), name, dsl_model(sc, &one)?));
    }
    for (p, name, _) in &modules {
        if let Some(t) = modules.iter().flat_map(|x| x.2.nodes.iter()).find(|n| snake(&n.name) == *name) {
            return Err(format!("the profile {p} and the type {} both give the name {name}; generate the profile on its own", t.name));
        }
    }
    let tpaths: BTreeSet<String> = modules.iter().flat_map(|x| x.2.nodes.iter().map(|n| n.tpath.clone())).collect();
    let having = |t: &str, has: fn(&DNode) -> bool| {
        modules.iter().filter_map(|(p, _, m)| m.nodes.iter().find(|n| n.tpath == t && has(n)).map(|n| (m, n, p.as_str()))).collect::<Vec<_>>()
    };
    let mut models = BTreeSet::new();
    let mut why: BTreeMap<String, String> = BTreeMap::new();
    for t in &tpaths {
        let h = having(t, reads);
        if h.len() < 2 {
            continue;
        }
        match h[1..].iter().find_map(|x| model_difference(h[0], *x)) {
            Some(d) => _ = why.insert(t.clone(), d),
            None => _ = models.insert(t.clone()),
        }
    }
    // A shared model names only shared models: drop until nothing changes.
    loop {
        let drop = models.iter().find_map(|t| {
            let (m, n, _) = having(t, reads)[0];
            let named = children(m, n).into_iter().chain(refs(m, n).into_values().flatten());
            named.filter(|x| x != t).find(|x| !models.contains(x)).map(|x| (t.clone(), format!("{x}, which it names, is not shared")))
        });
        let Some((t, d)) = drop else { break };
        models.remove(&t);
        why.insert(t, d);
    }
    let mut patches = BTreeSet::new();
    let mut notes: Vec<String> = why.iter().map(|(t, d)| format!("{t}: the model is not shared: {d}")).collect();
    for t in &tpaths {
        let h = having(t, |n| n.update.is_some());
        if h.len() < 2 {
            continue;
        }
        let names = |n: &DNode| n.update.iter().flatten().map(|f| f.name.clone()).collect::<BTreeSet<_>>();
        let who = h.iter().map(|x| x.2).collect::<Vec<_>>().join(" and ");
        if !models.contains(t) {
            notes.push(format!("{t}: the patch of {who} is not shared: the model is not"));
        } else if h.iter().any(|x| names(x.1) != names(h[0].1)) {
            notes.push(format!("{t}: the patch is not shared: {who} may change other fields"));
        } else {
            patches.insert(t.clone());
        }
    }
    Ok(Unit { modules, models, patches, notes })
}
