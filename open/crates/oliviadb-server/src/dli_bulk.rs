// SPDX-License-Identifier: Apache-2.0
//! Bulk export (whole-database hierarchic pre-order) and bulk load (atomic batch +
//! checkpoint) for served DL/I databases.

use super::{Dli, SegDef, Val};
use crate::Problem;
use crate::auth::Caller;
use crate::bulk::{forbidden, invalid};
use crate::native::keys::{internal, inv};
use crate::native::{big, sv};
use oliviadb_core::Db;
use oliviadb_core::pathkey::ordinal_between;
use oliviadb_core::sync::MutexExt;
use oliviadb_dli::System;
use oliviadb_dli::dbd::Dbd;
use oliviadb_dli::keyorder::KeyOrder;
use oliviadb_dli::store::Store;
use oliviadb_dli::system::{CATALOG_NS, Ops};
use oliviadb_dli_view::layout::{Enc, FieldLayout, encode, key_text};
use oliviadb_dli_view::unload::{
    HighValues, PathStep, Refused, dbd_seg_layout, encode_field, encode_segment, field_value, parse_bulk_path, path_key, seq_field_layout,
};
use oliviadb_memory::operational::{OperationalSource, PathElem};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};

fn job_key(caller: &Caller, job: &str) -> Vec<u8> {
    let identity = json!([caller.identity.tenant, caller.identity.principal, job]);
    [&CATALOG_NS[..], b"bulk:", &Sha256::digest(identity.to_string())].concat()
}

struct Checkpoint<'a> {
    source: &'a [u8],
    offset: u64,
    next: u64,
    digest: &'a [u8],
}

impl<'a> Checkpoint<'a> {
    fn decode(value: &'a [u8], source: &str) -> Result<Self, Problem> {
        let v: &[u8; 112] = value.try_into().map_err(|_| Problem::new(500, "internal", "invalid bulk checkpoint"))?;
        let c = Self {
            source: &v[..64],
            offset: u64::from_be_bytes(v[64..72].try_into().unwrap()),
            next: u64::from_be_bytes(v[72..80].try_into().unwrap()),
            digest: &v[80..],
        };
        if c.source != source.as_bytes() {
            return Err(Problem::new(409, "bulk-source-mismatch", "that bulk load job belongs to another input"));
        }
        Ok(c)
    }

    fn encode(&self) -> Vec<u8> {
        [self.source, &self.offset.to_be_bytes(), &self.next.to_be_bytes(), self.digest].concat()
    }
}

fn successor(k: &[u8]) -> Option<Vec<u8>> {
    let mut s = k.to_vec();
    while s.last() == Some(&0xFF) {
        s.pop();
    }
    *s.last_mut()? += 1;
    Some(s)
}

fn data_of(st: &Store, seg: usize, v: &[u8], big_endian: bool) -> Vec<u8> {
    let v = st.data(v);
    let n = st.data_len(seg, v, big_endian).min(v.len());
    v[..n].to_vec()
}

fn fields_json(d: &SegDef, vals: &[Val]) -> Map<String, Value> {
    let mut fields = Map::new();
    for (f, v) in d.fields.iter().zip(vals) {
        if f.lay.cond.is_some() && matches!(v, Val::Hidden) {
            continue;
        }
        match v {
            Val::Shown(j) => {
                fields.insert(f.lay.name.clone(), sv(j));
            }
            Val::Text(t) => {
                fields.insert(f.lay.name.clone(), json!(t));
            }
            Val::Hidden => {}
        }
    }
    fields
}

/// The stored bytes of a path's key; `None` when the text is no value of the field. A
/// character the data's code page does not have is refused (OliviaDB/oliviadb#938).
fn key_bytes(seg: &oliviadb_dli::dbd::Segment, f: &FieldLayout, key: &str, rt: oliviadb_dli::Runtime) -> Result<Option<Vec<u8>>, Problem> {
    if matches!(f.enc, Enc::Char) {
        return match encode_field(seg, f, &Value::String(key.to_string()), rt, &HighValues::Refuse, &mut Default::default()) {
            Ok(b) => Ok(Some(b)),
            Err(e @ Refused::Fields(_)) => Err(inv(e.to_string())),
            Err(Refused::Record(why)) if why.contains("code page") => Err(inv(why)),
            Err(Refused::Record(_)) => Ok(None),
        };
    }
    Ok(encode(f, key, rt))
}

type ResolvedNode = (Vec<u8>, usize, Vec<u8>);
type ResolvedAncestors = (Vec<u8>, Vec<(usize, Vec<u8>)>);

/// Resolve an exact path `steps` in `db` at version `at`, returning each ancestor's
/// `(stored key, seg_idx, unwrapped data)`.
fn resolve_at(db: &Db, st: &Store, rt: oliviadb_dli::Runtime, steps: &[PathStep], at: u64) -> Result<Option<Vec<ResolvedNode>>, Problem> {
    let mut parent = st.prefix().to_vec();
    let mut out = Vec::with_capacity(steps.len());
    for (i, step) in steps.iter().enumerate() {
        let kb = match (&step.key, seq_field_layout(&st.dbd.segments[step.seg_idx])) {
            (Some(k), Some(fl)) => match key_bytes(&st.dbd.segments[step.seg_idx], &fl, k, rt)? {
                Some(b) => b,
                None => return Ok(None),
            },
            (None, None) => vec![],
            _ => return Ok(None),
        };
        let kp = match st.key_prefix(&parent, step.seg_idx, &kb) {
            Ok(k) => k,
            Err(_) => return Ok(None),
        };
        let level = i + 1;
        let found = if !st.schema.types[step.seg_idx].ordinal {
            let mut it = db.iter(at);
            it.seek(&kp).map_err(internal)?;
            if it.valid() && it.key() == kp.as_slice() { Some((kp, data_of(st, step.seg_idx, it.value(), rt.big_endian))) } else { None }
        } else {
            let mut it = db.iter(at);
            it.seek(&kp).map_err(internal)?;
            let mut comps = vec![];
            let mut n = 0u32;
            let mut hit = None;
            while it.valid() && it.key().starts_with(&kp) {
                let k = it.key().to_vec();
                if st.split(&k, &mut comps) && comps.len() >= level && comps[level - 1].ty == step.seg_idx {
                    if comps.len() == level {
                        n += 1;
                        if n == step.nth {
                            hit = Some((k, data_of(st, step.seg_idx, it.value(), rt.big_endian)));
                            break;
                        }
                    }
                    match successor(&k[..comps[level - 1].end]) {
                        Some(s) => it.seek(&s).map_err(internal)?,
                        None => break,
                    }
                } else {
                    it.next().map_err(internal)?;
                }
            }
            hit
        };
        let Some((k, data)) = found else { return Ok(None) };
        parent = k.clone();
        out.push((k, step.seg_idx, data));
    }
    Ok(Some(out))
}

/// The lineage of the last record of a bulk batch: the steps and keys of its segments and
/// their view attributes, reused while the next record has the same ancestors.
#[derive(Default)]
struct LineCache {
    dbd: String,
    steps: Vec<(usize, Option<String>, u32)>,
    keys: Vec<Vec<u8>>,
    attrs: Vec<Vec<(String, String)>>,
}

fn same_step(a: &(usize, Option<String>, u32), b: &PathStep) -> bool {
    a.0 == b.seg_idx && a.1 == b.key && a.2 == b.nth
}

type StagedMap = BTreeMap<Vec<u8>, Option<Vec<u8>>>;
type StagedRaw = HashMap<(usize, Vec<u8>), (usize, Vec<u8>)>;

/// Maximum number of twin chains kept per store in the cross-batch bulk load cache.
const MAX_CACHED_TWIN_CHAINS: usize = 4096;

/// Last known position of one twin chain `(parent, seg_idx, keybytes)` identified by its
/// `key_prefix`: number of existing twins and the full stored key and ordinal of the last one.
#[derive(Clone, Debug, Default)]
struct TwinPos {
    count: u32,
    last_key: Option<Vec<u8>>,
    last_ord: Option<Vec<u8>>,
}

struct StoreTwinCache {
    last_ts: u64,
    seq: u64,
    chains: HashMap<Vec<u8>, (u64, TwinPos)>,
}

/// Cross-batch cache of last twin positions per store, invalidated whenever a store's
/// `last_ts()` advances outside `bulk_load`.
#[derive(Default)]
pub(super) struct BulkTwinCache {
    stores: HashMap<usize, StoreTwinCache>,
}

/// How a batch is loaded: `sync`, and what the load says about key order (`key_order`,
/// `key_ranges`).
pub(crate) struct BulkHow<'a> {
    pub(crate) sync: bool,
    pub(crate) set: bool,
    pub(crate) ranges: Option<&'a str>,
}

/// A batch's writes per store, and the twin chains it leaves per store.
type Staged = (BTreeMap<usize, StagedMap>, HashMap<usize, HashMap<Vec<u8>, TwinPos>>);

/// Refuse a client DBD (`ranges`, `key_ranges` of the request) whose character positions in keys
/// are not those of `have`.
fn same_positions(dbd: &Dbd, have: &KeyOrder, ranges: Option<&str>) -> Result<(), Problem> {
    let Some(text) = ranges else { return Ok(()) };
    let client = KeyOrder::from_bytes(dbd, text.as_bytes()).map_err(invalid)?;
    let differ = have.differences(dbd, &client, ("the database", "the --dbd of the load"));
    if !differ.is_empty() {
        return Err(invalid(format!("{}: other character positions in keys: {}", dbd.name, differ.join("; "))));
    }
    Ok(())
}

impl BulkTwinCache {
    fn get(&self, dx: usize, last_ts: u64, kp: &[u8]) -> Option<TwinPos> {
        let store = self.stores.get(&dx)?;
        if store.last_ts != last_ts {
            return None;
        }
        store.chains.get(kp).map(|(_, pos)| pos.clone())
    }

    fn commit(&mut self, committed: &[(usize, u64, u64)], mut batch: HashMap<usize, HashMap<Vec<u8>, TwinPos>>) {
        for &(dx, pre_ts, post_ts) in committed {
            let entry = match self.stores.get_mut(&dx) {
                Some(s) if s.last_ts == pre_ts => {
                    s.last_ts = post_ts;
                    s
                }
                _ => {
                    self.stores.insert(dx, StoreTwinCache { last_ts: post_ts, seq: 0, chains: HashMap::new() });
                    self.stores.get_mut(&dx).unwrap()
                }
            };
            if let Some(updates) = batch.remove(&dx) {
                for (kp, pos) in updates {
                    entry.seq += 1;
                    entry.chains.insert(kp, (entry.seq, pos));
                }
                if entry.chains.len() > MAX_CACHED_TWIN_CHAINS {
                    let mut seqs: Vec<u64> = entry.chains.values().map(|(s, _)| *s).collect();
                    let cut = seqs.len() - MAX_CACHED_TWIN_CHAINS / 2;
                    let (_, threshold, _) = seqs.select_nth_unstable(cut);
                    let keep = *threshold;
                    entry.chains.retain(|_, (s, _)| *s >= keep);
                }
            }
        }
    }

    fn clear(&mut self) {
        self.stores.clear();
    }
}

/// One twin chain to inspect: committed store `db`, schema `st`, key prefix `kp`,
/// hierarchy `level` (1-based), and segment index `seg_idx`.
#[derive(Copy, Clone)]
struct TwinChain<'a> {
    db: &'a Db,
    st: &'a Store,
    kp: &'a [u8],
    level: usize,
    seg_idx: usize,
}

/// Batch-local twin-chain state overlaying [`BulkTwinCache`] before commit.
struct TwinCtx<'a> {
    persisted: &'a BulkTwinCache,
    local: HashMap<usize, HashMap<Vec<u8>, TwinPos>>,
    scans: &'a AtomicU64,
}

impl<'a> TwinCtx<'a> {
    fn new(persisted: &'a BulkTwinCache, scans: &'a AtomicU64) -> Self {
        Self { persisted, local: HashMap::new(), scans }
    }

    /// Return the current twin chain tail `(count, last_key, last_ord)` for `chain`,
    /// scanning committed `db` at most once when neither batch-local nor persisted state has it.
    fn position(&mut self, chain: TwinChain<'_>) -> Result<TwinPos, Problem> {
        let dx = chain.st.db_ix;
        if let Some(pos) = self.local.get(&dx).and_then(|m| m.get(chain.kp)) {
            return Ok(pos.clone());
        }
        let pos = match self.persisted.get(dx, chain.db.last_ts(), chain.kp) {
            Some(pos) => pos,
            None => scan_twin_tail(chain, self.scans)?,
        };
        self.local.entry(dx).or_default().insert(chain.kp.to_vec(), pos.clone());
        Ok(pos)
    }

    /// Record a newly staged twin appended to chain `(dx, kp)`.
    fn record_append(&mut self, dx: usize, kp: Vec<u8>, full_key: Vec<u8>, ord: Vec<u8>, count: u32) {
        self.local.entry(dx).or_default().insert(kp, TwinPos { count, last_key: Some(full_key), last_ord: Some(ord) });
    }

    /// Resolve the 1-based `nth` twin key under `chain` in O(1) when `nth == count`
    /// (the pre-order fast path), falling back to a bounded scan only for earlier twins.
    fn resolve_nth(&mut self, chain: TwinChain<'_>, staged: Option<&StagedMap>, nth: u32) -> Result<Option<Vec<u8>>, Problem> {
        if nth == 0 {
            return Ok(None);
        }
        let pos = self.position(chain)?;
        if nth > pos.count {
            return Ok(None);
        }
        if nth == pos.count {
            return Ok(pos.last_key);
        }
        nth_twin_key(chain, staged, nth, self.scans)
    }
}

/// Scan committed `db` once for `chain`, returning its count and the last twin's stored key
/// and ordinal without materializing every key.
fn scan_twin_tail(chain: TwinChain<'_>, scans: &AtomicU64) -> Result<TwinPos, Problem> {
    let mut it = chain.db.iter(u64::MAX);
    it.seek(chain.kp).map_err(internal)?;
    let mut steps = 1u64;
    let mut comps = vec![];
    let mut count = 0u32;
    let mut last_key: Option<Vec<u8>> = None;
    let mut last_ord: Option<Vec<u8>> = None;
    while it.valid() && it.key().starts_with(chain.kp) {
        let k = it.key();
        if chain.st.split(k, &mut comps) && comps.len() >= chain.level && comps[chain.level - 1].ty == chain.seg_idx {
            if comps.len() == chain.level {
                let c = comps[chain.level - 1];
                count += 1;
                last_ord = Some(k[c.key_end..c.end - 1].to_vec());
                last_key = Some(k.to_vec());
            }
            let prefix_end = k[..comps[chain.level - 1].end].to_vec();
            match successor(&prefix_end) {
                Some(s) => {
                    it.seek(&s).map_err(internal)?;
                    steps += 1;
                }
                None => break,
            }
        } else {
            it.next().map_err(internal)?;
            steps += 1;
        }
    }
    scans.fetch_add(steps, Ordering::Relaxed);
    Ok(TwinPos { count, last_key, last_ord })
}

/// Fallback for resolving an earlier twin (`1 <= nth < count`) across committed `db` and
/// `staged`: stops as soon as the `nth`-th twin is reached.
fn nth_twin_key(chain: TwinChain<'_>, staged: Option<&StagedMap>, nth: u32, scans: &AtomicU64) -> Result<Option<Vec<u8>>, Problem> {
    let mut it = chain.db.iter(u64::MAX);
    it.seek(chain.kp).map_err(internal)?;
    let mut steps = 1u64;
    let mut comps = vec![];
    let mut seen = 0u32;
    while it.valid() && it.key().starts_with(chain.kp) {
        let k = it.key();
        if chain.st.split(k, &mut comps) && comps.len() >= chain.level && comps[chain.level - 1].ty == chain.seg_idx {
            if comps.len() == chain.level {
                seen += 1;
                if seen == nth {
                    scans.fetch_add(steps, Ordering::Relaxed);
                    return Ok(Some(k.to_vec()));
                }
            }
            let prefix_end = k[..comps[chain.level - 1].end].to_vec();
            match successor(&prefix_end) {
                Some(s) => {
                    it.seek(&s).map_err(internal)?;
                    steps += 1;
                }
                None => break,
            }
        } else {
            it.next().map_err(internal)?;
            steps += 1;
        }
    }
    if let Some(m) = staged {
        for (k, v) in m.range(chain.kp.to_vec()..) {
            if !k.starts_with(chain.kp) {
                break;
            }
            steps += 1;
            if v.is_some() && chain.st.split(k, &mut comps) && comps.len() == chain.level && comps[chain.level - 1].ty == chain.seg_idx {
                seen += 1;
                if seen == nth {
                    scans.fetch_add(steps, Ordering::Relaxed);
                    return Ok(Some(k.clone()));
                }
            }
        }
    }
    scans.fetch_add(steps, Ordering::Relaxed);
    Ok(None)
}

/// Resolve an ancestor path against committed `db` plus in-batch `staged` writes.
fn resolve_with_staged(
    db: &Db,
    st: &Store,
    staged: Option<&StagedMap>,
    staged_raw: &StagedRaw,
    twins: &mut TwinCtx<'_>,
    rt: oliviadb_dli::Runtime,
    steps: &[PathStep],
) -> Result<Option<ResolvedAncestors>, Problem> {
    let dx = st.db_ix;
    let mut parent = st.prefix().to_vec();
    let mut lineage = Vec::with_capacity(steps.len());
    for (i, step) in steps.iter().enumerate() {
        let kb = match (&step.key, seq_field_layout(&st.dbd.segments[step.seg_idx])) {
            (Some(k), Some(fl)) => match key_bytes(&st.dbd.segments[step.seg_idx], &fl, k, rt)? {
                Some(b) => b,
                None => return Ok(None),
            },
            (None, None) => vec![],
            _ => return Ok(None),
        };
        let kp = match st.key_prefix(&parent, step.seg_idx, &kb) {
            Ok(k) => k,
            Err(_) => return Ok(None),
        };
        let level = i + 1;
        let full = if !st.schema.types[step.seg_idx].ordinal {
            let exists = staged.and_then(|m| m.get(&kp)).is_some_and(Option::is_some) || db.get(&kp, u64::MAX).map_err(internal)?.is_some();
            if exists { Some(kp) } else { None }
        } else {
            let chain = TwinChain { db, st, kp: &kp, level, seg_idx: step.seg_idx };
            twins.resolve_nth(chain, staged, step.nth)?
        };
        let Some(k) = full else { return Ok(None) };
        let data = if let Some((_, d)) = staged_raw.get(&(dx, k.clone())) {
            d.clone()
        } else {
            let v = db.get(&k, u64::MAX).map_err(internal)?.ok_or_else(|| internal("resolved parent disappeared"))?;
            data_of(st, step.seg_idx, &v, rt.big_endian)
        };
        parent = k;
        lineage.push((step.seg_idx, data));
    }
    Ok(Some((parent, lineage)))
}

impl Dli {
    /// Whole-database hierarchic bulk export (`kind=dli`, `path=DBD`) at a fixed snapshot
    /// version, paged in pre-order with `after` = exact `path` of the last returned record.
    pub(super) fn bulk_read_db(&self, caller: &Caller, tkey: &[u8; 32], dbd_name: &str, q: &BTreeMap<String, String>) -> Result<Value, Problem> {
        let dbd_name = crate::pct(dbd_name);
        let (dd, g) = self.grant(caller, &dbd_name)?;
        if dd.segs.is_empty() {
            return Err(Problem::new(404, "not-found", format!("{dbd_name}: database has no segments")));
        }
        let root_name = &dd.segs[0].name;
        if !g.segs.contains_key(root_name) || !g.can_read(root_name) {
            return Err(forbidden(format!("bulk export needs read access on root segment {dbd_name}.{root_name}")));
        }
        // Raw key parts appear in paths and in the page cursor. Refuse if any sensitive
        // readable segment's sequence field is hidden or masked.
        for s in &dd.segs {
            if g.segs.contains_key(&s.name)
                && g.can_read(&s.name)
                && let Some((field, _)) = &s.seq
            {
                let attr = format!("{}.{field}", s.name);
                if !g.policy.sees_attr(&attr) || g.policy.mask_of(&attr).is_some() {
                    return Err(forbidden("bulk export needs unmasked path keys"));
                }
            }
        }
        let limit: usize = q.get("limit").and_then(|l| l.parse().ok()).filter(|n| (1..=256).contains(n)).ok_or_else(|| invalid("limit: 1 to 256"))?;
        let requested = q.get("as_of").map(|v| crate::native::parse_as_of(v)).transpose()?;
        let at = requested.unwrap_or_else(|| self.src.version());
        self.bulk_cut(&dbd_name, at)?;

        let mut nodes = Vec::new();
        let mut next: Option<String> = None;
        {
            let mut sys = self.src.system().lock().unwrap();
            let store = sys.store(&dbd_name).map_err(internal)?;
            let db = sys.db_at(store.db_ix);
            let pre = store.prefix();
            let mut seen: HashMap<(Vec<u8>, usize, Vec<u8>), u32> = HashMap::new();
            let mut open_attrs: Vec<Vec<(String, String)>> = vec![];
            let mut it = db.iter(at);
            if let Some(after_str) = q.get("after") {
                let steps = parse_bulk_path(&store.dbd, after_str).map_err(|e| invalid(format!("after: {e}")))?;
                let Some(lineage) = resolve_at(db, &store, self.rt, &steps, at)? else {
                    return Ok(json!({"nodes": [], "next": null, "version": big(at)}));
                };
                let (after_key, _, _) = lineage.last().unwrap();
                let mut comps = vec![];
                if !store.split(after_key, &mut comps) || comps.len() != steps.len() {
                    return Err(internal("undecodable DL/I cursor key"));
                }
                for (i, c) in comps.iter().enumerate() {
                    let id = (after_key[..c.start].to_vec(), c.ty, after_key[c.key_start..c.key_end].to_vec());
                    seen.insert(id, steps[i].nth);
                }
                for (_, seg_idx, data) in &lineage {
                    let (_, a) = self.values(&dd.segs[*seg_idx], g, data, tkey);
                    open_attrs.push(a);
                }
                it.seek(after_key).map_err(internal)?;
                if it.valid() && it.key() == after_key.as_slice() {
                    it.next().map_err(internal)?;
                }
            } else {
                it.seek(&pre).map_err(internal)?;
            }

            let mut comps = vec![];
            let mut last_path = String::new();
            while it.valid() && it.key().starts_with(&pre) {
                let key = it.key().to_vec();
                if !store.split(&key, &mut comps) || comps.is_empty() {
                    return Err(internal("undecodable segment key"));
                }
                let level = comps.len();
                let seg_idx = comps.last().unwrap().ty;
                let d = &dd.segs[seg_idx];
                if !g.segs.contains_key(&d.name) || !g.can_read(&d.name) {
                    match successor(&key) {
                        Some(s) => it.seek(&s).map_err(internal)?,
                        None => break,
                    }
                    continue;
                }
                let data = data_of(&store, seg_idx, it.value(), self.rt.big_endian);
                let (vals, a) = self.values(d, g, &data, tkey);
                open_attrs.truncate(level - 1);
                let mut all_attrs: Vec<(String, String)> = open_attrs.iter().flatten().cloned().collect();
                all_attrs.extend(a.iter().cloned());
                if !g.policy.admits_path(&all_attrs, &d.tpath.split('/').collect::<Vec<_>>(), &caller.attrs) {
                    match successor(&key) {
                        Some(s) => it.seek(&s).map_err(internal)?,
                        None => break,
                    }
                    continue;
                }
                if nodes.len() == limit {
                    next = Some(last_path);
                    break;
                }
                let mut full_path = dbd_name.clone();
                for (i, c) in comps.iter().enumerate() {
                    let id = (key[..c.start].to_vec(), c.ty, key[c.key_start..c.key_end].to_vec());
                    let nth = if i + 1 == comps.len() {
                        let n = seen.entry(id).or_insert(0);
                        *n += 1;
                        *n
                    } else {
                        *seen.get(&id).unwrap_or(&1)
                    };
                    let seg_def = &dd.segs[c.ty];
                    // A character key is written as the records' fields are, so that a file
                    // written for another character set converts it or refuses it.
                    let dseg = &store.dbd.segments[c.ty];
                    let ktext = seq_field_layout(dseg).map(|fl| {
                        let k = &store.key_bytes(&key, c)[..];
                        if matches!(fl.enc, Enc::Char) {
                            let mut at_field = vec![0u8; fl.offset];
                            at_field.extend_from_slice(k);
                            path_key(dseg, &fl, &at_field, self.rt)
                        } else {
                            key_text(&fl, k, self.rt)
                        }
                    });
                    let elem = PathElem { ty: seg_def.name.clone(), key: ktext, nth };
                    let (text, _, _) = self.text_of(seg_def, &elem);
                    full_path.push('/');
                    full_path.push_str(&seg_def.name);
                    full_path.push('/');
                    full_path.push_str(&text);
                }
                open_attrs.push(a);
                let mut fields = fields_json(d, &vals);
                // Bytes that are not text in this runtime carry their mark (and a packed value
                // the bytes themselves), as in `bulk convert`: never a form that another
                // character set would take over unconverted. Masked fields are left as they are.
                let dseg = &store.dbd.segments[seg_idx];
                for (f, v) in d.fields.iter().zip(&vals) {
                    let layout = dbd_seg_layout(dseg);
                    let Some(fl) = layout.field(&f.lay.name).filter(|x| x.offset == f.lay.offset && x.len == f.lay.len) else { continue };
                    let attr = format!("{}.{}", d.name, f.lay.name);
                    let clear = !matches!(v, Val::Hidden) && g.policy.sees_attr(&attr) && g.policy.mask_of(&attr).is_none();
                    if !clear || !matches!(fl.enc, Enc::Char | Enc::Packed { .. }) {
                        continue;
                    }
                    let own = field_value(dseg, fl, &data, self.rt);
                    if own.as_str().is_some_and(|t| t.starts_with('x')) || fields.get(&fl.name).and_then(Value::as_str).is_some_and(|t| t.starts_with("x:")) {
                        fields.insert(fl.name.clone(), own);
                    }
                }
                nodes.push(json!({"path": full_path, "fields": fields}));
                last_path = full_path;
                it.next().map_err(internal)?;
            }
        }
        self.bulk_cut(&dbd_name, at)?;
        Ok(json!({"nodes": nodes, "next": next, "version": big(at)}))
    }

    /// `GET /v1/admin/bulk/load?kind=dli&job=&source=`: next uncommitted record offset.
    pub(crate) fn bulk_status(&self, caller: &Caller, job: &str, source: &str) -> Result<Value, Problem> {
        if self.view_of(caller).is_none() {
            return Err(forbidden(format!("no DL/I view (PSB) is configured for principal {}", caller.identity.principal)));
        }
        let key = job_key(caller, job);
        let sys = self.src.system().lock().unwrap();
        let next = match sys.db.get(&key, u64::MAX).map_err(internal)? {
            Some(v) => Checkpoint::decode(&v, source)?.next,
            None => 0,
        };
        let runtime = match (self.rt.charset, self.rt.big_endian) {
            (oliviadb_dli::ebcdic::Charset::Ebcdic, _) => "ebcdic",
            (_, true) => "ascii-be",
            (_, false) => "ascii-le",
        };
        // The databases of the caller's view that keep EBCDIC key order.
        let mut ordered = sys.ebcdic_key_order_databases().map_err(internal)?;
        ordered.retain(|name| self.grant(caller, name).is_ok());
        Ok(json!({"next": next.to_string(), "runtime": runtime, "ebcdic_key_order": ordered}))
    }

    /// Before the first record of a database in a batch: set EBCDIC key order if the load
    /// asks for it, and for a database that keeps it or is to keep it, refuse a runtime of
    /// EBCDIC and a client DBD with other character positions.
    fn key_order_of(&self, sys: &mut System, dbd: &str, keys: &BulkHow<'_>, report: &mut serde_json::Map<String, Value>) -> Result<(), Problem> {
        if keys.set {
            if self.rt.charset == oliviadb_dli::ebcdic::Charset::Ebcdic {
                return Err(invalid("key_order: the server's runtime is ebcdic, whose data is in EBCDIC order as it is"));
            }
            let store = sys.store(dbd).map_err(internal)?;
            if store.order.get().is_none() {
                same_positions(&store.dbd, &KeyOrder::from_dbd(&store.dbd), keys.ranges)?;
            }
            let r = sys.keep_ebcdic_order(dbd).map_err(|e| invalid(e.to_string()))?;
            report.insert(dbd.to_string(), json!({"keys": r.keys, "by_default": r.by_default, "overlapped": r.overlapped}));
        }
        let store = sys.store(dbd).map_err(internal)?;
        let Some(have) = store.order.get() else { return Ok(()) };
        oliviadb_dli::keyorder::admits(&store, self.rt).map_err(invalid)?;
        same_positions(&store.dbd, have, keys.ranges)
    }

    /// `POST /v1/admin/bulk/load` with `kind=dli`: validate rights, masks, ROWS predicates
    /// and hierarchy, then commit the batch and its checkpoint atomically.
    pub(crate) fn bulk_load(&self, caller: &Caller, job: &str, source: &str, offset: u64, records: &[Value], how: BulkHow<'_>) -> Result<Value, Problem> {
        let sync = how.sync;
        if self.view_of(caller).is_none() {
            return Err(forbidden(format!("no DL/I view (PSB) is configured for principal {}", caller.identity.principal)));
        }
        let next = offset.checked_add(records.len() as u64).ok_or_else(|| invalid("offset overflow"))?;
        let ckey = job_key(caller, job);
        let digest = Sha256::digest(serde_json::to_vec(records).map_err(|e| invalid(e.to_string()))?);
        let checkpoint = Checkpoint { source: source.as_bytes(), offset, next, digest: &digest };

        let mut sys = self.src.system().lock().unwrap();
        let expected = match sys.db.get(&ckey, u64::MAX).map_err(internal)? {
            Some(value) => {
                let prev = Checkpoint::decode(&value, source)?;
                if prev.offset == offset && prev.next == next && prev.digest == digest.as_slice() {
                    // The batch may have been committed without a sync (`sync: false`): sending
                    // it again with `sync` makes it, and everything before it, durable.
                    if sync {
                        sys.db_mut(0).sync_log().map_err(|e| internal(oliviadb_dli::Error::from(e)))?;
                    }
                    return Ok(json!({"next": next.to_string(), "replayed": true}));
                }
                prev.next
            }
            None => 0,
        };
        if offset != expected {
            return Err(Problem::new(409, "bulk-offset-mismatch", format!("expected bulk offset {expected}")));
        }

        let mut key_report = serde_json::Map::new();
        let mut persisted = self.bulk_twins.lock_ok();
        // Key order is set for good, by a commit of its own, and the keys of the batch depend on
        // it: a batch that asks for it is first checked whole, so that one that is refused has
        // changed nothing.
        let unordered = |sys: &mut System, r: &Value| {
            let name = r.get("path").and_then(Value::as_str).and_then(|p| p.split('/').next()).map(crate::pct);
            name.is_some_and(|n| self.grant(caller, &n).is_ok() && sys.store(&n).is_ok_and(|s| s.order.get().is_none()))
        };
        if how.set && records.iter().any(|r| unordered(&mut sys, r)) {
            self.stage(caller, &mut sys, records, None, &persisted)?;
        }
        let (mut staged, batch_twins) = self.stage(caller, &mut sys, records, Some((&how, &mut key_report)), &persisted)?;
        staged.entry(0).or_default().insert(ckey, Some(checkpoint.encode()));
        let pre_ts: Vec<(usize, u64)> = staged.keys().map(|&ix| (ix, sys.db_at(ix).last_ts())).collect();
        let parts: Vec<(usize, Ops)> = staged.into_iter().map(|(ix, m)| (ix, m.into_iter().collect())).collect();
        // One store: the batch and its checkpoint are one commit, which `sync: false` leaves out of
        // the log sync (a crash then moves the job's checkpoint back with the batches it lost).
        // Several stores commit in two phases whose order the syncs keep: always synced.
        let unsynced = !sync && parts.len() == 1;
        let done = if unsynced {
            let (ix, ops) = parts.into_iter().next().expect("one part");
            sys.db_mut(ix).commit_unsynced(&ops).map(|_| ()).map_err(oliviadb_dli::Error::from)
        } else {
            sys.commit_multi(parts)
        };
        match done {
            Ok(()) => {
                let committed: Vec<(usize, u64, u64)> = pre_ts.into_iter().map(|(ix, pre)| (ix, pre, sys.db_at(ix).last_ts())).collect();
                persisted.commit(&committed, batch_twins);
            }
            Err(e) => {
                persisted.clear();
                return Err(match e {
                    oliviadb_dli::Error::Invalid(m) => invalid(m),
                    other => internal(other),
                });
            }
        }
        let mut reply = json!({"next": next.to_string(), "replayed": false});
        if unsynced {
            reply["durable"] = json!(false);
        }
        if !key_report.is_empty() {
            reply["key_order"] = Value::Object(key_report);
        }
        Ok(reply)
    }

    /// The writes of a batch, after the checks of rights, masks, ROWS predicates and hierarchy,
    /// and the twin chains as it leaves them. Key order is set and compared as `keys` says;
    /// `None` leaves it alone.
    fn stage(
        &self,
        caller: &Caller,
        sys: &mut System,
        records: &[Value],
        mut keys: Option<(&BulkHow<'_>, &mut serde_json::Map<String, Value>)>,
        persisted: &BulkTwinCache,
    ) -> Result<Staged, Problem> {
        let mut keyed: BTreeSet<String> = BTreeSet::new();
        let mut staged: BTreeMap<usize, StagedMap> = BTreeMap::new();
        let mut staged_raw: StagedRaw = HashMap::new();
        let mut layout_cache: HashMap<(String, usize), u32> = HashMap::new();
        let mut twins = TwinCtx::new(persisted, &self.bulk_twin_scans);
        let dummy_tkey = [0u8; 32];
        // Records come in hierarchic sequence, so consecutive records share their ancestors:
        // the last record's lineage is kept (keys, data, view attributes) and used while the
        // ancestors of the next one are the same steps, and the twin count and last ordinal
        // of a twin chain are kept instead of scanning the chain for each insert. Rights are
        // checked once per segment type.
        let mut line = LineCache::default();
        let mut checked: BTreeSet<(String, usize)> = BTreeSet::new();

        for r in records {
            let obj = r.as_object().filter(|o| o.len() == 2).ok_or_else(|| invalid("record: expected path and fields"))?;
            let path = obj.get("path").and_then(Value::as_str).ok_or_else(|| invalid("record.path: a path"))?;
            let fields = obj.get("fields").and_then(Value::as_object).ok_or_else(|| invalid("record.fields: an object"))?;
            let dbd_raw = path.split('/').next().filter(|s| !s.is_empty()).ok_or_else(|| invalid(format!("{path:?}: missing database name")))?;
            let dbd_name = crate::pct(dbd_raw);
            let (dd, g) = self.grant(caller, &dbd_name)?;
            if let Some((how, report)) = &mut keys
                && !keyed.contains(&dbd_name)
            {
                self.key_order_of(sys, &dbd_name, how, report)?;
                keyed.insert(dbd_name.clone());
            }
            let store = sys.store(&dbd_name).map_err(internal)?;
            let steps = parse_bulk_path(&store.dbd, path).map_err(invalid)?;

            let leaf = steps.last().unwrap();
            let d = &dd.segs[leaf.seg_idx];
            if !checked.contains(&(dbd_name.clone(), leaf.seg_idx)) {
                // Check sensitivity on every ancestor and insert/visibility/mask rights on leaf.
                for step in &steps[..steps.len() - 1] {
                    let name = &dd.segs[step.seg_idx].name;
                    if !g.segs.contains_key(name) {
                        return Err(forbidden(format!("view PSB is not sensitive to ancestor segment {dbd_name}.{name}")));
                    }
                }
                if !g.segs.contains_key(&d.name) || !g.can_insert(&d.name) {
                    return Err(forbidden(format!("bulk load needs PROCOPT I or A for segment {dbd_name}.{}", d.name)));
                }
                if g.field_limited.contains(&d.name) {
                    return Err(forbidden(format!("bulk load needs full segment visibility on {dbd_name}.{} (SENFLD or PROCOPT=K)", d.name)));
                }
                for f in d.fields.iter().filter(|f| f.lay.cond.is_none()) {
                    let attr = format!("{}.{}", d.name, f.lay.name);
                    if !g.policy.sees_attr(&attr) {
                        return Err(forbidden(format!("bulk load cannot write hidden field {dbd_name}.{attr}")));
                    }
                    if g.policy.mask_of(&attr).is_some() {
                        return Err(forbidden(format!("bulk load cannot write masked field {dbd_name}.{attr}")));
                    }
                }
                checked.insert((dbd_name.clone(), leaf.seg_idx));
            }

            let seg = &store.dbd.segments[leaf.seg_idx];
            let data = encode_segment(seg, fields, leaf.key.as_deref(), true, self.rt).map_err(invalid)?;

            let dx = store.db_ix;
            let anc = &steps[..steps.len() - 1];
            let reuse = line.dbd == dbd_name && line.steps.len() >= anc.len() && line.steps.iter().zip(anc).all(|(a, b)| same_step(a, b));
            if !reuse {
                line = LineCache::default();
                if !anc.is_empty() {
                    let db = sys.db_at(dx);
                    let (pk, lin) = resolve_with_staged(db, &store, staged.get(&dx), &staged_raw, &mut twins, self.rt, anc)?
                        .ok_or_else(|| Problem::new(409, "parent-not-found", format!("{path}: parent segment does not exist")))?;
                    // The keys of the ancestors are the prefixes of the parent's key.
                    let mut comps = vec![];
                    if !store.split(&pk, &mut comps) || comps.len() != anc.len() {
                        return Err(internal("undecodable ancestor key"));
                    }
                    line.dbd = dbd_name.clone();
                    for (i, (seg, data)) in lin.into_iter().enumerate() {
                        let (_, attrs) = self.values(&dd.segs[seg], g, &data, &dummy_tkey);
                        line.steps.push((steps[i].seg_idx, steps[i].key.clone(), steps[i].nth));
                        line.keys.push(pk[..comps[i].end].to_vec());
                        line.attrs.push(attrs);
                    }
                } else {
                    line.dbd = dbd_name.clone();
                }
            }
            line.steps.truncate(anc.len());
            line.keys.truncate(anc.len());
            line.attrs.truncate(anc.len());
            let parent_key = line.keys.last().cloned().unwrap_or_else(|| store.prefix().to_vec());

            // Honour ROWS predicates on the full lineage + inserted segment.
            let mut all_attrs: Vec<(String, String)> = line.attrs.iter().flatten().cloned().collect();
            let (_, leaf_attrs) = self.values(d, g, &data, &dummy_tkey);
            all_attrs.extend(leaf_attrs.iter().cloned());
            if !g.policy.admits_path(&all_attrs, &d.tpath.split('/').collect::<Vec<_>>(), &caller.attrs) {
                return Err(forbidden(format!("{path}: record does not satisfy the view PSB's ROWS predicates")));
            }

            let keybytes = store.key_of(leaf.seg_idx, &data);
            let kp = store.key_prefix(&parent_key, leaf.seg_idx, keybytes).map_err(invalid)?;
            let full_key = if !store.schema.types[leaf.seg_idx].ordinal {
                let exists =
                    staged.get(&dx).and_then(|m| m.get(&kp)).is_some_and(Option::is_some) || sys.db_at(dx).get(&kp, u64::MAX).map_err(internal)?.is_some();
                if exists {
                    return Err(Problem::new(409, "already-exists", format!("{path}: segment already exists")));
                }
                kp
            } else {
                let chain = TwinChain { db: sys.db_at(dx), st: &store, kp: &kp, level: steps.len(), seg_idx: leaf.seg_idx };
                let pos = twins.position(chain)?;
                let count = pos.count;
                if leaf.nth <= count {
                    return Err(Problem::new(409, "already-exists", format!("{path}: twin already exists")));
                }
                if leaf.nth != count + 1 {
                    return Err(Problem::new(
                        409,
                        "twin-order-mismatch",
                        format!("{path}: expected twin ordinal {} after {count} existing twins, got {}", count + 1, leaf.nth),
                    ));
                }
                let ord = ordinal_between(pos.last_ord.as_deref(), None);
                let mut f = kp.clone();
                f.extend_from_slice(&ord);
                f.push(0);
                twins.record_append(dx, kp, f.clone(), ord, count + 1);
                f
            };

            let wrapped = if !store.meta {
                data.clone()
            } else {
                let layout = match layout_cache.get(&(dbd_name.clone(), leaf.seg_idx)) {
                    Some(&l) => l,
                    None => {
                        let l = sys.writer_layout(None, &dbd_name, &d.name).map_err(internal)?;
                        layout_cache.insert((dbd_name.clone(), leaf.seg_idx), l);
                        l
                    }
                };
                oliviadb_core::meta::Meta { layout, variant: None }.wrap(&data)
            };
            let idx_writes = {
                let lpk = |d: &str, g: &str, ck: &[u8]| sys.lp_key(d, g, ck);
                store.index_writes(&full_key, None, Some(&data), self.rt.charset, &lpk).map_err(invalid)?
            };
            let entry = staged.entry(dx).or_default();
            entry.insert(full_key.clone(), Some(wrapped));
            if !oliviadb_dli::store::is_plain_ascii_key(keybytes) {
                entry.insert(store.nonplain_key(leaf.seg_idx), Some(vec![1]));
            }
            for (ik, iv) in idx_writes {
                entry.insert(ik, iv);
            }
            line.steps.push((leaf.seg_idx, leaf.key.clone(), leaf.nth));
            line.keys.push(full_key.clone());
            line.attrs.push(leaf_attrs);
            staged_raw.insert((dx, full_key), (leaf.seg_idx, data));
        }

        Ok((staged, twins.local))
    }
}
