// SPDX-License-Identifier: Apache-2.0
//! Tree reads that answer a number or a path instead of the nodes (spec/native-protocol.md
//! 4.8): the ancestors of a node, and how many nodes lie below it.

use super::*;

/// Most nodes one `descendants` read examines. A subtree with more is answered with the
/// counts so far and `"complete": false`.
pub const MAX_DESCENDANTS: usize = 1_000_000;

impl Native {
    /// The ancestors of the node at `steps`, root first, the node itself not included. An
    /// ancestor the caller's profile may not read is given by its path, type and key only
    /// (they are part of the node's own path), without `fields` or `layout`.
    pub(crate) fn ancestors(&self, v: &View, src: &mut ReadView<'_>, agg: &Agg, steps: &[Step]) -> Result<Vec<Value>, Problem> {
        let tenant = v.tenant().to_string();
        let mut items = Vec::with_capacity(steps.len().saturating_sub(1));
        for i in 0..steps.len().saturating_sub(1) {
            let sub = &steps[..=i];
            let k = agg.key(&tenant, sub)?;
            let ps: Vec<PStep> = sub.iter().map(|s| PStep { ty: s.ty, key: Some(s.key.clone()), ord: None }).collect();
            let cd = v.guard.check(&agg.guard_path(&ps, None), &Access::Get);
            let shown = if cd.allowed {
                let stored = src.get(&k)?.ok_or_else(|| internal("an ancestor that is not stored"))?;
                self.render(v, src, agg, sub, &k, &stored, &cd)?
            } else {
                None
            };
            items.push(shown.unwrap_or_else(|| json!({"path": agg.path_text(sub), "type": agg.types[sub[i].ty].name, "key": agg.key_obj(&sub[i])})));
        }
        Ok(items)
    }

    /// The nodes below the node at `steps` that the caller may see, in all and by node type
    /// name: one pass over the subtree's keys, the values read only for types a row rule
    /// of the profile applies to. A listing that is not granted and a node a row rule hides
    /// are not counted, and nothing below them. At most `budget` nodes are examined; the
    /// last member is false when the subtree has more.
    pub(crate) fn descendants(
        &self,
        v: &View,
        src: &mut ReadView<'_>,
        agg: &Agg,
        steps: &mut Vec<Step>,
        key: &[u8],
        mut budget: usize,
    ) -> Result<(usize, BTreeMap<String, usize>, bool), Problem> {
        struct Open {
            key: Vec<u8>,
            lists: Vec<(usize, Decision)>,
        }
        let ns = agg.ns(v.tenant()).len();
        let tenant = v.tenant().to_string();
        let depth0 = steps.len();
        let mut total = 0;
        let mut by_type: BTreeMap<String, usize> = BTreeMap::new();
        let mut complete = true;
        let l = Self::granted(v, agg, steps);
        if l.is_empty() {
            return Ok((0, by_type, true));
        }
        let mut stack = vec![Open { key: key.to_vec(), lists: l }];
        let mut it = src.cursor(&oliviadb_core::pathkey::key_successor(key), oliviadb_core::pathkey::prefix_successor(key))?;
        let res = (|| -> Result<(), Problem> {
            while let Some(top) = stack.last() {
                if !it.valid() || !it.key().starts_with(&top.key) {
                    stack.pop();
                    if !stack.is_empty() {
                        steps.pop();
                    }
                    continue;
                }
                let k = it.key();
                let body = &k[ns..];
                let ptype = steps.last().unwrap().ty;
                let at = top.key.len() - ns;
                let c = oliviadb_core::pathkey::comp_at(&agg.core, body, at, Some(ptype)).map_err(internal)?;
                if c.end != body.len() {
                    // Below a node that is not stored: not in the tree.
                    it.advance()?;
                    continue;
                }
                let type_end = ns + c.start + 2;
                if !top.lists.iter().any(|l| l.0 == c.ty) {
                    let p = k[..type_end].to_vec();
                    seek_past(&mut it, &p)?;
                    continue;
                }
                if budget == 0 {
                    complete = false;
                    return Ok(());
                }
                budget -= 1;
                let ty = &agg.types[c.ty];
                if Self::has_rows(v, ty) {
                    let visible = match self.open_value(src, agg, &tenant, k, it.value(), true)? {
                        Opened::Fields(f, _) => self.admits(v, src, ty, &f)?,
                        _ => false,
                    };
                    if !visible {
                        let p = k.to_vec();
                        seek_past(&mut it, &p)?;
                        continue;
                    }
                }
                total += 1;
                *by_type.entry(ty.name.clone()).or_default() += 1;
                if ty.children.is_empty() {
                    it.advance()?;
                    continue;
                }
                let s = agg.child_step(body, at, Some(ptype))?;
                steps.push(s);
                let l = Self::granted(v, agg, steps);
                if l.is_empty() {
                    steps.pop();
                    let p = k.to_vec();
                    seek_past(&mut it, &p)?;
                    continue;
                }
                let o = Open { key: k.to_vec(), lists: l };
                it.advance()?;
                stack.push(o);
            }
            Ok(())
        })();
        steps.truncate(depth0);
        res?;
        Ok((total, by_type, complete))
    }
}
