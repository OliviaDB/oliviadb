// SPDX-License-Identifier: Apache-2.0
//! The recall index on disk (spec `memory-index.md`): what each record writes into its
//! commit, and the reads RECALL and the navigation calls make, with the caches a byte
//! budget allows. A child module of `memory` (it reads the memory's trees and keys).
//!
//! Locking (`crate::lockorder`: the index, then the durable tree, then the session tree):
//! every commit that writes index entries holds the index's write lock from before the
//! commit until its caches are updated; readers hold the index's read lock for the whole
//! call and lock each tree for each read. So no commit that changes the index lands while
//! a call reads, the call reads the latest state, and the short watermark may follow each
//! commit (no call can be reading an older version of an index entry then).

use super::*;
use crate::crypto::{CryptoError, Sealed};
use crate::rindex::{self, Coded, DocEntry, Stats, VecEntry};
use oliviadb_core::sync::{MutexExt, RwLockExt};
use std::collections::BTreeMap;

/// One chunk of a fallback `DAY` scan during erasure.
pub(super) struct DayChunk {
    pub(super) matched: Vec<Vec<u8>>,
    pub(super) next: Option<Vec<u8>>,
}

/// In-memory view of a record's document entry (the trees are the truth).
#[derive(Debug, Clone)]
pub(super) struct Node {
    pub kind: Kind,
    pub tenant: String,
    pub class: Durability,
    pub key: Vec<u8>,
    pub entities: Vec<String>,
    pub author: String,
    pub visibility: Visibility,
    pub thread: String,
    pub at_ms: u64,
    pub recorded_ts: u64,
    pub superseded_ts: Option<u64>,
    pub valid_from: u64,
    pub valid_to: Option<u64>,
    pub status: ClaimStatus,
    pub trust: f32,
    pub conf: f32,
    pub attr: String,
    pub cold: bool,
    pub risk: f32,
    /// Detected (undeclared) entities: mention index only.
    pub mentions: Vec<String>,
    pub dl: u32,
    pub tokens: Vec<[u8; 16]>,
    pub mdl: u32,
    pub mtokens: Vec<[u8; 16]>,
}

impl Node {
    fn from_doc(tenant: &str, class: Durability, d: DocEntry) -> Node {
        Node {
            kind: if d.episode { Kind::Episode } else { Kind::Claim },
            tenant: tenant.into(),
            class,
            key: d.record_key,
            entities: d.entities,
            author: d.author,
            visibility: match d.visibility.0 {
                0 => Visibility::Private,
                1 => Visibility::Team(d.visibility.1),
                _ => Visibility::Tenant,
            },
            thread: d.thread,
            at_ms: d.at_ms,
            recorded_ts: d.recorded_ts,
            superseded_ts: d.superseded_ts,
            valid_from: d.valid_from,
            valid_to: d.valid_to,
            status: match d.status.0 {
                0 => ClaimStatus::Active,
                1 => ClaimStatus::Superseded,
                2 => ClaimStatus::Disputed,
                _ => ClaimStatus::Retracted(d.status.1),
            },
            trust: d.trust,
            conf: d.conf,
            attr: d.attr,
            cold: d.cold,
            risk: d.risk,
            mentions: d.mentions,
            dl: d.dl,
            tokens: d.tokens,
            mdl: d.mdl,
            mtokens: d.mtokens,
        }
    }

    fn to_doc(&self) -> DocEntry {
        DocEntry {
            episode: self.kind == Kind::Episode,
            record_key: self.key.clone(),
            author: self.author.clone(),
            visibility: match &self.visibility {
                Visibility::Private => (0, String::new()),
                Visibility::Team(t) => (1, t.clone()),
                Visibility::Tenant => (2, String::new()),
            },
            thread: self.thread.clone(),
            at_ms: self.at_ms,
            recorded_ts: self.recorded_ts,
            superseded_ts: self.superseded_ts,
            valid_from: self.valid_from,
            valid_to: self.valid_to,
            status: match &self.status {
                ClaimStatus::Active => (0, String::new()),
                ClaimStatus::Superseded => (1, String::new()),
                ClaimStatus::Disputed => (2, String::new()),
                ClaimStatus::Retracted(r) => (3, r.clone()),
            },
            trust: self.trust,
            conf: self.conf,
            attr: self.attr.clone(),
            cold: self.cold,
            risk: self.risk,
            entities: self.entities.clone(),
            mentions: self.mentions.clone(),
            dl: self.dl,
            tokens: self.tokens.clone(),
            mdl: self.mdl,
            mtokens: self.mtokens.clone(),
        }
    }

    fn bytes(&self) -> usize {
        std::mem::size_of::<Node>()
            + self.tenant.len()
            + self.key.len()
            + self.author.len()
            + self.thread.len()
            + self.attr.len()
            + self.entities.iter().chain(self.mentions.iter()).map(|e| e.len() + 24).sum::<usize>()
            + 16 * (self.tokens.len() + self.mtokens.len())
    }
}

/// Decode a stored document entry.
pub(super) fn node_of(tenant: &str, class: Durability, v: &[u8]) -> rindex::Res<Node> {
    Ok(Node::from_doc(tenant, class, DocEntry::decode(v)?))
}

// ---- caches -------------------------------------------------------------------------

/// A map with a byte bound, evicting by the CLOCK approximation of least recently used:
/// a hit only sets the entry's reference bit; eviction takes entries in insertion order,
/// giving a referenced one another round (its bit cleared) instead.
pub(super) struct Lru<K: std::hash::Hash + Eq + Clone, V> {
    /// Value, reference bit, size, generation (to skip stale queue slots).
    map: HashMap<K, (V, std::sync::atomic::AtomicBool, usize, u64)>,
    queue: std::collections::VecDeque<(K, u64)>,
    next: u64,
    bytes: usize,
    cap: usize,
}

impl<K: std::hash::Hash + Eq + Clone, V: Clone> Lru<K, V> {
    fn new(cap: usize) -> Self {
        Lru { map: HashMap::new(), queue: Default::default(), next: 0, bytes: 0, cap }
    }
    /// A hit sets the entry's reference bit (atomically: readers share the map).
    fn get(&self, k: &K) -> Option<V> {
        let e = self.map.get(k)?;
        if !e.1.load(std::sync::atomic::Ordering::Relaxed) {
            e.1.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        Some(e.0.clone())
    }
    fn evict(&mut self) {
        while self.bytes > self.cap {
            let Some((k, g)) = self.queue.pop_front() else { break };
            match self.map.get_mut(&k) {
                Some(e) if e.3 == g && e.1.load(std::sync::atomic::Ordering::Relaxed) => {
                    *e.1.get_mut() = false;
                    self.queue.push_back((k, g));
                }
                Some(e) if e.3 == g => {
                    self.bytes -= e.2;
                    self.map.remove(&k);
                }
                _ => {}
            }
        }
        if self.queue.len() > 2 * self.map.len() + 64 {
            let map = &self.map;
            self.queue.retain(|(k, g)| map.get(k).is_some_and(|e| e.3 == *g));
        }
    }
    fn peek_mut(&mut self, k: &K) -> Option<&mut V> {
        self.map.get_mut(k).map(|e| &mut e.0)
    }
    fn put(&mut self, k: K, v: V, size: usize) {
        self.remove(&k);
        if size > self.cap {
            return;
        }
        self.next += 1;
        self.queue.push_back((k.clone(), self.next));
        self.map.insert(k, (v, std::sync::atomic::AtomicBool::new(false), size, self.next));
        self.bytes += size;
        self.evict();
    }
    fn resize(&mut self, k: &K, size: usize) {
        if let Some(e) = self.map.get_mut(k) {
            self.bytes = self.bytes - e.2 + size;
            e.2 = size;
        }
        self.evict();
    }
    fn remove(&mut self, k: &K) {
        if let Some((_, _, s, _)) = self.map.remove(k) {
            self.bytes -= s;
        }
    }
}

/// An [`Lru`] split into shards by key hash, each behind its own lock: concurrent readers
/// (every call of a busy server) contend only when they touch the same shard.
pub(super) struct Sharded<K: std::hash::Hash + Eq + Clone, V> {
    shards: Vec<RwLock<Lru<K, V>>>,
}

const SHARDS: usize = 16;

impl<K: std::hash::Hash + Eq + Clone, V: Clone> Sharded<K, V> {
    fn new(cap: usize) -> Self {
        Sharded { shards: (0..SHARDS).map(|_| RwLock::new(Lru::new(cap / SHARDS))).collect() }
    }
    fn shard(&self, k: &K) -> &RwLock<Lru<K, V>> {
        use std::hash::Hasher;
        let mut h = oliviadb_core::fxhash::FxHasher::default();
        k.hash(&mut h);
        // The top bits: a multiplicative hash mixes upwards (ids differ in their low bits).
        &self.shards[(h.finish() >> 60) as usize % SHARDS]
    }
    pub fn get(&self, k: &K) -> Option<V> {
        self.shard(k).read_ok().get(k)
    }
    pub fn put(&self, k: K, v: V, size: usize) {
        self.shard(&k).write_ok().put(k, v, size)
    }
    pub fn remove(&self, k: &K) {
        self.shard(k).write_ok().remove(k)
    }
    /// Change a cached value in place; `f` returns its new size (or `None`: unchanged).
    pub fn update(&self, k: &K, f: impl FnOnce(&mut V) -> Option<usize>) {
        let mut sh = self.shard(k).write_ok();
        if let Some(size) = sh.peek_mut(k).and_then(f) {
            sh.resize(k, size);
        }
    }
    fn bytes(&self) -> usize {
        self.shards.iter().map(|s| s.read_ok().bytes).sum()
    }
}

/// A tenant's vectors, shared by the calls that search them.
type SharedVecs = Arc<RwLock<VecIndex>>;

type PostList = Arc<Vec<(u64, u32, u32)>>;

/// Where a record stands in its author's listing of their own records, with what the listing
/// selects on without reading the record.
#[derive(Debug, Clone, Copy)]
pub(super) struct Listed {
    pub recorded_ts: u64,
    pub id: u64,
    /// [`thread_hash`] of an episode's thread.
    pub thread: u32,
    pub episode: bool,
}

impl Listed {
    pub fn position(&self) -> (u64, u64) {
        (self.recorded_ts, self.id)
    }

    fn of(id: u64, n: &Node) -> Listed {
        Listed { recorded_ts: n.recorded_ts, id, thread: thread_hash(&n.thread), episode: n.kind == Kind::Episode }
    }
}

/// Equal hashes of different threads cost a read: the listing checks the record's thread.
pub(super) fn thread_hash(thread: &str) -> u32 {
    use std::hash::{Hash, Hasher};
    let mut h = oliviadb_core::fxhash::FxHasher::default();
    thread.hash(&mut h);
    (h.finish() >> 32) as u32
}

/// The order in which the records of a tenant are listed: each author's by
/// `(recorded time, id)`. An entry may be left over from an earlier version of its record, so
/// the listing checks the recorded time of what it reads.
#[derive(Default, Clone)]
pub(super) struct Order {
    pub authors: HashMap<String, Vec<Listed>>,
    bytes: usize,
}

impl Order {
    /// The bytes of one author's entry besides the records.
    fn author_bytes(author: &str) -> usize {
        author.len() + std::mem::size_of::<(String, Vec<Listed>)>()
    }

    fn put(&mut self, author: &str, x: Listed) {
        if !self.authors.contains_key(author) {
            self.bytes += Order::author_bytes(author);
            self.authors.insert(author.to_string(), vec![]);
        }
        let Some(l) = self.authors.get_mut(author) else { return };
        let before = l.capacity();
        // A new record is usually the latest, so this is a push.
        match l.binary_search_by_key(&x.position(), Listed::position) {
            Ok(at) => l[at] = x,
            Err(at) => l.insert(at, x),
        }
        self.bytes += (l.capacity() - before) * std::mem::size_of::<Listed>();
    }

    fn remove(&mut self, author: &str, position: (u64, u64)) {
        if let Some(l) = self.authors.get_mut(author)
            && let Ok(at) = l.binary_search_by_key(&position, Listed::position)
        {
            l.remove(at);
        }
    }
}

/// What a reader holds in memory: each part a share of the budget (vectors 50 %, posting
/// lists 20 %, document entries 10 %, listing order 5 %, mention lists 5 %, utilities 5 %,
/// texts 5 %).
pub(super) struct Caches {
    docs: Sharded<u64, Arc<Node>>,
    texts: Sharded<u64, Arc<String>>,
    posts: Sharded<(String, bool, [u8; 16]), PostList>,
    /// (tenant, entity) → the documents mentioning it, in id order.
    mentions: Sharded<(String, String), Arc<Vec<u64>>>,
    /// Learned utility of records (0 for those without one).
    utility: Sharded<(Arc<str>, u64), f32>,
    /// Per (tenant, masked): every vector of the tenant, or nothing (a search then scans
    /// them).
    vecs: RwLock<Lru<(String, bool), SharedVecs>>,
    /// Tenants whose vectors did not fit the last time (not tried again until a reset).
    vec_misfits: Mutex<HashSet<(String, bool)>>,
    /// Held while a tenant's vectors are loaded.
    vec_load: crate::lockorder::Counted<()>,
    /// Per tenant: the order in which own records are listed ([`Memory::order`]).
    order: Mutex<Lru<String, Arc<Order>>>,
}

impl Caches {
    pub fn new(budget: usize) -> Caches {
        Caches {
            docs: Sharded::new(budget * 10 / 100),
            texts: Sharded::new(budget * 5 / 100),
            posts: Sharded::new(budget * 20 / 100),
            mentions: Sharded::new(budget * 5 / 100),
            utility: Sharded::new(budget * 5 / 100),
            vecs: RwLock::new(Lru::new(budget * 50 / 100)),
            vec_misfits: Mutex::new(HashSet::new()),
            vec_load: crate::lockorder::Counted::new(()),
            order: Mutex::new(Lru::new(budget * 5 / 100)),
        }
    }
    pub fn resident(&self) -> usize {
        self.docs.bytes()
            + self.texts.bytes()
            + self.posts.bytes()
            + self.mentions.bytes()
            + self.utility.bytes()
            + self.vecs.read_ok().bytes
            + self.order.lock_ok().bytes
    }
}

fn vec_bytes(v: &VecIndex) -> usize {
    v.len() * (v.dim() * 5 + 32) + 64
}

/// Per-tenant BM25 statistics (both trees), resident.
#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub(super) struct TenantStats {
    pub docs: i64,
    pub len: i64,
    pub mdocs: i64,
    pub mlen: i64,
}

/// Posting lists copied by a write because a reader held them (`Arc::make_mut`).
pub static LIST_COPIES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// A document written: its id, entry, vectors and term frequencies (text, masked text).
type Put = (u64, Arc<Node>, Option<VecEntry>, [Vec<u32>; 2]);

/// What a commit's index entries change in the caches (applied after the commit).
#[derive(Default)]
pub(super) struct CacheUpdate {
    /// Documents written: (tenant, id, node, coded vectors).
    put: Vec<Put>,
    /// Documents deleted: (tenant, id, old node).
    del: Vec<(u64, Arc<Node>)>,
    /// Documents whose text changed (text cache entries dropped).
    stats: Vec<(String, Stats)>,
}

/// The index entries of one commit, built before or inside it.
#[derive(Default)]
pub(super) struct IndexWrite {
    pub ops: Vec<(Vec<u8>, Option<Vec<u8>>)>,
    pub deltas: HashMap<String, Stats>,
    pub update: CacheUpdate,
    /// Documents whose vectors are still to be computed (`Memory::embed_pending`).
    pub pending: Vec<PendingVec>,
}

/// A document of an [`IndexWrite`] whose vector entry waits for the embedder.
pub(super) struct PendingVec {
    tenant: String,
    id: u64,
    plain: String,
    masked: Option<String>,
    keks: Vec<String>,
    /// Its entry in the write's cache update.
    slot: usize,
}

impl IndexWrite {
    /// The ops with the statistics deltas written under `ts`.
    pub fn finish(&mut self, ts: u64) -> Vec<(Vec<u8>, Option<Vec<u8>>)> {
        let mut ops = std::mem::take(&mut self.ops);
        for (t, s) in &self.deltas {
            if !s.is_empty() {
                ops.push((rindex::stats_key(t, ts), Some(s.encode())));
            }
        }
        self.update.stats = self.deltas.iter().map(|(t, s)| (t.clone(), *s)).collect();
        ops
    }
}

/// The text a record is indexed under, and its terms' tokens with their counts.
pub(super) struct Indexed {
    pub dl: u32,
    pub tf: Vec<([u8; 16], u32)>,
}

fn indexed(tkey: &[u8; 32], text: &str) -> Indexed {
    let ts = crate::text::terms(text);
    let mut tf: Vec<([u8; 16], u32)> = vec![];
    let mut at: HashMap<String, usize> = HashMap::new();
    for t in &ts {
        match at.get(t) {
            Some(&i) => tf[i].1 += 1,
            None => {
                at.insert(t.clone(), tf.len());
                tf.push((rindex::token(tkey, t), 1));
            }
        }
    }
    Indexed { dl: ts.len() as u32, tf }
}

impl Memory {
    // ---- writes -----------------------------------------------------------------------

    /// The index entries of a document written with `text` (`old`: its previous entry,
    /// whose entries this one replaces), into `w`. `node.recorded_ts` and
    /// `node.superseded_ts` may still be [`PENDING_TS`]: the caller patches them (see
    /// [`Memory::patch_pending`]).
    pub(super) fn index_doc(&self, w: &mut IndexWrite, mut node: Node, id: u64, text: Option<&str>, keks: &[String], old: Option<Arc<Node>>) -> Result<()> {
        let tenant = node.tenant.clone();
        let tkey = self.tenant_key(&tenant)?;
        let st = w.deltas.entry(tenant.clone()).or_default();
        st.max_id = st.max_id.max(id);
        st.max_time = st.max_time.max(node.at_ms.max(node.valid_from));
        let text_changed = text.is_some() || old.is_none();
        let mut pending: Option<(String, Option<String>)> = None;
        let mut tfs: [Vec<u32>; 2] = [vec![], vec![]];
        if let Some(text) = text {
            let _phase = oliviadb_observe::phase(oliviadb_observe::Phase::Bm25Index);
            if let Some(o) = &old {
                self.delete_text_entries(w, id, o);
            }
            let ix = indexed(&tkey, text);
            node.dl = ix.dl;
            node.tokens = ix.tf.iter().map(|x| x.0).collect();
            tfs[0] = ix.tf.iter().map(|x| x.1).collect();
            for (tok, tf) in &ix.tf {
                let mut v = rindex::W(vec![]);
                v.var(*tf as u64);
                v.var(ix.dl as u64);
                w.ops.push((rindex::post_key(&tenant, false, tok, id), Some(v.0)));
            }
            let st = w.deltas.entry(tenant.clone()).or_default();
            st.docs += 1;
            st.len += ix.dl as i64;
            let mut masked = None;
            if let Some(m) = &self.cfg.masker {
                let mt = self.mask_with(m.as_ref(), text);
                let mx = indexed(&tkey, &mt);
                node.mdl = mx.dl;
                node.mtokens = mx.tf.iter().map(|x| x.0).collect();
                tfs[1] = mx.tf.iter().map(|x| x.1).collect();
                for (tok, tf) in &mx.tf {
                    let mut v = rindex::W(vec![]);
                    v.var(*tf as u64);
                    v.var(mx.dl as u64);
                    w.ops.push((rindex::post_key(&tenant, true, tok, id), Some(v.0)));
                }
                let st = w.deltas.entry(tenant.clone()).or_default();
                st.mdocs += 1;
                st.mlen += mx.dl as i64;
                masked = Some(mt);
            } else {
                node.mdl = 0;
                node.mtokens = vec![];
            }
            // The vectors are computed for the whole write at once, before its commit
            // (`Memory::embed_pending`): one request to an embedder that is a service.
            pending = Some((text.to_string(), masked));
            if node.kind == Kind::Episode {
                for d in Self::episode_days(node.at_ms, text) {
                    w.ops.push((rindex::day_key(&tenant, d, id), Some(vec![])));
                }
            }
        } else if let Some(o) = &old {
            node.dl = o.dl;
            node.tokens = o.tokens.clone();
            node.mdl = o.mdl;
            node.mtokens = o.mtokens.clone();
        }
        if text_changed || old.as_ref().is_some_and(|o| o.entities != node.entities || o.mentions != node.mentions) {
            if let Some(o) = &old {
                for e in o.entities.iter().chain(o.mentions.iter()) {
                    w.ops.push((rindex::mention_key(&tenant, e, id), None));
                }
            }
            for e in node.entities.iter().chain(node.mentions.iter()) {
                w.ops.push((rindex::mention_key(&tenant, e, id), Some(vec![])));
            }
        }
        // A claim's active-claim entry follows its status.
        if node.kind == Kind::Claim {
            let was = old.as_ref().is_some_and(|o| o.status == ClaimStatus::Active);
            let is = node.status == ClaimStatus::Active;
            if was != is || old.is_none() {
                let k = rindex::active_key(&tenant, &node.entities[0], &node.attr, id);
                w.ops.push((k, if is { Some(vec![]) } else { None }));
            }
        }
        if node.kind == Kind::Episode && old.as_ref().is_none_or(|o| o.at_ms != node.at_ms || o.thread != node.thread) {
            if let Some(o) = &old {
                w.ops.push((rindex::thread_key(&tenant, &o.thread, o.at_ms, id), None));
            }
            w.ops.push((rindex::thread_key(&tenant, &node.thread, node.at_ms, id), Some(vec![])));
        }
        w.ops.push((rindex::doc_key(&tenant, id), Some(node.to_doc().encode())));
        w.update.put.push((id, Arc::new(node), None, tfs));
        if let Some((plain, masked)) = pending {
            w.pending.push(PendingVec { tenant, id, plain, masked, keks: keks.to_vec(), slot: w.update.put.len() - 1 });
        }
        Ok(())
    }

    /// One vector for each text, in their order.
    pub(super) fn embed_texts(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        if texts.is_empty() {
            return Ok(vec![]);
        }
        let e = &self.cfg.embedder;
        let vs = {
            let _phase = oliviadb_observe::phase(oliviadb_observe::Phase::Embed);
            e.try_embed_batch(texts).map_err(|x| MemError::Unavailable(format!("the embedder {}: {x}", e.model_id())))?
        };
        if vs.len() != texts.len() {
            return Err(MemError::Unavailable(format!("the embedder {} returned {} vectors for {} texts", e.model_id(), vs.len(), texts.len())));
        }
        if let Some(v) = vs.iter().find(|v| v.len() != e.dims()) {
            return Err(MemError::Unavailable(format!("the embedder {} returned a vector of {} dimensions, not {}", e.model_id(), v.len(), e.dims())));
        }
        Ok(vs)
    }

    /// The vectors of the documents `index_doc` put into `w`, computed in one batch of the
    /// embedder (texts and their masked forms): their entries (sealed, for an embedder whose
    /// vectors are stored) into the write, the vectors into its cache update. An embedder
    /// that fails refuses the write as unavailable: nothing of it is committed.
    pub(super) fn embed_pending(&self, w: &mut IndexWrite) -> Result<()> {
        if w.pending.is_empty() {
            return Ok(());
        }
        let pending = std::mem::take(&mut w.pending);
        // Each distinct text goes to the embedder once: a text and its masked form are one
        // text when nothing was masked, and for an embedder that masks by itself.
        let e = &self.cfg.embedder;
        let mut texts: Vec<&str> = vec![];
        let mut at: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
        let mut slots: Vec<(usize, Option<usize>)> = vec![];
        for p in &pending {
            let plain = *at.entry(p.plain.as_str()).or_insert_with(|| {
                texts.push(&p.plain);
                texts.len() - 1
            });
            let masked = p.masked.as_ref().map(|m| {
                if e.sends_masked() {
                    plain
                } else {
                    *at.entry(m.as_str()).or_insert_with(|| {
                        texts.push(m);
                        texts.len() - 1
                    })
                }
            });
            slots.push((plain, masked));
        }
        let vs = self.embed_texts(&texts)?;
        let _phase = oliviadb_observe::phase(oliviadb_observe::Phase::VectorIndex);
        for (p, (plain, masked)) in pending.into_iter().zip(slots) {
            let plain = Coded::of(vs[plain].clone());
            let masked = masked.map(|i| Coded::of(vs[i].clone()));
            let ve = VecEntry { model: e.model_id().to_string(), plain, masked };
            if e.stored() {
                let sealed = self.keys.seal(&p.keks, &ve.encode(), &p.id.to_be_bytes())?;
                w.ops.push((rindex::vec_key(&p.tenant, p.id), Some(rindex::sealed_bytes(&sealed))));
            }
            w.update.put[p.slot].2 = Some(ve);
        }
        Ok(())
    }

    /// The days under which an episode is indexed in `rindex::DAY`: its own timestamp day plus
    /// every day mentioned in its text (up to 40 days per range, matching `index_doc`).
    pub(crate) fn episode_days(at_ms: u64, text: &str) -> Vec<i64> {
        let base = crate::temporal::day_of_ms(at_ms);
        let mut days = vec![base];
        for (a, b) in crate::temporal::mentioned(text, base) {
            for d in a..=b.min(a + 40) {
                if d != base && !days.contains(&d) {
                    days.push(d);
                }
            }
        }
        days
    }

    /// The text-derived entries of a document (postings, vector, days) deleted, by its
    /// document entry.
    fn delete_text_entries(&self, w: &mut IndexWrite, id: u64, o: &Node) {
        let t = &o.tenant;
        for tok in &o.tokens {
            w.ops.push((rindex::post_key(t, false, tok, id), None));
        }
        for tok in &o.mtokens {
            w.ops.push((rindex::post_key(t, true, tok, id), None));
        }
        w.ops.push((rindex::vec_key(t, id), None));
        let st = w.deltas.entry(t.clone()).or_default();
        st.docs -= 1;
        st.len -= o.dl as i64;
        if self.cfg.masker.is_some() || !o.mtokens.is_empty() || o.mdl > 0 {
            st.mdocs -= 1;
            st.mlen -= o.mdl as i64;
        }
        if o.kind == Kind::Episode {
            w.update.del.push((id, Arc::new(o.clone())));
            // Days come from the text and timestamp (`episode_days`).
        }
    }

    /// Every index entry of a deleted document, found from its document entry. For an episode,
    /// `days` holds the days derived from its timestamp and text (`episode_days`, avoiding any
    /// scan of other episodes' `DAY` entries); `None` still deletes the timestamp's own day and
    /// leaves any text-mentioned days to a single shared fallback pass (`day_entries_chunk`).
    pub(super) fn unindex_doc_with_days(&self, w: &mut IndexWrite, id: u64, o: &Node, days: Option<&[i64]>) {
        self.delete_text_entries(w, id, o);
        let t = &o.tenant;
        for e in o.entities.iter().chain(o.mentions.iter()) {
            w.ops.push((rindex::mention_key(t, e, id), None));
        }
        if o.kind == Kind::Claim {
            w.ops.push((rindex::active_key(t, &o.entities[0], &o.attr, id), None));
        }
        if o.kind == Kind::Episode {
            w.ops.push((rindex::thread_key(t, &o.thread, o.at_ms, id), None));
            match days {
                Some(ds) => {
                    for &d in ds {
                        w.ops.push((rindex::day_key(t, d, id), None));
                    }
                }
                None => {
                    w.ops.push((rindex::day_key(t, crate::temporal::day_of_ms(o.at_ms), id), None));
                }
            }
        }
        w.ops.push((rindex::doc_key(t, id), None));
        w.update.del.retain(|(x, _)| *x != id);
        w.update.del.push((id, Arc::new(o.clone())));
    }

    /// Scan at most `limit` keys of `tenant`'s `DAY` family starting at `start` (or the family
    /// prefix when `None`), returning matched keys for any id in `ids` and the next key to
    /// resume from (`None` when the family ended). Increments `day_entries_scanned` for each
    /// entry examined (OliviaDB/oliviadb#1234).
    pub(super) fn day_entries_chunk(
        &self,
        db: &Db,
        tenant: &str,
        ids: &std::collections::HashSet<u64>,
        start: Option<&[u8]>,
        limit: usize,
    ) -> Result<DayChunk> {
        let pre = rindex::family_prefix(tenant, rindex::DAY);
        let mut matched = vec![];
        let mut it = db.iter(u64::MAX);
        match start {
            Some(k) => it.seek(k)?,
            None => it.seek(&pre)?,
        }
        let mut scanned = 0usize;
        while it.valid() && it.key().starts_with(&pre) {
            if scanned >= limit {
                return Ok(DayChunk { matched, next: Some(it.key().to_vec()) });
            }
            scanned += 1;
            self.day_entries_scanned.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if let Some(id) = rindex::last_id(it.key())
                && ids.contains(&id)
            {
                matched.push(it.key().to_vec());
            }
            it.next()?;
        }
        Ok(DayChunk { matched, next: None })
    }

    /// Patch the pending transaction times of the documents in `w` to `ts` (the commit's).
    pub(super) fn patch_pending(w: &mut IndexWrite, ts: u64) {
        let mut fix: HashMap<u64, Arc<Node>> = HashMap::new();
        for (id, n, _, _) in w.update.put.iter_mut() {
            if n.recorded_ts == PENDING_TS || n.superseded_ts == Some(PENDING_TS) {
                let mut m = (**n).clone();
                if m.recorded_ts == PENDING_TS {
                    m.recorded_ts = ts;
                }
                if m.superseded_ts == Some(PENDING_TS) {
                    m.superseded_ts = Some(ts);
                }
                *n = Arc::new(m);
                fix.insert(*id, n.clone());
            }
        }
        for (k, v) in w.ops.iter_mut() {
            if let (Some(id), Some(_)) = (rindex::last_id(k).filter(|_| crate::key::parts(k).get(1).is_some_and(|p| p == rindex::DOC)), v.as_ref())
                && let Some(n) = fix.get(&id)
            {
                *v = Some(n.to_doc().encode());
            }
        }
    }

    /// After the commit: caches follow the trees (under the index's write lock).
    pub(super) fn apply_update(&self, idx: &mut Index, w: IndexWrite) {
        for (t, st) in &w.update.stats {
            let e = idx.stats.entry(t.clone()).or_default();
            e.docs += st.docs;
            e.len += st.len;
            e.mdocs += st.mdocs;
            e.mlen += st.mlen;
        }
        let c = &idx.cache;
        {
            // The listing order of the tenants that hold one follows the documents.
            let mut order = c.order.lock_ok();
            let mut change = |tenant: &String, f: &dyn Fn(&mut Order)| {
                let size = order.peek_mut(tenant).map(|o| {
                    let o = Arc::make_mut(o);
                    f(o);
                    o.bytes
                });
                if let Some(size) = size {
                    order.resize(tenant, size);
                }
            };
            for (id, o) in &w.update.del {
                change(&o.tenant, &|l| l.remove(&o.author, (o.recorded_ts, *id)));
            }
            for (id, n, _, _) in &w.update.put {
                if n.recorded_ts != PENDING_TS {
                    change(&n.tenant, &|l| l.put(&n.author, Listed::of(*id, n)));
                }
            }
        }
        for (id, o) in &w.update.del {
            c.docs.remove(id);
            c.texts.remove(id);
            for e in o.entities.iter().chain(o.mentions.iter()) {
                // In place unless a reader holds the list right now (`Arc::make_mut`).
                c.mentions.update(&(o.tenant.clone(), e.clone()), |l| {
                    let v = Arc::make_mut(l);
                    if let Ok(at) = v.binary_search(id) {
                        v.remove(at);
                    }
                    Some(v.len() * 8 + 64)
                });
            }
            for (masked, toks) in [(false, &o.tokens), (true, &o.mtokens)] {
                for tok in toks.iter() {
                    c.posts.update(&(o.tenant.clone(), masked, *tok), |e| {
                        let v = Arc::make_mut(e);
                        if let Ok(at) = v.binary_search_by_key(id, |x| x.0) {
                            v.remove(at);
                        }
                        Some(v.len() * 16 + 64)
                    });
                }
                if let Some(e) = c.vecs.write_ok().peek_mut(&(o.tenant.clone(), masked)) {
                    e.write_ok().remove(*id);
                }
            }
        }
        for (id, n, ve, tfs) in w.update.put {
            if let Some(ve) = &ve {
                c.texts.remove(&id);
                for (masked, coded, toks) in [(false, Some(&ve.plain), &n.tokens), (true, ve.masked.as_ref(), &n.mtokens)] {
                    let vk = (n.tenant.clone(), masked);
                    if let Some(coded) = coded {
                        let _phase = oliviadb_observe::phase(oliviadb_observe::Phase::VectorIndex);
                        let mut vl = c.vecs.write_ok();
                        let grown = vl.peek_mut(&vk).map(|e| {
                            let mut v = e.write_ok();
                            v.add(id, coded.x.clone());
                            vec_bytes(&v)
                        });
                        if let Some(size) = grown {
                            vl.resize(&vk, size);
                        }
                    }
                    let _phase = oliviadb_observe::phase(oliviadb_observe::Phase::Bm25Index);
                    // Posting lists of the document's terms: the new posting added in id order.
                    for (i, tok) in toks.iter().enumerate() {
                        let tf = tfs[masked as usize].get(i).copied().unwrap_or(1);
                        let dl = if masked { n.mdl } else { n.dl };
                        // In place unless a reader holds the list right now; a new id is
                        // usually the largest, so this is a push.
                        c.posts.update(&(n.tenant.clone(), masked, *tok), |e| {
                            if Arc::strong_count(e) > 1 {
                                LIST_COPIES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            }
                            let v = Arc::make_mut(e);
                            match v.binary_search_by_key(&id, |x| x.0) {
                                Ok(at) => v[at] = (id, tf, dl),
                                Err(at) => v.insert(at, (id, tf, dl)),
                            }
                            Some(v.len() * 16 + 64)
                        });
                    }
                }
            }
            for e in n.entities.iter().chain(n.mentions.iter()) {
                c.mentions.update(&(n.tenant.clone(), e.clone()), |l| {
                    if let Err(at) = l.binary_search(&id) {
                        Arc::make_mut(l).insert(at, id);
                    }
                    Some(l.len() * 8 + 64)
                });
            }
            let size = n.bytes();
            c.docs.put(id, n, size);
        }
    }

    /// Utilities written by FEEDBACK or CONSOLIDATE (under the index's write lock).
    pub(super) fn utility_written(&self, idx: &Index, who: &Arc<str>, vals: &[(u64, f32)]) {
        for (id, u) in vals {
            idx.cache.utility.put((who.clone(), *id), *u, 24);
        }
    }

    // ---- reads ------------------------------------------------------------------------

    /// The document entry of `id` (cached, else read from either tree).
    pub(super) fn node(&self, t: &Trees, idx: &Index, id: u64) -> Option<Arc<Node>> {
        if let Some(n) = idx.cache.docs.get(&id) {
            return Some(n);
        }
        let n = Arc::new(self.read_node(t, id)?);
        let size = n.bytes();
        idx.cache.docs.put(id, n.clone(), size);
        Some(n)
    }

    fn read_node(&self, t: &Trees, id: u64) -> Option<Node> {
        // The id says nothing of the tenant: document keys are per tenant, so the tenant
        // comes from the reader (`Trees::tenant`).
        let k = rindex::doc_key(t.tenant, id);
        for (class, src) in [(Durability::Durable, t.d), (Durability::Session, t.s)] {
            let g = src.guard();
            let db: &Db = &g;
            if let Some(Some(v)) = t.fault.read(db.get(&k, u64::MAX))
                && let Ok(d) = DocEntry::decode(&v)
            {
                return Some(Node::from_doc(t.tenant, class, d));
            }
        }
        None
    }

    /// Ids under a prefix of both trees (the last key component), in key order per tree.
    pub(super) fn ids_under(&self, t: &Trees, prefix: &[u8]) -> Vec<u64> {
        let mut out = vec![];
        for src in [t.d, t.s] {
            let g = src.guard();
            let db: &Db = &g;
            let mut it = db.iter(u64::MAX);
            if t.fault.read(it.seek(prefix)).is_none() {
                continue;
            }
            while it.valid() && it.key().starts_with(prefix) {
                if let Some(id) = rindex::last_id(it.key()) {
                    out.push(id);
                }
                if t.fault.read(it.next()).is_none() {
                    break;
                }
            }
        }
        out
    }

    /// Every document of a tenant (both trees), by id.
    pub(super) fn tenant_docs(&self, t: &Trees, idx: &Index) -> Vec<(u64, Arc<Node>)> {
        let pre = rindex::family_prefix(t.tenant, rindex::DOC);
        let mut out = vec![];
        for (class, src) in [(Durability::Durable, t.d), (Durability::Session, t.s)] {
            let g = src.guard();
            let db: &Db = &g;
            let mut it = db.iter(u64::MAX);
            if t.fault.read(it.seek(&pre)).is_none() {
                continue;
            }
            while it.valid() && it.key().starts_with(&pre) {
                if let (Some(id), Ok(d)) = (rindex::last_id(it.key()), DocEntry::decode(it.value())) {
                    let cached = idx.cache.docs.get(&id);
                    out.push((id, cached.unwrap_or_else(|| Arc::new(Node::from_doc(t.tenant, class, d)))));
                }
                if t.fault.read(it.next()).is_none() {
                    break;
                }
            }
        }
        out.sort_by_key(|x| x.0);
        out
    }

    /// A document entry for the listing: from the cache, else read without entering it, so
    /// that paging through a tenant does not displace what recalls use.
    pub(super) fn listed_node(&self, t: &Trees, idx: &Index, id: u64) -> Option<Arc<Node>> {
        idx.cache.docs.get(&id).or_else(|| self.read_node(t, id).map(Arc::new))
    }

    /// The listing order of the tenant: kept in the index budget and by every commit, else
    /// built from its document entries (the first listing after a start, and every listing
    /// of a tenant whose order does not fit its share of the budget). No commit of an index
    /// entry lands while the caller holds the index.
    pub(super) fn order(&self, t: &Trees, idx: &Index) -> Result<Arc<Order>> {
        let tenant = t.tenant.to_string();
        if let Some(o) = idx.cache.order.lock_ok().get(&tenant) {
            return Ok(o);
        }
        let mut all: HashMap<String, Vec<Listed>> = HashMap::new();
        let mut read = 0u64;
        self.scan_docs(t, idx, &mut |id, n| {
            read += 1;
            if n.recorded_ts != PENDING_TS {
                all.entry(n.author.clone()).or_default().push(Listed::of(id, &n));
            }
            true
        });
        self.listing_reads.fetch_add(read, Ordering::Relaxed);
        // A part of the order is never kept.
        t.fault.check()?;
        let mut order = Order::default();
        for (author, mut l) in all {
            l.sort_by_key(Listed::position);
            l.dedup_by_key(|x| x.position());
            l.shrink_to_fit();
            order.bytes += Order::author_bytes(&author) + l.capacity() * std::mem::size_of::<Listed>();
            order.authors.insert(author, l);
        }
        let size = order.bytes;
        let order = Arc::new(order);
        idx.cache.order.lock_ok().put(tenant, order.clone(), size);
        Ok(order)
    }

    /// Every document of a tenant, one at a time in id order per tree (durable, then
    /// session), until `f` returns false: a scan that can stop early reads no more than it
    /// needs. The trees are read in batches of 256 entries and not locked while `f` runs
    /// (it may read them), so documents written meanwhile may or may not be seen.
    pub(super) fn scan_docs(&self, t: &Trees, idx: &Index, f: &mut dyn FnMut(u64, Arc<Node>) -> bool) {
        let pre = rindex::family_prefix(t.tenant, rindex::DOC);
        for (class, src) in [(Durability::Durable, t.d), (Durability::Session, t.s)] {
            let mut from = pre.clone();
            loop {
                let mut batch: Vec<(Vec<u8>, u64, DocEntry)> = vec![];
                {
                    let g = src.guard();
                    let db: &Db = &g;
                    let mut it = db.iter(u64::MAX);
                    if t.fault.read(it.seek(&from)).is_none() {
                        break;
                    }
                    while it.valid() && it.key().starts_with(&pre) && batch.len() < 256 {
                        // The first key of a batch is the last one of the batch before.
                        if it.key() != from.as_slice()
                            && let (Some(id), Ok(d)) = (rindex::last_id(it.key()), DocEntry::decode(it.value()))
                        {
                            batch.push((it.key().to_vec(), id, d));
                        }
                        if t.fault.read(it.next()).is_none() {
                            break;
                        }
                    }
                }
                let Some(last) = batch.last().map(|x| x.0.clone()) else { break };
                for (_, id, d) in batch {
                    let n = idx.cache.docs.get(&id).unwrap_or_else(|| Arc::new(Node::from_doc(t.tenant, class, d)));
                    if !f(id, n) {
                        return;
                    }
                }
                from = last;
            }
        }
    }

    /// A new key for a thread that already holds episodes of this principal would hide that
    /// theirs was lost, and stand in the way of putting it back.
    pub(super) fn refuse_new_thread_key(&self, idx: &Index, d: &Db, s: &Db, r: &Remember, key: &str) -> Result<()> {
        let fault = Fault::default();
        let tr = Trees { d: Tree::Held(d), s: Tree::Held(s), tenant: &r.tenant, fault: &fault };
        let held = self.thread_ids(&tr, &r.thread).into_iter().any(|(_, id)| self.node(&tr, idx, id).is_some_and(|n| n.author == r.principal));
        fault.check()?;
        if held {
            self.keys.expect(key);
        }
        Ok(())
    }

    /// The documents mentioning an entity, in id order.
    pub(super) fn mention_ids(&self, t: &Trees, idx: &Index, eid: &str) -> Arc<Vec<u64>> {
        let k = (t.tenant.to_string(), eid.to_string());
        if let Some(v) = idx.cache.mentions.get(&k) {
            return v;
        }
        let mut v = self.ids_under(t, &rindex::mention_prefix(t.tenant, eid));
        v.sort_unstable();
        v.dedup();
        let v = Arc::new(v);
        let size = v.len() * 8 + 64;
        if !t.fault.hit() {
            idx.cache.mentions.put(k, v.clone(), size);
        }
        v
    }

    /// A thread's episodes, newest first.
    pub(super) fn thread_ids(&self, t: &Trees, thread: &str) -> Vec<(u64, u64)> {
        let pre = rindex::thread_prefix(t.tenant, thread);
        let mut out = vec![];
        for src in [t.d, t.s] {
            let g = src.guard();
            let db: &Db = &g;
            let mut it = db.iter(u64::MAX);
            if t.fault.read(it.seek(&pre)).is_none() {
                continue;
            }
            while it.valid() && it.key().starts_with(&pre) {
                let p = crate::key::parts(it.key());
                if p.len() >= 5
                    && let (Ok(inv), Ok(id)) = (<[u8; 8]>::try_from(p[3].as_slice()), <[u8; 8]>::try_from(p[4].as_slice()))
                {
                    out.push((u64::MAX - u64::from_be_bytes(inv), u64::from_be_bytes(id)));
                }
                if t.fault.read(it.next()).is_none() {
                    break;
                }
            }
        }
        out.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        out
    }

    /// Episodes per day in `a..=b`, days ascending, ids ascending within a day.
    pub(super) fn day_ids(&self, t: &Trees, a: i64, b: i64) -> Vec<(i64, Vec<u64>)> {
        let lo = rindex::day_prefix(t.tenant, a);
        let hi = crate::key::prefix_end(&rindex::day_prefix(t.tenant, b));
        let mut by: BTreeMap<i64, Vec<u64>> = BTreeMap::new();
        for src in [t.d, t.s] {
            let g = src.guard();
            let db: &Db = &g;
            let mut it = db.iter(u64::MAX);
            if t.fault.read(it.seek(&lo)).is_none() {
                continue;
            }
            while it.valid() && it.key() < hi.as_slice() {
                let p = crate::key::parts(it.key());
                if p.len() >= 4
                    && let (Ok(d), Ok(id)) = (<[u8; 4]>::try_from(p[2].as_slice()), <[u8; 8]>::try_from(p[3].as_slice()))
                {
                    by.entry(u32::from_be_bytes(d) as i64 - (1i64 << 31)).or_default().push(u64::from_be_bytes(id));
                }
                if t.fault.read(it.next()).is_none() {
                    break;
                }
            }
        }
        by.into_iter()
            .map(|(d, mut v)| {
                v.sort_unstable();
                (d, v)
            })
            .collect()
    }

    pub(super) fn post_list(&self, t: &Trees, idx: &Index, masked: bool, tok: &[u8; 16]) -> PostList {
        let ck = (t.tenant.to_string(), masked, *tok);
        if let Some(p) = idx.cache.posts.get(&ck) {
            return p;
        }
        let pre = rindex::post_prefix(t.tenant, masked, tok);
        let mut v: Vec<(u64, u32, u32)> = vec![];
        for src in [t.d, t.s] {
            let g = src.guard();
            let db: &Db = &g;
            let mut it = db.iter(u64::MAX);
            if t.fault.read(it.seek(&pre)).is_none() {
                continue;
            }
            while it.valid() && it.key().starts_with(&pre) {
                let mut r = rindex::R::new(it.value());
                if let (Some(id), Ok(tf), Ok(dl)) = (rindex::last_id(it.key()), r.var(), r.var()) {
                    v.push((id, tf as u32, dl as u32));
                }
                if t.fault.read(it.next()).is_none() {
                    break;
                }
            }
        }
        v.sort_unstable_by_key(|x| x.0);
        let p = Arc::new(v);
        let size = p.len() * 16 + 64;
        if !t.fault.hit() {
            idx.cache.posts.put(ck, p.clone(), size);
        }
        p
    }

    /// BM25 over the tenant's documents (k1 = 1.2, b = 0.75), as `text::Bm25::search`.
    pub(super) fn bm25_search(&self, t: &Trees, idx: &Index, masked: bool, query: &str, k: usize, keep: impl Fn(u64) -> bool) -> Vec<(u64, f32)> {
        let s = idx.stats.get(t.tenant).copied().unwrap_or_default();
        let (docs, len) = if masked { (s.mdocs, s.mlen) } else { (s.docs, s.len) };
        if docs <= 0 {
            return vec![];
        }
        let Ok(tkey) = self.tenant_key(t.tenant) else { return vec![] };
        let n = docs.max(1) as f32;
        let avg = (len as f32 / n).max(1.0);
        let mut acc: crate::text::IdMap<f32> = crate::text::IdMap::with_capacity_and_hasher(4096, Default::default());
        let mut seen = HashSet::new();
        for term in crate::text::terms(query) {
            if !seen.insert(term.clone()) {
                continue;
            }
            let p = self.post_list(t, idx, masked, &rindex::token(&tkey, &term));
            if p.is_empty() {
                continue;
            }
            let idf = ((n - p.len() as f32 + 0.5) / (p.len() as f32 + 0.5) + 1.0).ln();
            for &(id, tf, dl) in p.iter() {
                let (tf, dl) = (tf as f32, dl as f32);
                *acc.entry(id).or_default() += idf * tf * 2.2 / (tf + 1.2 * (0.25 + 0.75 * dl / avg));
            }
        }
        crate::text::top_k(acc.into_iter().collect(), k, keep)
    }

    /// The tenant's vectors as one in-memory index, when they fit the budget.
    fn vec_index(&self, t: &Trees, idx: &Index, masked: bool) -> Option<Arc<RwLock<VecIndex>>> {
        let vk = (t.tenant.to_string(), masked);
        let cached = |idx: &Index| -> Option<Option<Arc<RwLock<VecIndex>>>> {
            if let Some(v) = idx.cache.vecs.read_ok().get(&vk) {
                return Some(Some(v));
            }
            if idx.cache.vec_misfits.lock_ok().contains(&vk) {
                return Some(None);
            }
            None
        };
        if let Some(r) = cached(idx) {
            return r;
        }
        // One loader at a time: calls that arrive meanwhile wait for its result instead of
        // each scanning the tenant's documents.
        let _loading = idx.cache.vec_load.lock_ok();
        if let Some(r) = cached(idx) {
            return r;
        }
        let cap = idx.cache.vecs.read_ok().cap;
        let mut v = VecIndex::default();
        let mut fits = true;
        self.scan_vectors(t, idx, masked, |id, x| {
            v.add(id, x);
            fits = vec_bytes(&v) <= cap;
            fits
        });
        if t.fault.hit() {
            return None;
        }
        if !fits {
            idx.cache.vec_misfits.lock_ok().insert(vk);
            return None;
        }
        let size = vec_bytes(&v);
        let a = Arc::new(RwLock::new(v));
        idx.cache.vecs.write_ok().put(vk, a.clone(), size);
        Some(a)
    }

    /// Every vector entry of the tenant opened, in id order per tree; `f` returns false to
    /// stop.
    fn scan_vectors(&self, t: &Trees, idx: &Index, masked: bool, mut f: impl FnMut(u64, Vec<f32>) -> bool) {
        if !self.cfg.embedder.stored() {
            // Vectors computed again from the documents' texts, in the order of their entries.
            if masked && self.cfg.masker.is_none() {
                return;
            }
            // In chunks of 1024 documents, the tree's lock released before their texts are
            // read (a text read takes the session tree's lock again: never while held).
            let pre = rindex::family_prefix(t.tenant, rindex::DOC);
            for (class, src) in [(Durability::Durable, t.d), (Durability::Session, t.s)] {
                let mut from = pre.clone();
                loop {
                    let mut chunk: Vec<(u64, Node)> = vec![];
                    let mut last = vec![];
                    {
                        let g = src.guard();
                        let mut it = g.iter(u64::MAX);
                        if t.fault.read(it.seek(&from)).is_none() {
                            break;
                        }
                        while it.valid() && it.key().starts_with(&pre) && chunk.len() < 1024 {
                            if let (Some(id), Ok(n)) = (rindex::last_id(it.key()), node_of(t.tenant, class, it.value())) {
                                chunk.push((id, n));
                            }
                            last = it.key().to_vec();
                            if t.fault.read(it.next()).is_none() {
                                break;
                            }
                        }
                    }
                    let full = chunk.len() == 1024;
                    for (id, n) in chunk {
                        let text = self.doc_text(t, idx, id, &n);
                        let _phase = oliviadb_observe::phase(oliviadb_observe::Phase::Embed);
                        let x = if masked && !self.cfg.embedder.sends_masked() {
                            self.cfg.embedder.embed(&self.masked_text(&text).unwrap_or_default())
                        } else {
                            self.cfg.embedder.embed(&text)
                        };
                        if !f(id, x) {
                            return;
                        }
                    }
                    if !full {
                        break;
                    }
                    from = [last.as_slice(), &[0]].concat();
                }
            }
            return;
        }
        let pre = rindex::family_prefix(t.tenant, rindex::VEC);
        for src in [t.d, t.s] {
            let g = src.guard();
            let db: &Db = &g;
            let mut it = db.iter(u64::MAX);
            if t.fault.read(it.seek(&pre)).is_none() {
                continue;
            }
            while it.valid() && it.key().starts_with(&pre) {
                if let Some(id) = rindex::last_id(it.key())
                    && let Some(ve) = self.open_vec(t, id, it.value())
                {
                    let x = if masked { ve.masked.map(|m| m.x) } else { Some(ve.plain.x) };
                    if let Some(x) = x
                        && !f(id, x)
                    {
                        return;
                    }
                }
                if t.fault.read(it.next()).is_none() {
                    break;
                }
            }
        }
    }

    fn open_vec(&self, t: &Trees, id: u64, v: &[u8]) -> Option<VecEntry> {
        let s = rindex::sealed_of(v).ok()?;
        match self.keys.open(&s, &id.to_be_bytes()) {
            Ok(v) => VecEntry::decode(&v).ok(),
            Err(e) => {
                match e {
                    CryptoError::Shredded(_) => {}
                    e if e.is_missing_key() => t.fault.partial(),
                    e => t.fault.fail(e),
                }
                None
            }
        }
    }

    /// The best `k` vectors for `q` passing `keep`: the cached index's search, or an exact
    /// scan of the vector entries (the same result).
    pub(super) fn vec_search(&self, t: &Trees, idx: &Index, masked: bool, q: &[f32], k: usize, keep: impl Fn(u64) -> bool) -> Vec<(u64, f32)> {
        if let Some(v) = self.vec_index(t, idx, masked) {
            return v.read_ok().search(q, k, keep);
        }
        let mut all: Vec<(u64, f32)> = vec![];
        self.scan_vectors(t, idx, masked, |id, x| {
            all.push((id, cosine(q, &x)));
            true
        });
        crate::text::top_k(all, k, keep)
    }

    /// A document's vector (of its text, not the masked one).
    pub(super) fn vector(&self, t: &Trees, idx: &Index, id: u64) -> Option<Vec<f32>> {
        if let Some(v) = idx.cache.vecs.read_ok().get(&(t.tenant.to_string(), false)) {
            return v.read_ok().get(id).map(|x| x.to_vec());
        }
        if !self.cfg.embedder.stored() {
            let n = self.node(t, idx, id)?;
            let text = self.doc_text(t, idx, id, &n);
            let _phase = oliviadb_observe::phase(oliviadb_observe::Phase::Embed);
            return Some(self.cfg.embedder.embed(&text));
        }
        let k = rindex::vec_key(t.tenant, id);
        for src in [t.d, t.s] {
            let g = src.guard();
            let db: &Db = &g;
            if let Some(Some(v)) = t.fault.read(db.get(&k, u64::MAX)) {
                return self.open_vec(t, id, &v).map(|e| e.plain.x);
            }
        }
        None
    }

    /// A document's indexed text, opened from its record ("" when its key is destroyed).
    pub(super) fn doc_text(&self, t: &Trees, idx: &Index, id: u64, n: &Node) -> Arc<String> {
        if let Some(s) = idx.cache.texts.get(&id) {
            return s;
        }
        let g = if n.class == Durability::Durable { t.d } else { t.s }.guard();
        let db: &Db = &g;
        let text = match t.fault.read(db.get(&n.key, u64::MAX)) {
            Some(Some(v)) => match n.kind {
                Kind::Claim => serde_json::from_slice::<ClaimRec>(&v).ok().and_then(|c| {
                    let value = self.opened(t, &c.value, &c.id.to_be_bytes())?;
                    Some(Self::claim_line(idx, t.tenant, &c, &value))
                }),
                Kind::Episode => serde_json::from_slice::<EpisodeRec>(&v)
                    .ok()
                    .and_then(|e| self.opened(t, &e.body, &e.id.to_be_bytes()))
                    .map(|b| String::from_utf8_lossy(&b).to_string()),
            },
            _ => None,
        }
        .unwrap_or_default();
        let s = Arc::new(text);
        let size = s.len() + 48;
        if !t.fault.hit() {
            idx.cache.texts.put(id, s.clone(), size);
        }
        s
    }

    /// A claim's indexed text: `<entity name> <attribute>: <value>`.
    pub(super) fn claim_text(&self, idx: &Index, tenant: &str, c: &ClaimRec) -> Option<String> {
        let v = self.keys.open(&c.value, &c.id.to_be_bytes()).ok()?;
        Some(Self::claim_line(idx, tenant, c, &v))
    }

    fn claim_line(idx: &Index, tenant: &str, c: &ClaimRec, value: &[u8]) -> String {
        let name = idx.names.get(&(tenant.to_string(), c.entity.clone())).cloned().unwrap_or_else(|| c.entity.clone());
        format!("{name} {}: {}", c.attr.replace('_', " "), String::from_utf8_lossy(value))
    }

    /// A sealed part of a record, `None` once a subject's key was erased. Under a key that is
    /// lost or does not open the record stays in the answer, its text saying which file is
    /// missing: one subject's key does not take the reads of everybody else with it.
    fn opened(&self, t: &Trees, s: &Sealed, ad: &[u8]) -> Option<Vec<u8>> {
        match self.keys.open(s, ad) {
            Ok(v) => Some(v),
            Err(CryptoError::Shredded(_)) => None,
            Err(e) if e.is_missing_key() => {
                t.fault.partial();
                Some(e.unreadable().into_bytes())
            }
            Err(e) => {
                t.fault.fail(e);
                None
            }
        }
    }

    /// The masked text of a document (the configured masker over its text).
    pub(super) fn masked_text(&self, text: &str) -> Option<String> {
        let m = self.cfg.masker.as_ref()?;
        Some(self.mask_with(m.as_ref(), text))
    }

    pub(super) fn mask_with(&self, m: &dyn crate::text::TextMasker, text: &str) -> String {
        crate::text::apply_mask(text, &m.spans(text))
    }

    /// Learned utility of a record for one principal (session tree): what its own feedback
    /// taught, never another principal's.
    pub(super) fn utility(&self, t: &Trees, idx: &Index, who: &Arc<str>, id: u64) -> f32 {
        if let Some(u) = idx.cache.utility.get(&(who.clone(), id)) {
            return u;
        }
        let u = self.utility_stored(t, who, id);
        idx.cache.utility.put((who.clone(), id), u, 24);
        u
    }

    fn utility_stored(&self, t: &Trees, who: &str, id: u64) -> f32 {
        t.s.guard()
            .get(&key(&[t.tenant.as_bytes(), b"U", who.as_bytes(), &be(id)]), u64::MAX)
            .ok()
            .flatten()
            .and_then(|v| serde_json::from_slice::<f32>(&v).ok())
            .unwrap_or(0.0)
    }

    /// Purge (spec memory-index.md, "Erasure"): both trees flushed and compacted to the
    /// last level with the short watermark at their newest commit, so that no live table
    /// and no log holds a deleted index entry or an overwritten version of one. Calls that
    /// read the index wait meanwhile (it takes the trees' write locks).
    pub fn purge_index(&self) -> Result<()> {
        for db in [&self.durable, &self.session] {
            let mut db = db.write_ok();
            let ts = db.last_ts();
            db.set_short_watermark(ts);
            db.compact_full()?;
        }
        Ok(())
    }

    /// Open memory over `cfg`'s trees without the index check (the build and drop tools).
    fn open_for_tools(cfg: Config) -> Result<Memory> {
        oliviadb_core::vfs::private_dirs(&cfg.dir).map_err(|e| MemError::Invalid(e.to_string()))?;
        // Before the trees are opened (opening replays their logs): a directory of a newer
        // format is refused untouched (crate::format).
        crate::format::check_trees(&cfg.dir).map_err(MemError::Invalid)?;
        crate::format::open(&cfg.dir, cfg.allow_format_upgrade).map_err(MemError::Invalid)?;
        let vfs = oliviadb_core::vfs::OsVfs::arc();
        let d = cfg.dir.to_string_lossy().to_string();
        let opts = Options { sync: true, ..Options::default() };
        let durable = Db::open(vfs.clone(), &format!("{d}/durable"), opts.clone(), cfg.clock.clone())?;
        let session = Db::open(vfs, &format!("{d}/session"), opts, cfg.clock.clone())?;
        Memory::open_inner(cfg, durable, session, None, false)
    }

    /// Build the recall index of a store written before index format 1 (spec
    /// memory-index.md, "Upgrade"): each tree in record-key order, in commits of at most
    /// 1024 records that also write the marker with the cursor, so a run after an
    /// interruption goes on after it. `progress` is told of every commit (tree, records so
    /// far). Returns the records indexed by this run.
    pub fn build_index(cfg: Config, mut progress: impl FnMut(&str, usize)) -> Result<usize> {
        let m = Memory::open_for_tools(cfg)?;
        let mut total = 0;
        for (name, class) in [("durable", Durability::Durable), ("session", Durability::Session)] {
            let tree = if class == Durability::Durable { &m.durable } else { &m.session };
            let mut db = tree.write_ok();
            let mut marker = match db.get(rindex::MARKER, u64::MAX)? {
                Some(v) => rindex::Marker::decode(&v).map_err(MemError::Invalid)?,
                None => m.marker(false),
            };
            if marker.complete {
                continue;
            }
            let want = m.marker(false);
            if (&marker.model, marker.dims, &marker.masker) != (&want.model, want.dims, &want.masker) {
                return Err(MemError::Invalid(format!(
                    "{name} tree: a build with embedder {} ({}) and masker {:?} is under way; this configuration has {} ({}), {:?}",
                    marker.model, marker.dims, marker.masker, want.model, want.dims, want.masker
                )));
            }
            let mut n = 0;
            loop {
                // The next records after the cursor (claims and episodes; other keys skipped).
                let mut batch: Vec<(Vec<u8>, Vec<u8>)> = vec![];
                let mut last = marker.cursor.clone();
                {
                    let mut it = db.iter(u64::MAX);
                    let start = if marker.cursor.is_empty() { vec![] } else { [marker.cursor.as_slice(), &[0]].concat() };
                    it.seek(&start)?;
                    while it.valid() && batch.len() < 1024 {
                        let k = it.key();
                        if k[0] == 0xFF {
                            break;
                        }
                        last = k.to_vec();
                        let p = parts(k);
                        if p.len() >= 2 && (p[1] == b"C" || p[1] == b"T") {
                            batch.push((k.to_vec(), it.value().to_vec()));
                        }
                        it.next()?;
                    }
                }
                let done = batch.len() < 1024;
                let idx = m.idx.read_ok();
                let mut w = IndexWrite::default();
                for (k, v) in &batch {
                    let p = parts(k);
                    let tenant = String::from_utf8_lossy(&p[0]).to_string();
                    if p[1] == b"C" {
                        let c: ClaimRec = uj(v)?;
                        m.index_claim(&mut w, &idx, &db, &tenant, k, &c, false, None)?;
                    } else {
                        let e: EpisodeRec = uj(v)?;
                        m.index_episode(&mut w, &db, &tenant, class, k, &e, false, None)?;
                    }
                }
                drop(idx);
                // The batch's vectors before the index's write lock is taken.
                m.embed_pending(&mut w)?;
                marker.cursor = last.clone();
                marker.complete = done;
                if done {
                    marker.cursor.clear();
                }
                let mv = marker.encode();
                let mut idx = m.idx.write_ok();
                m.commit_indexed(&mut db, &mut idx, w, |_| vec![(rindex::MARKER.to_vec(), Some(mv))])?;
                n += batch.len();
                total += batch.len();
                progress(name, n);
                if done {
                    break;
                }
            }
            db.sync_log()?;
        }
        Ok(total)
    }

    /// Remove the recall index (every index entry and the marker) from both trees, for a
    /// build with another embedder, masker or analyzer. Returns the entries removed.
    pub fn drop_index(cfg: Config) -> Result<usize> {
        let m = Memory::open_for_tools(cfg)?;
        let mut n = 0;
        for tree in [&m.durable, &m.session] {
            let mut db = tree.write_ok();
            let mut from: Vec<u8> = vec![];
            loop {
                let mut keys = vec![];
                {
                    let mut it = db.iter(u64::MAX);
                    it.seek(&from)?;
                    while it.valid() && keys.len() < 4096 {
                        if rindex::is_index_key(it.key()) {
                            keys.push((it.key().to_vec(), None));
                        }
                        it.next()?;
                    }
                }
                if keys.is_empty() {
                    break;
                }
                from = [keys.last().unwrap().0.as_slice(), &[0]].concat();
                n += keys.len();
                db.commit(&keys)?;
            }
            db.sync_log()?;
        }
        Ok(n)
    }

    /// Posting lists a write had to copy because a call was reading them at the time.
    pub fn index_list_copies() -> u64 {
        LIST_COPIES.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// How the models behind a service have been answering: `(role, health)`.
    pub fn model_health(&self) -> Vec<(&'static str, crate::text::ModelHealth)> {
        let mut v = vec![];
        if let Some(h) = self.cfg.embedder.health() {
            v.push(("embedder", h));
        }
        if let Some(h) = self.cfg.reranker.as_ref().and_then(|r| r.health()) {
            v.push(("reranker", h));
        }
        v
    }

    /// The recall index's budget (`Config::index_budget_bytes`).
    pub fn index_budget_bytes(&self) -> usize {
        self.cfg.index_budget_bytes
    }

    /// Bytes the index holds in memory (caches and per-tenant statistics).
    pub fn index_resident_bytes(&self) -> usize {
        let idx = crate::lockorder::read(&self.idx, crate::lockorder::INDEX);
        let c = idx.cache.resident();
        c + idx.stats.len() * 64
    }
}

/// The trees a call reads, and the tenant it reads for: each either held (a writer that
/// holds it) or locked for each read (a reader, which holds only the index's read lock:
/// crate::lockorder).
pub(super) struct Trees<'a> {
    pub d: Tree<'a>,
    pub s: Tree<'a>,
    pub tenant: &'a str,
    pub fault: &'a Fault,
}

/// The first failed read of a call. What the call gathered is not complete then: the reads
/// that walk the trees record the error here, cache nothing from then on, and the call ends
/// with it ([`Fault::check`]) instead of answering with fewer records.
#[derive(Default)]
pub(super) struct Fault {
    failed: std::sync::Mutex<Option<MemError>>,
    /// A key was not there: the answer names what is missing, and nothing of it is cached.
    partial: std::sync::atomic::AtomicBool,
}

impl Fault {
    pub fn fail(&self, e: impl Into<MemError>) {
        self.failed.lock_ok().get_or_insert(e.into());
    }

    /// The value of a read, or `None` with the error recorded.
    pub fn read<T, E: Into<MemError>>(&self, r: std::result::Result<T, E>) -> Option<T> {
        r.map_err(|e| self.fail(e)).ok()
    }

    pub fn partial(&self) {
        self.partial.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// Whether what was read is not all there is: not to be cached.
    pub fn hit(&self) -> bool {
        self.partial.load(std::sync::atomic::Ordering::Relaxed) || self.failed.lock_ok().is_some()
    }

    pub fn check(&self) -> std::result::Result<(), MemError> {
        self.failed.lock_ok().take().map_or(Ok(()), Err)
    }
}

#[derive(Clone, Copy)]
pub(super) enum Tree<'a> {
    Held(&'a Db),
    /// A tree behind its lock, locked on `guard` at the lock's own rank (crate::lockorder).
    Shared(&'a RwLock<Db>, u8),
}

pub(super) enum TreeGuard<'a> {
    Ref(&'a Db),
    Read(crate::lockorder::Ranked<std::sync::RwLockReadGuard<'a, Db>>),
}

impl std::ops::Deref for TreeGuard<'_> {
    type Target = Db;
    fn deref(&self) -> &Db {
        match self {
            TreeGuard::Ref(d) => d,
            TreeGuard::Read(g) => g,
        }
    }
}

impl<'a> Tree<'a> {
    pub fn durable(l: &'a RwLock<Db>) -> Self {
        Tree::Shared(l, crate::lockorder::DURABLE)
    }

    pub fn session(l: &'a RwLock<Db>) -> Self {
        Tree::Shared(l, crate::lockorder::SESSION)
    }

    pub fn guard(self) -> TreeGuard<'a> {
        match self {
            Tree::Held(d) => TreeGuard::Ref(d),
            Tree::Shared(l, rank) => TreeGuard::Read(crate::lockorder::read(l, rank)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oliviadb_core::clock::ManualClock;

    fn mem(name: &str) -> (Memory, std::path::PathBuf) {
        let d = std::env::temp_dir().join(format!("oliviadb-diskix-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let mut c = Config::new(&d, oliviadb_testkit::key("master-3"));
        c.clock = Arc::new(ManualClock::new(1_700_000_000_000));
        (Memory::open(c).unwrap(), d)
    }

    fn remember(m: &Memory, step: &str, text: &str, durable: bool) -> u64 {
        m.remember(&Remember {
            tenant: "t".into(),
            principal: "p".into(),
            thread: "th".into(),
            step_id: step.into(),
            text: text.into(),
            at_ms: None,
            entities: vec![],
            claims: vec![],
            durability: if durable { Durability::Durable } else { Durability::Session },
            visibility: Visibility::Tenant,
        })
        .unwrap()
        .episode
    }

    /// BM25 (k1 = 1.2, b = 0.75, idf = ln((N − df + 0.5)/(df + 0.5) + 1), as Lucene's
    /// BM25Similarity) worked out by hand for three documents: "apple banana" (2 terms),
    /// "apple apple cherry" (3), "cherry date" (2); N = 3, average length 7/3, query "apple",
    /// df = 2, idf = ln 1.6 = 0.470004.
    ///   d1: tf 1, |d| 2: 0.470004 · 2.2 / (1 + 1.2·(0.25 + 0.75·2/(7/3))) = 0.499175
    ///   d2: tf 2, |d| 3: 0.470004 · 4.4 / (2 + 1.2·(0.25 + 0.75·3/(7/3))) = 0.598187
    /// The documents are in both trees, so the statistics and postings of both count.
    #[test]
    fn bm25_scores_worked_by_hand() {
        let (m, d) = mem("bm25");
        let d1 = remember(&m, "1", "apple banana", true);
        let d2 = remember(&m, "2", "apple apple cherry", false);
        let _d3 = remember(&m, "3", "cherry date", true);
        let check = |m: &Memory| {
            let idx = m.reader();
            let fault = Fault::default();
            let tr = Trees { d: Tree::durable(&m.durable), s: Tree::session(&m.session), tenant: "t", fault: &fault };
            let got = m.bm25_search(&tr, &idx, false, "Apple?", 10, |_| true);
            assert_eq!(got.len(), 2, "{got:?}");
            assert_eq!(got[0].0, d2);
            assert!((got[0].1 - 0.598187).abs() < 1e-5, "{got:?}");
            assert_eq!(got[1].0, d1);
            assert!((got[1].1 - 0.499175).abs() < 1e-5, "{got:?}");
            assert_eq!(idx.stats["t"], TenantStats { docs: 3, len: 7, mdocs: 0, mlen: 0 });
        };
        check(&m);
        // Reopened: the statistics come from their deltas, the postings from the trees.
        drop(m);
        let mut c = Config::new(&d, oliviadb_testkit::key("master-3"));
        c.clock = Arc::new(ManualClock::new(1_700_000_100_000));
        let m = Memory::open(c).unwrap();
        check(&m);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A replica's tree that holds records with their index entries but not yet the marker
    /// (its class replicated asynchronously) opens and gets the marker; a tree with records
    /// and no index entries (written before the format) is still refused.
    #[test]
    fn a_tree_with_index_entries_but_no_marker_is_adopted() {
        let (m, d) = mem("adopt");
        remember(&m, "1", "apple banana", false);
        m.with_tree(false, |db| {
            db.commit(&[(rindex::MARKER.to_vec(), None)]).unwrap();
        });
        drop(m);
        let mut c = Config::new(&d, oliviadb_testkit::key("master-3"));
        c.clock = Arc::new(ManualClock::new(1_700_000_100_000));
        let m = Memory::open(c).unwrap();
        assert!(m.with_tree(false, |db| db.get(rindex::MARKER, u64::MAX).unwrap().is_some()));
        // The same tree without its index entries: refused.
        m.with_tree(false, |db| {
            let mut ks = vec![];
            let mut it = db.iter(u64::MAX);
            it.seek(b"").unwrap();
            while it.valid() {
                if rindex::is_index_key(it.key()) {
                    ks.push((it.key().to_vec(), None));
                }
                it.next().unwrap();
            }
            drop(it);
            db.commit(&ks).unwrap();
        });
        drop(m);
        let mut c = Config::new(&d, oliviadb_testkit::key("master-3"));
        c.clock = Arc::new(ManualClock::new(1_700_000_200_000));
        assert!(Memory::open(c).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Consolidation leaves an episode's text, postings, days and statistics as they were:
    /// the log is the source and a detail is found by search for as long as it is kept.
    #[test]
    fn consolidation_keeps_the_text_entries() {
        let (m, d) = mem("cool");
        let id = remember(&m, "1", "We met on the pier. Yesterday the kiwi harvest started.", true);
        let r = m.consolidate("t", 0).unwrap();
        assert_eq!(r.cooled_episodes, 0);
        let idx = m.reader();
        let fault = Fault::default();
        let tr = Trees { d: Tree::durable(&m.durable), s: Tree::session(&m.session), tenant: "t", fault: &fault };
        assert_eq!(m.bm25_search(&tr, &idx, false, "kiwi", 10, |_| true)[0].0, id);
        assert_eq!(m.bm25_search(&tr, &idx, false, "pier", 10, |_| true)[0].0, id);
        // met, pier, yesterday, kiwi, harvest, started (stop words and "we", "the" are not terms).
        assert_eq!(idx.stats["t"].docs, 1);
        assert!(idx.stats["t"].len >= 4);
        let today = crate::temporal::day_of_ms(1_700_000_000_000);
        assert_eq!(m.day_ids(&tr, today - 1, today), vec![(today - 1, vec![id]), (today, vec![id])]);
        drop(idx);
        let _ = std::fs::remove_dir_all(&d);
    }
}
