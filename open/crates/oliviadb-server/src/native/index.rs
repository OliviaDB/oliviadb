// SPDX-License-Identifier: Apache-2.0
//! Secondary indexes, references, `lookup` and `search` of native aggregates.
//!
//! Entries live under `x <tenant> 0x00` in the agent-state tree, next to the nodes:
//!
//! * reference entries `0x01 <target key length: u32> <target key> <referring node key>`
//!   (value: the field), so the `on delete` rule of what refers to a node is found when
//!   the node goes;
//! * index entries `0x02 <index> 0x00 <the parts, typed and ordered as declared>` and,
//!   unless the index is unique and synchronous, the node's key (value: the node's key).
//!
//! A synchronous index is written in the transaction that writes its node (a unique one
//! refuses a second node with its key). An asynchronous index is written by the
//! maintenance pass ([`super::maint`]) from the change journal; a lookup says how far it
//! has been applied (`applied_through`) and whether newer changes are pending.
//!
//! `search` ranks the text of the aggregate's nodes the caller may read (each node as
//! its profile shows it, masked and narrowed, so nothing hidden ranks or leaks) by BM25
//! and returns the best within the token budget. It reads the aggregate's nodes of the
//! tenant at each call, up to [`MAX_SEARCH_NODES`] nodes and [`MAX_SEARCH_BYTES`] bytes: the
//! read stops at the first limit it passes and the search is refused, so memory and bytes
//! read stay bounded however large the aggregate is.

use super::keys::{Kv, Kvs, Snap, Src, Step, internal, inv};
use super::{Agg, IdxSrc, IndexInfo, Native, Opened, RefInfo, big, problem_of};
use crate::auth::Caller;
use crate::{App, Problem};
use oliviadb_core::Txn;
use oliviadb_core::json::Json;
use oliviadb_core::typedkey::KeyValue;
use oliviadb_schema::guard::Access;
use oliviadb_schema::ir::Type;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::Ordering;

/// Most nodes a search reads.
pub const MAX_SEARCH_NODES: usize = 100_000;
/// Most bytes (keys and values) a search reads.
pub const MAX_SEARCH_BYTES: usize = 64 << 20;

pub(crate) const X: &[u8] = b"x";

fn xprefix(tenant: &str) -> Vec<u8> {
    [X, tenant.as_bytes(), &[0]].concat()
}

/// All the reference entries of a tenant.
pub(crate) fn refs_prefix(tenant: &str) -> Vec<u8> {
    [&xprefix(tenant)[..], &[1]].concat()
}

pub(crate) fn ref_prefix(tenant: &str, target: &[u8]) -> Vec<u8> {
    [&refs_prefix(tenant)[..], &(target.len() as u32).to_be_bytes(), target].concat()
}

pub(crate) fn ref_key(tenant: &str, target: &[u8], referrer: &[u8]) -> Vec<u8> {
    [ref_prefix(tenant, target), referrer.to_vec()].concat()
}

/// The most index entries one lookup examines (hidden ones are skipped within it); a `next`
/// continues past it.
pub(crate) const MAX_INDEX_SCAN: usize = 10_000;

/// AES-256-GCM under `App::cursor_key`.
fn cursor_key(key: &[u8; 32]) -> ring::aead::LessSafeKey {
    ring::aead::LessSafeKey::new(ring::aead::UnboundKey::new(&ring::aead::AES_256_GCM, key).expect("a 32-byte key"))
}

/// A cursor position sealed for one caller and listing or index: only a server with the
/// store's key can read it, and only for the caller it was made for.
pub(crate) fn seal_cursor(key: &[u8; 32], aad: &[u8], pos: &[u8]) -> String {
    let mut nonce = [0u8; 12];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut nonce).expect("the system's random source");
    let mut buf = pos.to_vec();
    cursor_key(key)
        .seal_in_place_append_tag(ring::aead::Nonce::assume_unique_for_key(nonce), ring::aead::Aad::from(aad), &mut buf)
        .expect("sealing a short text");
    format!("{}{}", hex(&nonce), hex(&buf))
}

pub(crate) fn open_cursor(key: &[u8; 32], aad: &[u8], text: &str) -> Option<Vec<u8>> {
    let raw = unhex(text)?;
    let (nonce, rest) = raw.split_at_checked(12)?;
    let nonce: [u8; 12] = nonce.try_into().ok()?;
    let mut buf = rest.to_vec();
    let plain = cursor_key(key).open_in_place(ring::aead::Nonce::assume_unique_for_key(nonce), ring::aead::Aad::from(aad), &mut buf).ok()?;
    Some(plain.to_vec())
}

fn unhex(h: &str) -> Option<Vec<u8>> {
    oliviadb_core::sha256::unhex(h)
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub(crate) fn ix_prefix(tenant: &str, name: &str) -> Vec<u8> {
    [&xprefix(tenant)[..], &[2], name.as_bytes(), &[0]].concat()
}

/// The listing index entries of one type of an aggregate (spec/schema.md 4.8):
/// `0x04 <aggregate> 0x00 <type code: u16>`, then the node's key after the aggregate's
/// namespace (its components), so the entries of one parent's children of the type are one
/// key range in the children's order.
pub(crate) fn listing_prefix(tenant: &str, agg: &str, code: u16) -> Vec<u8> {
    [&xprefix(tenant)[..], &[4], agg.as_bytes(), &[0], &code.to_be_bytes()].concat()
}

/// Where the store marks a type's listing index complete (the value: the declaration it was
/// built for, [`super::Listing::mark`]).
pub(crate) fn listing_mark_key(agg: &str, code: u16) -> Vec<u8> {
    [X, &[0, 5], agg.as_bytes(), &[0], &code.to_be_bytes()].concat()
}

/// Where an asynchronous index records how far the journal has been applied to it.
pub(crate) fn applied_key(name: &str) -> Vec<u8> {
    [X, &[0, 3], name.as_bytes()].concat()
}

pub(super) fn unique_of<'a>(n: &'a Native, tenant: &str, ek: &[u8]) -> Option<&'a IndexInfo> {
    n.indexes.iter().find(|ix| ix.unique && ek.starts_with(&ix_prefix(tenant, &ix.name)))
}

pub(crate) fn entry(ix: &IndexInfo, tenant: &str, step: &Step, node: &[u8], fields: &[(String, Json)]) -> Result<Option<Kv>, Problem> {
    let mut k = ix_prefix(tenant, &ix.name);
    if !ix.encode(&mut k, &step.key, fields).map_err(inv)? {
        return Ok(None);
    }
    if !ix.unique {
        k.extend_from_slice(node);
    }
    Ok(Some((k, node.to_vec())))
}

impl Native {
    /// Writers also maintain async indexes while their initial fill is running.
    /// Observing the mark in the transaction orders this choice against cutover.
    pub(crate) fn index_entries(
        &self,
        agg: &Agg,
        tenant: &str,
        steps: &[Step],
        node: &[u8],
        fields: &[(String, Json)],
        tx: &mut dyn super::Transaction,
    ) -> Result<Kvs, Problem> {
        let step = steps.last().unwrap();
        let mut out = vec![];
        for ix in self.indexes.iter().filter(|ix| ix.agg == agg.name && ix.ty == step.ty) {
            if ix.asynchronous && super::build::ready(tx, ix)? {
                continue;
            }
            if let Some(e) = entry(ix, tenant, step, node, fields)? {
                out.push(e);
            }
        }
        Ok(out)
    }

    pub(super) fn remove_entry(&self, tx: &mut dyn super::Transaction, tenant: &str, key: &[u8], node: &[u8]) -> Result<(), Problem> {
        match unique_of(self, tenant, key) {
            Some(ix) => self.release_entry(tx, ix, key, node),
            None => tx.delete(key),
        }
    }

    /// The entry of a node that is renamed with the value: it is added again under the new
    /// key, so no other record with the value gets it meanwhile.
    pub(super) fn lift_entry(&self, tx: &mut dyn super::Transaction, tenant: &str, key: &[u8], node: &[u8]) -> Result<(), Problem> {
        if unique_of(self, tenant, key).is_none() || tx.get(key)?.as_deref() == Some(node) {
            tx.delete(key)?;
        }
        Ok(())
    }

    pub(super) fn add_entry(&self, tx: &mut dyn super::Transaction, tenant: &str, key: &[u8], value: &[u8], unchanged: bool) -> Result<(), Problem> {
        if let Some(ix) = unique_of(self, tenant, key) {
            if !self.external() && !super::build::ready(tx, ix)? && !self.as_before(tx, ix)? {
                // An absent entry is not evidence that the value is free.
                if unchanged {
                    return Ok(());
                }
                // In an upgrade check, only an entry's owner is a refusal; the check
                // reports a duplicate of a record it had not reached.
                if !self.upgrade_check(tx, ix)? {
                    self.check_pending_unique(tx, ix, tenant, key, value)?;
                }
            }
            let owner = tx.get(key)?;
            // While the index is being checked or built, an entry may be left over from
            // another declaration or from before a removal: it refuses a value only if
            // its owner still has it.
            if let Some(have) = owner
                && have != value
                && (self.external() || super::build::ready(tx, ix)? || self.holds(tx, ix, &have, key)?)
            {
                // The second owner of a value an upgrade check listed, writing other
                // fields: the entry stays with the first.
                if unchanged {
                    return Ok(());
                }
                let existing = self.node_path(tenant, &have);
                return Err(Problem::new(
                    409,
                    "conflict",
                    format!("{}: unique index {}: another node has this key ({existing})", self.node_path(tenant, value), ix.name),
                )
                .with("reason", "unique-index")
                .with("index", ix.name.clone())
                .with("existing", existing));
            }
        }
        tx.put(key, value)
    }

    /// The node a reference value names: its aggregate and steps.
    pub(crate) fn ref_resolve<'a>(&'a self, agg: &Agg, tenant: &str, steps: &[Step], r: &RefInfo, val: &str) -> Result<(&'a Agg, Vec<Step>), Problem> {
        let _ = tenant;
        let ta = self.aggs.get(&r.agg).ok_or_else(|| internal(format!("ref target {} not served", r.agg)))?;
        let child = |t: usize, name: &str| ta.types[t].children.iter().copied().find(|c| ta.types[*c].name == name);
        let (mut out, mut types) = (vec![], vec![]);
        match r.up {
            None => {
                let mut t = 0;
                types.push(0);
                for n in &r.types {
                    t = child(t, n).ok_or_else(|| internal(format!("ref type {n}")))?;
                    types.push(t);
                }
            }
            Some(up) => {
                if up >= steps.len() || !std::ptr::eq(ta, agg) {
                    return Err(inv(format!("{}: a relative ref above the root", r.field)).with("field", r.field.clone()));
                }
                out = steps[..steps.len() - up].to_vec();
                let mut t = out.last().unwrap().ty;
                for n in &r.types {
                    t = child(t, n).ok_or_else(|| internal(format!("ref type {n}")))?;
                    types.push(t);
                }
            }
        }
        let segs: Vec<&str> = val.split('/').collect();
        if segs.len() != types.len() {
            // The target is the type the reference names (`ref ../Account`: Account), not the aggregate.
            let target = types.last().map(|t| ta.types[*t].name.as_str()).unwrap_or(&ta.name);
            return Err(inv(format!("{}: a reference to {target} names {} level(s) (keys separated by /), {} given", r.field, types.len(), segs.len()))
                .with("field", r.field.clone()));
        }
        for (t, s) in types.into_iter().zip(segs) {
            let p = ta.parse_seg(t, s, false)?;
            let ord = match p.ord {
                None => None,
                Some(super::keys::Ord::Exact(o)) => Some(o),
                _ => return Err(inv(format!("{}: a reference names a twin by its ~ordinal", r.field)).with("field", r.field.clone())),
            };
            out.push(Step { ty: t, key: p.key.unwrap(), ord });
        }
        Ok((ta, out))
    }

    /// A reference value in its canonical form: the levels below where it starts.
    pub(crate) fn ref_text(&self, ta: &Agg, r: &RefInfo, tsteps: &[Step]) -> String {
        let from = tsteps.len() - if r.up.is_some() { r.types.len() } else { r.types.len() + 1 };
        tsteps[from..].iter().map(|s| ta.seg_text(s)).collect::<Vec<_>>().join("/")
    }

    /// The targets of a node's references: (field, target node key).
    /// Whether any type of any served aggregate declares a reference to a node of `agg`. When
    /// none does, no reference entry to its nodes exists (they are written from the declaring
    /// field), so a move or a delete need not look for referrers node by node.
    pub(crate) fn is_referenced(&self, agg: &Agg) -> bool {
        self.aggs.values().any(|a| a.types.iter().any(|t| t.refs.iter().any(|r| r.agg == agg.name)))
    }

    /// The node a reference value names, as its aggregate and steps. A reference by index
    /// (spec/schema.md 4.16) names the node whose entry in the unique index holds the value:
    /// `None` when no node has it. A reference by path always names a node (that it exists is
    /// another question).
    pub(crate) fn ref_node<'a>(
        &'a self,
        src: &mut dyn Src,
        agg: &Agg,
        tenant: &str,
        steps: &[Step],
        r: &RefInfo,
        val: &str,
    ) -> Result<Option<(&'a Agg, Vec<Step>)>, Problem> {
        let Some(name) = &r.by else { return self.ref_resolve(agg, tenant, steps, r, val).map(Some) };
        let (ta, ix, kv) = self.ref_by_value(r, name, val)?;
        let mut k = ix_prefix(tenant, &ix.name);
        oliviadb_core::typedkey::encode(&mut k, &ix.parts[0].1, &kv).map_err(|e| inv(format!("{}: {e}", r.field)).with("field", r.field.clone()))?;
        let Some(node) = src.get(&k)? else { return Ok(None) };
        let tsteps = ta.steps_of(&node[ta.ns(tenant).len()..])?;
        Ok(Some((ta, tsteps)))
    }

    /// The index a reference goes by, with the value parsed in the index part's type.
    pub(crate) fn ref_by_value(&self, r: &RefInfo, name: &str, val: &str) -> Result<(&Agg, &IndexInfo, KeyValue), Problem> {
        let ta = self.aggs.get(&r.agg).ok_or_else(|| internal(format!("ref target {} not served", r.agg)))?;
        let ix = self.indexes.iter().find(|i| i.name == name).ok_or_else(|| internal(format!("{}: ref by index {name}: no such index", r.field)))?;
        let kv = ix.parts[0].0.value_from_text(&ta.types[ix.ty].node, val).map_err(|e| inv(format!("{}: {e}", r.field)).with("field", r.field.clone()))?;
        Ok((ta, ix, kv))
    }

    /// The value of a reference by index in its canonical text (as the index part's type shows it).
    pub(crate) fn ref_by_canon(&self, r: &RefInfo, val: &str) -> Result<String, Problem> {
        let name = r.by.as_deref().unwrap_or_default();
        let (ta, ix, kv) = self.ref_by_value(r, name, val)?;
        let t = ix.parts[0].0.value_type(&ta.types[ix.ty].node);
        Ok(super::text_of(&oliviadb_schema::codec::key_json(&t, &kv)))
    }

    /// A node that references go to by the value of a unique index keeps that value while they exist
    /// (spec/schema.md 4.16): a write that would change or remove the value of such an entry of
    /// `k` is refused (409 `referenced`) when a node still refers to `k` by it.
    pub(crate) fn by_index_stays(
        &self,
        tx: &mut dyn super::store::Transaction,
        tenant: &str,
        k: &[u8],
        old_e: &Kvs,
        new_e: &Kvs,
        what: &str,
    ) -> Result<(), Problem> {
        for (ek, _) in old_e {
            if new_e.iter().any(|(nk, _)| nk == ek) {
                continue;
            }
            let Some(ix) = unique_of(self, tenant, ek).map(|i| i.name.as_str()) else { continue };
            if !self.aggs.values().any(|a| a.types.iter().any(|t| t.refs.iter().any(|r| r.by.as_deref() == Some(ix)))) {
                continue;
            }
            let rp = ref_prefix(tenant, k);
            let end = oliviadb_core::pathkey::prefix_successor(&rp);
            for (rek, _) in Src::scan(tx, &rp, end.as_deref())? {
                let referrer = rek[rp.len()..].to_vec();
                let Some((ra, rty)) = self.type_of(tenant, &referrer) else { continue };
                let Some(stored) = tx.get(&referrer)? else { continue };
                let rsteps = ra.steps_of(&referrer[ra.ns(tenant).len()..])?;
                let Opened::Fields(rf, _) = self.open_value_raw(tx, ra, tenant, &referrer, &stored, true)? else { continue };
                for (field, t) in self.ref_targets(tx, ra, tenant, &rsteps, &rf)? {
                    if t == k && ra.types[rty].refs.iter().any(|r| r.field == field && r.by.as_deref() == Some(ix)) {
                        return Err(Problem::new(
                            409,
                            "conflict",
                            format!(
                                "{what}: the value of index {ix} is how {} refers to this node ({field}), so it does not change while the reference exists; change the reference first, or delete the node",
                                self.node_path(tenant, &referrer)
                            ),
                        )
                        .with("reason", "referenced")
                        .with("index", ix.to_string())
                        .with("existing", self.node_path(tenant, &referrer))
                        .with("field", field));
                    }
                }
            }
        }
        Ok(())
    }

    /// The targets of a node's references, as (field, target node key). A reference by index
    /// whose value no node has leads nowhere and is left out.
    pub(crate) fn ref_targets(
        &self,
        src: &mut dyn Src,
        agg: &Agg,
        tenant: &str,
        steps: &[Step],
        fields: &[(String, Json)],
    ) -> Result<Vec<(String, Vec<u8>)>, Problem> {
        let ty = &agg.types[steps.last().unwrap().ty];
        let mut out = vec![];
        for r in &ty.refs {
            let key_val;
            let val = match r.key_part {
                Some(i) => {
                    key_val = agg.key_part_text(steps.last().unwrap(), i);
                    &key_val
                }
                None => match fields.iter().find(|(k, _)| *k == r.field) {
                    Some((_, Json::Str(val))) => val,
                    _ => continue,
                },
            };
            if val.is_empty() {
                continue;
            }
            let Some((ta, ts)) = self.ref_node(src, agg, tenant, steps, r, val)? else { continue };
            out.push((r.field.clone(), ta.key(tenant, &ts)?));
        }
        Ok(out)
    }

    /// `GET /v1/find/<type>?by=<fields>&key=<values>` (issue 114): the same question as a lookup,
    /// asked by the fields of a node type, not by the name of an index. The server picks a
    /// synchronous, unconditional index of the type whose leading parts are exactly the
    /// fields of `by` (any order; `key` lists their values in the order of `by`), preferring one
    /// the profile grants, then an index that has no more parts than `by`, then a unique one,
    /// then the name. Without such an index the request is refused with 422 and says which
    /// index to declare; it never becomes a scan. The answer is the lookup's, and its
    /// `index` member names the index used.
    pub(crate) fn find(&self, app: &App, caller: &Caller, ty: &str, q: &BTreeMap<String, String>) -> Result<Value, Problem> {
        self.local_only("find")?;
        super::refuse_unknown_params(
            q,
            "GET /v1/find/<type>",
            &["by", "key", "from", "to", "prefix", "after", "limit", "count", "as_of", "where", "profile", "traceparent"],
        )?;
        let ty = super::keys::unpct(ty)?;
        let by_text =
            q.get("by").ok_or_else(|| inv("by: the field(s) the node type is asked by, separated by commas (GET /v1/find/<type>?by=email&key=a@x)"))?;
        let by: Vec<&str> = by_text.split(',').map(str::trim).collect();
        if by.iter().any(|f| f.is_empty()) || by.iter().enumerate().any(|(i, f)| by[..i].contains(f)) {
            return Err(inv("by: field names separated by commas, each once"));
        }
        let Some(raw_key) = q.get("key") else {
            return Err(inv("key: the value(s) of the fields in by, separated by commas (a range is asked with a lookup on the index)"));
        };
        let values: Vec<&str> = raw_key.split(',').collect();
        if values.len() != by.len() {
            return Err(inv(format!("key: {} value(s) for the {} field(s) of by", values.len(), by.len())));
        }
        let Some(info) = self.aggs.values().flat_map(|a| a.types.iter()).find(|t| t.tpath == ty) else {
            return Err(Problem::new(404, "not-found", format!("no native type {ty}")));
        };
        if let Some(f) = by.iter().find(|f| !info.node.has_name(f)) {
            return Err(inv(format!("by: {ty} has no field {f}")).with("type", ty.clone()));
        }
        let v = self.view(app, caller)?;
        // Leading parts of an index that are the fields of `by`, in the index's order.
        let order_any = |ix: &IndexInfo| -> Option<Vec<usize>> {
            if ix.parts.len() < by.len() {
                return None;
            }
            let mut pos = vec![];
            for (src, _) in &ix.parts[..by.len()] {
                // A field of the node, or one of its own key parts (`index card_by_pan on Customer/Card(pan)`).
                let f = match src {
                    IdxSrc::Field(f, _) => f,
                    IdxSrc::Key(i) => &self.aggs[&ix.agg].types[ix.ty].key[*i].name,
                    IdxSrc::Expr(..) => return None,
                };
                pos.push(by.iter().position(|b| b == f)?);
            }
            Some(pos)
        };
        let order = |ix: &IndexInfo| -> Option<Vec<usize>> { if ix.cond.is_some() || ix.asynchronous { None } else { order_any(ix) } };
        let mut cands: Vec<(&IndexInfo, Vec<usize>)> =
            self.indexes.iter().filter(|i| self.aggs[&i.agg].types[i.ty].tpath == ty).filter_map(|i| order(i).map(|o| (i, o))).collect();
        if cands.is_empty() {
            // An index that starts with these fields but is partial or asynchronous is not used by a find: say so, so that no duplicate is declared.
            let unused: Vec<String> = self
                .indexes
                .iter()
                .filter(|i| self.aggs[&i.agg].types[i.ty].tpath == ty && order_any(i).is_some())
                .map(|i| format!("{} is {}", i.name, if i.cond.is_some() { "partial" } else { "asynchronous" }))
                .collect();
            let fields = by.join(", ");
            let detail = if unused.is_empty() {
                format!("no synchronous index of {ty} starts with ({fields}): declare `index <name> on {ty}({fields})`; a find never scans")
            } else {
                format!(
                    "no synchronous index of {ty} starts with ({fields}); the existing index is not used by a find because it is partial or asynchronous ({}); a find never scans",
                    unused.join(", ")
                )
            };
            return Err(Problem::new(422, "no-index", detail).with("type", ty.clone()));
        }
        cands.sort_by_key(|(i, _)| (!v.guard.lookup(&i.name).allowed, i.parts.len() != by.len(), !i.unique, i.name.clone()));
        let (ix, pos) = &cands[0];
        let mut key = vec![String::new(); by.len()];
        for (at, p) in pos.iter().enumerate() {
            key[at] = values[*p].to_string();
        }
        let mut q2 = q.clone();
        q2.remove("by");
        q2.insert("key".into(), key.join(","));
        let name = ix.name.clone();
        drop(v);
        self.lookup(app, caller, &name, &q2)
    }

    /// `GET /v1/lookup/<index>?key=<parts>`: the records the index leads to, each with
    /// the node the entry is for and the record's root as the profile shows it.
    pub(crate) fn lookup(&self, app: &App, caller: &Caller, name: &str, q: &BTreeMap<String, String>) -> Result<Value, Problem> {
        self.lookup_as(app, caller, name, q, None)
    }

    /// [`Native::lookup`], or in row form into `rows` (spec/native-protocol.md 6.1): each
    /// record's root node with the indexed node's path, or the two paths alone.
    pub(crate) fn lookup_as(
        &self,
        app: &App,
        caller: &Caller,
        name: &str,
        q: &BTreeMap<String, String>,
        mut rows: Option<&mut super::rows::RowsOut>,
    ) -> Result<Value, Problem> {
        self.local_only("index lookup")?;
        let v = self.view(app, caller)?;
        let name = super::keys::unpct(name)?;
        let ix =
            self.indexes.iter().find(|i| i.name == name).ok_or_else(|| Problem::new(404, "not-found", format!("no index {name} on a native aggregate")))?;
        // A read as of a version (spec/native-protocol.md 4.10): the profile must allow it, and the
        // index must be one that each write keeps, so that it held at that version what the data did.
        let as_of = q.get("as_of").map(|x| super::parse_as_of(x)).transpose()?;
        for d in [v.guard.lookup(&name), v.guard.consistency(app.provider.freshness(), as_of.is_some()), v.guard.quota(super::now_ms())] {
            if !d.allowed {
                return Err(problem_of(&d));
            }
            Native::observe(app, &v, &name, &d);
        }
        app.metrics.usage.read(&name);
        let agg = &self.aggs[&ix.agg];
        // An entry is found by the value of the indexed fields: a field the caller's profile
        // does not show as it is stored (masked, left out by `except` or `fields`, or no
        // `get` grant at all) cannot be asked for, as `where` and `check` refuse it (403).
        let node_d = {
            let mut chain = vec![];
            let mut t = Some(ix.ty);
            while let Some(i) = t {
                chain.push(super::keys::PStep { ty: i, key: None, ord: None });
                t = agg.types[i].parent;
            }
            chain.reverse();
            let d = v.guard.check(&agg.guard_path(&chain, None), &Access::Get);
            for (src, _) in &ix.parts {
                if let Some(f) = src.field()
                    && (!d.allowed || !Self::field_shown(&v, agg, &agg.types[ix.ty], &d, f))
                {
                    return Err(Problem::new(
                        403,
                        "forbidden",
                        format!("{}: lookup {name}: the profile does not show the field {f} of {}", oliviadb_mcp::REFUSED_BY_PROFILE, agg.types[ix.ty].tpath),
                    ));
                }
            }
            d
        };
        super::refuse_unknown_params(
            q,
            "GET /v1/lookup/<index>",
            &["key", "from", "to", "prefix", "after", "limit", "count", "as_of", "where", "profile", "traceparent"],
        )?;
        let counting = match q.get("count").map(String::as_str) {
            None | Some("false") => false,
            Some("true") => true,
            Some(_) => return Err(inv("count: expected true or false")),
        };
        if counting && rows.is_some() {
            return Err(internal("count has no row form"));
        }
        // `where` (spec/native-protocol.md 4.4): a condition on the fields of the indexed node, which the
        // hits must satisfy; `limit` counts the hits that do.
        let filter = self.parse_filter(&v, agg, &agg.types[ix.ty], &node_d, q)?;
        let limit = q
            .get("limit")
            .map(|x| x.parse::<usize>().map_err(|_| inv("limit: a number")))
            .transpose()?
            .unwrap_or(super::DEFAULT_LIST)
            .clamp(1, super::MAX_LIST);
        let tenant = v.tenant().to_string();
        let base = ix_prefix(&tenant, &ix.name);
        // The range (spec/native-protocol.md 4.4): `key` fixes the leading parts, `from` and
        // `to` (inclusive, leading parts of what follows) or `prefix` (a string part's start)
        // bound the next ones; `after` continues behind a `next`.
        let encode = |text: &str, skip: usize, out: &mut Vec<u8>, what: &str| -> Result<usize, Problem> {
            let parts: Vec<&str> = text.split(',').collect();
            if skip + parts.len() > ix.parts.len() {
                return Err(inv(format!("{what}: at most {} parts of the index in all", ix.parts.len())));
            }
            for ((src, part), raw) in ix.parts.iter().skip(skip).zip(&parts) {
                let s = super::keys::unpct(raw)?;
                let kv = src.value_from_text(&agg.types[ix.ty].node, &s).map_err(|e| inv(format!("{what}: {e}")))?;
                oliviadb_core::typedkey::encode(out, part, &kv).map_err(|e| inv(format!("{what}: {e}")))?;
            }
            Ok(parts.len())
        };
        let mut prefix = base.clone();
        let fixed = match q.get("key") {
            Some(text) => encode(text, 0, &mut prefix, "key")?,
            None => 0,
        };
        let mut start = prefix.clone();
        let mut end = oliviadb_core::pathkey::prefix_successor(&prefix);
        if q.contains_key("prefix") && (q.contains_key("from") || q.contains_key("to")) {
            return Err(inv("prefix and from/to are alternatives"));
        }
        if let Some(text) = q.get("from") {
            encode(text, fixed, &mut start, "from")?;
        }
        if let Some(text) = q.get("to") {
            let mut hi = prefix.clone();
            encode(text, fixed, &mut hi, "to")?;
            end = oliviadb_core::pathkey::prefix_successor(&hi);
        }
        if let Some(text) = q.get("prefix") {
            // A string part's encoding ends with a terminator (spec/path-keys.md): without it
            // the bytes start every longer string.
            if fixed >= ix.parts.len() {
                return Err(inv("prefix: every part of the index is fixed by key"));
            }
            let (src, part) = &ix.parts[fixed];
            let t = src.value_type(&agg.types[ix.ty].node);
            let mut enc = vec![];
            oliviadb_core::typedkey::encode(&mut enc, part, &KeyValue::Str(super::keys::unpct(text)?)).map_err(|e| inv(format!("prefix: {e}")))?;
            if !matches!(t, Type::String { .. } | Type::Text) || !enc.ends_with(&[0, 1]) {
                return Err(inv(format!("prefix: part {} of the index {} is not an ascending string", fixed + 1, ix.name)));
            }
            enc.truncate(enc.len() - 2);
            start.extend_from_slice(&enc);
            end = oliviadb_core::pathkey::prefix_successor(&start);
        }
        let aad = format!("{}\0{}\0{}", tenant, caller.identity.principal, ix.name);
        if let Some(c) = q.get("after").filter(|c| !c.is_empty()) {
            let bytes = match c.strip_prefix('s') {
                Some(sealed) => open_cursor(&app.cursor_key, aad.as_bytes(), sealed),
                None => unhex(c),
            }
            .ok_or_else(|| inv("after: the next of an earlier answer"))?;
            let at = [&base[..], &bytes[..]].concat();
            if at < start || end.as_deref().is_some_and(|e| at.as_slice() >= e) {
                return Err(inv("after: not a position within this range"));
            }
            start = at;
            start.push(0);
        }
        if as_of.is_some() && ix.asynchronous {
            return Err(inv(format!("as_of: {name} is an asynchronous index, which holds the newest state only")));
        }
        // Entries examined by one call: the limit counts hits (also for a count), hidden
        // entries are skipped within this bound, and a `next` continues when it is spent.
        // Neither the number examined nor where an examined entry lay is told to the caller:
        // that would show entries the profile hides.
        let budget = MAX_INDEX_SCAN;
        let point = ix.unique && fixed == ix.parts.len() && !q.contains_key("after");
        self.lookup_at(ix, as_of, point, |mut src, visible, legacy| {
            let mut answer = || -> Result<Value, Problem> {
                let db = src.db;
                let mut start = start.clone();
                let ns = agg.ns(&tenant).len();
                let mut results = vec![];
                let (mut examined, mut hits) = (0usize, 0usize);
                let mut cursor: Option<Vec<u8>> = None;
                // The entry `cursor` names is one the caller was shown (a hit).
                let mut cursor_shown = false;
                let mut more = false;
                if let Some(out) = rows.as_deref_mut() {
                    out.base(String::new());
                }
                'scan: loop {
                    let chunk = (budget - examined).min(limit.max(16));
                    let page = src.scan_n(&start, end.as_deref(), chunk)?;
                    let last = page.last().map(|(k, _)| k.clone());
                    let full = page.len() == chunk;
                    for (ek, node) in page {
                        examined += 1;
                        cursor = Some(ek);
                        cursor_shown = false;
                        if legacy && (cursor.as_ref() != Some(&prefix) || !node.starts_with(&agg.ns(&tenant))) {
                            continue;
                        }
                        let Some(stored) = src.get(&node)? else { continue };
                        let steps = agg.steps_of(&node[ns..])?;
                        if legacy && steps.last().unwrap().ty != ix.ty {
                            continue;
                        }
                        if !self.ancestors_visible(&v, &mut src, agg, &steps, steps.len())? {
                            continue;
                        }
                        let Opened::Fields(f, _) = self.open_value(&mut src, agg, &tenant, &node, &stored, true)? else { continue };
                        if legacy && entry(ix, &tenant, steps.last().unwrap(), &node, &f)?.as_ref().map(|e| &e.0) != Some(&prefix) {
                            continue;
                        }
                        if !self.admits(&v, &mut src, &agg.types[ix.ty], &f)? || !filter.as_ref().map_or(Ok(true), |x| x.matches(&f))? {
                            continue;
                        }
                        hits += 1;
                        cursor_shown = true;
                        if counting {
                            if hits == limit {
                                more = true;
                                break 'scan;
                            }
                            continue;
                        }
                        if let Some(out) = rows.as_deref_mut() {
                            let (hit, record) = (agg.path_text(&steps), agg.path_text(&steps[..1]));
                            let ps = vec![super::keys::PStep { ty: 0, key: Some(steps[0].key.clone()), ord: None }];
                            let d = v.guard.check(&agg.guard_path(&ps, None), &Access::Get);
                            let mut shown = false;
                            if d.allowed && !d.observed {
                                let rk = agg.key(&tenant, &steps[..1])?;
                                if let Some(rs) = src.get(&rk)? {
                                    out.extra.hit = (steps.len() > 1).then(|| hit.clone());
                                    shown = out.node(self, &v, &mut src, agg, &steps[..1], &rk, &rk[ns..], &rs, &d, 0, None)?;
                                    out.extra = Default::default();
                                }
                            }
                            if !shown {
                                out.path_entry(&record, &hit);
                            }
                            results.push(Value::Null);
                        } else {
                            let mut r = json!({"path": agg.path_text(&steps), "record": agg.path_text(&steps[..1])});
                            // The root as the profile's get shows it, when it grants that.
                            let ps = vec![super::keys::PStep { ty: 0, key: Some(steps[0].key.clone()), ord: None }];
                            let d = v.guard.check(&agg.guard_path(&ps, None), &Access::Get);
                            if d.allowed && !d.observed {
                                let rk = agg.key(&tenant, &steps[..1])?;
                                if let Some(rs) = src.get(&rk)?
                                    && let Some(root) = self.render(&v, &mut src, agg, &steps[..1], &rk, &rs, &d)?
                                {
                                    r["root"] = root;
                                }
                            }
                            results.push(r);
                        }
                        if !counting && hits == limit {
                            // Stopped by the limit: whatever follows is for the `next`.
                            more = true;
                            break 'scan;
                        }
                    }
                    if !full {
                        break;
                    }
                    if examined >= budget {
                        more = true;
                        break;
                    }
                    let Some(mut k) = last else { break };
                    k.push(0);
                    start = k;
                }
                if legacy && hits == 0 {
                    return Err(super::build::waiting(ix));
                }
                // The position of an entry the caller was not shown is not given as it is (its
                // bytes are the indexed values): the cursor is sealed for this caller and index.
                let next: Option<String> = more
                    .then(|| {
                        cursor.as_deref().map(|k| {
                            if cursor_shown { hex(&k[base.len()..]) } else { format!("s{}", seal_cursor(&app.cursor_key, aad.as_bytes(), &k[base.len()..])) }
                        })
                    })
                    .flatten();
                if let Some(out) = rows.take() {
                    if ix.asynchronous {
                        let applied =
                            src.get(&applied_key(&ix.name))?.and_then(|b| b.get(..8).and_then(|x| x.try_into().ok()).map(u64::from_be_bytes)).unwrap_or(0);
                        let pending =
                            !oliviadb_core::journal::entries(db, oliviadb_memory::state::NATIVE_JOURNAL, applied, visible, 1).map_err(internal)?.is_empty();
                        out.async_state(applied, pending);
                    }
                    out.finish(Some(visible), next.as_deref());
                    return Ok(Value::Null);
                }
                let mut out = if counting {
                    json!({"index": ix.name, "count": hits, "scanned": hits, "version": big(visible)})
                } else {
                    json!({"index": ix.name, "results": results, "version": big(visible)})
                };
                if let Some(n) = &next {
                    out["next"] = json!(n);
                } else if counting {
                    out["next"] = Value::Null;
                }
                if ix.asynchronous {
                    let applied =
                        src.get(&applied_key(&ix.name))?.and_then(|b| b.get(..8).and_then(|x| x.try_into().ok()).map(u64::from_be_bytes)).unwrap_or(0);
                    let pending =
                        !oliviadb_core::journal::entries(db, oliviadb_memory::state::NATIVE_JOURNAL, applied, visible, 1).map_err(internal)?.is_empty();
                    out["async"] = json!(true);
                    out["applied_through"] = big(applied);
                    out["pending"] = json!(pending);
                }
                Ok(out)
            };
            // Expiry as it stood at that version (spec/schema.md 4.12).
            match as_of {
                Some(_) if self.has_expiry => super::expiry::at_version(visible, answer),
                _ => answer(),
            }
        })
    }

    /// `POST /v1/search/<aggregate>` with `{"query", "budget", "limit"}`.
    pub(crate) fn search(&self, app: &App, caller: &Caller, aname: &str, body: &BTreeMap<String, Json>) -> Result<Value, Problem> {
        self.search_as(app, caller, aname, body, None)
    }

    /// [`Native::search`], or in row form into `rows` (spec/native-protocol.md 6.1): the
    /// ranking and the token budget as over HTTP, the nodes written as rows with their parent
    /// path and score.
    pub(crate) fn search_as(
        &self,
        app: &App,
        caller: &Caller,
        aname: &str,
        body: &BTreeMap<String, Json>,
        mut rows: Option<&mut super::rows::RowsOut>,
    ) -> Result<Value, Problem> {
        self.local_only("search")?;
        let v = self.view(app, caller)?;
        let aname = super::keys::unpct(aname)?;
        let agg = self.agg(&aname)?;
        let query = body.get("query").and_then(|x| x.as_str()).ok_or_else(|| inv("query missing"))?.to_string();
        let budget = body.get("budget").map(|b| b.as_int().filter(|n| *n > 0).ok_or_else(|| inv("budget: tokens"))).transpose()?.map(|n| n as u64);
        let limit = body.get("limit").and_then(|x| x.as_int()).unwrap_or(10).clamp(1, 100) as usize;
        self.admit(app, &v, &agg.name, Access::Search { budget }, Some(false))?;
        let tenant = v.tenant().to_string();
        self.mem.state.native_read(|db, visible| -> Result<Value, Problem> {
            let mut src = Snap { db, txn: Txn::new(visible) };
            let ns_key = agg.ns(&tenant);
            let end = oliviadb_core::pathkey::prefix_successor(&ns_key);
            let (max_nodes, max_bytes) = (self.search_max_nodes.load(Ordering::Relaxed) as usize, self.search_max_bytes.load(Ordering::Relaxed) as usize);
            let Some(nodes) = src.scan_budget(&ns_key, end.as_deref(), max_nodes, max_bytes)? else {
                return Err(Problem::new(
                    501,
                    "not-implemented",
                    format!("search reads at most {max_nodes} nodes and {max_bytes} bytes of an aggregate, and {aname} holds more: declare a text index on it (`index NAME text on PATH(fields) language en` in the schema) and use POST /v1/text-search/NAME"),
                ));
            };
            let mut bm = oliviadb_memory::text::Bm25::default();
            let mut shown: Vec<Value> = vec![];
            type Hit = (Vec<u8>, Vec<u8>, Vec<Step>, super::Decision);
            let mut at: Vec<Hit> = vec![];
            let mut seen: HashMap<Vec<u8>, bool> = HashMap::new();
            for (k, stored) in &nodes {
                let steps = agg.steps_of(&k[ns_key.len()..])?;
                let ps: Vec<super::keys::PStep> = steps.iter().map(|s| super::keys::PStep { ty: s.ty, key: Some(s.key.clone()), ord: None }).collect();
                let d = v.guard.check(&agg.guard_path(&ps, None), &Access::Get);
                if !d.allowed || d.observed {
                    continue;
                }
                // The ancestors' visibility, once per parent.
                let parent = agg.key(&tenant, &steps[..steps.len() - 1]).unwrap_or_default();
                let ok = match seen.get(&parent) {
                    Some(x) => *x,
                    None => {
                        let x = self.ancestors_visible(&v, &mut src, agg, &steps, steps.len() - 1)?;
                        seen.insert(parent, x);
                        x
                    }
                };
                if !ok {
                    continue;
                }
                let Some(node) = self.render(&v, &mut src, agg, &steps, k, stored, &d)? else { continue };
                let text: String = node["fields"]
                    .as_object()
                    .unwrap()
                    .values()
                    .map(|x| x.as_str().map(String::from).unwrap_or_else(|| x.to_string()))
                    .collect::<Vec<_>>()
                    .join(" ");
                bm.add(shown.len() as u64, &text);
                shown.push(node);
                if rows.is_some() {
                    at.push((k.clone(), stored.clone(), steps, d));
                }
            }
            let tk = oliviadb_memory::text::ApproxTokens;
            use oliviadb_memory::text::TokenCounter;
            let mut used = 0u64;
            let mut results = vec![];
            for (id, score) in bm.search(&query, limit, |_| true) {
                if score <= 0.0 {
                    continue;
                }
                let mut n = shown[id as usize].clone();
                let cost = tk.count(&n.to_string()) as u64;
                if budget.is_some_and(|b| used + cost > b) {
                    break;
                }
                used += cost;
                n["score"] = json!(score);
                if let Some(out) = rows.as_deref_mut() {
                    let (k, stored, steps, d) = &at[id as usize];
                    let n = steps.len();
                    out.extra.parent = Some(if n > 1 { agg.path_text(&steps[..n - 1]) } else { String::new() });
                    out.extra.score = Some(score);
                    let own = k.len() - super::keys::own_len(agg, &tenant, steps)?;
                    out.node(self, &v, &mut src, agg, steps, k, &k[own..], stored, d, 0, None)?;
                    out.extra = Default::default();
                }
                results.push(n);
            }
            if let Some(out) = rows.take() {
                out.tokens(used);
                out.finish(Some(visible), None);
                return Ok(Value::Null);
            }
            Ok(json!({"results": results, "tokens": used, "version": big(visible)}))
        })
    }
}

#[cfg(test)]
mod cursor_tests {
    use super::*;

    #[test]
    fn a_sealed_cursor_opens_only_for_its_caller_and_index() {
        let aad = b"acme\0app\0by_name";
        let sealed = seal_cursor(&[7; 32], aad, b"\x01Bob K\0\x01");
        assert!(!sealed.contains("426f62"), "the position is not in the clear: {sealed}");
        assert_eq!(open_cursor(&[7; 32], aad, &sealed).as_deref(), Some(&b"\x01Bob K\0\x01"[..]));
        assert_eq!(open_cursor(&[7; 32], b"acme\0other\0by_name", &sealed), None);
        assert_eq!(open_cursor(&[7; 32], b"acme\0app\0by_tax", &sealed), None);
        assert_eq!(open_cursor(&[8; 32], aad, &sealed), None);
        let mut bad = sealed.clone();
        bad.replace_range(30..32, if &sealed[30..32] == "00" { "01" } else { "00" });
        assert_eq!(open_cursor(&[7; 32], aad, &bad), None);
        assert_eq!(open_cursor(&[7; 32], aad, "zz"), None);
    }
}
