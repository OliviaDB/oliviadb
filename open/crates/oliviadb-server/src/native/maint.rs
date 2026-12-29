// SPDX-License-Identifier: Apache-2.0
//! Maintenance of native data, and the erasure of a data subject.
//!
//! * Asynchronous indexes: each pass applies the change journal after the version an
//!   index has been applied through (`applied_through`), and records the new one in the
//!   same transaction. An index whose recorded version is older than the history kept
//!   (or that has none) is rebuilt from the data.
//! * History: versions older than the longest `history` of the served aggregates (at least
//!   [`super::MIN_HISTORY_MS`]) are given up to garbage collection (the tree's watermark),
//!   and the change journal's entries before it are trimmed. Reads as of an earlier
//!   version and change-stream positions before it are refused (410).
//! * Erasure (`POST /v1/admin/aggregates/erase` with `{"aggregate", "subject"}`): the
//!   record's nodes, index and reference entries are deleted in one transaction (no
//!   reference stops it), then the subject's key is destroyed, so the record's data in
//!   history and logs, and in backups made after the erasure, can no longer be decrypted (a
//!   backup of the keys taken earlier still holds the key until it is destroyed). The same
//!   transaction records the erasure as under way; the record goes when the key is destroyed
//!   and the proposals are scrubbed. A recorded erasure is completed at start.

use super::index::applied_key;
use super::keys::{Kvs, Snap, Src, Step, internal, inv};
use super::write::Batch;
use super::{NATIVE, NATIVE_JOURNAL, Native, Opened, big};
use crate::auth::Caller;
use crate::history::STATE_TREE;
use crate::{App, Problem};
use oliviadb_core::Txn;
use oliviadb_core::json::Json;
use oliviadb_core::otx::TxPolicy;
use oliviadb_core::retention::{History, Keeper, Window};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;

/// What one maintenance pass did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct MaintReport {
    /// Index entries written or deleted during maintenance.
    pub index_ops: usize,
    /// The history watermark after the pass.
    pub gc_watermark: u64,
    /// Change journal entries trimmed by the pass, in how many commits, and whether entries
    /// at or before the watermark remain (the pass stopped at its time or portion limit; the
    /// next one continues).
    pub journal_trimmed: usize,
    pub journal_portions: usize,
    pub journal_left: bool,
    /// Expired idempotency records removed by the pass.
    pub idempotency_removed: usize,
}

/// Idempotency records one pass examines, and one page of a scan of them.
const IDEM_SCAN: usize = 1000;

/// Most journal entries, and most key bytes, one trimming commit deletes.
pub const TRIM_PORTION_KEYS: usize = 1000;
pub const TRIM_PORTION_BYTES: usize = 256 << 10;
/// How long a pass spends trimming; the rest is left for the next pass.
pub const TRIM_PASS_MS: u64 = 2000;

type Ops = Vec<(Vec<u8>, Option<Vec<u8>>)>;

/// Test hook: run once, between a listing index build's snapshot and its writes (a test
/// writes there what the snapshot misses).
#[doc(hidden)]
pub static LISTING_BUILD_HOOK: std::sync::Mutex<Option<Box<dyn Fn() + Send>>> = std::sync::Mutex::new(None);

/// Test hook: run once at the start of [`Native::maintain`], while the maintenance thread
/// holds a strong [`App`] reference.
#[doc(hidden)]
pub static MAINT_HOOK: std::sync::Mutex<Option<Box<dyn Fn() + Send>>> = std::sync::Mutex::new(None);

impl Native {
    /// One maintenance pass (index construction and catch-up, history, vectors).
    pub fn maintain(&self) -> Result<MaintReport, String> {
        self.maintain_until(&|| false)
    }

    fn maintain_until(&self, stopped: &dyn Fn() -> bool) -> Result<MaintReport, String> {
        self.local_only("native maintenance").map_err(|p| p.detail)?;
        if let Some(hook) = MAINT_HOOK.lock().unwrap_or_else(|e| e.into_inner()).take() {
            hook();
        }
        self.deploy_again()?;
        let mut rep = MaintReport { index_ops: self.build_ordered(stopped).map_err(|p| p.detail)?, ..Default::default() };
        if stopped() {
            return Ok(rep);
        }
        for (aname, agg) in &self.aggs {
            for (ty, t) in agg.types.iter().enumerate() {
                match &t.listing {
                    Some(l) if !l.built.load(Ordering::Acquire) => rep.index_ops += self.build_listing(aname, ty).map_err(|p| p.detail)?,
                    Some(_) => {}
                    // A listing index the schema no longer declares: its entries go.
                    None => rep.index_ops += self.drop_listing(aname, ty).map_err(|p| p.detail)?,
                }
            }
        }
        for ix in self.indexes.iter().filter(|i| i.asynchronous) {
            rep.index_ops += self.apply_async(ix, stopped).map_err(|p| p.detail)?;
            if stopped() {
                return Ok(rep);
            }
        }
        self.sweep_expired().map_err(|p| p.detail)?;
        rep.gc_watermark = self.collect_history(&mut rep).map_err(|p| p.detail)?;
        rep.index_ops += self.maintain_vectors().map_err(|p| p.detail)?;
        rep.idempotency_removed = self.sweep_idempotency().map_err(|p| p.detail)?;
        Ok(rep)
    }

    /// Delete the expired records of idempotency keys among the next [`IDEM_SCAN`], from where
    /// the last pass stopped (wrapping at the end); the records deleted.
    fn sweep_idempotency(&self) -> Result<usize, Problem> {
        let prefix = super::rk(b"idem", b"");
        let start = {
            let c = self.idem_cursor.lock().unwrap_or_else(|e| e.into_inner());
            if c.is_empty() { prefix.clone() } else { c.clone() }
        };
        let now = super::now_ms();
        let expired = |v: &[u8]| serde_json::from_slice::<Value>(v).is_ok_and(|r| r["exp"].as_u64().unwrap_or(0) <= now);
        let (found, next) = self.mem.state.native_read(|db, visible| -> Result<(Vec<Vec<u8>>, Vec<u8>), Problem> {
            let txn = Txn::new(visible);
            let mut it = txn.iter(db);
            it.seek(&start).map_err(internal)?;
            let (mut found, mut seen) = (vec![], 0);
            while it.valid() && it.key().starts_with(&prefix) {
                if seen == IDEM_SCAN {
                    return Ok((found, it.key().to_vec()));
                }
                seen += 1;
                if expired(it.value()) {
                    found.push(it.key().to_vec());
                }
                it.next().map_err(internal)?;
            }
            Ok((found, vec![]))
        })?;
        *self.idem_cursor.lock().unwrap_or_else(|e| e.into_inner()) = next;
        if found.is_empty() {
            return Ok(0);
        }
        let mut removed = 0;
        self.mem
            .state
            .native_transact(TxPolicy::default(), |tx| {
                removed = 0;
                for k in &found {
                    // Used again since it was found: the new record stays.
                    if tx.get(k)?.is_some_and(|v| expired(&v)) {
                        tx.delete(k);
                        removed += 1;
                    }
                }
                Ok(())
            })
            .map_err(super::state_problem)?;
        Ok(removed)
    }

    /// Records of idempotency keys written in clear (by 0.6.8 and before) lose their values
    /// at an erasure, whoever they are about, and the request's hash (spec/schema.md 6.4), in
    /// the erasing transaction. Newer records are sealed under the keys of their subjects.
    fn scrub_idempotency(&self, tx: &mut oliviadb_core::otx::OTx<'_>, tenant: &str) -> Result<(), Problem> {
        let mut start = super::rk(b"idem", format!("{tenant}\0").as_bytes());
        let end = super::rk(b"idem", format!("{tenant}\u{1}").as_bytes());
        loop {
            let page = tx.scan(&start, Some(&end), IDEM_SCAN)?;
            for (k, v) in &page {
                let mut rec: Value = serde_json::from_slice(v).map_err(|_| internal("idempotency record: bad JSON"))?;
                if rec["v"].as_u64() != Some(super::write::IDEM_RECORD)
                    && let Some(kept) = rec["results"].as_array().map(|r| super::write::without_values(r))
                    && let Some(o) = rec.as_object_mut()
                {
                    // The hash is of the request's values: it goes with them.
                    o.remove("hash");
                    o.insert("results".into(), json!(kept));
                    o.insert("erased".into(), json!(true));
                    tx.put(k, rec.to_string().as_bytes());
                }
            }
            match page.last() {
                Some((k, _)) if page.len() == IDEM_SCAN => start = [k.as_slice(), &[0]].concat(),
                _ => return Ok(()),
            }
        }
    }

    /// The (tenant, aggregate) of a native node key.
    pub(super) fn owner(k: &[u8]) -> Option<(String, String)> {
        let rest = k.strip_prefix(NATIVE)?;
        let z = rest.iter().position(|&b| b == 0)?;
        let tenant = std::str::from_utf8(&rest[..z]).ok()?.to_string();
        let r2 = &rest[z + 1..];
        let z2 = r2.iter().position(|&b| b == 0)?;
        Some((tenant, std::str::from_utf8(&r2[..z2]).ok()?.to_string()))
    }

    /// The entries of one asynchronous index a stored version gives.
    fn async_entries(&self, src: &mut dyn Src, name: &str, k: &[u8], stored: Option<Vec<u8>>) -> Result<Kvs, Problem> {
        let Some(stored) = stored else { return Ok(vec![]) };
        let Some((tenant, aname)) = Self::owner(k) else { return Ok(vec![]) };
        let ix = self.indexes.iter().find(|i| i.name == name).unwrap();
        if aname != ix.agg {
            return Ok(vec![]);
        }
        let agg = &self.aggs[&aname];
        let steps: Vec<Step> = agg.steps_of(&k[agg.ns(&tenant).len()..])?;
        if steps.last().unwrap().ty != ix.ty {
            return Ok(vec![]);
        }
        match self.open_value_raw(src, agg, &tenant, k, &stored, true)? {
            // An expired node keeps its entries until it is removed.
            Opened::Fields(f, _) => Ok(super::index::entry(ix, &tenant, steps.last().unwrap(), k, &f)?.into_iter().collect()),
            Opened::Erased | Opened::Expired => Ok(vec![]),
        }
    }

    /// Bring one asynchronous index up to the newest version; the number of entry
    /// changes.
    fn apply_async(&self, ix: &super::IndexInfo, stopped: &dyn Fn() -> bool) -> Result<usize, Problem> {
        let name = ix.name.as_str();
        let Some((ops, upto)) = self.mem.state.native_read(|db, visible| -> Result<Option<(Ops, u64)>, Problem> {
            let mut snap = Snap { db, txn: Txn::new(visible) };
            let applied = snap.get(&applied_key(name))?.and_then(|b| b.get(..8).and_then(|x| x.try_into().ok()).map(u64::from_be_bytes));
            let mut ops: Ops = vec![];
            let wm = db.gc_watermark();
            match applied {
                Some(a) if a >= wm => {
                    let mut after = a;
                    let mut upto = a;
                    let mut idle = true;
                    loop {
                        let es = oliviadb_core::journal::entries(db, NATIVE_JOURNAL, after, visible, 256).map_err(internal)?;
                        if es.is_empty() {
                            break;
                        }
                        idle = false;
                        for e in es {
                            for k in e.keys.iter().filter(|k| k.starts_with(NATIVE)) {
                                let (b, a) = oliviadb_core::journal::before_after(db, k, e.version).map_err(internal)?;
                                let old = self.async_entries(&mut Snap { db, txn: Txn::new(e.version - 1) }, name, k, b)?;
                                let new = self.async_entries(&mut Snap { db, txn: Txn::new(e.version) }, name, k, a)?;
                                for (ek, _) in &old {
                                    if !new.iter().any(|(nk, _)| nk == ek) {
                                        ops.push((ek.clone(), None));
                                    }
                                }
                                for (ek, ev) in new {
                                    if !old.iter().any(|(ok, _)| *ok == ek) {
                                        ops.push((ek, Some(ev)));
                                    }
                                }
                            }
                            after = e.version;
                            upto = e.version;
                        }
                    }
                    // Nothing has changed since a position that history collection is
                    // about to pass: the index is as good up to here.
                    if idle && a < self.history_cutoff() {
                        upto = a.max(visible);
                    }
                    Ok(Some((ops, upto)))
                }
                _ => Ok(None),
            }
        })?
        else {
            return self.rebuild_async(ix, stopped);
        };
        let n = ops.len();
        let ak = applied_key(name);
        let cur = self.mem.state.native_read(|db, _| db.get(&ak, u64::MAX).ok().flatten());
        if n == 0 && cur.as_deref() == Some(&upto.to_be_bytes()[..]) {
            return Ok(0);
        }
        self.mem
            .state
            .native_transact(TxPolicy::default(), |tx| {
                for (k, v) in &ops {
                    match v {
                        Some(v) => tx.put(k, v),
                        None => tx.delete(k),
                    }
                }
                tx.put(&ak, &upto.to_be_bytes());
                Ok(())
            })
            .map_err(internal)?;
        Ok(n)
    }

    /// The listing index entry a node's stored value gives (`None`: the node is not of the
    /// type, or not there).
    fn listing_entry(&self, src: &mut dyn Src, aname: &str, ty: usize, k: &[u8], stored: Option<&[u8]>) -> Result<Option<super::keys::Kv>, Problem> {
        let (Some(stored), Some((tenant, a))) = (stored, Self::owner(k)) else { return Ok(None) };
        if a != aname {
            return Ok(None);
        }
        let agg = &self.aggs[aname];
        let steps: Vec<Step> = agg.steps_of(&k[agg.ns(&tenant).len()..])?;
        if steps.last().unwrap().ty != ty {
            return Ok(None);
        }
        let t = &agg.types[ty];
        let l = t.listing.as_ref().unwrap();
        let ek = self.listing_key(agg, &tenant, ty, k);
        if l.include.is_empty() {
            return Ok(Some((ek, vec![])));
        }
        if l.all {
            return Ok(Some((ek, stored.to_vec())));
        }
        // The node's data with the fields outside the list cleared where its writer layout
        // places them, sealed again for the node's key under that layout.
        let (m, hl) = super::Meta::decode(stored).ok_or_else(|| internal("a native node without a version header"))?;
        let codec = self.read_codec(src, m.layout, &self.aggs[aname].types[ty].codec)?;
        let zero: Vec<_> = codec
            .fields_at()
            .ok_or_else(|| internal("a listing index that includes some fields of a type with variants"))?
            .into_iter()
            .filter(|(f, _)| !l.include.contains(f))
            .map(|(_, a)| a)
            .collect();
        let plain = if agg.subject {
            let id = Native::subject_kek(agg, &tenant, &steps[0]);
            let Some(key) = self.record_key(&id)? else { return Ok(None) };
            oliviadb_memory::crypto::open_raw(&key, &stored[hl..], k).map_err(|e| internal(format!("sealed node: {e}")))?
        } else {
            stored[hl..].to_vec()
        };
        let part = super::rows::redact(&codec, &plain, &zero)?;
        Ok(Some((ek, self.seal(agg, &tenant, &steps, k, m.layout, &part)?)))
    }

    /// What a type's listing index lacks or holds in excess at version `at`, as the writes
    /// that would make it the nodes' (`None`: delete).
    fn listing_diff(&self, db: &oliviadb_core::Db, at: u64, aname: &str, ty: usize) -> Result<Ops, Problem> {
        let code = self.aggs[aname].core.types[ty].code;
        let mut snap = Snap { db, txn: Txn::new(at) };
        let mut want: BTreeMap<Vec<u8>, Vec<u8>> = BTreeMap::new();
        for (k, v) in snap.scan(NATIVE, oliviadb_core::pathkey::prefix_successor(NATIVE).as_deref())? {
            if let Some((ek, ev)) = self.listing_entry(&mut Snap { db, txn: Txn::new(at) }, aname, ty, &k, Some(&v))? {
                want.insert(ek, ev);
            }
        }
        let mut ops: Ops = vec![];
        let x = super::index::X;
        for (ek, ev) in snap.scan(x, oliviadb_core::pathkey::prefix_successor(x).as_deref())? {
            if let Some(t) = ek.get(1..).and_then(|r| r.iter().position(|&b| b == 0).map(|z| &r[..z]))
                && let Ok(t) = std::str::from_utf8(t)
                && !t.is_empty()
                && ek.starts_with(&super::index::listing_prefix(t, aname, code))
            {
                match want.remove(&ek) {
                    Some(w) if w == ev => {}
                    Some(w) => ops.push((ek, Some(w))),
                    None => ops.push((ek, None)),
                }
            }
        }
        ops.extend(want.into_iter().map(|(k, v)| (k, Some(v))));
        Ok(ops)
    }

    /// Delete a type's listing index entries and mark when the schema no longer declares
    /// one (spec/schema.md 4.8); the number of keys deleted. One read when there is none.
    fn drop_listing(&self, aname: &str, ty: usize) -> Result<usize, Problem> {
        let code = self.aggs[aname].core.types[ty].code;
        let mark_key = super::index::listing_mark_key(aname, code);
        let keys = self.mem.state.native_read(|db, visible| -> Result<Vec<Vec<u8>>, Problem> {
            if db.get(&mark_key, visible).map_err(internal)?.is_none() {
                return Ok(vec![]);
            }
            let mut snap = Snap { db, txn: Txn::new(visible) };
            let x = super::index::X;
            let mut keys = vec![];
            for (ek, _) in snap.scan(x, oliviadb_core::pathkey::prefix_successor(x).as_deref())? {
                if let Some(t) = ek.get(1..).and_then(|r| r.iter().position(|&b| b == 0).map(|z| &r[..z]))
                    && let Ok(t) = std::str::from_utf8(t)
                    && !t.is_empty()
                    && ek.starts_with(&super::index::listing_prefix(t, aname, code))
                {
                    keys.push(ek);
                }
            }
            // The mark last: a drop cut short is found and done again by the next pass.
            keys.push(mark_key.clone());
            Ok(keys)
        })?;
        for chunk in keys.chunks(1000) {
            self.mem
                .state
                .native_transact(TxPolicy::default(), |tx| {
                    for k in chunk {
                        tx.delete(k);
                    }
                    Ok(())
                })
                .map_err(internal)?;
        }
        Ok(keys.len())
    }

    /// Listing index entries and marks the store holds (every aggregate, every tenant).
    #[doc(hidden)]
    pub fn listing_keys_held(&self) -> usize {
        self.mem.state.native_read(|db, visible| {
            let x = super::index::X;
            let mut snap = Snap { db, txn: Txn::new(visible) };
            snap.scan(x, oliviadb_core::pathkey::prefix_successor(x).as_deref())
                .map(|v| {
                    v.iter()
                        .filter(|(k, _)| {
                            k.starts_with(&[x, &[0, 5]].concat())
                                || k.get(1..).and_then(|r| r.iter().position(|&b| b == 0).map(|z| r.get(z + 1) == Some(&4))).unwrap_or(false)
                        })
                        .count()
                })
                .unwrap_or(0)
        })
    }

    /// The listing indexes marked complete, checked against the nodes: per type
    /// (`Aggregate/Type`), the entries missing, in excess or different.
    pub fn check_listings(&self) -> Result<BTreeMap<String, usize>, String> {
        self.local_only("checking listing indexes").map_err(|p| p.detail)?;
        let mut out = BTreeMap::new();
        for (aname, agg) in &self.aggs {
            for (ty, t) in agg.types.iter().enumerate() {
                let Some(l) = &t.listing else { continue };
                let n = self.mem.state.native_read(|db, visible| -> Result<Option<usize>, Problem> {
                    let marked = db.get(&super::index::listing_mark_key(aname, agg.core.types[ty].code), visible).map_err(internal)?;
                    if marked.as_deref() != Some(&l.mark()[..]) {
                        return Ok(None);
                    }
                    Ok(Some(self.listing_diff(db, visible, aname, ty)?.len()))
                });
                if let Some(n) = n.map_err(|p| p.detail)? {
                    out.insert(t.tpath.clone(), n);
                }
            }
        }
        Ok(out)
    }

    /// Build a type's listing index from the nodes (spec/schema.md 4.8: before it is read):
    /// the entries a snapshot of the nodes gives, written in batches (writers keep the
    /// entries of the nodes they write themselves meanwhile); then the nodes the change
    /// journal shows changed since that snapshot, read again in the transaction that marks
    /// the index complete, so a concurrent change of one of them makes it retry. The number
    /// of entries written or deleted.
    pub(crate) fn build_listing(&self, aname: &str, ty: usize) -> Result<usize, Problem> {
        let agg = &self.aggs[aname];
        let code = agg.core.types[ty].code;
        let l = agg.types[ty].listing.as_ref().unwrap();
        let mark_key = super::index::listing_mark_key(aname, code);
        // 1. The entries of a snapshot.
        let (ops, since) =
            self.mem.state.native_read(|db, visible| -> Result<(Ops, u64), Problem> { Ok((self.listing_diff(db, visible, aname, ty)?, visible)) })?;
        let n = ops.len();
        let hook = LISTING_BUILD_HOOK.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(h) = hook {
            h();
        }
        for chunk in ops.chunks(1000) {
            self.mem
                .state
                .native_transact(TxPolicy::default(), |tx| {
                    for (k, v) in chunk {
                        match v {
                            Some(v) => tx.put(k, v),
                            None => tx.delete(k),
                        }
                    }
                    Ok(())
                })
                .map_err(internal)?;
        }
        // 2. The nodes changed since the snapshot, read again where the mark is written.
        let changed: Vec<Vec<u8>> = self.mem.state.native_read(|db, visible| -> Result<Vec<Vec<u8>>, Problem> {
            let mut keys = vec![];
            let mut after = since;
            loop {
                let es = oliviadb_core::journal::entries(db, NATIVE_JOURNAL, after, visible, 256).map_err(internal)?;
                let Some(last) = es.last().map(|e| e.version) else { break };
                for e in es {
                    keys.extend(e.keys.into_iter().filter(|k| k.starts_with(NATIVE)));
                }
                after = last;
            }
            Ok(keys)
        })?;
        let mark = l.mark();
        self.mem
            .state
            .native_transact(TxPolicy::default(), |tx| {
                for k in &changed {
                    let v = tx.get(k)?;
                    let e = self.listing_entry(tx, aname, ty, k, v.as_deref()).map_err(|p| oliviadb_core::Error::Invalid(p.detail))?;
                    match e {
                        Some((ek, ev)) => tx.put(&ek, &ev),
                        None => {
                            // Gone, or not of the type: its entry (if it had one) goes.
                            if let Some((tenant, a)) = Self::owner(k)
                                && a == aname
                                && let Ok(steps) = agg.steps_of(&k[agg.ns(&tenant).len()..])
                                && steps.last().is_some_and(|s| s.ty == ty)
                            {
                                tx.delete(&self.listing_key(agg, &tenant, ty, k));
                            }
                        }
                    }
                }
                tx.put(&mark_key, &mark);
                Ok(())
            })
            .map_err(internal)?;
        l.built.store(true, Ordering::Release);
        Ok(n)
    }

    /// How long old versions are kept: the longest `history` of the aggregates served, at least a
    /// day (spec/native-protocol.md 4.10).
    /// With a keeper: what the state tree keeps, `u64::MAX` when nothing is released.
    pub(crate) fn history_window_ms(&self) -> u64 {
        if let Some(k) = self.keeper.get() {
            return match self.state_window(k.history()) {
                Window::Keep(ms) => ms,
                Window::All => u64::MAX,
            };
        }
        self.aggs.values().filter_map(|a| a.history_ms).max().unwrap_or(0).max(self.min_history_ms.load(Ordering::Relaxed))
    }

    /// The longest `history` of the schema's aggregates; `None` without aggregates.
    pub fn schema_history(&self) -> Option<Window> {
        let longest = self.aggs.values().filter_map(|a| a.history_ms).max().unwrap_or(0);
        (!self.aggs.is_empty()).then_some(Window::Keep(longest))
    }

    /// Agent state and aggregates are one tree: it keeps the longer of what is set for them
    /// and of the schema's `history`.
    fn state_window(&self, h: History) -> Window {
        self.schema_history().map_or(h.state, |s| h.state.longer(h.aggregates).longer(s))
    }

    pub(crate) fn set_keeper(&self, keeper: std::sync::Arc<Keeper>) {
        let _ = self.keeper.set(keeper);
    }

    /// The state tree's part of a round of history release.
    pub(crate) fn release_history(&self) -> Result<(), String> {
        self.collect_history(&mut MaintReport::default()).map(|_| ()).map_err(|p| p.detail)
    }

    /// The newest version history collection may drop up to by age.
    fn history_cutoff(&self) -> u64 {
        super::now_ms().saturating_sub(self.history_window_ms()) << oliviadb_core::clock::LOGICAL_BITS
    }

    /// Give versions older than the history window up; the watermark. The change journal's
    /// entries at or before it are trimmed in portions bounded by keys and bytes, each in its
    /// own commit under the write guard, and by the pass's time. The watermark is persisted
    /// first and the journal is its own progress record (the oldest entries go first): a pass
    /// after a crash, or after a pass that stopped at its limit, trims what is left of the
    /// entries at or before the watermark, whether or not the watermark moved. A reader or an
    /// index behind the watermark is refused or rebuilt (`apply_async`), never skipped past.
    fn collect_history(&self, rep: &mut MaintReport) -> Result<u64, Problem> {
        let cutoff = self.history_cutoff();
        let wm = self.mem.state.with_tree(|db| -> Result<u64, Problem> {
            // Never past what an async index still has to read from the journal (one that
            // is being built has no position).
            let mut stored = vec![];
            for ix in self.indexes.iter().filter(|ix| ix.asynchronous) {
                let at = db.get(&applied_key(&ix.name), u64::MAX).map_err(internal)?;
                if let Some(a) = at.and_then(|b| b.get(..8).and_then(|x| x.try_into().ok()).map(u64::from_be_bytes)) {
                    stored.push(a);
                }
            }
            let target = match self.keeper.get() {
                Some(k) => k.target(STATE_TREE, self.state_window(k.history()), db.last_ts(), &stored, db.gc_watermark()),
                None => Some(stored.iter().copied().fold(cutoff.min(db.last_ts()), u64::min)).filter(|t| *t > db.gc_watermark()),
            };
            if let Some(target) = target {
                oliviadb_core::journal::mark_before_release(db, NATIVE_JOURNAL, db.gc_watermark()).map_err(internal)?;
                db.set_gc_watermark(target).map_err(internal)?;
            }
            Ok(db.gc_watermark())
        })?;
        let started = std::time::Instant::now();
        let (keys, bytes) = (self.trim_portion_keys.load(Ordering::Relaxed) as usize, TRIM_PORTION_BYTES);
        let max_portions = self.trim_pass_portions.load(Ordering::Relaxed) as usize;
        rep.journal_left = true;
        while rep.journal_portions < max_portions && started.elapsed().as_millis() < u128::from(TRIM_PASS_MS) {
            let (n, more) = self.mem.state.with_tree(|db| oliviadb_core::journal::trim_marked(db, NATIVE_JOURNAL, wm, keys, bytes)).map_err(internal)?;
            rep.journal_trimmed += n;
            rep.journal_portions += usize::from(n > 0);
            if !more {
                rep.journal_left = false;
                break;
            }
        }
        Ok(wm)
    }

    /// `POST /v1/admin/aggregates/erase`: like `memory_erase_subject`, in two calls. The first
    /// (`{"aggregate", "subject"}`) answers 202 with `input_required` (the URL where another
    /// principal with the admin scope confirms) and a `request_state`; the same request
    /// repeated with that `request_state` erases once it is confirmed.
    pub(crate) fn erase(&self, app: &App, caller: &Caller, body: &BTreeMap<String, Json>) -> Result<(u16, Value), Problem> {
        self.local_only("subject erasure")?;
        let aname = body.get("aggregate").and_then(|x| x.as_str()).ok_or_else(|| inv("aggregate missing"))?;
        let subject = body.get("subject").and_then(|x| x.as_str()).ok_or_else(|| inv("subject missing"))?;
        let agg = self.agg(aname)?;
        if !agg.subject {
            return Err(inv(format!("{aname} declares no subject")));
        }
        const ACTION: &str = "aggregate_erase";
        let entity = format!("{aname}/{subject}");
        let tenant = caller.identity.tenant.clone();
        // A caller that says not to run it: nothing is erased (OliviaDB/oliviadb#993).
        if body.get("confirm").is_some_and(|v| !matches!(v, Json::Bool(true) | Json::Null)) {
            return Err(inv("confirm: the erasure was not run; leave it out or give true"));
        }
        if body.contains_key("inputResponses") {
            return Err(inv("inputResponses: this route takes no elicitation answer, so the erasure was not run; repeat it with request_state once accepted"));
        }
        match body.get("request_state").filter(|v| !matches!(v, Json::Null)) {
            None => {
                let nonce: String = oliviadb_memory::crypto::random::<12>().iter().map(|b| format!("{b:02x}")).collect();
                let ttl = 15 * 60 * 1000;
                let url = app
                    .core
                    .request_confirmation(
                        &nonce,
                        oliviadb_mcp::Pending {
                            tenant: tenant.clone(),
                            requested_by: caller.identity.principal.clone(),
                            action: ACTION.into(),
                            entity: entity.clone(),
                            purge: false,
                            expires_ms: super::now_ms() + ttl,
                        },
                    )
                    .map_err(|e| Problem::new(503, "unavailable", e))?;
                let message = format!("Erasing everything about {entity} cannot be undone. Another operator with the admin scope confirms it at the URL.");
                return Ok((
                    202,
                    json!({
                        "input_required": {"confirm": {"method": "elicitation/create", "params": {"mode": "url", "message": message, "url": url}}},
                        "request_state": format!("ae_{nonce}"),
                    }),
                ));
            }
            Some(rs) => {
                let nonce = rs.as_str().and_then(|t| t.strip_prefix("ae_")).ok_or_else(|| inv("request_state: the value the first call returned"))?;
                app.core.take_confirmation(nonce, &tenant, &caller.identity.principal, ACTION, &entity).map_err(|(st, m)| {
                    Problem::new(
                        st,
                        if st == 404 {
                            "not-found"
                        } else if st == 409 {
                            "confirmation-required"
                        } else {
                            "invalid-request"
                        },
                        m,
                    )
                })?;
            }
        }
        let root = Step { ty: 0, key: vec![oliviadb_schema::codec::key_from_text(&agg.types[0].key[0].ty, subject).map_err(inv)?], ord: None };
        let k = agg.key(&tenant, std::slice::from_ref(&root))?;
        let pending =
            Pending { tenant: tenant.clone(), aggregate: aname.to_string(), subject: subject.to_string(), kek: Native::subject_kek(agg, &tenant, &root) };
        let rec_key = pending.key();
        let interrupted = self.read_at(None, |mut src, _| Ok(src.get(&rec_key)?.is_some()))?;
        let mut failed = None;
        let r = self.mem.state.native_transact(TxPolicy::default(), |tx| {
            failed = None;
            let mut b = Batch::default();
            let mut stop = |p: Problem| {
                failed = Some(p);
                oliviadb_core::Error::Invalid("aborted".into())
            };
            let found = tx.get(&k).map_err(|e| stop(internal(e.to_string())))?.is_some();
            let n = if found { self.delete_tree(tx, &mut b, &tenant, agg, &k, true, None).map_err(&mut stop)? } else { 0 };
            self.scrub_idempotency(tx, &tenant).map_err(&mut stop)?;
            tx.put(&rec_key, pending.encode().as_bytes());
            Ok(n)
        });
        let (deleted, rep) = match r {
            Ok(x) => x,
            Err(e) => return Err(failed.take().unwrap_or_else(|| super::state_problem(e))),
        };
        self.erasure_point(1)?;
        let (destroyed, proposals, scrubbed) = self.finish_erasure(app, &pending)?;
        Ok((
            200,
            json!({"aggregate": aname, "subject": subject, "nodes_deleted": deleted, "key_destroyed": destroyed, "proposals_closed": proposals, "proposals_scrubbed": scrubbed, "finished_interrupted": interrupted, "version": big(rep.version)}),
        ))
    }

    /// What follows the deletion of an erased record, each step repeatable: destroy the
    /// subject's key, scrub the proposals that name the subject, drop the record of the
    /// erasure. Returns whether this call destroyed the key, and the proposals closed and
    /// scrubbed.
    fn finish_erasure(&self, app: &App, p: &Pending) -> Result<(bool, usize, usize), Problem> {
        let destroyed = self.mem.keys.destroy(&p.kek).map_err(|e| Problem::key_store("key store", e))?;
        self.erasure_point(2)?;
        let (closed, scrubbed) = self.erase_proposals(app, &p.tenant, &p.aggregate, &p.subject)?;
        self.erasure_point(3)?;
        let k = p.key();
        self.mem
            .state
            .native_transact(TxPolicy::default(), |tx| {
                tx.delete(&k);
                Ok(())
            })
            .map_err(super::state_problem)?;
        Ok((destroyed, closed, scrubbed))
    }

    fn erasure_point(&self, at: u8) -> Result<(), Problem> {
        if self.erase_stop.load(std::sync::atomic::Ordering::SeqCst) == at {
            return Err(Problem::new(503, "unavailable", format!("stopped at erasure point {at} (test)")));
        }
        Ok(())
    }

    /// Complete every erasure of a data subject that is recorded as under way. `log` gets a
    /// line when one is taken up and one when it ends; one that cannot be completed stays
    /// recorded and its line says to repeat it.
    pub(crate) fn finish_erasures(&self, app: &App, log: &dyn Fn(&str)) -> Result<(), Problem> {
        let lo = super::rk(ERASURE, b"");
        let hi = oliviadb_memory::key::prefix_end(&lo);
        let recorded = self.read_at(None, |mut src, _| Ok(src.scan(&lo, Some(&hi))?.into_iter().map(|(_, v)| v.to_vec()).collect::<Vec<_>>()))?;
        for v in recorded {
            let p = Pending::decode(&v).ok_or_else(|| internal("record of an erasure: bad JSON"))?;
            // The subject is personal data: it is not written to the log.
            let which = format!("tenant {}, aggregate {}", p.tenant, p.aggregate);
            log(&format!("finishing an erasure that a stop had interrupted ({which})"));
            log(&match self.finish_erasure(app, &p) {
                Ok((_, closed, scrubbed)) => format!("finished the erasure ({which}): {closed} proposals closed, {scrubbed} scrubbed"),
                Err(e) => format!("the erasure is not finished ({which}): {}; repeat the erasure of that subject", e.detail),
            });
        }
        Ok(())
    }
}

/// The keys of the records of erasures under way, in the layout registry's space, which
/// versions that do not know them skip.
const ERASURE: &[u8] = b"erasure/";

/// One line for every recorded erasure that this start cannot complete; the records stay.
fn warn_unfinished(state: &oliviadb_memory::state::StateStore, log: &dyn Fn(&str)) -> Result<(), String> {
    let lo = super::rk(ERASURE, b"");
    let recorded = state
        .native_read(|db, ts| {
            let mut out = vec![];
            let mut it = db.iter(ts);
            it.seek(&lo)?;
            while it.valid() && it.key().starts_with(&lo) {
                out.push(Pending::decode(it.value()));
                it.next()?;
            }
            Ok::<_, oliviadb_core::Error>(out)
        })
        .map_err(|e| e.to_string())?;
    for p in recorded {
        let which = p.map_or_else(|| "its record cannot be read".into(), |p| format!("tenant {}, aggregate {}", p.tenant, p.aggregate));
        log(&format!(
            "warning: an erasure of a data subject is not finished ({which}): this server has no native data; it is completed at the next start that has"
        ));
    }
    Ok(())
}

/// What an erasure under way still has to do is done with: the key id and what it is made
/// of, nothing else about the subject.
struct Pending {
    tenant: String,
    aggregate: String,
    subject: String,
    kek: String,
}

impl Pending {
    fn key(&self) -> Vec<u8> {
        super::rk(ERASURE, format!("{}\0{}\0{}", self.tenant, self.aggregate, self.subject).as_bytes())
    }

    fn encode(&self) -> String {
        json!({"tenant": self.tenant, "aggregate": self.aggregate, "subject": self.subject, "kek": self.kek}).to_string()
    }

    fn decode(b: &[u8]) -> Option<Pending> {
        let v: Value = serde_json::from_slice(b).ok()?;
        let s = |k: &str| v[k].as_str().map(str::to_string);
        Some(Pending { tenant: s("tenant")?, aggregate: s("aggregate")?, subject: s("subject")?, kek: s("kek")? })
    }
}

/// Handle for the background native maintenance thread started by
/// [`App::spawn_native_maintenance`]. Dropping the handle stops the thread and waits for any
/// in-flight maintenance pass to finish and release its [`App`] reference.
#[must_use = "dropping NativeMaintenance stops the background maintenance thread"]
pub struct NativeMaintenance {
    stop: Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl NativeMaintenance {
    /// Signal the maintenance thread to exit and wait for it to finish.
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        {
            let mut stopped = self.stop.0.lock().unwrap_or_else(|e| e.into_inner());
            *stopped = true;
            self.stop.1.notify_all();
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }

    #[doc(hidden)]
    pub fn stop_signal(&self) -> Arc<(std::sync::Mutex<bool>, std::sync::Condvar)> {
        self.stop.clone()
    }
}

impl Drop for NativeMaintenance {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl App {
    /// Complete the erasures of data subjects that a stop interrupted
    /// (`POST /v1/admin/aggregates/erase`). Whoever serves this application calls it before
    /// serving, a node that takes over as primary too; agent memory's erasures are completed
    /// by [`oliviadb_memory::Memory::finish_interrupted_erasures`]. A server without native
    /// data of its own cannot complete one: it says so and leaves the record.
    pub fn finish_interrupted_erasures(&self, log: &dyn Fn(&str)) -> Result<(), String> {
        match &self.native {
            Some(n) if !n.external() => n.finish_erasures(self, log).map_err(|e| e.detail),
            _ => warn_unfinished(&self.core.memory().state, log),
        }
    }

    /// Run the native data plane's maintenance ([`Native::maintain`]) every `every` on a
    /// thread of its own, while the returned [`NativeMaintenance`] handle and application live;
    /// errors go to standard error.
    pub fn spawn_native_maintenance(self: &Arc<App>, every: std::time::Duration) -> NativeMaintenance {
        let stop = Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
        if self.native.as_ref().is_none_or(|n| n.external()) {
            return NativeMaintenance { stop, thread: None };
        }
        // Do not wait a full maintenance interval on an upgrade.
        let mut delay = if self.native.as_ref().is_some_and(|n| n.work_pending()) { std::time::Duration::ZERO } else { every };
        let weak = Arc::downgrade(self);
        let stop_thread = stop.clone();
        let thread = std::thread::spawn(move || {
            // The same failure every second is one line, repeated once a minute: a frozen node
            // would otherwise fill the log with it.
            let mut last: Option<(String, std::time::Instant)> = None;
            let (lock, cvar) = &*stop_thread;
            loop {
                {
                    let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                    let (guard, _) = cvar.wait_timeout_while(guard, delay, |stopped| !*stopped).unwrap_or_else(|e| e.into_inner());
                    delay = every;
                    if *guard {
                        return;
                    }
                }
                let Some(app) = weak.upgrade() else { return };
                if let Some(n) = &app.native
                    && let Err(e) = n.maintain_until(&|| *lock.lock().unwrap_or_else(|e| e.into_inner()))
                {
                    let cause = app.core.memory().frozen();
                    let text = match &cause {
                        Some(c) => format!("{e}; cause: {c}"),
                        None => e,
                    };
                    if last.as_ref().is_none_or(|(t, at)| *t != text || at.elapsed() >= std::time::Duration::from_secs(60)) {
                        crate::elog!("{}", json!({"native_maintenance": text, "frozen": cause.is_some()}));
                        last = Some((text, std::time::Instant::now()));
                    }
                } else {
                    last = None;
                }
            }
        });
        NativeMaintenance { stop, thread: Some(thread) }
    }
}
