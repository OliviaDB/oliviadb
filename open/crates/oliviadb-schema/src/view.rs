// SPDX-License-Identifier: Apache-2.0
//! Read-only named views (spec/schema.md 4.19): a name over the fields of one node type and the
//! keys of its ancestors, so that programs keep their query when the tree changes.

use crate::ir::{Field, NodeType, Schema, Type, ViewDef};

/// What a column of a view reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// A key part of the node at this level of the type's path (0: the root).
    Key { level: usize, part: usize },
    /// A field of the type itself.
    Field(String),
}

/// A view resolved against the schema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub aggregate: String,
    /// The type names from the root to the viewed type.
    pub path: Vec<String>,
    /// Name, source and type of each column.
    pub columns: Vec<(String, Source, Type)>,
}

/// The view's body resolved, or why it names nothing of this schema.
pub fn resolve(sc: &Schema, v: &ViewDef) -> Result<Resolved, String> {
    let mut names = v.from.split('/');
    let agg = names.next().unwrap_or("");
    let a = sc.aggregate(agg).ok_or_else(|| format!("view {}: no aggregate {agg}", v.name))?;
    let mut nodes: Vec<&NodeType> = vec![&a.root];
    let mut at = &a.root;
    for t in names {
        at = at.children.iter().find(|c| c.name == t).ok_or_else(|| format!("view {}: {} has no child type {t}", v.name, at.name))?;
        nodes.push(at);
    }
    let depth = nodes.len() - 1;
    let mut columns: Vec<(String, Source, Type)> = vec![];
    for (name, source) in &v.columns {
        if columns.iter().any(|(n, _, _)| n == name) {
            return Err(format!("view {}: column {name} is declared twice", v.name));
        }
        let mut rest = source.as_str();
        let mut up = 0;
        while let Some(r) = rest.strip_prefix("../") {
            rest = r;
            up += 1;
        }
        if up > depth {
            return Err(format!("view {}: {source} leads above {}", v.name, a.root.name));
        }
        let level = depth - up;
        let node = nodes[level];
        if let Some((part, k)) = node.key.iter().enumerate().find(|(_, k)| k.name == rest) {
            columns.push((name.clone(), Source::Key { level, part }, k.ty.clone()));
        } else if up == 0 {
            let f: &Field =
                node.all_fields().find(|f| f.name == rest).ok_or_else(|| format!("view {}: {} has no field or key part {rest}", v.name, node.name))?;
            columns.push((name.clone(), Source::Field(f.name.clone()), f.ty.clone()));
        } else {
            return Err(format!("view {}: {source}: of an ancestor only the key parts can be read, and {} has none called {rest}", v.name, node.name));
        }
    }
    if columns.is_empty() {
        return Err(format!("view {}: no columns", v.name));
    }
    Ok(Resolved { aggregate: a.name.clone(), path: nodes.iter().map(|n| n.name.clone()).collect(), columns })
}
