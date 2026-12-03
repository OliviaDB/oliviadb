// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Agent state: namespaced JSON documents next to memory, for what agent frameworks keep
//! besides facts and episodes (conversation items, graph checkpoints, key-value stores,
//! documents with vectors).
//!
//! * An item is (namespace path, key) -> JSON value, with a version (a counter of its
//!   writes), creation and update times and an optional expiry (TTL).
//! * Items are private to the principal that wrote them unless written with tenant
//!   visibility; a principal sees its own and the tenant's.
//! * Writes can be conditional on the version (compare-and-set); `append` adds an item
//!   under a fresh, increasing key (ordered lists such as conversation items).
//! * Reads: by key, a listing of a namespace in key order (either direction, after a
//!   key), the namespaces under a prefix, and a search under a namespace prefix: filters
//!   on fields (equality, ranges, sets, existence; `$and`, `$or`, `$not`), and a ranked query (BM25 and vectors over the
//!   item's text or chosen fields; a vector given with the item or the query is used
//!   as is).
//! * Values are sealed (XChaCha20-Poly1305) under a key per tenant held in the key store;
//!   keys of the tree hold the tenant, the scope and the namespace path, never values.
//!   Search structures are derived in memory at open, never stored.

use crate::crypto::{KeyStore, open_raw, seal_raw};
use crate::text::{Bm25, Embedder, VecIndex, cosine, unit};
use oliviadb_core::clock::Clock;
use oliviadb_core::otx::{OTx, TxDb};
pub use oliviadb_core::otx::{TxPolicy, TxReport};
use oliviadb_core::vfs::OsVfs;
use oliviadb_core::{Db, Options};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, RwLock};

const SEP: u8 = 0x00;
/// Key prefix of native aggregate data (aggregates declared in the schema language,
/// served by the network API's data plane) kept in this tree next to agent state: it
/// replicates, syncs and is admitted like the state's own writes.
pub const NATIVE: &[u8] = b"a";
/// Key prefix of the change journal of native data (`oliviadb_core::journal`; only keys under
/// [`NATIVE`] are journaled).
pub const NATIVE_JOURNAL: &[u8] = b"\xFF\xFFJ";
/// Key prefix of the layout registry of native data.
pub const NATIVE_LAYOUTS: &[u8] = b"\xFF\xFFL";
const KEY_MARK: u8 = 0x01;
/// The scope of items every principal of a tenant sees.
pub const TENANT_SCOPE: &str = "*";

/// One stored item as callers see it.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub namespace: Vec<String>,
    pub key: String,
    pub value: Value,
    pub version: u64,
    pub created_ms: u64,
    pub updated_ms: u64,
    pub expires_ms: Option<u64>,
    /// "private" or "tenant".
    pub visibility: &'static str,
    /// Search score (search results only).
    pub score: Option<f32>,
}

impl Item {
    pub fn to_json(&self) -> Value {
        let mut v = json!({
            "namespace": self.namespace, "key": self.key, "value": self.value, "version": self.version,
            "created_ms": self.created_ms, "updated_ms": self.updated_ms, "visibility": self.visibility,
        });
        if let Some(e) = self.expires_ms {
            v["expires_ms"] = json!(e);
        }
        if let Some(s) = self.score {
            v["score"] = json!(s);
        }
        v
    }
}

/// Options of a write.
#[derive(Debug, Clone, Default)]
pub struct Put {
    pub ttl_ms: Option<u64>,
    /// Write only if the item's version is this (0: only if it does not exist).
    pub expected_version: Option<u64>,
    /// Fields whose text is searched (JSON pointers or top-level names); `Some(vec![])`
    /// keeps the item out of the search index; `None` indexes the whole value.
    pub index: Option<Vec<String>>,
    /// A vector for the item (else one is computed from its text when indexed).
    pub vector: Option<Vec<f32>>,
    /// Visible to every principal of the tenant.
    pub tenant_visible: bool,
}

/// A search.
#[derive(Debug, Clone, Default)]
pub struct Search {
    pub prefix: Vec<String>,
    pub query: Option<String>,
    pub vector: Option<Vec<f32>>,
    /// Top-level field -> value, or {"$eq"|"$ne"|"$gt"|"$gte"|"$lt"|"$lte": value}.
    pub filter: BTreeMap<String, Value>,
    pub limit: usize,
    pub offset: usize,
    /// Rank a text query by the embedder's cosine similarity only (scores are cosines,
    /// comparable with a threshold), instead of fusing it with BM25 ranks.
    pub semantic: bool,
}

#[derive(Debug)]
pub enum StateError {
    Engine(oliviadb_core::Error),
    Invalid(String),
    Conflict {
        expected: u64,
        actual: u64,
    },
    /// Not done (the node does not take writes now, a lock timeout, a write freeze):
    /// safe to send again, here later or on the primary.
    Unavailable(String),
    /// Committed here at `version` but not confirmed by the local sync or the standby in
    /// time: the outcome is unknown, read before sending it again
    /// ([`crate::memory::MemError::Unconfirmed`]).
    Unconfirmed {
        version: u64,
        reason: String,
    },
}

impl std::fmt::Display for StateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StateError::Engine(e) => write!(f, "engine: {e}"),
            StateError::Invalid(m) => write!(f, "{m}"),
            StateError::Conflict { expected, actual } => write!(f, "version conflict: expected_version {expected}, actual {actual}"),
            StateError::Unavailable(m) => write!(f, "unavailable, retry: {m}"),
            StateError::Unconfirmed { version, reason } => write!(f, "{}", crate::memory::unconfirmed_text(*version, reason)),
        }
    }
}

impl std::error::Error for StateError {}

impl From<oliviadb_core::Error> for StateError {
    fn from(e: oliviadb_core::Error) -> Self {
        match e {
            // The write freeze (a storage error on this node): retryable, here after the
            // operator clears it or on the standby (docs/operations.md).
            oliviadb_core::Error::Poisoned | oliviadb_core::Error::Busy(_) => StateError::Unavailable(e.to_string()),
            e => StateError::Engine(e),
        }
    }
}

pub type Result<T> = std::result::Result<T, StateError>;

/// Stored form (sealed JSON).
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Rec {
    value: Value,
    created: u64,
    updated: u64,
    exp: Option<u64>,
    index: Option<Vec<String>>,
    vector: Option<Vec<f32>>,
}

/// Search structures of one (tenant, scope).
#[derive(Default)]
struct Space {
    ids: HashMap<Vec<u8>, u64>,
    keys: HashMap<u64, Vec<u8>>,
    bm25: Bm25,
    vecs: VecIndex,
}

pub struct StateStore {
    db: TxDb,
    keys: Arc<KeyStore>,
    embedder: Arc<dyn Embedder>,
    clock: Arc<dyn Clock>,
    spaces: RwLock<HashMap<(String, String), Space>>,
    next: Mutex<u64>,
    /// Group commit: the tree does not sync per commit; a write returns after a sync
    /// that covers it, shared with the writers committing meanwhile.
    group: crate::gsync::GroupSync,
    /// Replication (a primary with a standby): writes are admitted by it and wait for the
    /// standby.
    gate: Option<Arc<dyn crate::memory::ReplicationGate>>,
}

fn check_part(s: &str, what: &str) -> Result<()> {
    if s.is_empty() || s.bytes().any(|b| b == SEP || b == KEY_MARK) {
        return Err(StateError::Invalid(format!("{what} must be non-empty and without control bytes 0 and 1")));
    }
    Ok(())
}

fn scope_prefix(tenant: &str, scope: &str) -> Vec<u8> {
    let mut k = b"s".to_vec();
    k.extend_from_slice(tenant.as_bytes());
    k.push(SEP);
    k.extend_from_slice(scope.as_bytes());
    k.push(SEP);
    k
}

fn ns_bytes(ns: &[String]) -> Vec<u8> {
    let mut k = vec![];
    for c in ns {
        k.extend_from_slice(c.as_bytes());
        k.push(SEP);
    }
    k
}

fn item_key(tenant: &str, scope: &str, ns: &[String], key: &str) -> Vec<u8> {
    let mut k = scope_prefix(tenant, scope);
    k.extend(ns_bytes(ns));
    k.push(KEY_MARK);
    k.extend_from_slice(key.as_bytes());
    k
}

/// (namespace, key) from the part of a stored key after the scope prefix.
fn split_rest(rest: &[u8]) -> Option<(Vec<String>, String)> {
    let m = rest.iter().position(|&b| b == KEY_MARK)?;
    let ns: Vec<String> = rest[..m].split(|&b| b == SEP).filter(|c| !c.is_empty()).map(|c| String::from_utf8_lossy(c).into_owned()).collect();
    Some((ns, String::from_utf8_lossy(&rest[m + 1..]).into_owned()))
}

fn successor(p: &[u8]) -> Option<Vec<u8>> {
    oliviadb_core::pathkey::prefix_successor(p)
}

/// The text of a value for search: the chosen fields, or every string in it.
fn text_of(v: &Value, index: &Option<Vec<String>>) -> String {
    fn all(v: &Value, out: &mut String) {
        match v {
            Value::String(s) => {
                out.push_str(s);
                out.push(' ');
            }
            Value::Array(a) => a.iter().for_each(|x| all(x, out)),
            Value::Object(o) => o.values().for_each(|x| all(x, out)),
            Value::Number(n) => {
                out.push_str(&n.to_string());
                out.push(' ');
            }
            _ => {}
        }
    }
    let mut out = String::new();
    match index {
        None => all(v, &mut out),
        Some(fields) => {
            for f in fields {
                let p = if f.starts_with('/') { f.clone() } else { format!("/{}", f.replace('.', "/")) };
                if let Some(x) = v.pointer(&p) {
                    all(x, &mut out);
                }
            }
        }
    }
    out
}

fn cmp_json(a: &Value, b: &Value) -> Option<std::cmp::Ordering> {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64()?.partial_cmp(&y.as_f64()?),
        (Value::String(x), Value::String(y)) => Some(x.cmp(y)),
        _ => None,
    }
}

fn matches(value: &Value, filter: &BTreeMap<String, Value>) -> bool {
    let sub = |f: &Value| -> bool { f.as_object().is_some_and(|o| matches(value, &o.iter().map(|(k, v)| (k.clone(), v.clone())).collect())) };
    filter.iter().all(|(field, cond)| {
        // Logical operators over sub-filters.
        match field.as_str() {
            "$and" => return cond.as_array().is_some_and(|a| a.iter().all(sub)),
            "$or" => return cond.as_array().is_some_and(|a| a.iter().any(sub)),
            "$not" => return !sub(cond),
            _ => {}
        }
        let p = if field.starts_with('/') { field.clone() } else { format!("/{}", field.replace('.', "/")) };
        let have = value.pointer(&p).unwrap_or(&Value::Null);
        match cond {
            Value::Object(ops) if ops.keys().all(|k| k.starts_with('$')) => ops.iter().all(|(op, x)| match op.as_str() {
                "$eq" => have == x,
                "$ne" => have != x,
                "$gt" => cmp_json(have, x).is_some_and(|o| o.is_gt()),
                "$gte" => cmp_json(have, x).is_some_and(|o| o.is_ge()),
                "$lt" => cmp_json(have, x).is_some_and(|o| o.is_lt()),
                "$lte" => cmp_json(have, x).is_some_and(|o| o.is_le()),
                "$in" => x.as_array().is_some_and(|a| a.contains(have)),
                "$nin" => x.as_array().is_some_and(|a| !a.contains(have)),
                "$exists" => x.as_bool() == Some(!have.is_null()),
                "$contains" => have.as_str().zip(x.as_str()).is_some_and(|(h, n)| h.contains(n)),
                "$icontains" => have.as_str().zip(x.as_str()).is_some_and(|(h, n)| h.to_lowercase().contains(&n.to_lowercase())),
                // An array field holding the value.
                "$has" => have.as_array().is_some_and(|a| a.contains(x)),
                _ => false,
            }),
            x => have == x,
        }
    })
}

impl StateStore {
    pub fn open(dir: &str, keys: Arc<KeyStore>, embedder: Arc<dyn Embedder>, clock: Arc<dyn Clock>) -> Result<StateStore> {
        let db = Db::open(OsVfs::arc(), dir, Options { sync: false, ..Options::default() }, clock.clone())?;
        StateStore::open_with_db(db, keys, embedder, clock, None)
    }

    /// The store over a tree opened by the caller (a replica node's State class), with the
    /// replication gate.
    pub fn open_with_db(
        db: Db,
        keys: Arc<KeyStore>,
        embedder: Arc<dyn Embedder>,
        clock: Arc<dyn Clock>,
        gate: Option<Arc<dyn crate::memory::ReplicationGate>>,
    ) -> Result<StateStore> {
        let mut db = db;
        db.set_change_journal_of(NATIVE_JOURNAL.to_vec(), NATIVE.to_vec());
        let s =
            StateStore { db: TxDb::new(db), keys, embedder, clock, spaces: RwLock::new(HashMap::new()), next: Mutex::new(0), group: Default::default(), gate };
        s.rebuild()?;
        Ok(s)
    }

    /// Run `f` on the store's tree (replication: syncing, history, commit taps, limits).
    pub fn with_tree<R>(&self, f: impl FnOnce(&mut Db) -> R) -> R {
        f(&mut self.db.lock().unwrap())
    }

    /// Read native data (keys under [`NATIVE`] and the registry): `f` gets the tree and
    /// the version a reader may see (what the standby holds, on a replicated primary).
    pub fn native_read<R>(&self, f: impl FnOnce(&Db, u64) -> R) -> R {
        let db = self.db.read();
        let ts = db.visible_ts().min(db.last_ts());
        f(&db, ts)
    }

    /// Write native data as an optimistic transaction (`oliviadb_core::otx`): admitted like
    /// state writes (refused on a node that may not write), durable and replicated when
    /// it returns. A lock timeout or a write freeze is [`StateError::Unavailable`].
    pub fn native_transact<R>(&self, policy: TxPolicy, body: impl FnMut(&mut OTx) -> oliviadb_core::Result<R>) -> Result<(R, TxReport)> {
        self.admit()?;
        let (r, rep) = self.db.transact(policy, body)?;
        if rep.version > 0 {
            self.durable()?;
        }
        Ok((r, rep))
    }

    /// Refuse writes this node may not take now.
    fn admit(&self) -> Result<()> {
        match &self.gate {
            Some(g) => g.admit().map_err(StateError::Unavailable),
            None => Ok(()),
        }
    }

    /// The version a reader reads a scope at: the tenant's items as far as they are
    /// replicated (the tree's visible limit, set by replication), the principal's own
    /// items at once.
    fn read_ts(db: &Db, scope: &str) -> u64 {
        if scope == TENANT_SCOPE { db.visible_ts() } else { u64::MAX }
    }

    /// Wait until every commit so far is synced (group commit) and, with replication, on
    /// the standby.
    /// It runs after the caller's commit: a failure is [`StateError::Unconfirmed`].
    fn durable(&self) -> Result<()> {
        let ts = self.db.lock().unwrap_or_else(|e| e.into_inner()).last_ts();
        let unconfirmed = |reason: String| StateError::Unconfirmed { version: ts, reason };
        self.group.wait_on(|| self.db.lock().unwrap_or_else(|e| e.into_inner())).map_err(|e| unconfirmed(e.to_string()))?;
        if let Some(g) = &self.gate {
            g.wait_state_replicated(ts).map_err(unconfirmed)?;
        }
        Ok(())
    }

    /// Log syncs so far (group commit diagnostics).
    pub fn syncs(&self) -> u64 {
        self.group.syncs()
    }

    fn now(&self) -> u64 {
        self.clock.now_millis()
    }

    fn tenant_key(&self, tenant: &str) -> Result<[u8; 32]> {
        self.keys.kek(&format!("state:{tenant}"), true).map_err(|e| StateError::Invalid(format!("key store: {e}")))
    }

    fn seal(&self, tenant: &str, k: &[u8], r: &Rec) -> Result<Vec<u8>> {
        Ok(seal_raw(&self.tenant_key(tenant)?, &serde_json::to_vec(r).unwrap(), k))
    }

    fn unseal(&self, tenant: &str, k: &[u8], v: &[u8]) -> Option<Rec> {
        let key = self.tenant_key(tenant).ok()?;
        serde_json::from_slice(&open_raw(&key, v, k).ok()?).ok()
    }

    /// (tenant, scope) of a stored key.
    fn owner(k: &[u8]) -> Option<(String, String, usize)> {
        let t_end = k[1..].iter().position(|&b| b == SEP)? + 1;
        let s_end = t_end + 1 + k[t_end + 1..].iter().position(|&b| b == SEP)?;
        Some((String::from_utf8_lossy(&k[1..t_end]).into_owned(), String::from_utf8_lossy(&k[t_end + 1..s_end]).into_owned(), s_end + 1))
    }

    fn rebuild(&self) -> Result<()> {
        let db = self.db.lock().unwrap();
        let mut it = db.iter(u64::MAX);
        it.seek(b"s")?;
        let mut all = vec![];
        while it.valid() && it.key().first() == Some(&b's') {
            all.push((it.key().to_vec(), it.value().to_vec()));
            it.next()?;
        }
        drop(it);
        drop(db);
        for (k, v) in all {
            let Some((tenant, scope, _)) = Self::owner(&k) else { continue };
            if let Some(r) = self.unseal(&tenant, &k, &v) {
                self.index(&tenant, &scope, &k, &r);
            }
        }
        Ok(())
    }

    fn index(&self, tenant: &str, scope: &str, k: &[u8], r: &Rec) {
        let mut sp = self.spaces.write().unwrap();
        let s = sp.entry((tenant.to_string(), scope.to_string())).or_default();
        if let Some(id) = s.ids.remove(k) {
            s.keys.remove(&id);
            s.bm25.remove(id);
            s.vecs.remove(id);
        }
        if r.index.as_ref().is_some_and(|f| f.is_empty()) {
            return;
        }
        let mut n = self.next.lock().unwrap();
        *n += 1;
        let id = *n;
        let text = text_of(&r.value, &r.index);
        s.bm25.add(id, &text);
        let mut v = r.vector.clone().unwrap_or_else(|| self.embedder.embed(&text));
        unit(&mut v);
        s.vecs.add(id, v);
        s.ids.insert(k.to_vec(), id);
        s.keys.insert(id, k.to_vec());
    }

    fn unindex(&self, tenant: &str, scope: &str, k: &[u8]) {
        let mut sp = self.spaces.write().unwrap();
        if let Some(s) = sp.get_mut(&(tenant.to_string(), scope.to_string()))
            && let Some(id) = s.ids.remove(k)
        {
            s.keys.remove(&id);
            s.bm25.remove(id);
            s.vecs.remove(id);
        }
    }

    fn scopes(principal: &str) -> [&str; 2] {
        [principal, TENANT_SCOPE]
    }

    fn item(&self, tenant: &str, k: &[u8], raw: &[u8], version: u64, now: u64) -> Option<Item> {
        let r = self.unseal(tenant, k, raw)?;
        if r.exp.is_some_and(|e| e <= now) {
            return None;
        }
        let (_, scope, n) = Self::owner(k)?;
        let (namespace, key) = split_rest(&k[n..])?;
        Some(Item {
            namespace,
            key,
            value: r.value,
            version,
            created_ms: r.created,
            updated_ms: r.updated,
            expires_ms: r.exp,
            visibility: if scope == TENANT_SCOPE { "tenant" } else { "private" },
            score: None,
        })
    }

    /// The version of a stored item: a counter of its writes (1, 2, ...), kept in a parallel
    /// record "v" + key that outlives a delete, so a re-created item never reuses a version
    /// a stale writer could hold. Small numbers on purpose: clients in languages whose
    /// numbers are doubles (JavaScript) must compare them exactly.
    fn version_of(db: &Db, k: &[u8]) -> Result<u64> {
        let mut vk = b"v".to_vec();
        vk.extend_from_slice(k);
        Ok(db.get(&vk, u64::MAX)?.map(|b| u64::from_be_bytes(b[..8].try_into().unwrap())).unwrap_or(0))
    }

    /// Write an item; returns its new version.
    pub fn put(&self, tenant: &str, principal: &str, ns: &[String], key: &str, value: Value, opt: &Put) -> Result<u64> {
        self.admit()?;
        ns.iter().try_for_each(|c| check_part(c, "namespace component"))?;
        check_part(key, "key")?;
        check_part(tenant, "tenant")?;
        let scope = if opt.tenant_visible { TENANT_SCOPE } else { principal };
        let k = item_key(tenant, scope, ns, key);
        let mut vk = b"v".to_vec();
        vk.extend_from_slice(&k);
        // Wait for a transaction that holds the item (pessimistic, docs/agent-memory.md).
        let mut db = self.db.lock_for_write(&[&k, &vk], WRITE_LOCK_WAIT)?;
        let now = self.now();
        let old = db.get(&k, u64::MAX)?.and_then(|v| self.unseal(tenant, &k, &v)).filter(|r| r.exp.is_none_or(|e| e > now));
        let last = Self::version_of(&db, &k)?;
        let cur = if old.is_some() { last } else { 0 };
        if let Some(exp) = opt.expected_version
            && exp != cur
        {
            return Err(StateError::Conflict { expected: exp, actual: cur });
        }
        let rec = Rec {
            value,
            created: old.as_ref().map_or(now, |o| o.created),
            updated: now,
            exp: opt.ttl_ms.map(|t| now + t),
            index: opt.index.clone(),
            vector: opt.vector.clone(),
        };
        let sealed = self.seal(tenant, &k, &rec)?;
        let ver = last + 1;
        db.commit(&[(k.clone(), Some(sealed)), (vk, Some(ver.to_be_bytes().to_vec()))])?;
        drop(db);
        self.index(tenant, scope, &k, &rec);
        self.durable()?;
        Ok(ver)
    }

    /// Add an item under a fresh key greater than every key the namespace has (a
    /// zero-padded decimal); returns (key, version).
    pub fn append(&self, tenant: &str, principal: &str, ns: &[String], value: Value, opt: &Put) -> Result<(String, u64)> {
        let last = self.list(tenant, principal, ns, None, 1, true)?;
        let floor = last.first().and_then(|i| i.key.parse::<u64>().ok()).map_or(0, |n| n + 1);
        let n = floor.max(self.now() * 1000);
        let key = format!("{n:020}");
        let v = self.put(tenant, principal, ns, &key, value, &Put { expected_version: Some(0), ..opt.clone() })?;
        Ok((key, v))
    }

    /// Read an item; `refresh_ttl` extends its expiry by its original TTL.
    pub fn get(&self, tenant: &str, principal: &str, ns: &[String], key: &str) -> Result<Option<Item>> {
        let db = self.db.lock().unwrap();
        let now = self.now();
        for scope in Self::scopes(principal) {
            let k = item_key(tenant, scope, ns, key);
            if let Some(v) = db.get(&k, Self::read_ts(&db, scope))? {
                let ver = Self::version_of(&db, &k)?;
                if let Some(i) = self.item(tenant, &k, &v, ver, now) {
                    return Ok(Some(i));
                }
            }
        }
        Ok(None)
    }

    /// Run `body` as an optimistic transaction over the principal's (and the tenant's)
    /// items (`oliviadb_core::otx`): it reads and writes through [`StateTx`], may run more
    /// than once (it must be repeatable and do nothing outside the transaction), and
    /// commits atomically once nothing it read has changed; after `policy.optimistic`
    /// restarts it locks what it touched. A lock timeout is [`StateError::Unavailable`]
    /// (retryable). Returns the body's result and how the transaction went.
    pub fn transact<R>(&self, tenant: &str, principal: &str, policy: TxPolicy, mut body: impl FnMut(&mut StateTx) -> Result<R>) -> Result<(R, TxReport)> {
        self.admit()?;
        check_part(tenant, "tenant")?;
        let mut failed: Option<StateError> = None;
        let mut effects: Vec<(String, Vec<u8>, Option<Rec>)> = vec![];
        let r = self.db.transact(policy, |otx| {
            let mut st = StateTx { store: self, tx: otx, tenant, principal, now: self.now(), effects: vec![] };
            match body(&mut st) {
                Ok(r) => {
                    effects = std::mem::take(&mut st.effects);
                    Ok(r)
                }
                Err(e) => {
                    let m = e.to_string();
                    failed = Some(e);
                    Err(oliviadb_core::Error::Invalid(m))
                }
            }
        });
        let (r, rep) = match r {
            Ok(x) => x,
            Err(e) => return Err(failed.take().unwrap_or_else(|| e.into())),
        };
        if rep.version > 0 {
            for (scope, k, rec) in &effects {
                match rec {
                    Some(rec) => self.index(tenant, scope, k, rec),
                    None => self.unindex(tenant, scope, k),
                }
            }
            self.durable()?;
        }
        Ok((r, rep))
    }

    /// Delete one item (own first, else the tenant's); whether one was deleted.
    pub fn delete(&self, tenant: &str, principal: &str, ns: &[String], key: &str) -> Result<bool> {
        self.admit()?;
        let ks: Vec<Vec<u8>> = Self::scopes(principal).iter().map(|sc| item_key(tenant, sc, ns, key)).collect();
        let mut db = self.db.lock_for_write(&[&ks[0], &ks[1]], WRITE_LOCK_WAIT)?;
        for scope in Self::scopes(principal) {
            let k = item_key(tenant, scope, ns, key);
            if db.get(&k, u64::MAX)?.is_some() {
                db.commit(&[(k.clone(), None)])?;
                drop(db);
                self.unindex(tenant, scope, &k);
                self.durable()?;
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Delete every item under a namespace prefix the principal owns (and the tenant's
    /// when `tenant_too`); the number deleted.
    pub fn delete_prefix(&self, tenant: &str, principal: &str, prefix: &[String], tenant_too: bool) -> Result<usize> {
        self.admit()?;
        let mut n = 0;
        let scopes: Vec<&str> = if tenant_too { vec![principal, TENANT_SCOPE] } else { vec![principal] };
        for scope in scopes {
            let mut p = scope_prefix(tenant, scope);
            p.extend(ns_bytes(prefix));
            let keys: Vec<Vec<u8>> = {
                let db = self.db.lock().unwrap();
                let mut it = db.iter(u64::MAX);
                it.seek(&p)?;
                let mut v = vec![];
                while it.valid() && it.key().starts_with(&p) {
                    v.push(it.key().to_vec());
                    it.next()?;
                }
                v
            };
            if keys.is_empty() {
                continue;
            }
            let mut ops = vec![];
            for k in &keys {
                ops.push((k.clone(), None));
            }
            let refs: Vec<&[u8]> = keys.iter().map(|k| k.as_slice()).collect();
            self.db.lock_for_write(&refs, WRITE_LOCK_WAIT)?.commit(&ops)?;
            for k in &keys {
                self.unindex(tenant, scope, k);
            }
            n += keys.len();
        }
        if n > 0 {
            self.durable()?;
        }
        Ok(n)
    }

    /// A tenant-visible item as this node holds it, newer than what replication lets
    /// readers see included (replication checks: is it here at all?).
    pub fn get_held(&self, tenant: &str, ns: &[String], key: &str) -> Result<Option<Item>> {
        let db = self.db.lock().unwrap();
        let k = item_key(tenant, TENANT_SCOPE, ns, key);
        match db.get(&k, u64::MAX)? {
            Some(v) => {
                let ver = Self::version_of(&db, &k)?;
                Ok(self.item(tenant, &k, &v, ver, self.now()))
            }
            None => Ok(None),
        }
    }

    /// Items of exactly this namespace in key order (or reverse), starting after `after`.
    pub fn list(&self, tenant: &str, principal: &str, ns: &[String], after: Option<&str>, limit: usize, reverse: bool) -> Result<Vec<Item>> {
        let db = self.db.lock().unwrap();
        let now = self.now();
        let mut merged: BTreeMap<String, Item> = BTreeMap::new();
        for scope in Self::scopes(principal) {
            let mut p = scope_prefix(tenant, scope);
            p.extend(ns_bytes(ns));
            p.push(KEY_MARK);
            let mut it = db.iter(Self::read_ts(&db, scope));
            it.seek(&p)?;
            let mut raw = vec![];
            while it.valid() && it.key().starts_with(&p) {
                raw.push((it.key().to_vec(), it.value().to_vec()));
                it.next()?;
            }
            drop(it);
            for (k, v) in raw {
                let ver = Self::version_of(&db, &k)?;
                if let Some(i) = self.item(tenant, &k, &v, ver, now) {
                    merged.entry(i.key.clone()).or_insert(i);
                }
            }
        }
        let mut v: Vec<Item> = merged.into_values().collect();
        if reverse {
            v.reverse();
        }
        if let Some(a) = after {
            v.retain(|i| if reverse { i.key.as_str() < a } else { i.key.as_str() > a });
        }
        v.truncate(limit);
        Ok(v)
    }

    #[allow(clippy::too_many_arguments)]
    /// Namespaces with items, under `prefix` (and ending with `suffix`), cut at
    /// `max_depth` components, sorted, paged.
    pub fn namespaces(
        &self,
        tenant: &str,
        principal: &str,
        prefix: &[String],
        suffix: &[String],
        max_depth: Option<usize>,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<Vec<String>>> {
        let db = self.db.lock().unwrap();
        let mut out = std::collections::BTreeSet::new();
        for scope in Self::scopes(principal) {
            let sp = scope_prefix(tenant, scope);
            let mut p = sp.clone();
            p.extend(ns_bytes(prefix));
            let mut it = db.iter(Self::read_ts(&db, scope));
            it.seek(&p)?;
            while it.valid() && it.key().starts_with(&p) {
                if let Some((mut ns, _)) = split_rest(&it.key()[sp.len()..])
                    && ns.ends_with(suffix)
                {
                    if let Some(d) = max_depth {
                        ns.truncate(d);
                    }
                    out.insert(ns);
                }
                // Skip the rest of this namespace.
                let k = it.key().to_vec();
                let m = k.iter().rposition(|&b| b == KEY_MARK).unwrap_or(k.len());
                match successor(&k[..=m.min(k.len() - 1)]) {
                    Some(s) => it.seek(&s)?,
                    None => break,
                }
            }
        }
        Ok(out.into_iter().skip(offset).take(limit).collect())
    }

    /// Items under a namespace prefix matching the filter; ranked by the query or the
    /// vector when given, else in namespace and key order.
    pub fn search(&self, tenant: &str, principal: &str, s: &Search) -> Result<Vec<Item>> {
        let now = self.now();
        let want = s.limit + s.offset;
        let prefix = ns_bytes(&s.prefix);
        let ranked = s.query.as_deref().is_some_and(|q| !q.trim().is_empty()) || s.vector.is_some();
        let mut cands: Vec<(Vec<u8>, f32)> = vec![];
        if ranked {
            let sp = self.spaces.read().unwrap();
            for scope in Self::scopes(principal) {
                let Some(space) = sp.get(&(tenant.to_string(), scope.to_string())) else { continue };
                let spre = scope_prefix(tenant, scope);
                let inside = |id: u64| space.keys.get(&id).is_some_and(|k| k[spre.len()..].starts_with(&prefix));
                let qv = match (&s.vector, &s.query) {
                    (Some(v), _) => {
                        let mut v = v.clone();
                        unit(&mut v);
                        v
                    }
                    (None, Some(q)) => {
                        let mut v = self.embedder.embed(q);
                        unit(&mut v);
                        v
                    }
                    _ => vec![],
                };
                let n = space.keys.len();
                // Reciprocal rank fusion of BM25 and vectors (vectors only when the
                // caller gives one).
                let mut fused: HashMap<u64, f32> = HashMap::new();
                if s.vector.is_none()
                    && !s.semantic
                    && let Some(q) = &s.query
                {
                    for (r, (id, _)) in space.bm25.search(q, n, inside).into_iter().enumerate() {
                        *fused.entry(id).or_default() += 1.0 / (60.0 + r as f32);
                    }
                }
                let mut by_vec: Vec<(u64, f32)> =
                    space.keys.keys().filter(|&&id| inside(id)).filter_map(|&id| space.vecs.get(id).map(|v| (id, cosine(v, &qv)))).collect();
                by_vec.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
                for (r, (id, sim)) in by_vec.into_iter().enumerate() {
                    let e = fused.entry(id).or_default();
                    if s.vector.is_some() || s.semantic {
                        *e = sim;
                    } else {
                        *e += 1.0 / (60.0 + r as f32);
                    }
                }
                for (id, sc) in fused {
                    cands.push((space.keys[&id].clone(), sc));
                }
            }
            cands.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        } else {
            let db = self.db.lock().unwrap();
            for scope in Self::scopes(principal) {
                let mut p = scope_prefix(tenant, scope);
                p.extend_from_slice(&prefix);
                let mut it = db.iter(Self::read_ts(&db, scope));
                it.seek(&p)?;
                while it.valid() && it.key().starts_with(&p) {
                    cands.push((it.key().to_vec(), 0.0));
                    it.next()?;
                }
            }
        }
        let db = self.db.lock().unwrap();
        let mut out = vec![];
        for (k, sc) in cands {
            if out.len() >= want {
                break;
            }
            let at = Self::owner(&k).map_or(u64::MAX, |(_, scope, _)| Self::read_ts(&db, &scope));
            let Some(raw) = db.get(&k, at)? else { continue };
            let ver = Self::version_of(&db, &k)?;
            if let Some(mut i) = self.item(tenant, &k, &raw, ver, now)
                && matches(&i.value, &s.filter)
            {
                if ranked {
                    i.score = Some(sc);
                }
                out.push(i);
            }
        }
        Ok(out.into_iter().skip(s.offset).collect())
    }
}

/// How long a plain write waits for an item a pessimistic transaction holds.
const WRITE_LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// The items as one attempt of [`StateStore::transact`] sees them.
pub struct StateTx<'s, 'a, 'b> {
    store: &'s StateStore,
    tx: &'b mut OTx<'a>,
    tenant: &'s str,
    principal: &'s str,
    now: u64,
    effects: Vec<(String, Vec<u8>, Option<Rec>)>,
}

impl StateTx<'_, '_, '_> {
    fn version(&mut self, k: &[u8]) -> Result<u64> {
        let mut vk = b"v".to_vec();
        vk.extend_from_slice(k);
        Ok(self.tx.get(&vk)?.map(|b| u64::from_be_bytes(b[..8].try_into().unwrap())).unwrap_or(0))
    }

    fn live(&mut self, k: &[u8]) -> Result<Option<Rec>> {
        let now = self.now;
        Ok(self.tx.get(k)?.and_then(|v| self.store.unseal(self.tenant, k, &v)).filter(|r| r.exp.is_none_or(|e| e > now)))
    }

    /// An item (the principal's own first, else the tenant's).
    pub fn get(&mut self, ns: &[String], key: &str) -> Result<Option<Item>> {
        for scope in StateStore::scopes(self.principal) {
            let k = item_key(self.tenant, scope, ns, key);
            if let Some(raw) = self.tx.get(&k)? {
                let ver = self.version(&k)?;
                if let Some(i) = self.store.item(self.tenant, &k, &raw, ver, self.now) {
                    return Ok(Some(i));
                }
            }
        }
        Ok(None)
    }

    /// Write an item (as [`StateStore::put`]); its new version.
    pub fn put(&mut self, ns: &[String], key: &str, value: Value, opt: &Put) -> Result<u64> {
        ns.iter().try_for_each(|c| check_part(c, "namespace component"))?;
        check_part(key, "key")?;
        let scope = if opt.tenant_visible { TENANT_SCOPE.to_string() } else { self.principal.to_string() };
        let k = item_key(self.tenant, &scope, ns, key);
        let old = self.live(&k)?;
        let last = self.version(&k)?;
        let cur = if old.is_some() { last } else { 0 };
        if let Some(exp) = opt.expected_version
            && exp != cur
        {
            return Err(StateError::Conflict { expected: exp, actual: cur });
        }
        let rec = Rec {
            value,
            created: old.as_ref().map_or(self.now, |o| o.created),
            updated: self.now,
            exp: opt.ttl_ms.map(|t| self.now + t),
            index: opt.index.clone(),
            vector: opt.vector.clone(),
        };
        let sealed = self.store.seal(self.tenant, &k, &rec)?;
        let mut vk = b"v".to_vec();
        vk.extend_from_slice(&k);
        self.tx.put(&k, &sealed);
        self.tx.put(&vk, &(last + 1).to_be_bytes());
        self.effects.push((scope, k, Some(rec)));
        Ok(last + 1)
    }

    /// Delete an item (own first, else the tenant's); whether there was one.
    pub fn delete(&mut self, ns: &[String], key: &str) -> Result<bool> {
        for scope in StateStore::scopes(self.principal) {
            let k = item_key(self.tenant, scope, ns, key);
            if self.tx.get(&k)?.is_some() {
                self.tx.delete(&k);
                self.effects.push((scope.to_string(), k, None));
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// Apply update operations to a document (`state_update`): the body of an optimistic
/// transaction, pure and repeatable. Operations, in order:
/// `{"op": "inc", "path": P, "by": N}` adds N to the number at P (a missing value counts
/// as 0; integers stay exact), `{"op": "set", "path": P, "value": V}`,
/// `{"op": "remove", "path": P}`, `{"op": "merge", "value": {..}}` (top-level fields).
/// P is a JSON pointer (`/a/b`); missing objects on the way are created.
pub fn apply_update(doc: Option<Value>, ops: &[Value]) -> std::result::Result<Value, String> {
    /// The value at `parts`, objects created on the way.
    fn slot<'v>(mut cur: &'v mut Value, parts: &[String], path: &str) -> std::result::Result<&'v mut Value, String> {
        for p in parts {
            if cur.is_null() {
                *cur = json!({});
            }
            let m = cur.as_object_mut().ok_or_else(|| format!("{path}: not an object on the way"))?;
            cur = m.entry(p.clone()).or_insert(Value::Null);
        }
        Ok(cur)
    }
    let mut d = doc.unwrap_or_else(|| json!({}));
    for op in ops {
        let path = op["path"].as_str().unwrap_or("");
        let parts: Vec<String> = path.split('/').skip(1).map(|p| p.replace("~1", "/").replace("~0", "~")).collect();
        match op["op"].as_str() {
            Some("inc") => {
                if parts.is_empty() {
                    return Err("inc needs a path".into());
                }
                let by = &op["by"];
                let t = slot(&mut d, &parts, path)?;
                *t = match (t.clone(), by) {
                    (Value::Null, b) if b.is_number() => b.clone(),
                    (Value::Number(a), Value::Number(b)) => match (a.as_i64(), b.as_i64()) {
                        (Some(x), Some(y)) => json!(x.checked_add(y).ok_or("inc overflows")?),
                        _ => json!(a.as_f64().unwrap_or(0.0) + b.as_f64().unwrap_or(0.0)),
                    },
                    (cur, b) => return Err(format!("inc: {path} holds {cur}, by {b}: numbers only")),
                };
            }
            Some("set") => *slot(&mut d, &parts, path)? = op["value"].clone(),
            Some("remove") => {
                if let Some((last, head)) = parts.split_last() {
                    let mut cur = Some(&mut d);
                    for p in head {
                        cur = cur.and_then(|c| c.get_mut(p));
                    }
                    if let Some(m) = cur.and_then(|c| c.as_object_mut()) {
                        m.remove(last);
                    }
                }
            }
            Some("merge") => {
                let (Some(m), Some(add)) = (d.as_object_mut(), op["value"].as_object()) else {
                    return Err("merge: an object into an object".into());
                };
                for (k, v) in add {
                    m.insert(k.clone(), v.clone());
                }
            }
            o => return Err(format!("unknown op {o:?}: inc, set, remove, merge")),
        }
    }
    Ok(d)
}
