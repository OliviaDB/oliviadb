// SPDX-License-Identifier: Apache-2.0
//! `move` with `rewrite_refs` (spec/native-protocol.md 4.9, OliviaDB/oliviadb#460): a node is given
//! another key in its parent, and the references to it and to the nodes below it are rewritten in
//! the transaction that moves it. A `ref` value is the keys of the levels of its target
//! (`C1/A1`), so a reference to a node that goes is rewritten to the path it has afterwards, as
//! `ON UPDATE CASCADE` rewrites the referencing rows of a foreign key (PostgreSQL 16
//! documentation, 5.4.5 "Foreign Keys"). The referrers are found through the reference entries
//! the server keeps for every `ref` value (`index::ref_key`), so the cost is the number of
//! referring nodes, not a scan.

use super::index::{ref_key, ref_prefix};
use super::keys::{Src, Step, inv};
use super::write::{Batch, field_problem};
use super::{Agg, Native, Opened, View, problem_of, store::Transaction};
use crate::Problem;
use oliviadb_core::json::Json;
use oliviadb_schema::guard::Access;
use std::collections::{BTreeMap, BTreeSet};

/// A node outside the moved subtree that refers to it, planned before the move is written.
pub(super) struct Referrer<'a> {
    key: Vec<u8>,
    ra: &'a Agg,
    rty: usize,
    rsteps: Vec<Step>,
    old: Vec<(String, Json)>,
    /// The fields with the references rewritten; `None` when none changes.
    new: Option<Vec<(String, Json)>>,
    old_t: Vec<(String, Vec<u8>)>,
    new_t: Vec<(String, Vec<u8>)>,
}

/// A subtree that is given a new place: its old root key, the new one, and the length of the
/// aggregate's namespace prefix of the keys.
pub(super) struct Moved<'a> {
    pub from: &'a [u8],
    pub to: &'a [u8],
    pub ns: usize,
}

impl Moved<'_> {
    pub(super) fn holds(&self, k: &[u8]) -> bool {
        k.starts_with(self.from)
    }

    pub(super) fn map(&self, k: &[u8]) -> Vec<u8> {
        let mut n = self.to.to_vec();
        n.extend_from_slice(&k[self.from.len()..]);
        n
    }
}

impl Native {
    /// The fields of a node whose references lead into the moved subtree, with those references
    /// in the form they have after the move; `None` when no reference of the node changes. The
    /// node's own steps are those it has at the time of the call (`steps`), `new_steps` the ones
    /// it has afterwards (the same for a node outside the subtree).
    pub(super) fn remap_fields(
        &self,
        agg: &Agg,
        tenant: &str,
        steps: &[Step],
        fields: &[(String, Json)],
        m: &Moved,
    ) -> Result<Option<Vec<(String, Json)>>, Problem> {
        let ty = &agg.types[steps.last().unwrap().ty];
        let mut out = fields.to_vec();
        let mut changed = false;
        for r in ty.refs.iter().filter(|r| r.key_part.is_none() && r.by.is_none()) {
            let Some(i) = out.iter().position(|(n, _)| *n == r.field) else { continue };
            let Json::Str(val) = out[i].1.clone() else { continue };
            if val.is_empty() {
                continue;
            }
            let (ta, ts) = self.ref_resolve(agg, tenant, steps, r, &val)?;
            let tk = ta.key(tenant, &ts)?;
            if !m.holds(&tk) {
                continue;
            }
            let nts = ta.steps_of(&m.map(&tk)[m.ns..])?;
            let nv = self.ref_text(ta, r, &nts);
            if nv != val {
                out[i].1 = Json::Str(nv);
                changed = true;
            }
        }
        Ok(changed.then_some(out))
    }

    /// A node's value as stored, from its fields, in the current layout.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn encode_node(
        &self,
        tx: &mut dyn Transaction,
        reg: &mut Vec<(String, usize, u32)>,
        agg: &Agg,
        tenant: &str,
        steps: &[Step],
        key: &[u8],
        fields: &[(String, Json)],
    ) -> Result<(Vec<u8>, Vec<u8>, u32), Problem> {
        let ty = steps.last().unwrap().ty;
        let map: BTreeMap<String, Json> = fields.iter().cloned().collect();
        let data = agg.types[ty].codec.encode(&map).map_err(field_problem)?;
        let layout = self.layout_no(tx, agg, ty, reg)?;
        let stored = self.seal(agg, tenant, steps, key, layout, &data)?;
        Ok((stored, data, layout))
    }

    /// The nodes outside the moved subtree that refer to a node of it, read before anything is
    /// written (a reference by index is found through the index, which the move changes): for
    /// each, its fields with the references rewritten (`rewrite`), and the reference entries
    /// before and after. A reference that is a key part cannot be rewritten (the node's own key
    /// would change), and a reference by path is not rewritten without `rewrite_refs`: the move is
    /// refused, naming the node. A reference by index stays as it is, its entry follows the node.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn plan_referrers<'a>(
        &'a self,
        v: &View,
        tx: &mut dyn Transaction,
        tenant: &str,
        src_path: &str,
        m: &Moved,
        rewrite: bool,
        referrers: &BTreeSet<Vec<u8>>,
    ) -> Result<Vec<Referrer<'a>>, Problem> {
        let mut out = vec![];
        for rk in referrers {
            let Some((ra, rty)) = self.type_of(tenant, rk) else { continue };
            let rsteps = ra.steps_of(&rk[ra.ns(tenant).len()..])?;
            let Some(stored) = tx.get(rk)? else { continue };
            let Opened::Fields(old, _) = self.open_value_raw(tx, ra, tenant, rk, &stored, true)? else { continue };
            let old_t = self.ref_targets(tx, ra, tenant, &rsteps, &old)?;
            for (field, t) in old_t.iter().filter(|(_, t)| m.holds(t)) {
                let r = ra.types[rty].refs.iter().find(|r| r.field == *field);
                let by_key = r.is_some_and(|r| r.key_part.is_some());
                let by_path = r.is_some_and(|r| r.by.is_none() && r.key_part.is_none());
                if by_key || (by_path && !rewrite) {
                    let why = if by_key {
                        "by a key part: a key part is the node's own key and is not rewritten, so the node is not renamed while it exists"
                    } else {
                        "by its path: a node that is referred to by path is not moved (`rewrite_refs` renames it and rewrites the reference)"
                    };
                    return Err(Problem::new(
                        409,
                        "conflict",
                        format!("move {src_path}: {} is referred to by {} ({field}), {why}", self.node_path(tenant, t), self.node_path(tenant, rk)),
                    )
                    .with("reason", "referenced")
                    .with("target", self.node_path(tenant, t))
                    .with("existing", self.node_path(tenant, rk))
                    .with("field", field.clone()));
                }
            }
            let new = if rewrite { self.remap_fields(ra, tenant, &rsteps, &old, m)? } else { None };
            let changed: Vec<String> = new.iter().flat_map(|n| n.iter().zip(&old).filter(|(a, b)| a != b).map(|(a, _)| a.0.clone())).collect();
            // Rewriting a referrer is a write of it: the profile's rows hold for it, as it is
            // and as it is left (spec/schema.md 6.2). The refusal names nothing.
            if !changed.is_empty()
                && !v.guard.profile.rows.is_empty()
                && let Some(new) = &new
                && !self.rewrite_admitted(v, tx, ra, rty, &rsteps, rk, &stored, new)?
            {
                return Err(Problem::new(
                    403,
                    "forbidden",
                    format!("{}: the record has dependents this profile may not change", oliviadb_mcp::REFUSED_BY_PROFILE),
                )
                .with("reason", "dependents-hidden"));
            }
            if !changed.is_empty() {
                let d = v.guard.check(&ra.guard_path_of(&rsteps), &Access::Update { fields: changed.clone() });
                if !d.allowed {
                    let mut p = problem_of(&d);
                    p.detail = format!(
                        "move {src_path}: {} refers to the node ({}) and must be rewritten, and the profile does not grant update of {} on it ({})",
                        self.node_path(tenant, rk),
                        changed.join(", "),
                        changed.join(", "),
                        d.reason
                    );
                    return Err(p);
                }
            }
            let new_t = old_t.iter().map(|(f, t)| (f.clone(), if m.holds(t) { m.map(t) } else { t.clone() })).collect();
            out.push(Referrer { key: rk.clone(), ra, rty, rsteps, old, new, old_t, new_t });
        }
        Ok(out)
    }

    /// Whether the profile's rows admit a referrer a rename rewrites; true for an expired one,
    /// which is absent for the caller.
    #[allow(clippy::too_many_arguments)]
    fn rewrite_admitted(
        &self,
        v: &View,
        tx: &mut dyn Transaction,
        ra: &Agg,
        rty: usize,
        rsteps: &[Step],
        rk: &[u8],
        stored: &[u8],
        new: &[(String, Json)],
    ) -> Result<bool, Problem> {
        if !rsteps.iter().any(|s| Self::has_rows(v, &ra.types[s.ty])) {
            return Ok(true);
        }
        if !self.ancestors_visible(v, tx, ra, rsteps, rsteps.len() - 1)? {
            return Ok(false);
        }
        let ty = &ra.types[rty];
        Ok(match self.open_value(tx, ra, v.tenant(), rk, stored, true)? {
            // The new value refers to a node that is not yet where it will be, so only the
            // conditions on its own fields are asked of it.
            Opened::Fields(f, _) => self.admits(v, tx, ty, &f)? && self.admits_fields(v, ty, new),
            Opened::Expired => true,
            Opened::Erased => false,
        })
    }

    /// Writes what [`Native::plan_referrers`] planned, in place: the fields that were rewritten
    /// with their index and listing entries, and the reference entries that follow the nodes that moved.
    pub(super) fn apply_referrers(
        &self,
        tx: &mut dyn Transaction,
        b: &mut Batch,
        reg: &mut Vec<(String, usize, u32)>,
        tenant: &str,
        plans: &[Referrer],
    ) -> Result<usize, Problem> {
        let mut rewritten = 0;
        for p in plans {
            let (ra, rk) = (p.ra, &p.key);
            for (_, t) in &p.old_t {
                tx.delete(&ref_key(tenant, t, rk))?;
            }
            for (field, t) in &p.new_t {
                tx.put(&ref_key(tenant, t, rk), field.as_bytes())?;
            }
            b.records.insert((ra.name.clone(), ra.seg_text(&p.rsteps[0])));
            let Some(new) = &p.new else { continue };
            let (stored, data, layout) = self.encode_node(tx, reg, ra, tenant, &p.rsteps, rk, new)?;
            // The entries that depend on the value: the old ones go, the new ones come.
            let old_e = self.index_entries(ra, tenant, &p.rsteps, rk, &p.old, tx)?;
            let new_e = self.index_entries(ra, tenant, &p.rsteps, rk, new, tx)?;
            for (ek, _) in &old_e {
                if !new_e.iter().any(|(nk, _)| nk == ek) {
                    self.remove_entry(tx, tenant, ek, rk)?;
                }
            }
            for (ek, ev) in &new_e {
                self.add_entry(tx, tenant, ek, ev, old_e.iter().any(|(o, _)| o == ek))?;
            }
            tx.put(rk, &stored)?;
            // The entry follows the node into the deployed layout, also when no included field
            // changes (see the update of a node).
            if let Some(l) = &ra.types[p.rty].listing
                && !l.include.is_empty()
            {
                let ek = self.listing_key(ra, tenant, p.rty, rk);
                let ev = if l.all {
                    stored.clone()
                } else {
                    let part = super::rows::redact(&ra.types[p.rty].codec, &data, &l.zero)?;
                    self.seal(ra, tenant, &p.rsteps, rk, layout, &part)?
                };
                tx.put(&ek, &ev)?;
            }
            rewritten += 1;
        }
        Ok(rewritten)
    }

    /// The nodes outside the subtree at `from` that refer to the node `k` of it (through the
    /// reference entries), added to `out`.
    pub(super) fn referrers_of(&self, tx: &mut dyn Transaction, tenant: &str, k: &[u8], from: &[u8], out: &mut BTreeSet<Vec<u8>>) -> Result<(), Problem> {
        let rp = ref_prefix(tenant, k);
        let rend = oliviadb_core::pathkey::prefix_successor(&rp);
        for (ek, _) in Src::scan(tx, &rp, rend.as_deref())? {
            let referrer = ek[rp.len()..].to_vec();
            if !referrer.starts_with(from) {
                out.insert(referrer);
            }
        }
        Ok(())
    }
}

/// A destination under another parent is not a rename.
pub(super) fn same_parent(src: &[Step], dst: &[Step]) -> Result<(), Problem> {
    if src.len() != dst.len() || src[..src.len() - 1] != dst[..dst.len() - 1] {
        return Err(inv("rewrite_refs: the node keeps its parent (a rename); to move it under another parent, move it without rewrite_refs"));
    }
    Ok(())
}
