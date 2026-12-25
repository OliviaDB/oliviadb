// SPDX-License-Identifier: Apache-2.0
//! A node addressed by its type: `Customer/C1/**/Account/A1` (spec/schema.md 4.18).
//!
//! The levels `**` leaves out are found in the data, one level at a time, and the request is then
//! the same request on the one full path found: every check runs on that path.

use super::keys::{self, PStep, Step, inv, unpct};
use super::write::{WriteOp, at_op};
use super::{Agg, Native, View, internal};
use crate::Problem;
use oliviadb_schema::guard::Access;
use std::collections::BTreeMap;

/// The most nodes of the levels left out that one request examines.
const MAX_EXAMINED: usize = 1000;
/// The most for all the different paths of one transaction.
const MAX_EXAMINED_IN_ALL: usize = 100_000;

/// Whether a path names a node by its type.
pub(crate) fn has_gap(path: &str) -> bool {
    path.split('/').any(|s| s == "**")
}

/// The types from a child of `from` down to the type named `name` (names are unique in an aggregate).
fn levels_to(agg: &Agg, from: usize, name: &str) -> Option<Vec<usize>> {
    for c in agg.types[from].children.iter().copied() {
        if agg.types[c].name == name {
            return Some(vec![c]);
        }
        if let Some(mut v) = levels_to(agg, c, name) {
            v.insert(0, c);
            return Some(v);
        }
    }
    None
}

/// One level of the walk: a level named by the request, or one `**` left out (any key).
enum Level {
    Named(PStep),
    Skipped(usize),
}

impl Native {
    /// The operations of a transaction with every path that names a node by its type replaced by
    /// the node's full path. An insert names its parent (spec/schema.md 4.18).
    pub(super) fn expand_ops(&self, v: &View, ops: &[WriteOp]) -> Result<Vec<WriteOp>, Problem> {
        // Equal paths used in the same way name the same node: each is looked up once.
        let mut found: BTreeMap<(&str, &str), String> = BTreeMap::new();
        let mut examined = 0;
        ops.iter()
            .enumerate()
            .map(|(i, o)| {
                if !has_gap(&o.path) {
                    return Ok(o.clone());
                }
                let (kind, access) = match o.op.as_str() {
                    "update" | "put" => ("update", Access::Update { fields: vec![] }),
                    "delete" | "move" => ("delete", Access::Delete),
                    "read" | "unchanged" | "copy" => ("get", Access::Get),
                    _ => return Err(at_op(inv(format!("{} {}: an insert names its parent, not **", o.op, o.path)), i)),
                };
                let readable = |full: &str| self.would_read(v, full);
                let path = match found.get(&(kind, o.path.as_str())) {
                    Some(p) => p.clone(),
                    None => {
                        let p = self.expand_gap(v, &o.path, &access, &readable, &mut examined).map_err(|p| at_op(p, i))?;
                        if examined > MAX_EXAMINED_IN_ALL {
                            return Err(at_op(
                                inv(format!("** would examine more than {MAX_EXAMINED_IN_ALL} nodes in one transaction: name the levels of the paths")),
                                i,
                            ));
                        }
                        found.insert((kind, o.path.as_str()), p.clone());
                        p
                    }
                };
                Ok(WriteOp { path, ..o.clone() })
            })
            .collect()
    }

    /// The levels of a path with `**`, after the aggregate.
    fn gap_levels(&self, agg: &Agg, segs: &[&str]) -> Result<Vec<Level>, Problem> {
        let mut out = vec![];
        let mut ty = 0;
        let mut i = 0;
        while i < segs.len() {
            if out.is_empty() {
                if segs[i] == "**" {
                    return Err(inv("** stands before a type name, after a key"));
                }
                out.push(Level::Named(agg.parse_seg(0, segs[i], false)?));
                i += 1;
                continue;
            }
            let gap = segs[i] == "**";
            if gap {
                i += 1;
            }
            let Some(seg) = segs.get(i) else {
                return Err(inv("** stands before a type name; a path that ends with ** is not a node"));
            };
            let name = unpct(seg)?;
            ty = if gap {
                let chain = levels_to(agg, ty, &name).ok_or_else(|| inv(format!("no type {name} below {}", agg.types[ty].name)))?;
                out.extend(chain[..chain.len() - 1].iter().map(|t| Level::Skipped(*t)));
                chain[chain.len() - 1]
            } else {
                *agg.types[ty]
                    .children
                    .iter()
                    .find(|c| agg.types[**c].name == name)
                    .ok_or_else(|| inv(format!("{} has no child type {name}", agg.types[ty].name)))?
            };
            let Some(key) = segs.get(i + 1) else {
                return Err(inv("a path with ** names a node, not a listing"));
            };
            out.push(Level::Named(agg.parse_seg(ty, key, false)?));
            i += 2;
        }
        Ok(out)
    }

    /// The full path of the node a path with `**` names, among the nodes the caller may act on
    /// with `access`: 404 when there is none, 409 `ambiguous-path` with the candidates when there
    /// are several.
    ///
    /// Candidates the row rules hide are dropped first. `readable` says whether the caller's read of a candidate answers (masks and row rules
    /// included); it is asked only when several candidates remain, so that a node the caller may
    /// not see is neither chosen over another nor named.
    pub(crate) fn expand_gap(&self, v: &View, path: &str, access: &Access, readable: &dyn Fn(&str) -> bool, total: &mut usize) -> Result<String, Problem> {
        let segs: Vec<&str> = path.trim_matches('/').split('/').collect();
        let agg = self.agg(&unpct(segs[0])?)?;
        let levels = self.gap_levels(agg, &segs[1..])?;
        let tenant = v.caller.identity.tenant.as_str();
        let found: Vec<Vec<Step>> = self.read_at(None, |mut src, _| {
            let ns = agg.ns(tenant).len();
            let mut at: Vec<Vec<Step>> = vec![vec![]];
            let mut examined = 0;
            for level in &levels {
                let mut next = vec![];
                for parent in &at {
                    match level {
                        Level::Named(p) => {
                            let key = p.key.as_ref().ok_or_else(|| inv("* is not a key here"))?;
                            let twins = agg.twins(&mut src, tenant, parent, p.ty, key)?;
                            for (n, (k, _)) in twins.iter().enumerate() {
                                let step = agg.steps_of(&k[ns..])?.pop().ok_or_else(|| internal("a stored key without levels"))?;
                                let wanted = match &p.ord {
                                    Some(keys::Ord::Exact(o)) => step.ord.as_ref() == Some(o),
                                    Some(keys::Ord::Pos(at)) => n == *at,
                                    _ => true,
                                };
                                if wanted {
                                    next.push([parent.as_slice(), &[step]].concat());
                                }
                            }
                        }
                        Level::Skipped(t) => {
                            let base = agg.level_prefix(tenant, parent, *t, &[])?;
                            let left = MAX_EXAMINED - examined;
                            let kids =
                                keys::children(&mut src, agg, ns, &base, None, parent.len() + 1, None, None, left + 1, agg.types[*t].children.is_empty())?;
                            if kids.len() > left {
                                return Err(inv(format!("** would examine more than {MAX_EXAMINED} nodes: name the levels of the path")));
                            }
                            examined += kids.len();
                            for (k, _) in kids {
                                let step = agg.steps_of(&k[ns..])?.pop().ok_or_else(|| internal("a stored key without levels"))?;
                                next.push([parent.as_slice(), &[step]].concat());
                            }
                        }
                    }
                }
                at = next;
            }
            *total += examined;
            // A node the caller's rows hide, at any level, is as absent: it is not chosen and
            // not named, also when it is the only one (spec/schema.md 4.18).
            let mut seen = vec![];
            for steps in at {
                if self.ancestors_visible(v, &mut src, agg, &steps, steps.len())? {
                    seen.push(steps);
                }
            }
            Ok(seen)
        })?;
        let may = |steps: &[Step], access: &Access| {
            let ps: Vec<PStep> = steps.iter().map(|s| PStep { ty: s.ty, key: Some(s.key.clone()), ord: None }).collect();
            v.guard.check(&agg.guard_path(&ps, None), access).allowed
        };
        let mut allowed: Vec<(&Vec<Step>, String)> = found.iter().filter(|s| may(s, access)).map(|s| (s, agg.path_text(s))).collect();
        if allowed.len() > 1 {
            allowed.retain(|(s, full)| !may(s, &Access::Get) || readable(full));
        }
        let allowed: Vec<String> = allowed.into_iter().map(|(_, full)| full).collect();
        match allowed.len() {
            0 => Err(Problem::new(404, "not-found", format!("{path}: no such node"))),
            1 => Ok(allowed.into_iter().next().unwrap_or_default()),
            n => Err(Problem::new(409, "conflict", format!("{path}: {n} nodes match, name the levels of the path"))
                .with("reason", "ambiguous-path")
                .with("candidates", allowed)),
        }
    }
}
