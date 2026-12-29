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

/// The reference entries of a node: (field, target node key).
type RefEntries = Vec<(String, Vec<u8>)>;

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
        let rewrite = o.rewrite_refs;
        if rewrite {
            super::rename::same_parent(&src_steps, &dsteps)?;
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
            // A node the profile hides is answered as an insert of its key is.
            if self.hidden(v, tx, agg, &tenant, &dsteps)? {
                return Err(Problem::new(404, "not-found", format!("{dest_path}: not found")).with("path", dest_path.clone()).with("reason", "node-missing"));
            }
            return Err(Problem::new(409, "conflict", format!("{dest_path}: the node exists")).with("reason", "exists"));
        }
        // The subtree, in key order: measured first, so that one over the node limit, or over
        // what the transaction may still write, is not read.
        // The limit holds for all moves and copies of a caller's transaction together.
        let left = match b.room {
            Some(_) => MAX_RELOCATE.min(super::write::MAX_RELOCATED_IN_ALL.saturating_sub(b.relocated)),
            None => MAX_RELOCATE,
        };
        let too_many = !tx.fits(&sk, end.as_deref(), left, usize::MAX, true)?;
        if let Some(room) = b.room
            && !too_many
            && !tx.fits(&sk, end.as_deref(), left, room.hard.saturating_sub(tx.write_bytes()), false)?
        {
            return Err(super::write::part_hint(super::write::over_bytes(None, room.max), [o.op.as_str()]));
        }
        let nodes = if too_many { vec![] } else { Src::scan(tx, &sk, end.as_deref())? };
        if too_many || nodes.len() > left {
            // A subtree over the limit of one operation says so, whatever earlier ones used.
            let alone = left == MAX_RELOCATE || !tx.fits(&sk, end.as_deref(), MAX_RELOCATE, usize::MAX, true)? || nodes.len() > MAX_RELOCATE;
            let (why, limit) = if alone {
                (format!("the subtree has more than {MAX_RELOCATE} nodes; {} it in parts", o.op), MAX_RELOCATE)
            } else {
                let all = super::write::MAX_RELOCATED_IN_ALL;
                (format!("the moves and copies of one transaction rewrite more than {all} nodes; send them in parts"), all)
            };
            return Err(Problem::new(413, "txn-too-large", format!("{} {src_path}: {why}", o.op)).with("limit", limit as u64));
        }
        b.relocated += nodes.len();
        let ns = agg.ns(&tenant).len();
        let referenced = self.is_referenced(agg);
        let mut plan = Vec::with_capacity(nodes.len());
        let mut referrers = std::collections::BTreeSet::new();
        // `rewrite_refs`: for each node of the plan, its fields with the references that lead into the subtree rewritten.
        let mut remapped: Vec<Option<Vec<(String, oliviadb_core::json::Json)>>> = vec![];
        // The reference entries of each node of the plan before the move and after it.
        let mut olds: Vec<RefEntries> = vec![];
        let mut news: Vec<RefEntries> = vec![];
        for (k, val) in &nodes {
            let steps = agg.steps_of(&k[ns..])?;
            let ty = &agg.types[steps.last().unwrap().ty];
            let fields = match self.open_value_raw(tx, agg, &tenant, k, val, true)? {
                Opened::Fields(f, _) => f,
                Opened::Expired => return Err(super::keys::internal("an expired node opened as such by a raw read")),
                Opened::Erased => return Err(inv(format!("{} {src_path}: {} is erased", o.op, self.node_path(&tenant, k)))),
            };
            if !self.admits(v, tx, ty, &fields)? {
                return Err(Problem::new(
                    403,
                    "forbidden",
                    format!("{}: {src_path}: the profile's rows hide a node of the subtree", oliviadb_mcp::REFUSED_BY_PROFILE),
                ));
            }
            let old_t = self.ref_targets(tx, agg, &tenant, &steps, &fields)?;
            // A reference by path is a position: it is rewritten with `rewrite_refs`, else the subtree is refused.
            if !rewrite && let Some((field, _)) = old_t.iter().find(|(f, _)| ty.refs.iter().any(|r| r.field == *f && r.by.is_none() && r.key_part.is_none())) {
                return Err(inv(format!(
                    "{} {src_path}: {} holds a reference ({}.{field}); a subtree with references by path is not relocated (`rewrite_refs` rewrites them on a rename; a reference by index or a key part is moved with the node)",
                    o.op,
                    self.node_path(&tenant, k),
                    ty.name
                ))
                .with("field", field.clone()));
            }
            if mv && referenced {
                self.referrers_of(tx, &tenant, k, &sk, &mut referrers)?;
            }
            let mut nk = dk.clone();
            nk.extend_from_slice(&k[sk.len()..]);
            let nsteps = agg.steps_of(&nk[ns..])?;
            let ty = steps.last().unwrap().ty;
            let listing = if agg.types[ty].listing.is_some() { tx.get(&self.listing_key(agg, &tenant, ty, k))? } else { None };
            let m = super::rename::Moved { from: &sk, to: &dk, ns };
            let new_fields = if rewrite { self.remap_fields(agg, &tenant, &steps, &fields, &m)? } else { None };
            // Where the node's references lead afterwards: a node of the subtree that was named moves with
            // it, and a key part names the node its new key says.
            let mut new_t = vec![];
            for (field, t) in &old_t {
                let key_part = agg.types[steps.last().unwrap().ty].refs.iter().find(|r| r.field == *field).and_then(|r| r.key_part);
                new_t.push((
                    field.clone(),
                    match key_part {
                        Some(_) => self
                            .ref_targets(tx, agg, &tenant, &nsteps, new_fields.as_deref().unwrap_or(&fields))?
                            .into_iter()
                            .find(|(f, _)| f == field)
                            .map(|x| x.1)
                            .unwrap_or_else(|| t.clone()),
                        None if m.holds(t) => m.map(t),
                        None => t.clone(),
                    },
                ));
            }
            if mv {
                // The value of a unique index that references go by does not change while they exist.
                let old_e = self.index_entries(agg, &tenant, &steps, k, &fields, tx)?;
                let new_e = self.index_entries(agg, &tenant, &nsteps, &nk, new_fields.as_deref().unwrap_or(&fields), tx)?;
                self.by_index_stays(tx, &tenant, k, &old_e, &new_e, &format!("move {src_path}"))?;
            }
            remapped.push(new_fields);
            olds.push(old_t);
            news.push(new_t);
            plan.push((k.clone(), val.clone(), fields, steps, nk, nsteps, listing));
        }
        // Grants for what is below the node: every type met, once.
        let mut met = std::collections::BTreeSet::new();
        for (_, _, _, steps, _, nsteps, _) in &plan {
            if !met.insert(steps.last().unwrap().ty) {
                continue;
            }
            // A node is named only to a caller who may read it: the request did not name it.
            let readable = v.guard.check(&agg.guard_path_of(steps), &Access::Get).allowed;
            for (sp, right, access) in [
                (agg.guard_path_of(steps), if mv { "delete" } else { "get" }, if mv { Access::Delete } else { Access::Get }),
                (agg.guard_path_of(nsteps), "insert", Access::Insert),
            ] {
                let d = v.guard.check(&sp, &access);
                if !d.allowed {
                    let mut p = problem_of(&d);
                    if d.status == 403 {
                        p.detail = if readable {
                            format!("{} {src_path}: {}, which is part of the subtree", o.op, d.reason)
                        } else {
                            format!("{} {src_path}: the profile does not grant {right} on a node of the subtree that you may not read", o.op)
                        };
                    }
                    return Err(p);
                }
            }
        }
        // The nodes that refer to the subtree, read before anything is written.
        let moved = super::rename::Moved { from: &sk, to: &dk, ns };
        let referrer_plans = self.plan_referrers(v, tx, &tenant, &src_path, &moved, rewrite, &referrers)?;
        // A move first: every old entry goes, so that the new ones meet no unique entry of their own.
        if mv {
            for (i, (k, _, fields, steps, _, _, _)) in plan.iter().enumerate() {
                let (_, _, _, _, nk, nsteps, _) = &plan[i];
                let new_fields = remapped.get(i).and_then(|x| x.as_deref()).unwrap_or(fields);
                let new_e = self.index_entries(agg, &tenant, nsteps, nk, new_fields, tx)?;
                for (ek, _) in self.index_entries(agg, &tenant, steps, k, fields, tx)? {
                    if new_e.iter().any(|(n, _)| *n == ek) {
                        self.lift_entry(tx, &tenant, &ek, k)?;
                    } else {
                        self.remove_entry(tx, &tenant, &ek, k)?;
                    }
                }
                let ty = steps.last().unwrap().ty;
                if agg.types[ty].listing.is_some() {
                    tx.delete(&self.listing_key(agg, &tenant, ty, k))?;
                }
                for (_, t) in &olds[i] {
                    tx.delete(&super::index::ref_key(&tenant, t, k))?;
                }
                tx.delete(k)?;
            }
        }
        for (i, (_, val, old_fields, steps, nk, nsteps, listing)) in plan.iter().enumerate() {
            let ty = steps.last().unwrap().ty;
            let new_fields = remapped.get(i).and_then(|x| x.as_ref());
            let fields = new_fields.unwrap_or(old_fields);
            // Where the node refers to (its own references, and a key part that names a node): the
            // reference entries under the new key; a key part must name a node that exists.
            for (field, t) in &news[i] {
                if agg.types[ty].refs.iter().any(|r| r.field == *field && r.key_part.is_some()) && tx.get(t)?.is_none() {
                    return Err(inv(format!(
                        "{} {src_path}: the new key of {} names {}, which does not exist ({field})",
                        o.op,
                        self.node_path(&tenant, nk),
                        self.node_path(&tenant, t)
                    ))
                    .with("field", field.clone()));
                }
                tx.put(&super::index::ref_key(&tenant, t, nk), field.as_bytes())?;
            }
            let (val, listing) = match new_fields {
                None => (val.clone(), listing.clone()),
                Some(nf) => {
                    let (stored, data, layout) = self.encode_node(tx, reg, agg, &tenant, nsteps, nk, nf)?;
                    let l = match &agg.types[ty].listing {
                        None => None,
                        Some(l) if l.include.is_empty() => Some(vec![]),
                        Some(l) if l.all => Some(stored.clone()),
                        Some(l) => {
                            let part = super::rows::redact(&agg.types[ty].codec, &data, &l.zero)?;
                            Some(self.seal(agg, &tenant, nsteps, nk, layout, &part)?)
                        }
                    };
                    (stored, l)
                }
            };
            let (val, listing) = (&val, &listing);
            for (ek, ev) in self.index_entries(agg, &tenant, nsteps, nk, fields, tx)? {
                self.add_entry(tx, &tenant, &ek, &ev, false)?;
                if mv && let Some(ix) = super::index::unique_of(self, &tenant, &ek) {
                    self.owner_renamed(tx, ix, &ek)?;
                }
            }
            if let Some(ev) = listing {
                // The listing entry's value does not hold the path (no data subject here): the old one, under the new key.
                tx.put(&self.listing_key(agg, &tenant, ty, nk), ev)?;
            }
            tx.put(nk, val)?;
        }
        b.records.insert((agg.name.clone(), agg.seg_text(&src_steps[0])));
        b.records.insert((agg.name.clone(), agg.seg_text(&dsteps[0])));
        let mut result = json!({"op": o.op, "path": src_path, "to": dest_path, "nodes": plan.len()});
        // The nodes that referred to the subtree, outside it: their entries follow it, and with `rewrite_refs`
        // their values are written with the new paths.
        let n = self.apply_referrers(tx, b, reg, &tenant, &referrer_plans)?;
        if rewrite {
            result["rewritten"] = json!(n);
        }
        b.results.push(result);
        Ok(())
    }
}
