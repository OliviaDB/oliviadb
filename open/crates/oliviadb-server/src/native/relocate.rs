// SPDX-License-Identifier: Apache-2.0
//! `move` and `copy` of a subtree (spec/native-protocol.md 4.9, issue 241): the node and
//! everything below it written under a new path in the transaction that runs the operation,
//! so a reader sees the subtree at the old place or at the new one, never at both and never
//! at neither. A `move` deletes what it leaves.
//!
//! A path is a key (path keys, `oliviadb_core::pathkey`: a child's key is its parent's key
//! followed by its own component), so relocating a subtree is a rewrite of every key in it:
//! its cost is the number of nodes below the node, each node read once and written once
//! (twice with a move: its old key goes), with the node's index, listing-index and
//! reference entries. Nothing outside the subtree is written. The stored value of a node does
//! not hold its path, so it is copied as it is.
//!
//! What is refused, by name: another type at the destination, a destination inside the
//! subtree, a data-subject aggregate (its values are sealed with the key), a subtree whose
//! nodes hold references (`ref` values are positions: they would have to be resolved again),
//! and a move of nodes other nodes refer to. They are listed in docs/limits.md.

use super::keys::{PStep, Src, Step, inv};
use super::write::{Batch, WriteOp};
use super::{Agg, Native, Opened, View, problem_of, store::Transaction};
use crate::Problem;
use oliviadb_schema::guard::Access;
use serde_json::json;

/// The most nodes one `move` or `copy` rewrites; a larger subtree is refused (413) before
/// anything is written, and is moved in parts.
pub const MAX_RELOCATE: usize = 10_000;

impl Native {
    /// The grants a `move` or `copy` needs, checked before the transaction runs: the source
    /// is read (copy) or deleted (move), the destination inserted.
    pub(super) fn relocate_access(&self, v: &View, o: &WriteOp, agg: &Agg, steps: &[PStep], list: Option<usize>) -> Result<Access, Problem> {
        let to = o.to.as_deref().ok_or_else(|| inv(format!("{} {}: to missing", o.op, o.path)))?;
        if to.contains('$') {
            return Err(inv(format!("{} {}: to names a path, without $names", o.op, o.path)));
        }
        if o.fields.is_some() || o.add.is_some() || o.since.is_some() || o.if_exists || o.cond.is_some() || !o.bind.is_empty() {
            return Err(inv(format!("{} takes path, to and position only", o.op)));
        }
        if list.is_some() || steps.is_empty() {
            return Err(inv(format!("{}: a {} names one node (the path ends with its key)", o.path, o.op)));
        }
        let (dagg, dsteps, dlist) = self.parse(to, false)?;
        if dsteps.is_empty() {
            return Err(inv(format!("{to}: the destination of a {} is a node path", o.op)));
        }
        let (sty, dty) = (steps.last().unwrap().ty, dlist.unwrap_or_else(|| dsteps.last().unwrap().ty));
        if dagg.name != agg.name || dagg.types[dty].tpath != agg.types[sty].tpath {
            return Err(inv(format!(
                "{} {}: the destination {to} is of another type ({} instead of {}); a subtree is {} to a place of the same type",
                o.op, o.path, dagg.types[dty].tpath, agg.types[sty].tpath, o.op
            )));
        }
        let ins = v.guard.check(&dagg.guard_path(&dsteps, dlist), &Access::Insert);
        if !ins.allowed {
            return Err(problem_of(&ins));
        }
        Ok(if o.op == "move" { Access::Delete } else { Access::Get })
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn relocate(
        &self,
        v: &View,
        tx: &mut dyn Transaction,
        b: &mut Batch,
        reg: &mut Vec<(String, usize, u32)>,
        o: &WriteOp,
        agg: &Agg,
        psteps: &[PStep],
    ) -> Result<(), Problem> {
        let _ = reg;
        let tenant = v.tenant().to_string();
        let mv = o.op == "move";
        let (src_steps, _) = agg.resolve(tx, &tenant, psteps, false)?;
        let src_path = agg.path_text(&src_steps);
        let missing = || Problem::new(404, "not-found", format!("{src_path}: not found")).with("reason", "node-missing");
        let n = src_steps.len();
        if !self.ancestors_visible(v, tx, agg, &src_steps, n - 1)? {
            return Err(missing());
        }
        let sk = agg.key(&tenant, &src_steps)?;
        let stored = tx.get(&sk)?.ok_or_else(missing)?;
        match self.open_value(tx, agg, &tenant, &sk, &stored, true)? {
            Opened::Fields(f, _) if self.admits(v, tx, &agg.types[src_steps[n - 1].ty], &f)? => {}
            _ => return Err(missing()),
        }
        if agg.subject {
            return Err(inv(format!(
                "{} {src_path}: {} is a data-subject aggregate, whose values are sealed with their keys; a subtree of it is not relocated",
                o.op, agg.name
            )));
        }
        // The destination.
        let to = o.to.as_deref().unwrap();
        let (_, dpsteps, dlist) = self.parse(to, false)?;
        let (mut dsteps, mut unnamed) = agg.resolve(tx, &tenant, &dpsteps, true)?;
        if let Some(lt) = dlist {
            dsteps.push(Step { ty: lt, key: vec![], ord: None });
            unnamed = true;
        }
        let dn = dsteps.len();
        if agg.twin(dsteps[dn - 1].ty) && unnamed {
            dsteps[dn - 1].ord = Some(self.place_twin(tx, agg, &tenant, &dsteps, o.position.as_ref())?);
        } else if o.position.is_some() {
            return Err(inv("position: only for a new twin (a destination without ~ordinal)"));
        } else if unnamed {
            return Err(inv(format!("{to}: names no key")));
        }
        let dest_path = agg.path_text(&dsteps);
        if !self.ancestors_visible(v, tx, agg, &dsteps, dn - 1)? {
            return Err(Problem::new(404, "not-found", format!("{dest_path}: the parent does not exist")).with("reason", "parent-missing"));
        }
        if dn > 1 && tx.get(&agg.key(&tenant, &dsteps[..dn - 1])?)?.is_none() {
            return Err(Problem::new(404, "not-found", format!("{dest_path}: the parent {} does not exist", agg.path_text(&dsteps[..dn - 1])))
                .with("reason", "parent-missing"));
        }
        let dk = agg.key(&tenant, &dsteps)?;
        if dk == sk {
            return Err(inv(format!("{} {src_path}: the destination is the node itself", o.op)));
        }
        let end = oliviadb_core::pathkey::prefix_successor(&sk);
        if dk.starts_with(&sk) {
            return Err(inv(format!("{} {src_path}: the destination {dest_path} is inside the subtree", o.op)));
        }
        if tx.get(&dk)?.is_some() {
            return Err(Problem::new(409, "conflict", format!("{dest_path}: the node exists")).with("reason", "exists"));
        }
        // The subtree, in key order.
        let nodes = Src::scan(tx, &sk, end.as_deref())?;
        if nodes.len() > MAX_RELOCATE {
            return Err(Problem::new(
                413,
                "txn-too-large",
                format!("{} {src_path}: the subtree has more than {MAX_RELOCATE} nodes; {} it in parts", o.op, o.op),
            )
            .with("limit", MAX_RELOCATE as u64));
        }
        let ns = agg.ns(&tenant).len();
        let referenced = self.is_referenced(agg);
        let mut plan = Vec::with_capacity(nodes.len());
        for (k, val) in &nodes {
            let steps = agg.steps_of(&k[ns..])?;
            let ty = &agg.types[steps.last().unwrap().ty];
            let fields = match self.open_value(tx, agg, &tenant, k, val, true)? {
                Opened::Fields(f, _) => f,
                Opened::Erased => return Err(inv(format!("{} {src_path}: {} is erased", o.op, self.node_path(&tenant, k)))),
            };
            if !self.admits(v, tx, ty, &fields)? {
                return Err(Problem::new(
                    403,
                    "forbidden",
                    format!("{}: {src_path}: the profile's rows hide {} of the subtree", oliviadb_mcp::REFUSED_BY_PROFILE, self.node_path(&tenant, k)),
                ));
            }
            if let Some((field, _)) = self.ref_targets(agg, &tenant, &steps, &fields)?.into_iter().next() {
                return Err(inv(format!(
                    "{} {src_path}: {} holds a reference ({}.{field}); a subtree with references is not relocated",
                    o.op,
                    self.node_path(&tenant, k),
                    ty.name
                ))
                .with("field", field));
            }
            if mv && referenced {
                // Nodes outside the subtree that refer to a node that goes.
                let rp = super::index::ref_prefix(&tenant, k);
                let rend = oliviadb_core::pathkey::prefix_successor(&rp);
                if let Some((rk, field)) = Src::scan(tx, &rp, rend.as_deref())?.into_iter().next() {
                    let referrer = rk[rp.len()..].to_vec();
                    let field = String::from_utf8_lossy(&field).into_owned();
                    return Err(Problem::new(
                        409,
                        "conflict",
                        format!(
                            "{} is referred to by {} ({field}); a node that is referred to is not moved",
                            self.node_path(&tenant, k),
                            self.node_path(&tenant, &referrer)
                        ),
                    )
                    .with("target", self.node_path(&tenant, k))
                    .with("existing", self.node_path(&tenant, &referrer))
                    .with("field", field));
                }
            }
            let mut nk = dk.clone();
            nk.extend_from_slice(&k[sk.len()..]);
            let nsteps = agg.steps_of(&nk[ns..])?;
            let ty = steps.last().unwrap().ty;
            let listing = if agg.types[ty].listing.is_some() { tx.get(&self.listing_key(agg, &tenant, ty, k))? } else { None };
            plan.push((k.clone(), val.clone(), fields, steps, nk, nsteps, listing));
        }
        // Grants for what is below the node: every type met, once.
        let mut met = std::collections::BTreeSet::new();
        for (_, _, _, steps, _, nsteps, _) in &plan {
            if !met.insert(steps.last().unwrap().ty) {
                continue;
            }
            for (sp, what, access) in
                [(agg.guard_path_of(steps), "read", if mv { Access::Delete } else { Access::Get }), (agg.guard_path_of(nsteps), "insert", Access::Insert)]
            {
                let d = v.guard.check(&sp, &access);
                if !d.allowed {
                    let mut p = problem_of(&d);
                    p.detail = format!("{} {src_path}: the profile does not grant {what} on {sp}, which is part of the subtree ({})", o.op, d.reason);
                    return Err(p);
                }
            }
        }
        // A move first: every old entry goes, so that the new ones meet no unique entry of their own.
        if mv {
            for (k, _, fields, steps, _, _, _) in &plan {
                for (ek, _) in self.index_entries(agg, &tenant, steps, k, fields, Some(false))? {
                    tx.delete(&ek)?;
                }
                let ty = steps.last().unwrap().ty;
                if agg.types[ty].listing.is_some() {
                    tx.delete(&self.listing_key(agg, &tenant, ty, k))?;
                }
                tx.delete(k)?;
            }
        }
        for (_, val, fields, steps, nk, nsteps, listing) in &plan {
            let ty = steps.last().unwrap().ty;
            let _ = ty;
            for (ek, ev) in self.index_entries(agg, &tenant, nsteps, nk, fields, Some(false))? {
                if let Some(ix) = super::index::unique_of(self, &tenant, &ek)
                    && let Some(have) = tx.get(&ek)?
                    && have != *nk
                {
                    let existing = self.node_path(&tenant, &have);
                    return Err(Problem::new(
                        409,
                        "conflict",
                        format!("{}: unique index {ix}: another node has this key ({existing})", self.node_path(&tenant, nk)),
                    )
                    .with("index", ix.to_string())
                    .with("existing", existing)
                    .with("reason", "unique-index"));
                }
                tx.put(&ek, &ev)?;
            }
            if let Some(ev) = listing {
                // The listing entry's value does not hold the path (no data subject here): the old one, under the new key.
                tx.put(&self.listing_key(agg, &tenant, ty, nk), ev)?;
            }
            tx.put(nk, val)?;
        }
        b.records.insert((agg.name.clone(), agg.seg_text(&src_steps[0])));
        b.records.insert((agg.name.clone(), agg.seg_text(&dsteps[0])));
        b.results.push(json!({"op": o.op, "path": src_path, "to": dest_path, "nodes": plan.len()}));
        Ok(())
    }
}
