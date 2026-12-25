// SPDX-License-Identifier: Apache-2.0
//! The subtrees of API 2 (`spec/sdk-dsl.md` 3.6): for each node type a `get X/**` grant reaches
//! with something under it (with `--admin`, every type that has children), a type holding the node
//! and one typed list per child type, filled from a tree read.

use super::dsl::{DslOptions, plural};
use super::v2::{V2Model, V2Node};
use super::{ReadSource, model};
use crate::ir::Schema;

#[derive(Debug, Clone)]
pub struct V2Child {
    /// The member of the subtree: the plural of the child's step (`Order` gives `Orders`), in the
    /// schema's spelling; each language writes it in its own case.
    pub member: String,
    /// The child's name in the answer's `children`.
    pub leaf: String,
    /// The type of one item: the child's subtree, or its read type when nothing is under it.
    pub ty: String,
    pub is_subtree: bool,
}

#[derive(Debug, Clone)]
pub struct V2Subtree {
    /// `CustomerSubtree`.
    pub name: String,
    pub tpath: String,
    /// The read type of the node itself.
    pub read: String,
    pub children: Vec<V2Child>,
}

/// The read a tree answer shows a node by.
fn tree_read(n: &V2Node) -> Option<&str> {
    let by = |s: ReadSource| n.reads.iter().find(|r| r.sources.contains(&s));
    by(ReadSource::Tree).or_else(|| by(ReadSource::Get)).or_else(|| n.reads.first()).map(|r| r.name.as_str())
}

/// The subtrees of the model, each after the ones it holds.
pub fn subtrees(sc: &Schema, opts: &DslOptions, m: &V2Model) -> Result<Vec<V2Subtree>, String> {
    // The child types a tree answer may hold, per type.
    let mut under: Vec<(String, Vec<String>)> = vec![];
    match &m.profile {
        Some(p) => {
            let api = model(sc, p)?;
            for n in &api.nodes {
                if let Some(t) = &n.tree {
                    let kids = t.iter().map(|(leaf, _)| leaf.clone()).collect();
                    under.push((n.tpath.clone(), kids));
                }
            }
        }
        None => {
            for n in &m.nodes {
                let def = sc.node(&n.tpath).ok_or_else(|| format!("no type {}", n.tpath))?;
                under.push((n.tpath.clone(), def.children.iter().map(|c| c.name.clone()).collect()));
            }
        }
    }
    under.retain(|(_, k)| !k.is_empty());
    // A child's path is longer than its parent's: deepest first defines a type before its use.
    under.sort_by(|a, b| b.0.matches('/').count().cmp(&a.0.matches('/').count()).then_with(|| a.0.cmp(&b.0)));
    let node = |tpath: &str| m.nodes.iter().find(|n| n.tpath == tpath).ok_or_else(|| format!("no read of {tpath}"));
    let mut out: Vec<V2Subtree> = vec![];
    for (tpath, kids) in &under {
        let n = node(tpath)?;
        let read = tree_read(n).ok_or_else(|| format!("no read of {tpath}"))?.to_string();
        let name = format!("{}Subtree", n.base);
        if m.nodes.iter().any(|x| x.base == name || x.reads.iter().any(|r| r.name == name)) {
            return Err(format!("--api 2: the subtree type of {tpath} and a type of the schema would both be {name}"));
        }
        let mut children = vec![];
        for leaf in kids {
            let cp = format!("{tpath}/{leaf}");
            let c = node(&cp)?;
            let sub = out.iter().find(|s| s.tpath == cp);
            let ty = match sub {
                Some(s) => s.name.clone(),
                None => tree_read(c).ok_or_else(|| format!("no read of {cp}"))?.to_string(),
            };
            let member = opts.plurals.get(leaf).cloned().unwrap_or_else(|| plural(leaf));
            if member.eq_ignore_ascii_case("node") {
                return Err(format!("--api 2: the list of {cp} and the node of {name} would both be `node`; name a plural (--plural)"));
            }
            children.push(V2Child { member, leaf: leaf.clone(), ty, is_subtree: sub.is_some() });
        }
        out.push(V2Subtree { name, tpath: tpath.clone(), read, children });
    }
    Ok(out)
}
