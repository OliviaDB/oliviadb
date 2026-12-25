// SPDX-License-Identifier: Apache-2.0
//! Access paths of grants (`Customer/{id}/Account/*/Txn/**`) and their resolution
//! against the aggregates.

use crate::ir::{Aggregate, NodeType, Schema};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// `{name}`: the caller names one key.
    Key(String),
    /// `*`: any key.
    Any,
    /// A child type.
    Type(String),
    /// `**` (last): the node and everything under it.
    Rest,
}

/// A parsed grant path: the aggregate, then key and type steps alternating (the root's
/// key first).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantPath {
    pub aggregate: String,
    pub steps: Vec<Step>,
}

impl GrantPath {
    pub fn parse(p: &str) -> Result<GrantPath, String> {
        let mut it = p.split('/');
        let aggregate = it.next().filter(|x| !x.is_empty()).ok_or_else(|| format!("{p}: empty path"))?.to_string();
        let mut steps = vec![];
        // Key positions alternate with type positions; `**` may stand at either, last.
        let mut want_key = true;
        let parts: Vec<&str> = it.collect();
        for (i, c) in parts.iter().enumerate() {
            if *c == "**" {
                if i + 1 != parts.len() {
                    return Err(format!("{p}: ** must be last"));
                }
                steps.push(Step::Rest);
                break;
            }
            if want_key {
                if *c == "*" {
                    steps.push(Step::Any);
                } else if c.len() > 2 && c.starts_with('{') && c.ends_with('}') {
                    steps.push(Step::Key(c[1..c.len() - 1].to_string()));
                } else {
                    return Err(format!("{p}: a key ({{name}} or *) expected where {c:?} stands"));
                }
            } else {
                if c.is_empty() || *c == "*" || c.starts_with('{') {
                    return Err(format!("{p}: a type name expected where {c:?} stands"));
                }
                steps.push(Step::Type(c.to_string()));
            }
            want_key = !want_key;
        }
        Ok(GrantPath { aggregate, steps })
    }

    /// Whether the path names a node (ends with a key) rather than a list of nodes of a
    /// type (ends with the aggregate or a type).
    pub fn ends_with_key(&self) -> bool {
        matches!(self.steps.last(), Some(Step::Key(_) | Step::Any))
    }

    pub fn subtree(&self) -> bool {
        self.steps.last() == Some(&Step::Rest)
    }

    /// The type path of the node type the path ends at (`Agg/Child/...`).
    pub fn type_path(&self) -> String {
        let mut s = self.aggregate.clone();
        for st in &self.steps {
            if let Step::Type(t) = st {
                s.push('/');
                s.push_str(t);
            }
        }
        s
    }

    /// The node types along the path, resolved in the schema: the aggregate and the type
    /// the path ends at.
    pub fn resolve<'a>(&self, sc: &'a Schema) -> Result<(&'a Aggregate, &'a NodeType), String> {
        let a = sc.aggregate(&self.aggregate).ok_or_else(|| format!("no aggregate {}", self.aggregate))?;
        let mut n = &a.root;
        for st in &self.steps {
            if let Step::Type(t) = st {
                n = n.children.iter().find(|c| &c.name == t).ok_or_else(|| format!("{} has no child type {t}", n.name))?;
            }
        }
        Ok((a, n))
    }

    /// Whether every key on the path up to the last type is named (`{x}`), so the
    /// nodes it reaches share one key prefix.
    pub fn keyed_prefix(&self) -> bool {
        !self.steps.contains(&Step::Any)
    }
}

/// One step of a concrete data path: a type and whether a key is given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataStep {
    pub ty: String,
    pub keyed: bool,
}

/// Whether a request on a concrete path (the aggregate, then types each with or without
/// a key; the root type is the first step) is covered by a grant path. `exact`: the
/// request must end where the grant ends (a `get` of a node, a `list` of a type);
/// otherwise the grant may cover it as a prefix with `**`.
pub fn covers(g: &GrantPath, aggregate: &str, data: &[DataStep]) -> bool {
    if g.aggregate != aggregate {
        return false;
    }
    // Flatten the request into the grant's step language: root key, then type, key...
    let mut req: Vec<(bool, Option<&str>)> = vec![]; // (is key, type name)
    for (i, d) in data.iter().enumerate() {
        if i > 0 {
            req.push((false, Some(d.ty.as_str())));
        }
        if d.keyed {
            req.push((true, None));
        } else if i + 1 != data.len() {
            // Only the last step may be a listing.
            return false;
        }
    }
    let mut gi = 0;
    for r in &req {
        match g.steps.get(gi) {
            Some(Step::Rest) => return true,
            None => return false,
            Some(Step::Key(_) | Step::Any) if r.0 => {}
            Some(Step::Type(t)) if !r.0 && Some(t.as_str()) == r.1 => {}
            _ => return false,
        }
        gi += 1;
    }
    gi == g.steps.len() || g.steps.get(gi) == Some(&Step::Rest)
}

/// The path with every `**` that stands before a type name replaced by the levels down to that type,
/// any key at each (spec/schema.md 4.18: `Customer/{c}/**/Account/{a}` is
/// `Customer/{c}/Contract/*/Account/{a}`). `None`: the path leaves nothing out.
pub fn expand(path: &str, sc: &Schema) -> Result<Option<String>, String> {
    let parts: Vec<&str> = path.split('/').collect();
    if parts.len() < 2 || !parts[..parts.len() - 1].contains(&"**") {
        return Ok(None);
    }
    let a = sc.aggregate(parts[0]).ok_or_else(|| format!("no aggregate {}", parts[0]))?;
    let mut n = &a.root;
    let mut out = vec![parts[0].to_string()];
    let mut i = 1;
    // A type name stands after a key; the root's key comes first.
    let mut want_key = true;
    while i < parts.len() {
        let c = parts[i];
        if c == "**" && i + 1 < parts.len() {
            if want_key {
                return Err(format!("{path}: ** stands before a type name, after a key"));
            }
            let target = parts[i + 1];
            let chain = levels_to(n, target).ok_or_else(|| format!("{path}: no type {target} below {}", n.name))?;
            for (k, t) in chain.iter().enumerate() {
                out.push(t.name.clone());
                if k + 1 < chain.len() {
                    out.push("*".into());
                }
                n = t;
            }
            want_key = true;
            i += 2;
            continue;
        }
        if !want_key && c != "**" {
            n = n.children.iter().find(|x| x.name == c).ok_or_else(|| format!("{} has no child type {c}", n.name))?;
        }
        out.push(c.to_string());
        want_key = !want_key;
        i += 1;
    }
    Ok(Some(out.join("/")))
}

/// The types from a child of `n` down to the type named `name` (names are unique in an aggregate).
fn levels_to<'a>(n: &'a NodeType, name: &str) -> Option<Vec<&'a NodeType>> {
    for c in &n.children {
        if c.name == name {
            return Some(vec![c]);
        }
        if let Some(mut v) = levels_to(c, name) {
            v.insert(0, c);
            return Some(v);
        }
    }
    None
}

/// Fill in the levels of every grant path that leaves some out, keeping the written form in
/// `declared`. A path that cannot be filled in stays, and validation says why.
pub fn expand_gaps(sc: &mut Schema) {
    let done: Vec<Vec<Option<String>>> = sc.profiles.iter().map(|p| p.grants.iter().map(|g| expand(&g.path, sc).ok().flatten()).collect()).collect();
    for (p, d) in sc.profiles.iter_mut().zip(done) {
        for (g, full) in p.grants.iter_mut().zip(d) {
            if let Some(full) = full {
                g.declared = Some(std::mem::replace(&mut g.path, full));
            }
        }
    }
}
