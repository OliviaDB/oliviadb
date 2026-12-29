// SPDX-License-Identifier: Apache-2.0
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
//! * Listings, namespaces and searches are paged: each page carries an opaque cursor
//!   (`next`) that the following request passes as `after`. A cursor is sealed under the
//!   tenant's key with the request it continues (operation, principal, namespace, query),
//!   so it opens only for the same caller and listing; it holds the position reached (a
//!   key, a namespace, a score and a key), so pages read while others write return every
//!   item that stays in place exactly once (spec server-limits.md 9).
//! * Values are sealed (XChaCha20-Poly1305) under a key per tenant held in the key store;
//!   keys of the tree hold the tenant, the scope and the namespace path, never values.
//!   Search structures are derived in memory at open, never stored.

use crate::crypto::{CryptoError, KeyStore, b64url, open_raw, seal_raw, unb64url};
use crate::model::Visibility;
use crate::policy::{Policy, mask_value};
use crate::text::{Bm25, Embedder, TextMasker, VecIndex, apply_mask, cosine, unit};
use oliviadb_core::Db;
use oliviadb_core::clock::Clock;
use oliviadb_core::otx::{OTx, TxDb};
pub use oliviadb_core::otx::{TxPolicy, TxReport};
use oliviadb_core::sync::{MutexExt, RwLockExt};
use oliviadb_core::vfs::OsVfs;
use serde_json::value::RawValue;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, RwLock};

pub(crate) const SEP: u8 = 0x00;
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
/// What the scope of a team's items starts with. Byte 2 starts it, so it is no principal's
/// scope ([`StateStore::validate_identity`] refuses such a principal) and not the tenant's.
pub const TEAM_SCOPE_PREFIX: &str = "\u{2}team:";

/// The scope of the items of team `team`.
pub fn team_scope(team: &str) -> String {
    format!("{TEAM_SCOPE_PREFIX}{team}")
}

/// A scope more than one principal reads: the tenant's or a team's.
fn is_shared_scope(scope: &str) -> bool {
    scope == TENANT_SCOPE || scope.starts_with(TEAM_SCOPE_PREFIX)
}

/// The namespace of the swarm's task claims (`swarm/claims` and everything under it). It is
/// written only by the swarm operations (`StateStore::transact_claims`), never by a plain
/// state write, and read only from the team's and the tenant's scope: a private item of the
/// same name must not shadow the claim.
pub fn is_claims_ns(ns: &[String]) -> bool {
    ns.len() >= 2 && ns[0] == "swarm" && ns[1] == "claims"
}

/// A private item in the claims namespace (written before it was reserved) is not a claim.
fn hide_private_claims(mut p: Page<Item>) -> Page<Item> {
    p.items.retain(|i| !(is_claims_ns(&i.namespace) && i.visibility == "private"));
    p
}

fn claims_refused(ns: &[String]) -> StateError {
    StateError::Forbidden(format!("{}: the namespace swarm/claims is written only by swarm_claim, swarm_heartbeat and swarm_release", ns.join("/")))
}

/// The scopes a caller reads, in the order of precedence: its own, its teams' (sorted,
/// each once), the tenant's (unless `private_only`, which reads the caller's own alone).
fn read_scopes(principal: &str, teams: &[String], private_only: bool) -> Vec<String> {
    let mut v = vec![principal.to_string()];
    if !private_only {
        let mut t: Vec<String> = teams.iter().map(|x| team_scope(x)).collect();
        t.sort();
        t.dedup();
        v.extend(t);
        v.push(TENANT_SCOPE.to_string());
    }
    v
}
/// The namespaces used by the Mem0 facade, including its extra copies of memory text.
pub const MEM0_MEMORIES: [&str; 2] = ["mem0", "memories"];
pub const MEM0_HISTORY: &str = "~history";
pub const MEM0_EVENTS: &str = "~events";
/// Feedback on a memory, under the memory's id.
pub const MEM0_FEEDBACK: &str = "~feedback";

/// The most levels of objects and arrays a value written to agent state may have, a JSON
/// pointer path and the value put at it counted together. A stored record is read with a parser
/// that stops at 128 levels, and the record and the answers around a value take some of them:
/// the limit stays well below, so that whatever is accepted can be read again.
pub const MAX_VALUE_DEPTH: usize = 100;

/// Whether `v` has more than `max` levels of objects and arrays. Without recursion.
fn deeper_than(v: &Value, max: usize) -> bool {
    let mut todo = vec![(v, 0usize)];
    while let Some((v, above)) = todo.pop() {
        let below: Box<dyn Iterator<Item = &Value>> = match v {
            Value::Array(a) => Box::new(a.iter()),
            Value::Object(o) => Box::new(o.values()),
            _ => continue,
        };
        if above >= max {
            return true;
        }
        todo.extend(below.map(|x| (x, above + 1)));
    }
    false
}

fn check_depth(value: &Value, above: usize) -> std::result::Result<(), String> {
    if above > MAX_VALUE_DEPTH || deeper_than(value, MAX_VALUE_DEPTH - above) {
        return Err(nesting_refusal());
    }
    Ok(())
}

/// What a write over [`MAX_VALUE_DEPTH`] is refused with, also a request so deep that the
/// JSON reader stops at its own bound before the document is looked at.
pub fn nesting_refusal() -> String {
    format!("the document would be nested more than {MAX_VALUE_DEPTH} levels deep (objects and arrays, the path and the value together)")
}

/// Whether the JSON reader refused a text only for how deeply it nests.
pub fn over_reader_depth(e: &serde_json::Error) -> bool {
    e.to_string().starts_with("recursion limit exceeded")
}

/// The stored items whose value is nested too deeply to be read (written before
/// [`MAX_VALUE_DEPTH`]), each named for an operator, at most 100: what `check` reports.
pub fn too_deep_items(db: &mut Db, keys: &KeyStore) -> oliviadb_core::Result<Vec<String>> {
    let mut found = vec![];
    let mut it = db.iter(u64::MAX);
    it.seek(b"s")?;
    while it.valid() && it.key().first() == Some(&b's') && found.len() < 100 {
        let k = it.key();
        if let Some((tenant, scope, n)) = StateStore::owner(k)
            && let Ok(plain) = keys.open_for_scan(&format!("state:{tenant}"), it.value(), k)
            && serde_json::from_slice::<Value>(&plain).is_err_and(|e| over_reader_depth(&e))
            && let Some((namespace, key)) = split_rest(&k[n..])
        {
            // A shared item is removed only by the principal that wrote it: name it.
            let scope = match (is_shared_scope(&scope), deep_rec(&plain).ok().and_then(|r| r.owner)) {
                (true, Some(p)) => format!("{scope}, written by principal {p:?}"),
                (true, None) => format!("{scope}, no principal recorded"),
                (false, _) => scope,
            };
            found.push(format!("agent state item {key:?} in namespace {:?} of tenant {tenant:?} ({scope}) is nested too deeply to be read: take it out with state_get (value_text), then delete it or write it again", namespace.join("/")));
        }
        it.next()?;
    }
    Ok(found)
}

/// What a stored item whose value is nested too deeply to be parsed answers in `unreadable`.
pub const TOO_DEEP: &str = "too-deep";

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
    /// "private", "team" or "tenant".
    pub visibility: &'static str,
    /// Search score (search results only).
    pub score: Option<f32>,
    /// The facts and episodes it was derived from (empty: none declared).
    pub derived_from: Vec<u64>,
    /// A value written by an earlier release that is nested too deeply to be read: `value` is
    /// null. The item can be listed, overwritten and deleted.
    pub too_deep: bool,
    /// The stored JSON text of such a value, to take it out; withheld from a masked view.
    pub value_text: Option<String>,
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
        if !self.derived_from.is_empty() {
            v["derived_from"] = json!(self.derived_from);
        }
        if self.too_deep {
            v["unreadable"] = json!(TOO_DEEP);
        }
        if let Some(t) = &self.value_text {
            v["value_text"] = json!(t);
        }
        v
    }
}

/// The longest time to live of a write: 100 years of 365 days (spec server-limits.md 14).
pub const MAX_TTL_MS: u64 = 100 * 365 * 86_400_000;

/// A time to live above [`MAX_TTL_MS`] is refused: added to the clock it could wrap, and the
/// document was expired as it was written.
fn check_ttl(ttl_ms: Option<u64>) -> Result<()> {
    match ttl_ms {
        Some(t) if t > MAX_TTL_MS => Err(StateError::Invalid(format!("ttl_ms: at most {MAX_TTL_MS}"))),
        _ => Ok(()),
    }
}

/// One write of [`StateStore::write_since`], among the writer's own items.
#[derive(Debug, Clone)]
pub enum OwnWrite {
    Put {
        ns: Vec<String>,
        key: String,
        value: Value,
        opt: Put,
    },
    /// Under a key the store picks, as [`StateStore::append`] does (one per namespace).
    Append {
        ns: Vec<String>,
        value: Value,
        opt: Put,
    },
    /// The item must be there.
    Delete {
        ns: Vec<String>,
        key: String,
    },
}

/// What a delete of one key found and did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Deletion {
    /// A live document was deleted.
    pub deleted: bool,
    /// An expired document was removed: a read did not show it, so it does not count as deleted.
    pub expired: bool,
    /// The principal still has its own tenant document under the key.
    pub tenant_remains: bool,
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
    /// Visible to the principals of this team (the writer must be a member: only
    /// [`StateStore::transact_as`] writes team items). Not with `tenant_visible`.
    pub team: Option<String>,
    /// For a tenant- or team-visible item created by this write: any principal of the tenant may
    /// change it, with `expected_version` (compare-and-set). Without it only the principal
    /// that created the item changes or deletes it; the others read it.
    pub shared: bool,
    /// Facts and episodes (ids) this document was derived from, a summary or a plan of them:
    /// when one is superseded, retracted or erased, reads of the document say it is outdated
    /// (`Memory::derived_outdated`; OliviaDB/oliviadb#438). A write replaces the list.
    pub derived_from: Vec<u64>,
}

/// The most items or namespaces one page may ask for (`limit`).
pub const MAX_PAGE: usize = 1000;
/// The keys a long read takes the tree for at a time.
const SCAN_PART: usize = 256;
/// What a walk does after a key.
enum Walk {
    On,
    SkipTo(Vec<u8>),
    Stop,
}
/// The furthest a page may start (`offset`): deeper pages are read with a cursor (`after`).
pub const MAX_OFFSET: usize = 10_000;
/// How a cursor starts: an `after` of `state_list` that starts so is a cursor, any other is
/// the key to list after (the older form).
pub const CURSOR_PREFIX: &str = "~c1.";

/// One page and the cursor of the next (`None`: the listing ended with this page).
#[derive(Debug, Clone, PartialEq)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub next: Option<String>,
    /// Namespaces in which stored vectors were left out of a search by vector: sub-namespaces
    /// whose vectors have another length than the query vector (#549), and any namespace with a
    /// vector longer than a query vector may be (#1200).
    pub skipped_namespaces: Vec<Vec<String>>,
}
/// The most components a search vector may have.
pub const MAX_VECTOR_DIMS: usize = 4096;

/// A page within the bounds (spec server-limits.md 9), or the error naming the bound.
fn page(limit: usize, offset: usize) -> Result<()> {
    if limit == 0 || limit > MAX_PAGE {
        return Err(StateError::Invalid(format!("limit must be 1 to {MAX_PAGE}, got {limit}")));
    }
    if offset > MAX_OFFSET {
        return Err(StateError::Invalid(format!("offset must be at most {MAX_OFFSET} (read deeper pages with the cursor next), got {offset}")));
    }
    Ok(())
}

/// The refusal of a cursor that does not open for this caller and listing.
fn bad_cursor() -> StateError {
    StateError::Invalid("invalid cursor: after must be a next this listing gave this caller".into())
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
    /// Leave out documents scoring below this. The score's scale is the mode's: reciprocal
    /// rank fusion (the sum of 1/(60+rank) over BM25 and vectors; about 0.01 to 0.05) for a
    /// text query, the embedder's cosine (-1 to 1) with `semantic` or a vector.
    pub min_score: Option<f32>,
    /// Only documents that match the query: with a text query, those that share a word with
    /// it (a BM25 hit); with `semantic` or a vector, those with a positive cosine.
    pub only_matches: bool,
    /// Rank a text query by word matching (BM25) only, with no embedder: a score is the BM25
    /// score (0 for a document that shares no word with the query, which `only_matches` leaves
    /// out). Not with `semantic` or a vector.
    pub lexical: bool,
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
    /// Not done, and never will be for this caller: a tenant item another principal owns.
    Forbidden(String),
}

impl std::fmt::Display for StateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StateError::Engine(e) => write!(f, "engine: {e}"),
            StateError::Invalid(m) => write!(f, "{m}"),
            StateError::Conflict { expected, actual } => write!(f, "version conflict: expected_revision {expected}, actual revision {actual}"),
            StateError::Unavailable(m) => {
                if m.contains(oliviadb_core::error::FROZEN) {
                    write!(f, "unavailable: {m}")
                } else {
                    write!(f, "unavailable, retry: {m}")
                }
            }
            StateError::Unconfirmed { version, reason } => write!(f, "{}", crate::memory::unconfirmed_text(*version, reason)),
            StateError::Forbidden(m) => write!(f, "forbidden: {m}"),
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
            // A storage error of a write: the engine froze the node when it failed to append the
            // write to its log, so the write was not applied and is safe to send again once the
            // operator has cleared the cause (the cause is in the text). A sync that fails after
            // the write was logged never reaches here: it is `Unconfirmed`, outcome unknown.
            oliviadb_core::Error::Io(_) => StateError::Unavailable(format!("storage error, the write was not applied: {e}")),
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
    /// The principal that created a tenant-visible item (none: written before items had
    /// owners, which counts as shared).
    #[serde(default)]
    owner: Option<String>,
    /// Any principal of the tenant may change it, with `expected_version`.
    #[serde(default)]
    shared: bool,
    /// The embedder's vector of the item's indexed text, for an embedder whose vectors are
    /// stored (a model; not the built-in hashing embedder, whose vectors cost microseconds):
    /// computed once at the write, used again when the index is built at open. An item
    /// written with another embedder has its vector computed again then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    emb: Option<Emb>,
    /// See [`Put::derived_from`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    derived_from: Vec<u64>,
    /// The text of a stored value too deep to parse ([`StateStore::unseal`]); never written.
    #[serde(skip)]
    deep: Option<String>,
}

/// A record written before [`MAX_VALUE_DEPTH`] whose value the parser refuses: every other
/// member is read as usual and the value is kept as text (serde_json skips a raw value without
/// recursion). `value` keeps only the members a subject erasure looks at.
fn deep_rec(plain: &[u8]) -> std::result::Result<Rec, serde_json::Error> {
    let mut members: BTreeMap<String, Box<RawValue>> = serde_json::from_slice(plain)?;
    let raw = members.insert("value".into(), RawValue::from_string("null".into())?);
    let mut rec: Rec = serde_json::from_slice(&serde_json::to_vec(&members)?)?;
    let text = raw.map(|r| r.get().to_string()).unwrap_or_default();
    if let Ok(top) = serde_json::from_str::<BTreeMap<String, Box<RawValue>>>(&text) {
        let kept = ["user_id", "subject"].iter().filter_map(|k| Some((k.to_string(), serde_json::from_str(top.get(*k)?.get()).ok()?)));
        rec.value = Value::Object(kept.collect());
    }
    rec.deep = Some(text);
    Ok(rec)
}

/// A stored vector: the embedder's model id and the vector (little-endian `f32`s, base64).
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Emb {
    model: String,
    x: String,
}

/// May `principal` change (or, `delete`, delete) the live tenant item `old`? Its owner may;
/// another principal may change a shared item (or one written before items had owners)
/// with `expected_version`, and delete none.
fn may_change(old: &Rec, principal: &str, expected_version: Option<u64>, delete: bool, what: &str) -> Result<()> {
    if old.owner.as_deref() == Some(principal) {
        return Ok(());
    }
    if delete {
        return Err(StateError::Forbidden(format!("the tenant's item {what} was created by another principal; only it deletes the item")));
    }
    if !(old.shared || old.owner.is_none()) {
        return Err(StateError::Forbidden(format!("the tenant's item {what} was created by another principal and is not shared; only it changes the item")));
    }
    if expected_version.is_none() {
        return Err(StateError::Forbidden(format!("the shared item {what} is changed by another principal than its creator only with expected_revision")));
    }
    Ok(())
}

/// Search structures of one (tenant, scope).
#[derive(Default)]
struct Space {
    ids: HashMap<Vec<u8>, u64>,
    keys: HashMap<u64, Vec<u8>>,
    bm25: Bm25,
    vecs: VecIndex,
    /// Per namespace (its bytes in the key), `(total, caller_supplied)` counts of indexed items
    /// holding a vector of each length: a write of another length than the namespace's is
    /// refused before calling the embedder, and a search over a wider prefix skips
    /// sub-namespaces of another vector length (#549).
    dims: HashMap<Vec<u8>, HashMap<usize, (usize, usize)>>,
    /// Indexed item ids whose vector was supplied by the caller (`Rec.vector.is_some()`).
    caller_vecs: HashSet<u64>,
    /// The owner and the expiry of the indexed items that have either.
    held: HashMap<u64, (Option<String>, Option<u64>)>,
}

pub struct StateStore {
    db: TxDb,
    /// The tree's version and sync handles, taken without the tree's lock (group commit).
    sync_pub: Arc<oliviadb_core::syncpub::SyncPub>,
    keys: Arc<KeyStore>,
    /// The erasures of this process, for the writes (memory's too) that waited for a model.
    pub(crate) erasures: crate::erasures::Erasures,
    /// `(tenant, normalized subject name)` pairs whose erasure is currently under way (including
    /// interrupted erasures waiting to finish at startup): no read or write may touch their
    /// state documents until the erasure completes (OliviaDB/oliviadb#1234).
    erasing_subjects: RwLock<HashSet<(String, String)>>,
    erasing_subjects_active: std::sync::atomic::AtomicUsize,
    /// What the open found it cannot read: key files and, without one, a first record.
    unreadable: RwLock<Vec<String>>,
    embedder: Arc<dyn Embedder>,
    clock: Arc<dyn Clock>,
    spaces: crate::lockorder::CountedRw<HashMap<(String, String), Space>>,
    next: Mutex<u64>,
    /// Group commit: the tree does not sync per commit; a write returns after a sync
    /// that covers it, shared with the writers committing meanwhile.
    group: crate::gsync::GroupSync,
    /// Writes that have committed or are about to and are not yet durable: a reader does not
    /// see them until a sync covers them ([`ReadGate`]).
    gate_reads: ReadGate,
    /// Replication (a primary with a standby): writes are admitted by it and wait for the
    /// standby.
    gate: Option<Arc<dyn crate::memory::ReplicationGate>>,
    /// Stored items read by listings ([`StateStore::records_read`]).
    records_read: std::sync::atomic::AtomicU64,
    /// The memory directory whose format mark names what this tree's records need
    /// (`crate::format`); none for a store opened on its own.
    pub(crate) format_dir: Option<std::path::PathBuf>,
}

/// Which versions a reader may see while writes of this store are in flight (issue 297).
///
/// The tree is opened without `sync`: a commit is in the memtable, and visible to a reader of
/// the tree, as soon as it is appended to the log, and is durable only when the group commit
/// that follows it has synced. A reader that saw it could act (answer a client, send an
/// event) on a write a crash then erases and whose writer never got an acknowledgement. A write
/// therefore registers here **before** it commits, with the newest version appended at that
/// moment (its floor), and leaves when it is durable (or has failed). While any write is
/// registered a reader reads at the newest of the oldest registered floor, which no
/// registered write can have a version at or below, so that every version up to it is
/// durable, and the newest version a finished sync covers. The reader waits for nothing: it
/// reads the state before the writes in flight (a writer's own next read is after its
/// acknowledgement, which is after its sync, so it sees its write).
pub(crate) struct ReadGate {
    inflight: Mutex<std::collections::BTreeMap<u64, u64>>,
    next: std::sync::atomic::AtomicU64,
    /// The oldest floor of a write in flight; `u64::MAX` when there is none.
    cap: std::sync::atomic::AtomicU64,
}

pub(crate) struct Ticket<'a> {
    /// Set for a state write ([`StateStore::writing`]): its transaction may hold key locks.
    held: Option<crate::lockorder::Held>,
    gate: &'a ReadGate,
    id: u64,
}

impl Default for ReadGate {
    fn default() -> ReadGate {
        ReadGate { inflight: Mutex::default(), next: Default::default(), cap: std::sync::atomic::AtomicU64::new(u64::MAX) }
    }
}

impl ReadGate {
    pub(crate) fn begin(&self, appended: u64) -> Ticket<'_> {
        let mut m = self.inflight.lock().unwrap_or_else(|e| e.into_inner());
        let id = self.next.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        m.insert(id, appended);
        self.cap.store(m.values().copied().min().unwrap_or(u64::MAX), std::sync::atomic::Ordering::SeqCst);
        Ticket { held: None, gate: self, id }
    }

    /// The oldest floor of a write in flight, `u64::MAX` when none.
    pub(crate) fn cap(&self) -> u64 {
        self.cap.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl Drop for Ticket<'_> {
    fn drop(&mut self) {
        let mut m = self.gate.inflight.lock().unwrap_or_else(|e| e.into_inner());
        m.remove(&self.id);
        self.gate.cap.store(m.values().copied().min().unwrap_or(u64::MAX), std::sync::atomic::Ordering::SeqCst);
    }
}

/// See [`StateStore::deferred`].
pub struct Deferred<'a> {
    store: &'a StateStore,
    /// Commits since the last sync: how many, since when, and the readers held back.
    pending: Option<(u32, std::time::Instant, Ticket<'a>)>,
}

impl Deferred<'_> {
    /// As [`StateStore::native_transact`], but it returns before the commit is durable.
    pub fn transact<R>(&mut self, policy: TxPolicy, body: impl FnMut(&mut OTx) -> oliviadb_core::Result<R>) -> Result<(R, TxReport)> {
        self.store.admit()?;
        let ticket = match self.pending.take() {
            Some(p) => p,
            None => (0, std::time::Instant::now(), self.store.writing()),
        };
        let pending = self.pending.insert(ticket);
        let (r, rep) = self.store.db.transact(policy, body)?;
        if rep.version > 0 {
            pending.0 += 1;
        }
        Ok((r, rep))
    }

    /// The commits not yet synced, and how long the oldest has waited.
    pub fn pending(&self) -> (u32, std::time::Duration) {
        self.pending.as_ref().map_or((0, std::time::Duration::ZERO), |p| (p.0, p.1.elapsed()))
    }

    /// Return once every commit made here is durable (and, with replication, on the standby).
    pub fn sync(&mut self) -> Result<()> {
        if self.pending.as_ref().is_some_and(|p| p.0 > 0) {
            self.store.durable()?;
        }
        self.pending = None;
        Ok(())
    }
}

/// State reads for one caller. A projection applies before selection, scoring and
/// serialization. Trusted engine users can instead call the unprojected store methods.
pub struct StateView<'a> {
    store: &'a StateStore,
    tenant: &'a str,
    principal: &'a str,
    teams: &'a [String],
    private_only: bool,
    projection: Option<Projection<'a>>,
}

/// An item and the cursor position it carries (score bits or scope, stored key).
type Positioned = (Item, u32, Vec<u8>);

struct Projection<'a> {
    policy: &'a Policy,
    masker: Option<&'a dyn TextMasker>,
    key: [u8; 32],
}

impl Projection<'_> {
    fn render(&self, value: &mut Value, history: bool, memory: bool) {
        match value {
            Value::Object(o) => {
                for (field, v) in o {
                    if (history && field == "input" && self.policy.mask_of("memory").is_some())
                        || (memory && field == "structured_attributes" && self.policy.mask_of("created_at").is_some())
                    {
                        *v = json!("[masked]");
                        continue;
                    }
                    self.render(v, false, false);
                    let (name, alias) = match (history, memory, field.as_str()) {
                        (true, _, "old_memory" | "new_memory") => ("memory", field.as_str()),
                        (true, _, "session_id") | (_, true, "run_id") => ("run_id", "session_id"),
                        _ => (field.as_str(), field.as_str()),
                    };
                    if !v.is_null()
                        && let Some(how) = self.policy.mask_of(name).or_else(|| self.policy.mask_of(alias))
                    {
                        *v = json!(mask_value(how, &v.as_str().map_or_else(|| v.to_string(), str::to_owned), &self.key));
                    }
                }
            }
            Value::Array(a) => a.iter_mut().for_each(|v| self.render(v, false, false)),
            Value::String(_) | Value::Number(_) if self.policy.mask_personal_data => {
                let text = value.as_str().map_or_else(|| value.to_string(), str::to_owned);
                let masked = self.masker.map_or_else(|| "[masked]".into(), |m| apply_mask(&text, &m.spans(&text)));
                if masked != text {
                    *value = Value::String(masked);
                }
            }
            _ => {}
        }
    }
}

impl StateView<'_> {
    fn scopes(&self) -> Vec<String> {
        read_scopes(self.principal, self.teams, self.private_only)
    }

    /// Project a value returned by a state write, without rewriting the stored document.
    pub fn render(&self, ns: &[String], value: &mut Value) {
        if let Some(p) = &self.projection {
            let mem0 = ns.get(..MEM0_MEMORIES.len()).is_some_and(|p| p == MEM0_MEMORIES);
            let history = mem0 && ns.len() == 4 && ns[2] == MEM0_HISTORY;
            p.render(value, history, mem0 && ns.len() == 2);
        }
    }

    /// Validate read-dependent operations against the view first, so an increment or a
    /// traversal into a masked field cannot probe the hidden type or value.
    pub fn apply_update(&self, ns: &[String], current: Option<&Item>, ops: &[Value], create_parents: bool) -> Result<Value> {
        if current.is_some_and(|i| i.too_deep) {
            return Err(StateError::Invalid("the stored document is nested too deeply to be changed: write it again or delete it".into()));
        }
        let raw = current.map(|i| &i.value);
        if self.projection.is_some()
            && let Some(raw) = raw
        {
            let mut shown = raw.clone();
            self.render(ns, &mut shown);
            if shown != *raw {
                apply_update_with(Some(shown), ops, create_parents).map_err(StateError::Invalid)?;
            }
        }
        apply_update_with(raw.cloned(), ops, create_parents).map_err(StateError::Invalid)
    }

    fn show(&self, mut item: Item) -> Item {
        if self.projection.is_some() {
            item.value_text = None;
        }
        self.render(&item.namespace, &mut item.value);
        item
    }

    pub fn get(&self, ns: &[String], key: &str) -> Result<Option<Item>> {
        let scopes = self.scopes();
        let scopes: Vec<&str> = scopes.iter().map(String::as_str).collect();
        Ok(self.store.get_in(self.tenant, &scopes, ns, key)?.map(|i| self.show(i)))
    }

    pub fn list_page(&self, ns: &[String], after: Option<&str>, limit: usize, reverse: bool) -> Result<Page<Item>> {
        let mut page = self.store.list_page_in(self.tenant, self.principal, self.teams, self.private_only, ns, after, limit, reverse)?;
        for item in &mut page.items {
            if self.projection.is_some() {
                item.value_text = None;
            }
            self.render(&item.namespace, &mut item.value);
        }
        Ok(page)
    }

    pub fn search_page(&self, s: &Search, after: Option<&str>) -> Result<Page<Item>> {
        Ok(hide_private_claims(self.store.search_in(self, s, after)?))
    }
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

/// The namespace bytes of a stored item key (the part between the scope prefix and the key mark).
fn key_ns(k: &[u8]) -> Option<&[u8]> {
    let (_, _, rest) = StateStore::owner(k)?;
    let rest = k.get(rest..)?;
    let m = rest.iter().position(|&b| b == KEY_MARK)?;
    Some(&rest[..m])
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
/// A vector as text: its `f32`s little-endian, base64 (RFC 4648, with padding).
fn f32s_text(v: &[f32]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let b: Vec<u8> = v.iter().flat_map(|x| x.to_le_bytes()).collect();
    let mut out = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                out.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// The vector of [`f32s_text`]; `None` for text that is not one.
fn f32s_of(s: &str) -> Option<Vec<f32>> {
    let val = |c: u8| -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as u32)
    };
    let s = s.as_bytes();
    if !s.len().is_multiple_of(4) {
        return None;
    }
    let mut b = Vec::with_capacity(s.len() / 4 * 3);
    for q in s.chunks(4) {
        let pad = q.iter().rev().take_while(|&&c| c == b'=').count();
        let mut n = 0u32;
        for &c in &q[..4 - pad] {
            n = n << 6 | val(c)?;
        }
        n <<= 6 * pad as u32;
        b.extend_from_slice(&n.to_be_bytes()[1..4 - pad]);
    }
    if !b.len().is_multiple_of(4) {
        return None;
    }
    Some(b.chunks(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect())
}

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

/// Whether an item's value passes a search filter (the `filter` of [`Search`]), for callers
/// that page through a namespace with `State::list` and filter as they go.
pub fn filter_matches(value: &Value, filter: &BTreeMap<String, Value>) -> bool {
    matches(value, filter)
}

/// The operators of a condition on a field.
const FIELD_OPERATORS: [&str; 12] = ["$eq", "$ne", "$gt", "$gte", "$lt", "$lte", "$in", "$nin", "$exists", "$contains", "$icontains", "$has"];

/// A filter [`matches`] understands: a filter with a mistake in it is refused, never a filter
/// that matches nothing (OliviaDB/oliviadb#928).
fn check_filter<'a>(filter: impl IntoIterator<Item = (&'a String, &'a Value)>) -> std::result::Result<(), String> {
    let object = |v: &Value, what: &str| match v.as_object() {
        Some(o) => check_filter(o),
        None => Err(format!("filter: {what} takes a filter object")),
    };
    for (field, cond) in filter {
        match field.as_str() {
            "$and" | "$or" => {
                let list = cond.as_array().ok_or_else(|| format!("filter: {field} takes a list of filter objects"))?;
                list.iter().try_for_each(|f| object(f, field))?;
                continue;
            }
            "$not" => {
                object(cond, field)?;
                continue;
            }
            f if f.starts_with('$') => return Err(format!("filter: unknown operator `{f}`; the operators over filters are $and, $or, $not")),
            _ => {}
        }
        let Some(ops) = cond.as_object() else { continue };
        // `{}` equals no value and has no operator: it matched every document (OliviaDB/oliviadb#1004).
        if ops.is_empty() {
            return Err(format!("filter: `{field}` has an empty operator object: give operators, or a value to equal"));
        }
        if !ops.keys().any(|k| k.starts_with('$')) {
            continue;
        }
        for (op, x) in ops {
            let (ok, takes) = match op.as_str() {
                "$in" | "$nin" => (x.is_array(), "a list"),
                "$exists" => (x.is_boolean(), "true or false"),
                "$contains" | "$icontains" => (x.is_string(), "a string"),
                "$gt" | "$gte" | "$lt" | "$lte" => (x.is_number() || x.is_string(), "a number or a string"),
                o if FIELD_OPERATORS.contains(&o) => (true, ""),
                o if o.starts_with('$') => {
                    return Err(format!("filter: unknown operator `{o}` on `{field}`; the operators are {}", FIELD_OPERATORS.join(", ")));
                }
                o => return Err(format!("filter: `{field}` mixes operators with the member `{o}`: give operators only, or a value to equal")),
            };
            if !ok {
                return Err(format!("filter: {op} on `{field}` takes {takes}"));
            }
        }
    }
    Ok(())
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
        StateStore::open_on(OsVfs::arc(), dir, keys, embedder, clock)
    }

    /// [`StateStore::open`] on a given file system (the embedded store's unsynced one).
    pub fn open_on(
        vfs: Arc<dyn oliviadb_core::vfs::Vfs>,
        dir: &str,
        keys: Arc<KeyStore>,
        embedder: Arc<dyn Embedder>,
        clock: Arc<dyn Clock>,
    ) -> Result<StateStore> {
        let db = Db::open(vfs, dir, crate::tuning::tree_options(None, true), clock.clone())?;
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
        let sync_pub = db.sync_pub();
        let s = StateStore {
            sync_pub,
            db: TxDb::named(db, "state"),
            keys,
            erasures: Default::default(),
            erasing_subjects: Default::default(),
            erasing_subjects_active: Default::default(),
            embedder,
            clock,
            spaces: crate::lockorder::CountedRw::new(HashMap::new()),
            next: Mutex::new(0),
            group: Default::default(),
            gate_reads: ReadGate::default(),
            gate,
            records_read: Default::default(),
            format_dir: None,
            unreadable: Default::default(),
        };
        s.rebuild()?;
        Ok(s)
    }

    /// The key files and items the open could not read, for the start to report.
    pub fn unreadable(&self) -> Vec<String> {
        self.unreadable.read_ok().clone()
    }

    /// The write freeze of the state tree (native aggregates and agent state), if any: answered
    /// at once, a tree a writer holds right now is not waited for.
    /// How the transactions of the state tree have gone (attempts, pessimistic attempts).
    pub fn tx_stats(&self) -> oliviadb_core::otx::TxStats {
        self.db.tx_stats()
    }

    /// What readers waited for the store's tree's lock, and its long exclusive holds.
    pub fn lock_stats(&self) -> oliviadb_core::lockwatch::LockStats {
        self.db.lock_watch().stats()
    }

    pub fn frozen(&self) -> Option<oliviadb_core::node::Freeze> {
        self.db.try_read().and_then(|db| db.frozen())
    }

    /// [`too_deep_items`] of this store.
    pub fn too_deep_items(&self) -> oliviadb_core::Result<Vec<String>> {
        too_deep_items(&mut self.db.lock_exclusive(), &self.keys)
    }

    /// Run `f` on the store's tree (replication: syncing, history, commit taps, limits).
    #[track_caller]
    pub fn with_tree<R>(&self, f: impl FnOnce(&mut Db) -> R) -> R {
        f(&mut self.db.lock_exclusive())
    }

    /// Register a write that is about to commit (see [`ReadGate`]); keep the ticket until it is
    /// durable.
    fn writing(&self) -> Ticket<'_> {
        self.sync_pub.begin_own();
        let mut t = self.gate_reads.begin(self.sync_pub.appended());
        t.held = Some(crate::lockorder::Held::new());
        t
    }

    /// The newest version a reader may see now: everything while no write of this store is
    /// in flight, else the newest of the oldest floor of a write in flight and what a finished
    /// sync covers (every version up to it is durable). Call it with the tree's lock held, so that
    /// no write commits between this and the read.
    fn readable(&self) -> u64 {
        let cap = self.gate_reads.cap();
        if cap == u64::MAX { u64::MAX } else { cap.max(self.group.synced()) }
    }

    /// Read native data (keys under [`NATIVE`] and the registry): `f` gets the tree and
    /// the version a reader may see (what the standby holds, on a replicated primary).
    pub fn native_read<R>(&self, f: impl FnOnce(&Db, u64) -> R) -> R {
        let db = self.db.read();
        let ts = db.visible_ts().min(db.last_ts()).min(self.readable());
        f(&db, ts)
    }

    /// Write native data as an optimistic transaction (`oliviadb_core::otx`): admitted like
    /// state writes (refused on a node that may not write), durable and replicated when
    /// it returns. A lock timeout or a write freeze is [`StateError::Unavailable`].
    /// A refusal or read-only outcome decided on committed-but-not-yet-durable data waits
    /// until that version is readable (without holding locks); a failed flush returns
    /// [`StateError::Unavailable`] rather than reporting a refusal on data that may not survive.
    #[track_caller]
    pub fn native_transact<R>(&self, policy: TxPolicy, mut body: impl FnMut(&mut OTx) -> oliviadb_core::Result<R>) -> Result<(R, TxReport)> {
        self.admit()?;
        let _writing = self.writing();
        let mut seen_ts = 0u64;
        let res = self.db.transact(policy, |tx| {
            seen_ts = tx.read_ts();
            body(tx)
        });
        match res {
            Ok((r, rep)) => {
                if rep.version > 0 {
                    self.durable()?;
                } else {
                    self.ensure_readable(seen_ts)?;
                }
                Ok((r, rep))
            }
            Err(e) => {
                let err: StateError = e.into();
                if !matches!(err, StateError::Unavailable(_) | StateError::Unconfirmed { .. }) {
                    self.ensure_readable(seen_ts)?;
                }
                Err(err)
            }
        }
    }

    /// [`StateStore::native_read`] at the newest version of the tree, commits still waiting
    /// for their sync included: for a writer of [`Deferred`] transactions to read its own.
    pub fn native_read_latest<R>(&self, f: impl FnOnce(&Db, u64) -> R) -> R {
        let db = self.db.read();
        let ts = db.visible_ts().min(db.last_ts());
        f(&db, ts)
    }

    /// Transactions whose log sync the caller takes in groups, for work that is only
    /// repeated when its tail is lost (building an index). Readers do not see them before
    /// [`Deferred::sync`], or a later sync of another writer, covers them.
    pub fn deferred(&self) -> Deferred<'_> {
        Deferred { store: self, pending: None }
    }

    /// Refuse writes this node may not take now.
    fn admit(&self) -> Result<()> {
        match &self.gate {
            Some(g) => g.admit().map_err(StateError::Unavailable),
            None => Ok(()),
        }
    }

    /// The versions one long read reads its scopes at, all taken at one moment: what is
    /// committed afterwards is not part of the answer, however long the read goes on.
    fn moment<S: AsRef<str>>(&self, scopes: &[S]) -> Vec<u64> {
        let db = self.db.read();
        scopes.iter().map(|s| self.read_ts(&db, s.as_ref()).min(db.last_ts())).collect()
    }

    /// The tree for the next part of a long read at version `at`. Writers get in between the
    /// parts, so the versions could have been released meanwhile (a window is at least a
    /// day): then the read is refused rather than answered from less.
    fn part(&self, at: u64) -> Result<std::sync::RwLockReadGuard<'_, Db>> {
        let db = self.db.read();
        if at < db.gc_watermark() {
            return Err(StateError::Unavailable("the versions this read began with were released: ask again".into()));
        }
        Ok(db)
    }

    /// Walk the keys with `prefix` from `from` as they were at version `at`, holding the tree
    /// for [`SCAN_PART`] keys at a time.
    fn walk(&self, at: u64, prefix: &[u8], mut from: Vec<u8>, mut each: impl FnMut(&Db, &[u8], &[u8]) -> Result<Walk>) -> Result<()> {
        loop {
            let db = self.part(at)?;
            let mut it = db.iter(at);
            it.seek(&from)?;
            let mut taken = 0;
            while it.valid() && it.key().starts_with(prefix) {
                if taken == SCAN_PART {
                    break;
                }
                taken += 1;
                match each(&db, it.key(), it.value())? {
                    Walk::On => it.next()?,
                    Walk::SkipTo(k) => it.seek(&k)?,
                    Walk::Stop => return Ok(()),
                }
            }
            if !(it.valid() && it.key().starts_with(prefix)) {
                return Ok(());
            }
            from = it.key().to_vec();
        }
    }

    /// The version a reader reads a scope at: the tenant's items as far as they are
    /// replicated (the tree's visible limit, set by replication), the principal's own
    /// items at once.
    fn read_ts(&self, db: &Db, scope: &str) -> u64 {
        (if is_shared_scope(scope) { db.visible_ts() } else { u64::MAX }).min(self.readable())
    }

    /// Wait until what this write committed (nothing: every commit so far) is synced (group
    /// commit) and, with replication, on the standby.
    /// It runs after the caller's commit: a failure is [`StateError::Unconfirmed`].
    fn durable(&self) -> Result<()> {
        self.wait_durable(self.sync_pub.own().unwrap_or_else(|| self.sync_pub.appended()), true)
    }

    /// Wait until commits up to `ts` are synced (group commit) and, with replication, on the
    /// standby, without holding the tree lock. When `committed` is true, the caller's own write
    /// is in `ts` so a failure is [`StateError::Unconfirmed`]; when false, the caller wrote
    /// nothing and is waiting before returning a refusal decided on `ts`, so a failure is
    /// [`StateError::Unavailable`] (write not applied, never a conflict on data that may not
    /// survive).
    fn wait_durable(&self, ts: u64, committed: bool) -> Result<()> {
        // Nothing above the newest version in the log can be synced or shipped: the tree's
        // clock may be ahead of it (`Db::observe_version`), and everything read is at or
        // below it.
        let ts = ts.min(self.sync_pub.appended());
        let fail = |reason: String| {
            if committed {
                StateError::Unconfirmed { version: ts, reason }
            } else {
                StateError::Unavailable(format!("storage error, the write was not applied: {reason}"))
            }
        };
        self.group.wait_pub_to(&self.sync_pub, ts, || self.db.lock_exclusive().sync_log()).map_err(|e| fail(e.to_string()))?;
        if let Some(g) = &self.gate {
            let _phase = oliviadb_observe::phase(oliviadb_observe::Phase::Replication);
            g.wait_state_replicated(ts).map_err(fail)?;
        }
        Ok(())
    }

    /// Wait (without holding the tree lock) until `seen_ts` is readable by subsequent reads of
    /// this store, if it is newer than what readers currently see.
    fn ensure_readable(&self, seen_ts: u64) -> Result<()> {
        if seen_ts == 0 {
            return Ok(());
        }
        let readable = {
            let db = self.db.read();
            db.visible_ts().min(self.readable())
        };
        if seen_ts > readable {
            self.wait_durable(seen_ts, false)?;
        }
        Ok(())
    }

    /// Return once every commit so far is durable, as a write does before it answers; else
    /// [`StateError::Unconfirmed`]. For an answer that says an earlier write is done.
    pub fn confirm_writes(&self) -> Result<()> {
        self.durable()
    }

    /// Log syncs so far (group commit diagnostics).
    pub fn syncs(&self) -> u64 {
        self.group.syncs()
    }

    fn now(&self) -> u64 {
        self.clock.now_millis()
    }

    fn tenant_key(&self, tenant: &str) -> Result<[u8; 32]> {
        // A key file that cannot be written (a full disk) leaves the write undone: the caller may
        // send it again (503 retryable), as for the other writes of a write freeze.
        self.keys.kek(&format!("state:{tenant}"), true).map_err(|e| match e {
            CryptoError::Io(_) => StateError::Unavailable(format!("{e}; the write was not applied")),
            _ => StateError::Invalid(format!("key store: {e}")),
        })
    }

    /// Reject caller identifiers that could overlap another scope's storage prefix.
    pub fn validate_identity(tenant: &str, principal: &str) -> Result<()> {
        check_part(tenant, "tenant")?;
        check_part(principal, "principal")?;
        if principal == TENANT_SCOPE || principal.starts_with('\u{2}') {
            return Err(StateError::Invalid("principal is reserved for tenant or team state".into()));
        }
        Ok(())
    }

    /// A team name that may name a scope.
    pub fn validate_team(team: &str) -> Result<()> {
        check_part(team, "team")
    }

    pub(crate) fn view<'a>(
        &'a self,
        tenant: &'a str,
        principal: &'a str,
        policy: &'a Policy,
        masker: Option<&'a dyn TextMasker>,
        teams: &'a [String],
        private_only: bool,
    ) -> Result<StateView<'a>> {
        let projection =
            if policy.mask_personal_data || !policy.masks.is_empty() { Some(Projection { policy, masker, key: self.tenant_key(tenant)? }) } else { None };
        Ok(StateView { store: self, tenant, principal, teams, private_only, projection })
    }

    fn seal(&self, tenant: &str, k: &[u8], r: &Rec) -> Result<Vec<u8>> {
        Ok(seal_raw(&self.tenant_key(tenant)?, &serde_json::to_vec(r).unwrap(), k))
    }

    /// A stored item. One that cannot be read (its tenant's key lost or damaged, the record
    /// damaged) is an error: left out it would read as absent, and a write would replace it.
    fn unseal(&self, tenant: &str, k: &[u8], v: &[u8]) -> Result<Rec> {
        let unreadable = |why: String| StateError::Engine(oliviadb_core::Error::Corruption(format!("state item of tenant {tenant}: {why}")));
        let key = self.keys.kek(&format!("state:{tenant}"), false).map_err(|e| unreadable(e.to_string()))?;
        let plain = open_raw(&key, v, k).map_err(|e| unreadable(e.to_string()))?;
        match serde_json::from_slice(&plain) {
            Err(e) if over_reader_depth(&e) => deep_rec(&plain),
            r => r,
        }
        .map_err(|e| unreadable(e.to_string()))
    }

    /// What a cursor is bound to: the operation, the tenant and principal, and the request
    /// it continues. It is the cursor's associated data, never stored in it.
    fn cursor_ad(tenant: &str, principal: &str, op: &str, request: &Value) -> Vec<u8> {
        format!("state-cursor\0{op}\0{tenant}\0{principal}\0{request}").into_bytes()
    }

    /// A cursor holding `pos`, sealed under the tenant's key.
    fn seal_cursor(&self, tenant: &str, principal: &str, op: &str, request: &Value, pos: &Value) -> Result<String> {
        let ad = Self::cursor_ad(tenant, principal, op, request);
        Ok(format!("{CURSOR_PREFIX}{}", b64url(&seal_raw(&self.tenant_key(tenant)?, pos.to_string().as_bytes(), &ad))))
    }

    /// The position of a cursor, or the refusal of one this caller and listing did not get
    /// (forged, changed, another tenant's, principal's, listing's or operation's).
    fn open_cursor(&self, tenant: &str, principal: &str, op: &str, request: &Value, c: &str) -> Result<Value> {
        let b = c.strip_prefix(CURSOR_PREFIX).and_then(unb64url).ok_or_else(bad_cursor)?;
        let plain = open_raw(&self.tenant_key(tenant)?, &b, &Self::cursor_ad(tenant, principal, op, request)).map_err(|_| bad_cursor())?;
        serde_json::from_slice(&plain).map_err(|_| bad_cursor())
    }

    /// (tenant, scope) of a stored key.
    fn owner(k: &[u8]) -> Option<(String, String, usize)> {
        let t_end = k[1..].iter().position(|&b| b == SEP)? + 1;
        let s_end = t_end + 1 + k[t_end + 1..].iter().position(|&b| b == SEP)?;
        Some((String::from_utf8_lossy(&k[1..t_end]).into_owned(), String::from_utf8_lossy(&k[t_end + 1..s_end]).into_owned(), s_end + 1))
    }

    fn rebuild(&self) -> Result<()> {
        let db = self.db.read();
        let mut it = db.iter(u64::MAX);
        it.seek(b"s")?;
        let mut all = vec![];
        while it.valid() && it.key().first() == Some(&b's') {
            all.push((it.key().to_vec(), it.value().to_vec()));
            it.next()?;
        }
        drop(it);
        drop(db);
        let mut recs = vec![];
        let (mut tenants, mut unreadable) = (HashSet::new(), vec![]);
        for (k, v) in all {
            let Some((tenant, scope, _)) = Self::owner(&k) else { continue };
            if !tenants.contains(&tenant) {
                unreadable.extend(self.keys.expect(&format!("state:{tenant}")));
                tenants.insert(tenant.clone());
            }
            match self.unseal(&tenant, &k, &v) {
                Ok(r) => recs.push((tenant, scope, k, r)),
                Err(e) if unreadable.is_empty() => unreadable.push(e.to_string()),
                Err(_) => {}
            }
        }
        *self.unreadable.write_ok() = unreadable;
        // Items without a vector of this embedder (written before vectors were kept, or with
        // another embedder) get theirs computed, 256 texts to a batch: an embedder that is a
        // service and fails stops the open, naming it.
        for chunk in recs.chunks(256) {
            let need: Vec<usize> = (0..chunk.len())
                .filter(|&i| {
                    let r = &chunk[i].3;
                    self.embedder.stored() && r.vector.is_none() && !r.index.as_ref().is_some_and(|f| f.is_empty()) && self.stored_vector(r).is_none()
                })
                .collect();
            let texts: Vec<String> = need.iter().map(|&i| text_of(&chunk[i].3.value, &chunk[i].3.index)).collect();
            let mut got: HashMap<usize, Vec<f32>> = HashMap::new();
            let nonempty: Vec<usize> = (0..texts.len()).filter(|&j| !texts[j].trim().is_empty()).collect();
            if !nonempty.is_empty() {
                let refs: Vec<&str> = nonempty.iter().map(|&j| texts[j].as_str()).collect();
                let e = &self.embedder;
                let vs = e.try_embed_batch(&refs).map_err(|x| StateError::Unavailable(format!("agent state index: the embedder {}: {x}", e.model_id())))?;
                if vs.len() != refs.len() || vs.iter().any(|v| v.len() != e.dims()) {
                    return Err(StateError::Unavailable(format!(
                        "agent state index: the embedder {} did not return {} vectors of {} dimensions",
                        e.model_id(),
                        refs.len(),
                        e.dims()
                    )));
                }
                for (j, v) in nonempty.iter().zip(vs) {
                    got.insert(need[*j], v);
                }
            }
            for (i, (tenant, scope, k, r)) in chunk.iter().enumerate() {
                let v = match (&r.vector, self.stored_vector(r)) {
                    (Some(v), _) => Some(v.clone()),
                    (None, Some(v)) => Some(v),
                    (None, None) if need.contains(&i) => Some(got.remove(&i).unwrap_or_else(|| vec![0.0; self.embedder.dims()])),
                    (None, None) => None,
                };
                self.index_with(tenant, scope, k, r, v);
            }
        }
        Ok(())
    }

    fn index(&self, tenant: &str, scope: &str, k: &[u8], r: &Rec) {
        let v = match (&r.vector, self.stored_vector(r)) {
            (Some(v), _) => Some(v.clone()),
            (None, Some(v)) => Some(v),
            (None, None) => None,
        };
        self.index_with(tenant, scope, k, r, v)
    }

    /// The vector `r` carries for this store's embedder (none: computed from its text).
    fn stored_vector(&self, r: &Rec) -> Option<Vec<f32>> {
        let e = r.emb.as_ref().filter(|e| e.model == self.embedder.model_id())?;
        let v = f32s_of(&e.x)?;
        (v.len() == self.embedder.dims()).then_some(v)
    }

    /// The vector an item written now stores ([`Rec::emb`]): for an embedder whose vectors
    /// are stored, of the item's indexed text, unless the write gives its own vector or
    /// indexes no field.
    fn emb_for(&self, value: &Value, opt: &Put) -> Result<Option<Emb>> {
        if opt.vector.is_some() || opt.index.as_ref().is_some_and(|f| f.is_empty()) || !self.embedder.stored() {
            return Ok(None);
        }
        let v = self.embed_text(&text_of(value, &opt.index))?;
        Ok(Some(Emb { model: self.embedder.model_id().to_string(), x: f32s_text(&v) }))
    }

    /// The embedder's vector of `text`; an embedder that fails (a service) refuses as
    /// unavailable, retry.
    fn embed_text(&self, text: &str) -> Result<Vec<f32>> {
        let _phase = oliviadb_observe::phase(oliviadb_observe::Phase::Embed);
        let e = &self.embedder;
        if text.trim().is_empty() {
            return Ok(vec![0.0; e.dims()]);
        }
        let v = e.try_embed(text).map_err(|x| StateError::Unavailable(format!("the embedder {}: {x}", e.model_id())))?;
        if v.len() != e.dims() {
            return Err(StateError::Unavailable(format!("the embedder {} returned a vector of {} dimensions, not {}", e.model_id(), v.len(), e.dims())));
        }
        Ok(v)
    }

    fn index_with(&self, tenant: &str, scope: &str, k: &[u8], r: &Rec, vector: Option<Vec<f32>>) {
        // The work that needs no lock (splitting the text into terms, the embedding, the unit
        // vector) is done before the space's write lock is taken: every write of a tenant
        // and scope passes through it, and a hot counter's writers queued behind each
        // other's embedding.
        let prepared = if r.index.as_ref().is_some_and(|f| f.is_empty()) {
            None
        } else {
            let text = text_of(&r.value, &r.index);
            let terms = crate::text::terms(&text);
            let mut v = vector.unwrap_or_else(|| {
                let _phase = oliviadb_observe::phase(oliviadb_observe::Phase::Embed);
                self.embedder.embed(&text)
            });
            unit(&mut v);
            Some((terms, v))
        };
        let mut sp = self.spaces.write_ok();
        let s = sp.entry((tenant.to_string(), scope.to_string())).or_default();
        if let Some(id) = s.ids.remove(k) {
            Self::remove_index(s, id);
        }
        let Some((terms, v)) = prepared else { return };
        let mut n = self.next.lock_ok();
        *n += 1;
        let id = *n;
        {
            let _phase = oliviadb_observe::phase(oliviadb_observe::Phase::Bm25Index);
            s.bm25.add_terms(id, terms);
        }
        {
            let _phase = oliviadb_observe::phase(oliviadb_observe::Phase::VectorIndex);
            let is_caller = r.vector.is_some();
            if let Some(ns) = key_ns(k) {
                let entry = s.dims.entry(ns.to_vec()).or_default().entry(v.len()).or_default();
                entry.0 += 1;
                if is_caller {
                    entry.1 += 1;
                }
            }
            if is_caller {
                s.caller_vecs.insert(id);
            }
            s.vecs.add(id, v);
        }
        if r.owner.is_some() || r.exp.is_some() {
            s.held.insert(id, (r.owner.clone(), r.exp));
        }
        s.ids.insert(k.to_vec(), id);
        s.keys.insert(id, k.to_vec());
    }

    fn remove_index(s: &mut Space, id: u64) {
        let removed = s.keys.remove(&id);
        {
            let _phase = oliviadb_observe::phase(oliviadb_observe::Phase::Bm25Index);
            s.bm25.remove(id);
        }
        let _phase = oliviadb_observe::phase(oliviadb_observe::Phase::VectorIndex);
        let was_caller = s.caller_vecs.remove(&id);
        s.held.remove(&id);
        if let (Some(len), Some(ns)) = (s.vecs.get(id).map(<[f32]>::len), removed.as_deref().and_then(key_ns).map(<[u8]>::to_vec))
            && let Some(m) = s.dims.get_mut(&ns)
        {
            if let Some(c) = m.get_mut(&len) {
                c.0 -= 1;
                if was_caller {
                    c.1 = c.1.saturating_sub(1);
                }
                if c.0 == 0 {
                    m.remove(&len);
                }
            }
            if m.is_empty() {
                s.dims.remove(&ns);
            }
        }
        s.vecs.remove(id);
    }

    /// Refuse a vector of `len` components for the item `k` when the other items of its
    /// namespace hold vectors of another length (an overwrite of the item itself does not
    /// count): cosine is defined between vectors of one length, and a score between others
    /// is meaningless (#549).
    fn check_vector_len(&self, tenant: &str, scope: &str, k: &[u8], len: usize, caller_supplied: bool) -> Result<()> {
        let sp = self.spaces.read_ok();
        let Some(space) = sp.get(&(tenant.to_string(), scope.to_string())) else { return Ok(()) };
        let Some(m) = key_ns(k).and_then(|ns| space.dims.get(ns)) else { return Ok(()) };
        let own_id = space.ids.get(k).copied();
        let own = own_id.and_then(|id| space.vecs.get(id)).map(<[f32]>::len);
        let own_caller = own_id.is_some_and(|id| space.caller_vecs.contains(&id));
        let now = self.now();
        let ns = key_ns(k);
        for (&l, &(c, caller_c)) in m {
            let mut others = c - usize::from(own == Some(l));
            if others > 0 && l != len {
                let mut other_caller = caller_c.saturating_sub(usize::from(own == Some(l) && own_caller));
                // An expired item no longer counts, whether or not it has left the index.
                let gone = |id: &u64, e: Option<u64>| {
                    e.is_some_and(|e| e <= now)
                        && Some(*id) != own_id
                        && space.vecs.get(*id).map(<[f32]>::len) == Some(l)
                        && space.keys.get(id).and_then(|k| key_ns(k)) == ns
                };
                for (id, _) in space.held.iter().filter(|(id, (_, e))| gone(id, *e)) {
                    others -= 1;
                    other_caller -= usize::from(space.caller_vecs.contains(id));
                }
                if others == 0 {
                    continue;
                }
                let msg = if !caller_supplied && other_caller > 0 {
                    format!(
                        "this write would be embedded to {}, but this namespace holds vectors the caller supplied ({}; all vectors of a namespace have one length; pass a {l}-component vector, set index: false, or write to another namespace)",
                        components(len),
                        components(l)
                    )
                } else {
                    format!(
                        "the vector has {}, but the vectors already in this namespace have {} (all vectors of a namespace have one length; write the new ones to another namespace)",
                        components(len),
                        components(l)
                    )
                };
                return Err(StateError::Invalid(msg));
            }
        }
        Ok(())
    }

    /// The components of the vector an item written with `opt` will be indexed with.
    fn vector_len(&self, value: &Value, opt: &Put) -> Option<usize> {
        if opt.index.as_ref().is_some_and(|f| f.is_empty()) {
            return None;
        }
        match &opt.vector {
            Some(v) => Some(v.len()),
            None if text_of(value, &opt.index).trim().is_empty() => None,
            None => Some(self.embedder.dims()),
        }
    }

    fn unindex(&self, tenant: &str, scope: &str, k: &[u8]) {
        let mut sp = self.spaces.write_ok();
        if let Some(s) = sp.get_mut(&(tenant.to_string(), scope.to_string()))
            && let Some(id) = s.ids.remove(k)
        {
            Self::remove_index(s, id);
        }
    }

    fn scopes(principal: &str) -> [&str; 2] {
        [principal, TENANT_SCOPE]
    }

    fn item(&self, tenant: &str, k: &[u8], raw: &[u8], version: u64, now: u64) -> Result<Option<Item>> {
        Ok(Self::item_from_rec(k, self.unseal(tenant, k, raw)?, version, now))
    }

    fn item_from_rec(k: &[u8], r: Rec, version: u64, now: u64) -> Option<Item> {
        if r.exp.is_some_and(|e| e <= now) {
            return None;
        }
        let (_, scope, n) = Self::owner(k)?;
        let (namespace, key) = split_rest(&k[n..])?;
        Some(Item {
            namespace,
            key,
            too_deep: r.deep.is_some(),
            value: if r.deep.is_some() { Value::Null } else { r.value },
            value_text: r.deep,
            version,
            created_ms: r.created,
            updated_ms: r.updated,
            expires_ms: r.exp,
            visibility: if scope == TENANT_SCOPE {
                "tenant"
            } else if scope.starts_with(TEAM_SCOPE_PREFIX) {
                "team"
            } else {
                "private"
            },
            score: None,
            derived_from: r.derived_from,
        })
    }

    /// The version of a stored item: a counter of its writes (1, 2, ...), kept in a parallel
    /// record "v" + key that outlives a delete, so a re-created item never reuses a version
    /// a stale writer could hold. Small numbers on purpose: clients in languages whose
    /// numbers are doubles (JavaScript) must compare them exactly.
    fn version_of(db: &Db, k: &[u8]) -> Result<u64> {
        Self::version_at(db, k, u64::MAX)
    }

    /// The version the item had at `ts`: a read that shows a value as of `ts` (what a reader may
    /// see while a write is in flight, [`Self::readable`]) shows the version of that value, never
    /// that of a newer one, or a compare-and-set on the pair would write over a change it never saw.
    fn version_at(db: &Db, k: &[u8], ts: u64) -> Result<u64> {
        let mut vk = b"v".to_vec();
        vk.extend_from_slice(k);
        Ok(db.get(&vk, ts)?.map(|b| u64::from_be_bytes(b[..8].try_into().unwrap())).unwrap_or(0))
    }

    /// Write an item; returns its new version.
    /// [`crate::format::require_recorded`] of this tree.
    pub(crate) fn require_recorded(&self, dir: &std::path::Path) -> std::result::Result<(), String> {
        crate::format::require_recorded(dir, &self.db.read())
    }

    /// Before a document with `derived_from` is written: the directory's mark names the
    /// feature. Gives the key of the record that goes into the same commit.
    fn mark_links(&self, derived_from: &[u64]) -> Result<Option<Vec<u8>>> {
        if derived_from.is_empty() {
            return Ok(None);
        }
        if let Some(dir) = &self.format_dir {
            crate::format::require(dir, crate::format::LINKS).map_err(StateError::Unavailable)?;
        }
        Ok(Some(crate::format::record_key(crate::format::LINKS)))
    }

    pub fn put(&self, tenant: &str, principal: &str, ns: &[String], key: &str, value: Value, opt: &Put) -> Result<u64> {
        check_depth(&value, 0).map_err(StateError::Invalid)?;
        self.admit()?;
        ns.iter().try_for_each(|c| check_part(c, "namespace component"))?;
        check_part(key, "key")?;
        check_part(tenant, "tenant")?;
        check_ttl(opt.ttl_ms)?;
        if is_claims_ns(ns) {
            return Err(claims_refused(ns));
        }
        if self.touches_erasing_subject(tenant, ns, &value) {
            return Err(StateError::Unavailable(crate::memory::ERASURE_RUNS.into()));
        }
        if opt.team.is_some() {
            return Err(StateError::Invalid("a team item is written in a transaction of a caller with teams (transact_as)".into()));
        }
        let scope = if opt.tenant_visible { TENANT_SCOPE } else { principal };
        let k = item_key(tenant, scope, ns, key);
        // Check namespace vector length BEFORE calling an external embedder so a mismatched
        // namespace never spends embedding requests (#549).
        if let Some(len) = self.vector_len(&value, opt) {
            self.check_vector_len(tenant, scope, &k, len, opt.vector.is_some())?;
        }
        // The vector before any lock (an embedder that is a service answers in its time).
        let mark = self.erasures.mark(tenant);
        let emb = self.emb_for(&value, opt)?;
        let _writing = self.writing();
        let _commits = emb.is_some().then(|| self.erasures.committing());
        let links = self.mark_links(&opt.derived_from)?;
        let mut vk = b"v".to_vec();
        vk.extend_from_slice(&k);
        // Wait for a transaction that holds the item (pessimistic, docs/agent-memory.md).
        let mut db = self.db.lock_for_write(&[&k, &vk], WRITE_LOCK_WAIT)?;
        // Again under the lock: an erasure that began meanwhile looks for documents after it.
        if self.touches_erasing_subject(tenant, ns, &value) {
            return Err(StateError::Unavailable(crate::memory::ERASURE_RUNS.into()));
        }
        if emb.is_some() && self.erasures.since(tenant, mark) {
            return Err(StateError::Invalid(crate::WAITED_ACROSS_AN_ERASURE.into()));
        }
        let now = self.now();
        let old = db.get(&k, u64::MAX)?.map(|v| self.unseal(tenant, &k, &v)).transpose()?.filter(|r| r.exp.is_none_or(|e| e > now));
        let last = Self::version_of(&db, &k)?;
        let cur = if old.is_some() { last } else { 0 };
        if let Some(exp) = opt.expected_version
            && exp != cur
        {
            let seen_ts = db.last_ts();
            let read_ts = self.read_ts(&db, scope);
            drop(db);
            if seen_ts > read_ts {
                self.wait_durable(seen_ts, false)?;
            }
            return Err(StateError::Conflict { expected: exp, actual: cur });
        }
        let (owner, shared) = match Self::owner_of(old.as_ref(), opt, principal, ns, key) {
            Ok(v) => v,
            Err(e) => {
                let seen_ts = db.last_ts();
                let read_ts = self.read_ts(&db, scope);
                drop(db);
                if seen_ts > read_ts {
                    self.wait_durable(seen_ts, false)?;
                }
                return Err(e);
            }
        };
        if let Some(len) = self.vector_len(&value, opt)
            && let Err(e) = self.check_vector_len(tenant, scope, &k, len, opt.vector.is_some())
        {
            let seen_ts = db.last_ts();
            let read_ts = self.read_ts(&db, scope);
            drop(db);
            if seen_ts > read_ts {
                self.wait_durable(seen_ts, false)?;
            }
            return Err(e);
        }
        let rec = Rec {
            value,
            created: old.as_ref().map_or(now, |o| o.created),
            updated: now,
            exp: opt.ttl_ms.map(|t| now.saturating_add(t)),
            index: opt.index.clone(),
            vector: opt.vector.clone(),
            owner,
            shared,
            emb,
            derived_from: opt.derived_from.clone(),
            deep: None,
        };
        let sealed = self.seal(tenant, &k, &rec)?;
        let ver = last + 1;
        let mut ops = vec![(k.clone(), Some(sealed)), (vk, Some(ver.to_be_bytes().to_vec()))];
        if let Some(mark) = links
            && db.get(&mark, u64::MAX)?.is_none()
        {
            ops.push((mark, Some(b"1".to_vec())));
        }
        db.commit(&ops)?;
        drop(db);
        self.index(tenant, scope, &k, &rec);
        self.durable()?;
        Ok(ver)
    }

    /// The owner and sharing of an item a write leaves: a private item has none; a new
    /// tenant item is the writer's, shared when the write says so; an existing one keeps
    /// its owner, and the writer must be allowed to change it ([`may_change`]); its owner
    /// may change whether it is shared.
    fn owner_of(old: Option<&Rec>, opt: &Put, principal: &str, ns: &[String], key: &str) -> Result<(Option<String>, bool)> {
        if !(opt.tenant_visible || opt.team.is_some()) {
            return Ok((None, false));
        }
        match old {
            None => Ok((Some(principal.to_string()), opt.shared)),
            Some(o) => {
                may_change(o, principal, opt.expected_version, false, &format!("{}/{key}", ns.join("/")))?;
                let mine = o.owner.as_deref() == Some(principal);
                Ok((o.owner.clone(), if mine { opt.shared } else { o.shared }))
            }
        }
    }

    /// Add an item under a fresh key greater than every key the namespace has (a
    /// zero-padded decimal); returns (key, version).
    pub fn append(&self, tenant: &str, principal: &str, ns: &[String], value: Value, opt: &Put) -> Result<(String, u64)> {
        self.append_in(tenant, principal, ns, value, opt, false)
    }

    pub fn append_private(&self, tenant: &str, principal: &str, ns: &[String], value: Value, opt: &Put) -> Result<(String, u64)> {
        self.append_in(tenant, principal, ns, value, opt, true)
    }

    fn append_in(&self, tenant: &str, principal: &str, ns: &[String], value: Value, opt: &Put, private_only: bool) -> Result<(String, u64)> {
        let scopes = Self::scopes(principal);
        // The server picks the key, so two appends that pick the same one are not a
        // conflict the caller can do anything about: the loser looks again at the end of
        // the namespace and takes the next key. Appends commute (agent-state.md).
        let mut attempts = 0u32;
        loop {
            let last = self.list_n(tenant, &scopes[..if private_only { 1 } else { 2 }], ns, None, 1, true)?;
            let floor = last.first().and_then(|i| i.key.parse::<u64>().ok()).map_or(0, |n| n + 1);
            let n = floor.max(self.now() * 1000);
            let key = format!("{n:020}");
            match self.put(tenant, principal, ns, &key, value.clone(), &Put { expected_version: Some(0), ..opt.clone() }) {
                Ok(v) => return Ok((key, v)),
                Err(StateError::Conflict { expected: 0, .. }) if attempts < 1000 => {
                    attempts += 1;
                    if attempts > 8 {
                        std::thread::yield_now();
                    }
                }
                Err(e) => return Err(e),
            }
        }
    }

    /// Write several items of one namespace as one transaction: all are stored or none (#550). An
    /// item with a key is written as [`StateStore::put`] writes it; one without is appended as
    /// [`StateStore::append`] does, under a fresh key greater than every key of the namespace and
    /// than the keys the earlier items of the call got. Returns each item's (key, version) in the
    /// order given. `private_only`: the append looks at the caller's own items alone.
    pub fn put_many(
        &self,
        tenant: &str,
        principal: &str,
        ns: &[String],
        items: &[(Option<String>, Value, Put)],
        private_only: bool,
    ) -> Result<Vec<(String, u64)>> {
        check_part(tenant, "tenant")?;
        if is_claims_ns(ns) {
            return Err(claims_refused(ns));
        }
        if items.iter().any(|(_, value, _)| self.touches_erasing_subject(tenant, ns, value)) {
            return Err(StateError::Unavailable(crate::memory::ERASURE_RUNS.into()));
        }
        let scopes = Self::scopes(principal);
        let mut attempts = 0u32;
        loop {
            // Appended keys are the picked floor and the numbers after it; a writer that took one of them
            // first makes the transaction a conflict on an absent key, and the call looks again.
            let floor = if items.iter().any(|i| i.0.is_none()) {
                let last = self.list_n(tenant, &scopes[..if private_only { 1 } else { 2 }], ns, None, 1, true)?;
                last.first().and_then(|i| i.key.parse::<u64>().ok()).map_or(0, |n| n + 1).max(self.now() * 1000)
            } else {
                0
            };
            let res = self.transact(tenant, principal, TxPolicy::default(), |tx| {
                let mut out = Vec::with_capacity(items.len());
                let mut n = floor;
                for (key, value, opt) in items {
                    match key {
                        Some(k) => out.push((k.clone(), tx.put(ns, k, value.clone(), opt)?)),
                        None => {
                            let k = format!("{n:020}");
                            n += 1;
                            let v = tx.put(ns, &k, value.clone(), &Put { expected_version: Some(0), ..opt.clone() })?;
                            out.push((k, v));
                        }
                    }
                }
                Ok(out)
            });
            match res {
                Ok((out, _)) => return Ok(out),
                Err(StateError::Conflict { expected: 0, .. }) if floor > 0 && attempts < 1000 => {
                    attempts += 1;
                    if attempts > 8 {
                        std::thread::yield_now();
                    }
                }
                Err(e) => return Err(e),
            }
        }
    }

    /// Taken before a call reads or is given what it will write ([`StateStore::write_since`]).
    pub fn erasure_mark(&self, tenant: &str) -> u64 {
        self.erasures.mark(tenant)
    }

    /// Store what one call writes, in one transaction: all of it, or nothing. Nothing when a
    /// subject of the tenant was erased since `mark`, whether a model was waited for or not, so
    /// that no part of the call is left after an erasure that did not see it.
    pub fn write_since(&self, tenant: &str, principal: &str, mark: u64, writes: &[OwnWrite]) -> Result<()> {
        Self::validate_identity(tenant, principal)?;
        let mut attempts = 0u32;
        loop {
            let mut floors = vec![];
            for w in writes {
                if let OwnWrite::Append { ns, .. } = w {
                    ns.iter().try_for_each(|c| check_part(c, "namespace component"))?;
                    let last = self.list_n(tenant, &[principal], ns, None, 1, true)?;
                    floors.push(last.first().and_then(|i| i.key.parse::<u64>().ok()).map_or(0, |n| n + 1).max(self.now() * 1000));
                }
            }
            let res = self.transact_asking(tenant, principal, &[], TxPolicy::default(), (false, Some(mark)), |tx| {
                let mut floors = floors.iter();
                for w in writes {
                    match w {
                        OwnWrite::Put { ns, key, value, opt } => {
                            tx.put(ns, key, value.clone(), opt)?;
                        }
                        OwnWrite::Append { ns, value, opt } => {
                            let k = format!("{:020}", floors.next().copied().unwrap_or_default());
                            tx.put(ns, &k, value.clone(), &Put { expected_version: Some(0), ..opt.clone() })?;
                        }
                        OwnWrite::Delete { ns, key } => {
                            if !tx.delete(ns, key)? {
                                return Err(StateError::Invalid("not found".into()));
                            }
                        }
                    }
                }
                Ok(())
            });
            match res {
                Ok(_) => return Ok(()),
                // Another writer took an appended key first: look at the end again.
                Err(StateError::Conflict { expected: 0, .. }) if !floors.is_empty() && attempts < 1000 => {
                    attempts += 1;
                    if attempts > 8 {
                        std::thread::yield_now();
                    }
                }
                Err(e) => return Err(e),
            }
        }
    }

    /// Read an item (own first, then the tenant's).
    pub fn get(&self, tenant: &str, principal: &str, ns: &[String], key: &str) -> Result<Option<Item>> {
        self.get_in(tenant, &Self::scopes(principal), ns, key)
    }

    /// Read only the writer's private item (used by the facade to preserve raw fields in a write).
    pub fn get_private(&self, tenant: &str, principal: &str, ns: &[String], key: &str) -> Result<Option<Item>> {
        Self::validate_identity(tenant, principal)?;
        self.get_in(tenant, &[principal], ns, key)
    }

    fn get_in(&self, tenant: &str, scopes: &[&str], ns: &[String], key: &str) -> Result<Option<Item>> {
        let db = self.db.read();
        let now = self.now();
        let claims = is_claims_ns(ns);
        for &scope in scopes.iter().filter(|s| !claims || is_shared_scope(s)) {
            let k = item_key(tenant, scope, ns, key);
            let at = self.read_ts(&db, scope);
            if let Some(v) = db.get(&k, at)? {
                let ver = Self::version_at(&db, &k, at)?;
                if let Some(i) = self.item(tenant, &k, &v, ver, now)? {
                    if self.touches_erasing_subject(tenant, ns, &i.value) {
                        return Err(StateError::Unavailable(crate::memory::ERASURE_RUNS.into()));
                    }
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
    pub fn transact<R>(&self, tenant: &str, principal: &str, policy: TxPolicy, body: impl FnMut(&mut StateTx) -> Result<R>) -> Result<(R, TxReport)> {
        self.transact_as(tenant, principal, &[], policy, body)
    }

    /// [`StateStore::transact`] for a caller that is a member of `teams`: it reads its
    /// teams' items too (after its own, before the tenant's) and may write them
    /// ([`Put::team`], [`StateTx::get_in`]).
    pub fn transact_as<R>(
        &self,
        tenant: &str,
        principal: &str,
        teams: &[String],
        policy: TxPolicy,
        body: impl FnMut(&mut StateTx) -> Result<R>,
    ) -> Result<(R, TxReport)> {
        self.transact_asking(tenant, principal, teams, policy, (false, None), body)
    }

    /// [`StateStore::transact_as`] for the swarm operations: the only transaction that may
    /// write the namespace `swarm/claims` ([`is_claims_ns`]).
    pub fn transact_claims<R>(
        &self,
        tenant: &str,
        principal: &str,
        teams: &[String],
        policy: TxPolicy,
        body: impl FnMut(&mut StateTx) -> Result<R>,
    ) -> Result<(R, TxReport)> {
        self.transact_asking(tenant, principal, teams, policy, (true, None), body)
    }

    /// [`Self::transact_inner`], which holds its transaction open: a vector its body needs is
    /// asked of the embedder outside it, and the transaction run again (`crate::gate`).
    fn transact_asking<R>(
        &self,
        tenant: &str,
        principal: &str,
        teams: &[String],
        policy: TxPolicy,
        // `since`: the mark of a call whose every write is refused across an erasure, not only
        // one that waited for the embedder.
        (claims_ok, since): (bool, Option<u64>),
        mut body: impl FnMut(&mut StateTx) -> Result<R>,
    ) -> Result<(R, TxReport)> {
        let models = crate::gate::Models { embedder: &self.embedder, reranker: None, guard: None, masker: None, mentions: None };
        // Before the first run, which may end for the embedder to be asked.
        let mark = since.unwrap_or_else(|| self.erasures.mark(tenant));
        let erasure = (mark, since.is_some());
        crate::gate::run(models, false, StateError::Unavailable, || self.transact_inner(tenant, principal, teams, (policy, erasure), claims_ok, &mut body))
    }

    fn transact_inner<R>(
        &self,
        tenant: &str,
        principal: &str,
        teams: &[String],
        (policy, (mark, every)): (TxPolicy, (u64, bool)),
        claims_ok: bool,
        mut body: impl FnMut(&mut StateTx) -> Result<R>,
    ) -> Result<(R, TxReport)> {
        self.admit()?;
        let _writing = self.writing();
        let _commits = (every || self.embedder.stored()).then(|| self.erasures.committing());
        teams.iter().try_for_each(|t| Self::validate_team(t))?;
        check_part(tenant, "tenant")?;
        let mut failed: Option<StateError> = None;
        let mut seen_ts = 0u64;
        // A subject may come under erasure while the transaction is open: looked at again under the
        // lock it commits with, so that the erasure finds its documents or they are refused.
        let erased = std::cell::Cell::new(false);
        let last = |(_, effects): &(R, Vec<Effect>)| {
            erased.set(effects.iter().any(|(_, k, rec)| rec.as_ref().is_some_and(|r| self.is_about_erasing(tenant, k, &r.value))));
            if erased.get() { Err(oliviadb_core::Error::Busy(crate::memory::ERASURE_RUNS.into())) } else { Ok(()) }
        };
        let run = |otx: &mut OTx| {
            failed = None;
            seen_ts = otx.read_ts();
            let mut st = StateTx { store: self, tx: otx, tenant, principal, teams, now: self.now(), effects: vec![], claims_ok, seen: Default::default() };
            let out = body(&mut st);
            // A stand-in for a vector not yet asked: nothing of this run is committed.
            let out = match out {
                Ok(_) if crate::gate::Session::wanting() => Err(StateError::Unavailable("the embedder is asked first".into())),
                Ok(_) if (every || st.effects.iter().any(|e| e.2.as_ref().is_some_and(|r| r.emb.is_some()))) && self.erasures.since(tenant, mark) => {
                    Err(StateError::Invalid(crate::WAITED_ACROSS_AN_ERASURE.into()))
                }
                out => out,
            };
            match out {
                Ok(r) => Ok((r, std::mem::take(&mut st.effects))),
                Err(e) => {
                    let m = e.to_string();
                    failed = Some(e);
                    Err(oliviadb_core::Error::Invalid(m))
                }
            }
        };
        let ((r, effects), rep) = match self.db.transact_checked(policy, run, last) {
            Ok(x) => x,
            Err(_) if erased.get() => return Err(StateError::Unavailable(crate::memory::ERASURE_RUNS.into())),
            Err(e) => {
                if let Some(err) = failed.take() {
                    if !matches!(err, StateError::Unavailable(_) | StateError::Unconfirmed { .. }) {
                        self.ensure_readable(seen_ts)?;
                    }
                    return Err(err);
                }
                return Err(e.into());
            }
        };
        if rep.version > 0 {
            for (scope, k, rec) in &effects {
                match rec {
                    Some(rec) => self.index(tenant, scope, k, rec),
                    None => self.unindex(tenant, scope, k),
                }
            }
            self.durable()?;
        } else {
            self.ensure_readable(seen_ts)?;
        }
        Ok((r, rep))
    }

    /// Delete one item (own first, else the tenant's); whether one was deleted.
    pub fn delete(&self, tenant: &str, principal: &str, ns: &[String], key: &str) -> Result<bool> {
        Ok(self.delete_reported(tenant, principal, ns, key, None)?.deleted)
    }

    pub fn delete_private(&self, tenant: &str, principal: &str, ns: &[String], key: &str) -> Result<bool> {
        Ok(self.delete_reported(tenant, principal, ns, key, Some(Visibility::Private))?.deleted)
    }

    /// [`StateStore::delete`] that says what it found. `visibility` limits it to the principal's
    /// private document or to the tenant's one, so that the same call again touches nothing else.
    pub fn delete_reported(&self, tenant: &str, principal: &str, ns: &[String], key: &str, visibility: Option<Visibility>) -> Result<Deletion> {
        self.admit()?;
        let _writing = self.writing();
        if is_claims_ns(ns) {
            return Err(claims_refused(ns));
        }
        let scopes: &[&str] = match visibility {
            None => &Self::scopes(principal),
            Some(Visibility::Private) => &[principal],
            Some(Visibility::Tenant) => &[TENANT_SCOPE],
            Some(Visibility::Team(_)) => return Err(StateError::Invalid("state visibility must be private or tenant".into())),
        };
        // Both keys are locked: what remains is told at the state the delete leaves.
        let tk = item_key(tenant, TENANT_SCOPE, ns, key);
        let pk = item_key(tenant, principal, ns, key);
        let mut db = self.db.lock_for_write(&[&pk, &tk], WRITE_LOCK_WAIT)?;
        // The caller's own live tenant document: the one a repeated call without `visibility`
        // would delete.
        let own_tenant = match db.get(&tk, u64::MAX)? {
            Some(raw) => self.unseal(tenant, &tk, &raw).is_ok_and(|r| r.owner.as_deref() == Some(principal) && r.exp.is_none_or(|e| e > self.now())),
            None => false,
        };
        for &scope in scopes {
            let k = item_key(tenant, scope, ns, key);
            if let Some(raw) = db.get(&k, u64::MAX)? {
                let rec = Some(self.unseal(tenant, &k, &raw)?);
                let expired = rec.as_ref().is_some_and(|r| r.exp.is_some_and(|e| e <= self.now()));
                if is_shared_scope(scope)
                    && !expired
                    && let Some(r) = &rec
                    && let Err(e) = may_change(r, principal, None, true, &format!("{}/{key}", ns.join("/")))
                {
                    let seen_ts = db.last_ts();
                    let read_ts = self.read_ts(&db, scope);
                    drop(db);
                    if seen_ts > read_ts {
                        self.wait_durable(seen_ts, false)?;
                    }
                    return Err(e);
                }
                db.commit(&[(k.clone(), None)])?;
                drop(db);
                self.unindex(tenant, scope, &k);
                self.durable()?;
                // An expired document is already "not found": removing it is not a delete.
                return Ok(Deletion { deleted: !expired, expired, tenant_remains: scope != TENANT_SCOPE && own_tenant });
            }
        }
        Ok(Deletion { deleted: false, expired: false, tenant_remains: visibility == Some(Visibility::Private) && own_tenant })
    }

    /// Delete every item under a namespace prefix the principal owns (and, when
    /// `tenant_too`, the tenant's items it created); the number deleted.
    pub fn delete_prefix(&self, tenant: &str, principal: &str, prefix: &[String], tenant_too: bool) -> Result<usize> {
        Ok(self.delete_prefix_counted(tenant, principal, prefix, tenant_too)?.0)
    }

    /// [`StateStore::delete_prefix`] with the count of documents that were visible (live) and
    /// of expired ones removed with them: an expired document answers "not found" to a read
    /// and is not listed, so it is not counted as deleted; it stays on disk until something
    /// deletes it (this call does) or the store is compacted.
    pub fn delete_prefix_counted(&self, tenant: &str, principal: &str, prefix: &[String], tenant_too: bool) -> Result<(usize, usize)> {
        self.delete_under(tenant, principal, prefix, tenant_too, false)
    }

    /// Delete every item of exactly this namespace (the principal's own), and none of the namespaces
    /// below it, in one write; counted as [`StateStore::delete_prefix_counted`] counts (#538).
    pub fn delete_namespace_counted(&self, tenant: &str, principal: &str, ns: &[String]) -> Result<(usize, usize)> {
        if is_claims_ns(ns) {
            return Err(claims_refused(ns));
        }
        self.delete_under(tenant, principal, ns, false, true)
    }

    fn delete_under(&self, tenant: &str, principal: &str, prefix: &[String], tenant_too: bool, exact: bool) -> Result<(usize, usize)> {
        self.admit()?;
        let _writing = self.writing();
        // A prefix that reaches the claims is not deleted in the tenant's scope (the caller's own
        // scope may be cleaned: nothing of the claims is stored there any more).
        if tenant_too && (is_claims_ns(prefix) || (prefix.len() < 2 && prefix.iter().zip(["swarm", "claims"]).all(|(a, b)| a == b))) {
            return Err(claims_refused(prefix));
        }
        let now = self.now();
        let mut expired = 0;
        let mut n = 0;
        let scopes: Vec<&str> = if tenant_too { vec![principal, TENANT_SCOPE] } else { vec![principal] };
        for scope in scopes {
            let mut p = scope_prefix(tenant, scope);
            p.extend(ns_bytes(prefix));
            if exact {
                // The key mark follows the namespace directly: the namespaces below it have more names first.
                p.push(KEY_MARK);
            }
            let found: Vec<(Vec<u8>, bool)> = {
                let db = self.db.read();
                let mut it = db.iter(u64::MAX);
                it.seek(&p)?;
                let mut v = vec![];
                while it.valid() && it.key().starts_with(&p) {
                    // Of the tenant's items, only those this principal created.
                    let rec = Some(self.unseal(tenant, it.key(), it.value())?);
                    let own = scope != TENANT_SCOPE || rec.as_ref().is_some_and(|r| r.owner.as_deref() == Some(principal));
                    if own {
                        v.push((it.key().to_vec(), rec.as_ref().is_some_and(|r| r.exp.is_some_and(|e| e <= now))));
                    }
                    it.next()?;
                }
                v
            };
            if found.is_empty() {
                continue;
            }
            expired += found.iter().filter(|f| f.1).count();
            let keys: Vec<Vec<u8>> = found.into_iter().map(|f| f.0).collect();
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
        Ok((n - expired, expired))
    }

    /// The tenant's stored items that are about `subject`, of every principal (admin
    /// operations only: export and erasure of a data subject, spec privacy):
    ///
    /// * Mem0-facade memories (namespace `mem0/memories`) whose `user_id` is the subject,
    ///   with their history documents and the add events that report them;
    /// * any other document whose top-level `subject` field is the subject (a string, or an
    ///   array that holds it).
    ///
    /// Names compare as words, ignoring case and punctuation (`text::normalize`), as the
    /// memory's entity names do. A document that only mentions the person in its text is
    /// not found: that is not knowable from the store (docs/agent-memory.md, "Erasing a
    /// person"). Returns (scope, stored key, item); expired items are included.
    pub fn subject_items(&self, tenant: &str, subject: &str) -> Result<Vec<(String, Vec<u8>, Item)>> {
        check_part(tenant, "tenant")?;
        let want = crate::text::normalize(subject);
        if want.is_empty() {
            return Ok(vec![]);
        }
        let is = |v: &Value| v.as_str().is_some_and(|x| crate::text::normalize(x) == want);
        let mut p = b"s".to_vec();
        p.extend_from_slice(tenant.as_bytes());
        p.push(SEP);
        let all: Vec<(Vec<u8>, Vec<u8>)> = {
            let db = self.db.read();
            let mut it = db.iter(u64::MAX);
            it.seek(&p)?;
            let mut v = vec![];
            while it.valid() && it.key().starts_with(&p) {
                v.push((it.key().to_vec(), it.value().to_vec()));
                it.next()?;
            }
            v
        };
        let mut recs = vec![];
        for (k, raw) in all {
            let Some((_, scope, n)) = Self::owner(&k) else { continue };
            let Some((namespace, key)) = split_rest(&k[n..]) else { continue };
            let r = self.unseal(tenant, &k, &raw)?;
            recs.push((scope, k, namespace, key, r));
        }
        let mem0 = |ns: &[String]| ns.len() >= 2 && ns[0] == MEM0_MEMORIES[0] && ns[1] == MEM0_MEMORIES[1];
        let mut ids: HashSet<String> = HashSet::new();
        let mut out = vec![];
        let mut rest = vec![];
        for (scope, k, namespace, key, r) in recs {
            let about = if mem0(&namespace) {
                // The memory (`mem0/memories/<id>`) and its history (`.../~history/<id>/..`).
                is(&r.value["user_id"]) || (namespace.len() == 2 && is(&r.value["subject"]))
            } else {
                match &r.value["subject"] {
                    Value::Array(a) => a.iter().any(is),
                    v => is(v),
                }
            };
            if about {
                if mem0(&namespace) {
                    if namespace.len() == 2 {
                        ids.insert(key.clone());
                    } else if namespace.len() == 4 && namespace[2] == MEM0_HISTORY {
                        ids.insert(namespace[3].clone());
                    }
                }
                out.push((scope, k, namespace, key, r));
            } else {
                rest.push((scope, k, namespace, key, r));
            }
        }
        // The add events of those memories (`mem0/memories/~events/<id>`) hold their text.
        for (scope, k, namespace, key, r) in rest {
            let event = mem0(&namespace)
                && namespace.len() == 3
                && namespace[2] == MEM0_EVENTS
                && r.value["results"].as_array().is_some_and(|a| a.iter().any(|x| x["id"].as_str().is_some_and(|i| ids.contains(i))));
            // A history document of a memory whose own record is gone but whose id is known.
            // Or the messages of an add of those memories, kept once beside the histories.
            let history = mem0(&namespace)
                && namespace.len() == 4
                && namespace[2] == MEM0_HISTORY
                && (ids.contains(&namespace[3])
                    || r.value["results"].as_array().is_some_and(|a| a.iter().any(|x| x["id"].as_str().is_some_and(|i| ids.contains(i)))));
            // The feedback on those memories: its reason is free text about them.
            let feedback = mem0(&namespace) && namespace.len() == 3 && namespace[2] == MEM0_FEEDBACK && ids.contains(&key);
            if event || history || feedback {
                out.push((scope, k, namespace, key, r));
            }
        }
        Ok(out
            .into_iter()
            .map(|(scope, k, namespace, key, r)| {
                let visibility = if scope == TENANT_SCOPE { "tenant" } else { "private" };
                let item = Item {
                    namespace,
                    key,
                    too_deep: r.deep.is_some(),
                    value: if r.deep.is_some() { Value::Null } else { r.value },
                    value_text: r.deep,
                    version: 0,
                    created_ms: r.created,
                    updated_ms: r.updated,
                    expires_ms: r.exp,
                    visibility,
                    score: None,
                    derived_from: r.derived_from,
                };
                (scope, k, item)
            })
            .collect())
    }

    /// Mark a subject name as undergoing erasure (blocks reads and writes of its state items).
    pub(crate) fn mark_erasing_subject(&self, tenant: &str, name: &str) {
        let norm = crate::text::normalize(name);
        if norm.is_empty() {
            return;
        }
        let mut g = self.erasing_subjects.write_ok();
        if g.insert((tenant.to_string(), norm)) {
            self.erasing_subjects_active.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// Clear a subject name's erasure mark once its erasure finishes.
    pub(crate) fn unmark_erasing_subject(&self, tenant: &str, name: &str) {
        let norm = crate::text::normalize(name);
        if norm.is_empty() {
            return;
        }
        let mut g = self.erasing_subjects.write_ok();
        if g.remove(&(tenant.to_string(), norm)) {
            self.erasing_subjects_active.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// Whether a state document in `(tenant, ns)` with `value` belongs to a subject whose
    /// erasure is currently in progress.
    fn touches_erasing_subject(&self, tenant: &str, ns: &[String], value: &Value) -> bool {
        if self.erasing_subjects_active.load(std::sync::atomic::Ordering::Relaxed) == 0 {
            return false;
        }
        let g = self.erasing_subjects.read_ok();
        let matches = |v: &Value| {
            v.as_str().is_some_and(|s| {
                let n = crate::text::normalize(s);
                !n.is_empty() && g.contains(&(tenant.to_string(), n))
            })
        };
        let mem0 = ns.len() >= 2 && ns[0] == MEM0_MEMORIES[0] && ns[1] == MEM0_MEMORIES[1];
        if mem0 {
            matches(&value["user_id"]) || (ns.len() == 2 && matches(&value["subject"]))
        } else {
            match &value["subject"] {
                Value::Array(a) => a.iter().any(matches),
                v => matches(v),
            }
        }
    }

    /// [`Self::touches_erasing_subject`] for a stored key.
    fn is_about_erasing(&self, tenant: &str, k: &[u8], value: &Value) -> bool {
        self.erasing_subjects_active.load(std::sync::atomic::Ordering::Relaxed) > 0
            && Self::owner(k).and_then(|(_, _, n)| split_rest(&k[n..])).is_some_and(|(ns, _)| self.touches_erasing_subject(tenant, &ns, value))
    }

    /// Delete the items [`StateStore::subject_items`] finds; how many.
    pub fn erase_subject_items(&self, tenant: &str, subject: &str) -> Result<usize> {
        self.admit()?;
        let _writing = self.writing();
        let found = self.subject_items(tenant, subject)?;
        if found.is_empty() {
            return Ok(0);
        }
        let refs: Vec<&[u8]> = found.iter().map(|f| f.1.as_slice()).collect();
        let ops: Vec<(Vec<u8>, Option<Vec<u8>>)> = found.iter().map(|f| (f.1.clone(), None)).collect();
        self.db.lock_for_write(&refs, WRITE_LOCK_WAIT)?.commit(&ops)?;
        for (scope, k, _) in &found {
            self.unindex(tenant, scope, k);
        }
        self.durable()?;
        Ok(found.len())
    }

    /// A tenant-visible item as this node holds it, newer than what replication lets
    /// readers see included (replication checks: is it here at all?).
    pub fn get_held(&self, tenant: &str, ns: &[String], key: &str) -> Result<Option<Item>> {
        let db = self.db.read();
        let k = item_key(tenant, TENANT_SCOPE, ns, key);
        match db.get(&k, u64::MAX)? {
            Some(v) => {
                let ver = Self::version_of(&db, &k)?;
                self.item(tenant, &k, &v, ver, self.now())
            }
            None => Ok(None),
        }
    }

    /// Items of exactly this namespace in key order (or reverse), starting after the key
    /// `after` (before it, reversed).
    pub fn list(&self, tenant: &str, principal: &str, ns: &[String], after: Option<&str>, limit: usize, reverse: bool) -> Result<Vec<Item>> {
        page(limit, 0)?;
        self.list_n(tenant, &Self::scopes(principal), ns, after, limit, reverse)
    }

    /// A page of [`StateStore::list`] and its cursor. `after` is a cursor of an earlier page
    /// of the same listing, or (not starting with [`CURSOR_PREFIX`]) a key.
    pub fn list_page(&self, tenant: &str, principal: &str, ns: &[String], after: Option<&str>, limit: usize, reverse: bool) -> Result<Page<Item>> {
        self.list_page_in(tenant, principal, &[], false, ns, after, limit, reverse)
    }

    #[allow(clippy::too_many_arguments)]
    fn list_page_in(
        &self,
        tenant: &str,
        principal: &str,
        teams: &[String],
        private_only: bool,
        ns: &[String],
        after: Option<&str>,
        limit: usize,
        reverse: bool,
    ) -> Result<Page<Item>> {
        page(limit, 0)?;
        let mut request = json!({"namespace": ns, "reverse": reverse});
        if private_only {
            request["private_only"] = json!(true);
        }
        if !teams.is_empty() && !private_only {
            request["teams"] = json!(teams);
        }
        let key = match after {
            Some(c) if c.starts_with(CURSOR_PREFIX) => {
                Some(self.open_cursor(tenant, principal, "list", &request, c)?["k"].as_str().ok_or_else(bad_cursor)?.to_string())
            }
            a => a.map(String::from),
        };
        let scopes = read_scopes(principal, teams, private_only);
        let scopes: Vec<&str> = scopes.iter().map(String::as_str).collect();
        let mut items = self.list_n(tenant, &scopes, ns, key.as_deref(), limit + 1, reverse)?;
        let next = if items.len() > limit {
            items.truncate(limit);
            Some(self.seal_cursor(tenant, principal, "list", &request, &json!({"k": items[limit - 1].key}))?)
        } else {
            None
        };
        Ok(Page { items, next, skipped_namespaces: vec![] })
    }

    fn list_n(&self, tenant: &str, scopes: &[&str], ns: &[String], after: Option<&str>, limit: usize, reverse: bool) -> Result<Vec<Item>> {
        let db = self.db.read();
        let now = self.now();
        let mut merged: BTreeMap<String, Item> = BTreeMap::new();
        // Each scope gives its first `limit` live items after `after` (forward: read from just
        // after it, stopping at `limit`), or its last `limit` before it (reverse: read backwards
        // from the end, or from just before `after`, stopping at `limit`): the page of the two
        // merged is among them, and no more than `limit` items per scope are held at a time.
        let claims = is_claims_ns(ns);
        for &scope in scopes.iter().filter(|s| !claims || is_shared_scope(s)) {
            let mut p = scope_prefix(tenant, scope);
            p.extend(ns_bytes(ns));
            p.push(KEY_MARK);
            let at = self.read_ts(&db, scope);
            let mut kept: std::collections::VecDeque<(Vec<u8>, Item)> = std::collections::VecDeque::new();
            if reverse {
                // Backwards from the end of the namespace's keys (or from just before `after`):
                // the last `limit` live items are the first `limit` found, so a page of one
                // reads about one record however large the namespace is.
                let bound = match after {
                    Some(a) => Some([p.as_slice(), a.as_bytes()].concat()),
                    None => successor(&p),
                };
                let mut it = db.iter_rev(at);
                it.set_lower_bound(Some(p.clone()));
                it.seek_before(bound.as_deref())?;
                while it.valid() && it.key().starts_with(&p) && kept.len() < limit {
                    self.records_read.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if let Some(i) = self.item(tenant, it.key(), it.value(), 0, now)? {
                        // Ascending, as the forward pass keeps them.
                        kept.push_front((it.key().to_vec(), i));
                    }
                    it.next()?;
                }
            } else {
                let start = match after {
                    Some(a) => [p.as_slice(), a.as_bytes(), &[0]].concat(),
                    None => p.clone(),
                };
                let mut it = db.iter(at);
                it.seek(&start)?;
                while it.valid() && it.key().starts_with(&p) && kept.len() < limit {
                    self.records_read.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if let Some(i) = self.item(tenant, it.key(), it.value(), 0, now)? {
                        kept.push_back((it.key().to_vec(), i));
                    }
                    it.next()?;
                }
            }
            for (k, mut i) in kept {
                if !merged.contains_key(&i.key) {
                    i.version = Self::version_at(&db, &k, at)?;
                    merged.insert(i.key.clone(), i);
                }
            }
        }
        let mut v: Vec<Item> = merged.into_values().collect();
        if reverse {
            v.reverse();
        }
        v.truncate(limit);
        Ok(v)
    }

    /// Stored items read (opened) by listings since the store was opened: a listing reads
    /// about its page, not its namespace (diagnostics, tests).
    pub fn records_read(&self) -> u64 {
        self.records_read.load(std::sync::atomic::Ordering::Relaxed)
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
        Ok(self.namespaces_page_as(tenant, principal, &[], prefix, suffix, max_depth, limit, offset, None)?.items)
    }

    #[allow(clippy::too_many_arguments)]
    /// A page of [`StateStore::namespaces`] and its cursor; `after` is a cursor of an earlier
    /// page of the same listing (then `offset` must be 0).
    pub fn namespaces_page(
        &self,
        tenant: &str,
        principal: &str,
        prefix: &[String],
        suffix: &[String],
        max_depth: Option<usize>,
        limit: usize,
        offset: usize,
        after: Option<&str>,
    ) -> Result<Page<Vec<String>>> {
        self.namespaces_page_as(tenant, principal, &[], prefix, suffix, max_depth, limit, offset, after)
    }

    /// [`StateStore::namespaces_page`] for a caller that is a member of `teams`.
    #[allow(clippy::too_many_arguments)]
    pub fn namespaces_page_as(
        &self,
        tenant: &str,
        principal: &str,
        teams: &[String],
        prefix: &[String],
        suffix: &[String],
        max_depth: Option<usize>,
        limit: usize,
        offset: usize,
        after: Option<&str>,
    ) -> Result<Page<Vec<String>>> {
        page(limit, offset)?;
        if after.is_some() && offset > 0 {
            return Err(StateError::Invalid("offset must be 0 with a cursor (after)".into()));
        }
        let mut request = json!({"prefix": prefix, "suffix": suffix, "max_depth": max_depth});
        if !teams.is_empty() {
            request["teams"] = json!(teams);
        }
        let last: Option<Vec<String>> = match after {
            Some(c) => Some(serde_json::from_value(self.open_cursor(tenant, principal, "namespaces", &request, c)?["ns"].clone()).map_err(|_| bad_cursor())?),
            None => None,
        };
        // Stored keys sort as their namespaces do (components end with byte 0, which no
        // component holds, and items follow with byte 1), so each scope gives its first
        // `want` namespaces after the cursor in order and the page is among them.
        let want = offset + limit + 1;
        let now = self.now();
        let mut out = std::collections::BTreeSet::new();
        let scopes = read_scopes(principal, teams, false);
        for (scope, at) in scopes.iter().zip(self.moment(&scopes)) {
            let sp = scope_prefix(tenant, scope);
            let mut p = sp.clone();
            p.extend(ns_bytes(prefix));
            let start = match &last {
                Some(l) => p.clone().max([sp.as_slice(), &ns_bytes(l)].concat()),
                None => p.clone(),
            };
            let mut found = std::collections::BTreeSet::new();
            self.walk(at, &p, start, |_, k, value| {
                if let Some((mut ns, _)) = split_rest(&k[sp.len()..])
                    && ns.ends_with(suffix)
                {
                    // A namespace is listed while it holds a live item: an expired one (or one
                    // this node cannot open) does not make it, and the next key is tried.
                    if self.item(tenant, k, value, 0, now)?.is_none() {
                        return Ok(Walk::On);
                    }
                    let cut = max_depth.is_some_and(|d| ns.len() > d);
                    if let Some(d) = max_depth {
                        ns.truncate(d);
                    }
                    // Every namespace below a cut one is cut to it: skip them all.
                    let below = cut.then(|| successor(&[sp.as_slice(), &ns_bytes(&ns)].concat()));
                    if last.as_ref().is_none_or(|l| ns > *l) {
                        found.insert(ns);
                    }
                    if found.len() >= want {
                        return Ok(Walk::Stop);
                    }
                    if let Some(below) = below {
                        return Ok(below.map_or(Walk::Stop, Walk::SkipTo));
                    }
                }
                // Else skip the rest of this namespace.
                let m = k.iter().rposition(|&b| b == KEY_MARK).unwrap_or(k.len());
                Ok(successor(&k[..=m.min(k.len() - 1)]).map_or(Walk::Stop, Walk::SkipTo))
            })?;
            out.extend(found);
        }
        let mut items: Vec<Vec<String>> = out.into_iter().skip(offset).take(limit + 1).collect();
        let next = if items.len() > limit {
            items.truncate(limit);
            Some(self.seal_cursor(tenant, principal, "namespaces", &request, &json!({"ns": items[limit - 1]}))?)
        } else {
            None
        };
        Ok(Page { items, next, skipped_namespaces: vec![] })
    }

    /// Items under a namespace prefix matching the filter; ranked by the query or the
    /// vector when given, else in namespace and key order.
    pub fn search(&self, tenant: &str, principal: &str, s: &Search) -> Result<Vec<Item>> {
        Ok(self.search_page(tenant, principal, s, None)?.items)
    }

    /// A page of [`StateStore::search`] and its cursor; `after` is a cursor of an earlier
    /// page of the same search (then `offset` must be 0). Unranked, the order is the
    /// caller's own items, then the tenant's, each in namespace and key order; ranked, by
    /// score then stored key, the cursor holding the last score and key: an item whose
    /// score changes between pages (the index changed) may move across the cursor.
    pub fn search_page(&self, tenant: &str, principal: &str, s: &Search, after: Option<&str>) -> Result<Page<Item>> {
        Ok(hide_private_claims(self.search_in(&StateView { store: self, tenant, principal, teams: &[], private_only: false, projection: None }, s, after)?))
    }

    /// The raw index is not safe for a masked caller: even a score or order can reveal
    /// terms. Build a temporary index from the projected, live values in the requested
    /// scopes. Never reuse a stored vector (including a writer-supplied one).
    fn search_projected(&self, view: &StateView, s: &Search, prefix: &[u8], now: u64) -> Result<Vec<Positioned>> {
        let mut query_vec = match (&s.vector, &s.query) {
            (Some(v), _) => v.clone(),
            (None, Some(q)) if !s.lexical => self.embed_text(q)?,
            _ => vec![],
        };
        unit(&mut query_vec);
        let mut out = vec![];
        let scopes = view.scopes();
        for (scope, at) in scopes.iter().zip(self.moment(&scopes)) {
            let records = {
                let mut records = vec![];
                let mut p = scope_prefix(view.tenant, scope);
                p.extend_from_slice(prefix);
                self.walk(at, &p, p.clone(), |db, k, value| {
                    let r = self.unseal(view.tenant, k, value)?;
                    if !r.index.as_ref().is_some_and(Vec::is_empty) {
                        let index = r.index.clone();
                        let version = Self::version_at(db, k, at)?;
                        if let Some(item) = Self::item_from_rec(k, r, version, now) {
                            records.push((k.to_vec(), index, item));
                        }
                    }
                    Ok(Walk::On)
                })?;
                records
            };
            let mut candidates = vec![];
            let mut texts = vec![];
            for (key, index, item) in records {
                let item = view.show(item);
                if matches(&item.value, &s.filter) {
                    let text = text_of(&item.value, &index);
                    if !text.trim().is_empty() {
                        texts.push(text);
                        candidates.push((item, key));
                    }
                }
            }
            let mut by_vec = vec![];
            let e = &self.embedder;
            // BM25 alone needs no embedding.
            let to_embed: &[String] = if s.lexical { &[] } else { &texts };
            for chunk in to_embed.chunks(256) {
                let refs: Vec<_> = chunk.iter().map(String::as_str).collect();
                let vectors = e.try_embed_batch(&refs).map_err(|why| StateError::Unavailable(format!("the embedder {}: {why}", e.model_id())))?;
                if vectors.len() != refs.len() || vectors.iter().any(|v| v.len() != e.dims()) {
                    return Err(StateError::Unavailable(format!("the embedder {} returned an invalid state vector batch", e.model_id())));
                }
                for mut v in vectors {
                    unit(&mut v);
                    by_vec.push((by_vec.len(), cosine(&v, &query_vec)));
                }
            }
            let mut scores = vec![0.0; candidates.len()];
            if s.vector.is_some() || s.semantic {
                for (id, sim) in by_vec {
                    scores[id] = sim;
                }
            } else if s.lexical {
                let mut bm25 = Bm25::default();
                for (id, text) in texts.iter().enumerate() {
                    bm25.add(id as u64, text);
                }
                for (id, sc) in bm25.search(s.query.as_deref().unwrap_or_default(), candidates.len(), |_| true) {
                    scores[id as usize] = sc;
                }
            } else {
                let mut bm25 = Bm25::default();
                for (id, text) in texts.iter().enumerate() {
                    bm25.add(id as u64, text);
                }
                for (rank, (id, _)) in bm25.search(s.query.as_deref().unwrap_or_default(), candidates.len(), |_| true).into_iter().enumerate() {
                    scores[id as usize] = 1.0 / (60.0 + rank as f32);
                }
                by_vec.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
                for (rank, (id, _)) in by_vec.into_iter().enumerate() {
                    scores[id] += 1.0 / (60.0 + rank as f32);
                }
            }
            out.extend(
                candidates
                    .into_iter()
                    .zip(scores)
                    .filter(|(_, score)| !s.lexical || (s.min_score.is_none_or(|m| *score >= m) && !(s.only_matches && *score <= 0.0)))
                    .map(|((mut item, key), score)| {
                        item.score = Some(score);
                        (item, score.to_bits(), key)
                    }),
            );
        }
        Ok(out)
    }

    fn search_in(&self, view: &StateView, s: &Search, after: Option<&str>) -> Result<Page<Item>> {
        let (tenant, principal) = (view.tenant, view.principal);
        page(s.limit, s.offset)?;
        check_filter(&s.filter).map_err(StateError::Invalid)?;
        if after.is_some() && s.offset > 0 {
            return Err(StateError::Invalid("offset must be 0 with a cursor (after)".into()));
        }
        if let Some(v) = &s.vector
            && v.len() > MAX_VECTOR_DIMS
        {
            return Err(StateError::Invalid(format!("vector must have at most {MAX_VECTOR_DIMS} components, got {}", v.len())));
        }
        if s.lexical && (s.semantic || s.vector.is_some()) {
            return Err(StateError::Invalid("lexical ranks by word matching only: not with semantic or a vector".into()));
        }
        if s.lexical && !s.query.as_deref().is_some_and(|q| !q.trim().is_empty()) {
            return Err(StateError::Invalid("lexical needs a text query".into()));
        }
        let ranked = s.query.as_deref().is_some_and(|q| !q.trim().is_empty()) || s.vector.is_some();
        let mut request = json!({"prefix": s.prefix, "query": s.query, "vector": s.vector, "filter": s.filter, "semantic": s.semantic, "min_score": s.min_score, "only_matches": s.only_matches});
        if s.lexical {
            request["lexical"] = json!(true);
        }
        if view.private_only {
            request["private_only"] = json!(true);
        }
        if !view.teams.is_empty() && !view.private_only {
            request["teams"] = json!(view.teams);
        }
        if let Some(p) = &view.projection {
            request["masks"] = json!([p.policy.masks, p.policy.mask_personal_data, p.masker.map(TextMasker::masker_id)]);
        }
        // The position after which this page starts: (score bits or scope index, stored key).
        let from: Option<(u32, Vec<u8>)> = match after {
            Some(c) => {
                let v = self.open_cursor(tenant, principal, "search", &request, c)?;
                let k = v["k"].as_str().and_then(unb64url).ok_or_else(bad_cursor)?;
                Some((v["p"].as_u64().and_then(|p| u32::try_from(p).ok()).ok_or_else(bad_cursor)?, k))
            }
            None => None,
        };
        let now = self.now();
        let want = s.limit + s.offset + 1;
        let prefix = ns_bytes(&s.prefix);
        // (item, its position) in the order of the result.
        let mut out: Vec<Positioned> = vec![];
        let mut skipped_ns: std::collections::BTreeSet<Vec<String>> = std::collections::BTreeSet::new();
        // Of the items directly in the searched namespace: the length of one of another principal
        // that differs from the query vector's, and whether any vector there fits it.
        let (mut other_len, mut some_fit) = (None, false);
        if ranked && view.projection.is_some() {
            out = self.search_projected(view, s, &prefix, now)?;
            out.sort_unstable_by(|a, b| f32::from_bits(b.1).total_cmp(&f32::from_bits(a.1)).then(a.2.cmp(&b.2)));
            if let Some((bits, k)) = &from {
                out.retain(|(_, cp, ck)| match f32::from_bits(*cp).total_cmp(&f32::from_bits(*bits)) {
                    std::cmp::Ordering::Less => true,
                    std::cmp::Ordering::Equal => ck > k,
                    std::cmp::Ordering::Greater => false,
                });
            }
            out.truncate(want);
        } else if ranked {
            let mut cands: Vec<(Vec<u8>, f32)> = vec![];
            // The query's vector before the index's lock is taken (an embedder that is a
            // service answers in its own time; one that fails refuses the search as
            // unavailable).
            let query_vec = match (&s.vector, &s.query) {
                (None, Some(q)) if !s.lexical => Some(self.embed_text(q)?),
                _ => None,
            };
            {
                let sp = self.spaces.read_ok();
                for scope in &view.scopes() {
                    let Some(space) = sp.get(&(tenant.to_string(), scope.to_string())) else { continue };
                    let spre = scope_prefix(tenant, scope);
                    let inside = |id: u64| space.keys.get(&id).is_some_and(|k| k[spre.len()..].starts_with(&prefix));
                    let qv = match (&s.vector, &s.query) {
                        (Some(v), _) => {
                            let mut v = v.clone();
                            unit(&mut v);
                            v
                        }
                        (None, Some(_)) => {
                            let mut v = query_vec.clone().unwrap_or_default();
                            unit(&mut v);
                            v
                        }
                        _ => vec![],
                    };
                    let n = space.keys.len();
                    if s.lexical {
                        // BM25 only: its score; documents that share no word score 0.
                        let q = s.query.as_deref().unwrap_or_default();
                        let hits: HashMap<u64, f32> = space.bm25.search(q, n, inside).into_iter().collect();
                        for (&id, k) in &space.keys {
                            if !inside(id) {
                                continue;
                            }
                            let sc = hits.get(&id).copied().unwrap_or(0.0);
                            if s.min_score.is_some_and(|m| sc < m) || (s.only_matches && sc <= 0.0) {
                                continue;
                            }
                            cands.push((k.clone(), sc));
                        }
                        continue;
                    }
                    // Reciprocal rank fusion of BM25 and vectors (vectors only when the
                    // caller gives one).
                    let mut fused: HashMap<u64, f32> = HashMap::new();
                    let mut lexical: HashSet<u64> = HashSet::new();
                    if s.vector.is_none()
                        && !s.semantic
                        && let Some(q) = &s.query
                    {
                        for (r, (id, _)) in space.bm25.search(q, n, inside).into_iter().enumerate() {
                            *fused.entry(id).or_default() += 1.0 / (60.0 + r as f32);
                            lexical.insert(id);
                        }
                    }
                    let mut by_vec: Vec<(u64, f32)> = vec![];
                    for &id in space.keys.keys().filter(|&&id| inside(id)) {
                        let Some(v) = space.vecs.get(id) else { continue };
                        let item_ns = || split_rest(&space.keys[&id][spre.len()..]).map(|(n, _)| n).unwrap_or_default();
                        let (owner, expires) = space.held.get(&id).map_or((None, None), |(o, e)| (o.as_deref(), *e));
                        let expired = expires.is_some_and(|e| e <= now);
                        if v.len() == qv.len() && !some_fit && !expired && (s.vector.is_some() || s.semantic) {
                            some_fit = key_ns(&space.keys[&id]) == Some(&prefix[..]);
                        }
                        if v.len() != qv.len() {
                            // A text query ranks these by their words alone. For a vector or
                            // semantic query (#549): if the stored vector is directly in the
                            // queried namespace, refuse with 422; if it lives in a sub-namespace
                            // under a wider prefix, skip it and report that namespace instead of
                            // failing the whole search. A stored vector longer than any query
                            // vector may be (#1200) is skipped and reported wherever it is.
                            // One of another principal does not decide for the caller: it is
                            // left out when other vectors there fit. An expired item is gone.
                            if (s.vector.is_some() || s.semantic) && !expired {
                                let item_ns = item_ns();
                                if item_ns == s.prefix && v.len() <= MAX_VECTOR_DIMS {
                                    if scope.as_str() == view.principal || owner == Some(view.principal) {
                                        return Err(length_differs(qv.len(), v.len()));
                                    }
                                    other_len = Some((qv.len(), v.len()));
                                } else {
                                    skipped_ns.insert(item_ns);
                                }
                            }
                            continue;
                        }
                        by_vec.push((id, cosine(v, &qv)));
                    }
                    by_vec.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
                    for (r, (id, sim)) in by_vec.into_iter().enumerate() {
                        let e = fused.entry(id).or_default();
                        if s.vector.is_some() || s.semantic {
                            *e = sim;
                        } else {
                            *e += 1.0 / (60.0 + r as f32);
                        }
                    }
                    let by_meaning = s.vector.is_some() || s.semantic;
                    for (id, sc) in fused {
                        if s.min_score.is_some_and(|m| sc < m) || (s.only_matches && if by_meaning { sc <= 0.0 } else { !lexical.contains(&id) }) {
                            continue;
                        }
                        cands.push((space.keys[&id].clone(), sc));
                    }
                }
            }
            if let Some((query, stored)) = other_len {
                if !some_fit {
                    return Err(length_differs(query, stored));
                }
                skipped_ns.insert(s.prefix.clone());
            }
            cands.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
            // Past the cursor: a lower score, or the same score and a later key.
            if let Some((bits, k)) = &from {
                let sc = f32::from_bits(*bits);
                cands.retain(|(ck, cs)| cs.total_cmp(&sc).is_lt() || (cs.total_cmp(&sc).is_eq() && ck > k));
            }
            let scopes = view.scopes();
            let ats = self.moment(&scopes);
            for part in cands.chunks(SCAN_PART) {
                if out.len() >= want {
                    break;
                }
                let db = self.part(ats.iter().copied().min().unwrap_or(0))?;
                for (k, sc) in part {
                    if out.len() >= want {
                        break;
                    }
                    let at = Self::owner(k).and_then(|(_, scope, _)| scopes.iter().position(|one| scope == *one)).map_or(0, |i| ats[i]);
                    let Some(raw) = db.get(k, at)? else { continue };
                    let ver = Self::version_at(&db, k, at)?;
                    if let Some(mut i) = self.item(tenant, k, &raw, ver, now)?
                        && matches(&i.value, &s.filter)
                    {
                        i.score = Some(*sc);
                        out.push((i, sc.to_bits(), k.clone()));
                    }
                }
            }
        } else {
            // In key order per scope, reading only as far as the page needs.
            let scopes = view.scopes();
            let ats = self.moment(&scopes);
            'scopes: for (si, (scope, &at)) in scopes.iter().zip(&ats).enumerate() {
                let si = si as u32;
                let mut p = scope_prefix(tenant, scope);
                p.extend_from_slice(&prefix);
                let start = match &from {
                    Some((fs, _)) if *fs > si => continue,
                    Some((fs, k)) if *fs == si => [k.as_slice(), &[0]].concat().max(p.clone()),
                    _ => p.clone(),
                };
                self.walk(at, &p, start, |db, k, value| {
                    let ver = Self::version_at(db, k, at)?;
                    if let Some(i) = self.item(tenant, k, value, ver, now)?.map(|i| view.show(i))
                        && matches(&i.value, &s.filter)
                    {
                        out.push((i, si, k.to_vec()));
                        if out.len() >= want {
                            return Ok(Walk::Stop);
                        }
                    }
                    Ok(Walk::On)
                })?;
                if out.len() >= want {
                    break 'scopes;
                }
            }
        }
        let mut page: Vec<Positioned> = out.into_iter().skip(s.offset).collect();
        let next = if page.len() > s.limit {
            page.truncate(s.limit);
            let (_, p, k) = &page[s.limit - 1];
            Some(self.seal_cursor(tenant, principal, "search", &request, &json!({"p": p, "k": b64url(k)}))?)
        } else {
            None
        };
        Ok(Page { items: page.into_iter().map(|(i, _, _)| i).collect(), next, skipped_namespaces: skipped_ns.into_iter().collect() })
    }
}

/// How long a plain write waits for an item a pessimistic transaction holds.
const WRITE_LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// What a transaction leaves of an item: its scope, its stored key and what is written (`None`:
/// deleted).
type Effect = (String, Vec<u8>, Option<Rec>);

/// The items as one attempt of [`StateStore::transact`] sees them.
pub struct StateTx<'s, 'a, 'b> {
    store: &'s StateStore,
    tx: &'b mut OTx<'a>,
    tenant: &'s str,
    principal: &'s str,
    teams: &'s [String],
    now: u64,
    effects: Vec<Effect>,
    /// The transaction of the swarm operations: the only one that writes `swarm/claims`.
    claims_ok: bool,
    /// What [`StateTx::get`] read of a key in this attempt (its live record, its version), so
    /// that a [`StateTx::put`] of the same key (the read-modify-write of an update) does not
    /// read and open it again. An entry goes when the attempt writes or deletes its key.
    seen: std::collections::BTreeMap<Vec<u8>, (Option<Rec>, u64)>,
}

impl StateTx<'_, '_, '_> {
    fn version(&mut self, k: &[u8]) -> Result<u64> {
        let mut vk = b"v".to_vec();
        vk.extend_from_slice(k);
        Ok(self.tx.get(&vk)?.map(|b| u64::from_be_bytes(b[..8].try_into().unwrap())).unwrap_or(0))
    }

    fn live(&mut self, k: &[u8]) -> Result<Option<Rec>> {
        let now = self.now;
        Ok(self.tx.get(k)?.map(|v| self.store.unseal(self.tenant, k, &v)).transpose()?.filter(|r| r.exp.is_none_or(|e| e > now)))
    }

    /// An item (the principal's own first, then its teams', else the tenant's).
    pub fn get(&mut self, ns: &[String], key: &str) -> Result<Option<Item>> {
        let mut scopes = read_scopes(self.principal, self.teams, false);
        if is_claims_ns(ns) {
            scopes.retain(|s| is_shared_scope(s));
        }
        self.get_scopes(&scopes, ns, key)
    }

    /// An item of exactly one scope: the tenant's (`team` none) or a team's the caller is a
    /// member of (a team it is not a member of is a refusal, never "not found").
    pub fn get_in(&mut self, team: Option<&str>, ns: &[String], key: &str) -> Result<Option<Item>> {
        let scope = match team {
            None => TENANT_SCOPE.to_string(),
            Some(t) => self.member_scope(t)?,
        };
        self.get_scopes(&[scope], ns, key)
    }

    fn member_scope(&self, team: &str) -> Result<String> {
        if !self.teams.iter().any(|t| t == team) {
            return Err(StateError::Forbidden(format!("the caller is not a member of team {team}")));
        }
        Ok(team_scope(team))
    }

    fn get_scopes(&mut self, scopes: &[String], ns: &[String], key: &str) -> Result<Option<Item>> {
        for scope in scopes {
            let k = item_key(self.tenant, scope, ns, key);
            if let Some(raw) = self.tx.get(&k)? {
                let ver = self.version(&k)?;
                let rec = Some(self.store.unseal(self.tenant, &k, &raw)?);
                let now = self.now;
                self.seen.insert(k.clone(), (rec.clone().filter(|r| r.exp.is_none_or(|e| e > now)), ver));
                if let Some(i) = rec.and_then(|r| StateStore::item_from_rec(&k, r, ver, now)) {
                    return Ok(Some(i));
                }
            }
        }
        Ok(None)
    }

    /// Write an item (as [`StateStore::put`]); its new version.
    pub fn put(&mut self, ns: &[String], key: &str, value: Value, opt: &Put) -> Result<u64> {
        check_depth(&value, 0).map_err(StateError::Invalid)?;
        ns.iter().try_for_each(|c| check_part(c, "namespace component"))?;
        check_part(key, "key")?;
        check_ttl(opt.ttl_ms)?;
        if is_claims_ns(ns) && !self.claims_ok {
            return Err(claims_refused(ns));
        }
        if self.store.touches_erasing_subject(self.tenant, ns, &value) {
            return Err(StateError::Unavailable(crate::memory::ERASURE_RUNS.into()));
        }
        let scope = match (&opt.team, opt.tenant_visible) {
            (Some(_), true) => return Err(StateError::Invalid("an item is visible to the tenant or to a team, not both".into())),
            (Some(t), false) => self.member_scope(t)?,
            (None, true) => TENANT_SCOPE.to_string(),
            (None, false) => self.principal.to_string(),
        };
        let k = item_key(self.tenant, &scope, ns, key);
        let (old, last) = match self.seen.remove(&k) {
            Some(read) => read,
            None => (self.live(&k)?, self.version(&k)?),
        };
        let cur = if old.is_some() { last } else { 0 };
        if let Some(exp) = opt.expected_version
            && exp != cur
        {
            return Err(StateError::Conflict { expected: exp, actual: cur });
        }
        let (owner, shared) = StateStore::owner_of(old.as_ref(), opt, self.principal, ns, key)?;
        if let Some(len) = self.store.vector_len(&value, opt) {
            self.store.check_vector_len(self.tenant, &scope, &k, len, opt.vector.is_some())?;
        }
        let emb = self.store.emb_for(&value, opt)?;
        if let Some(mark) = self.store.mark_links(&opt.derived_from)?
            && self.tx.get(&mark)?.is_none()
        {
            self.tx.put(&mark, b"1");
        }
        let rec = Rec {
            value,
            created: old.as_ref().map_or(self.now, |o| o.created),
            updated: self.now,
            exp: opt.ttl_ms.map(|t| self.now.saturating_add(t)),
            index: opt.index.clone(),
            vector: opt.vector.clone(),
            owner,
            shared,
            emb,
            derived_from: opt.derived_from.clone(),
            deep: None,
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
        if is_claims_ns(ns) && !self.claims_ok {
            return Err(claims_refused(ns));
        }
        for scope in &read_scopes(self.principal, self.teams, false) {
            let k = item_key(self.tenant, scope, ns, key);
            if let Some(raw) = self.tx.get(&k)? {
                if is_shared_scope(scope) {
                    let r = self.store.unseal(self.tenant, &k, &raw)?;
                    may_change(&r, self.principal, None, true, &format!("{}/{key}", ns.join("/")))?;
                }
                self.tx.delete(&k);
                self.seen.remove(&k);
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
/// P is a JSON pointer (`/a/b`); missing objects on the way are created by `inc` and `set`
/// (unless `create_parents` is false, [`apply_update_with`]); `remove` of a missing path and
/// `merge` of fields do nothing special.
pub fn apply_update(doc: Option<Value>, ops: &[Value]) -> std::result::Result<Value, String> {
    apply_update_with(doc, ops, true)
}

/// [`apply_update`] with `create_parents`: when false, an `inc` or `set` whose path has a
/// missing object on the way fails (as an operation on a missing parent does in JSON Patch,
/// RFC 6902 section 4.1) instead of creating the objects; the last step may still be new. An
/// operation can override it with its own `"create_parents"`.
pub fn apply_update_with(doc: Option<Value>, ops: &[Value], create_parents: bool) -> std::result::Result<Value, String> {
    /// The value at `parts`, objects created on the way when `create`.
    fn slot<'v>(mut cur: &'v mut Value, parts: &[String], path: &str, create: bool) -> std::result::Result<&'v mut Value, String> {
        for (i, p) in parts.iter().enumerate() {
            if cur.is_null() {
                if !create {
                    return Err(format!("{path}: a parent object is missing (create_parents is false)"));
                }
                *cur = json!({});
            }
            let m = cur.as_object_mut().ok_or_else(|| format!("{path}: not an object on the way"))?;
            if !create && i + 1 < parts.len() && !m.contains_key(p) {
                return Err(format!("{path}: parent /{} does not exist (create_parents is false)", parts[..=i].join("/")));
            }
            cur = m.entry(p.clone()).or_insert(Value::Null);
        }
        Ok(cur)
    }
    let mut d = doc.unwrap_or_else(|| json!({}));
    for op in ops {
        let path = op["path"].as_str().unwrap_or("");
        // RFC 6901 section 3: a non-empty JSON pointer starts with `/`. Without it the path
        // used to parse to no parts and a `set` replaced the whole document (#273).
        if matches!(op["op"].as_str(), Some("inc" | "set" | "remove")) && !path.is_empty() && !path.starts_with('/') {
            return Err(format!("{path:?}: a path is a JSON pointer and starts with `/` (for example \"/{path}\")"));
        }
        let parts: Vec<String> = path.split('/').skip(1).map(|p| p.replace("~1", "/").replace("~0", "~")).collect();
        // Before anything is built: a path alone nests as deep as it is long.
        match op["op"].as_str() {
            Some("inc") => check_depth(&Value::Null, parts.len())?,
            Some("set") => check_depth(&op["value"], parts.len())?,
            Some("merge") => check_depth(&op["value"], 0)?,
            _ => {}
        }
        match op["op"].as_str() {
            Some("inc") => {
                if parts.is_empty() {
                    return Err("inc needs a path".into());
                }
                let by = &op["by"];
                if !by.is_number() {
                    return Err(format!("inc: {path}: inc needs by (a number)"));
                }
                let t = slot(&mut d, &parts, path, op["create_parents"].as_bool().unwrap_or(create_parents))?;
                *t = match (t.clone(), by) {
                    (Value::Null, b) if b.is_number() => b.clone(),
                    (Value::Number(a), Value::Number(b)) => match (a.as_i64(), b.as_i64()) {
                        (Some(x), Some(y)) => json!(x.checked_add(y).ok_or("inc overflows")?),
                        _ => json!(a.as_f64().unwrap_or(0.0) + b.as_f64().unwrap_or(0.0)),
                    },
                    _ => return Err(format!("inc: {path}: numbers only")),
                };
            }
            Some("set") => *slot(&mut d, &parts, path, op["create_parents"].as_bool().unwrap_or(create_parents))? = op["value"].clone(),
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

/// The refusal of a vector query over stored vectors of another length.
fn length_differs(query: usize, stored: usize) -> StateError {
    StateError::Invalid(format!(
        "the query vector has {}, but a stored vector in this prefix has {} (compare vectors of one length only)",
        components(query),
        components(stored)
    ))
}

/// `n` components of a vector, as a message says it.
fn components(n: usize) -> String {
    if n == 1 { "1 component".into() } else { format!("{n} components") }
}

#[cfg(test)]
mod too_deep {
    //! Documents nested deeper than the reader takes: refused on every write, and one stored by
    //! an earlier release (put here as it stored it) stays harmless and removable.
    use super::*;

    fn deep(levels: usize) -> Value {
        (0..levels).fold(json!(1), |v, _| json!({ "a": v }))
    }

    fn open(d: &std::path::Path) -> crate::Memory {
        crate::Memory::open(crate::Config::new(d, oliviadb_testkit::key("master-deep"))).unwrap()
    }

    /// The record 0.6.10 and earlier wrote for a tenant item of principal `a`, with a value
    /// `{"subject":"s1","v":...}` of 5,000 levels: written as text, as no parser here builds it.
    fn old_record(st: &StateStore, ns: &[String], key: &str) {
        let k = item_key("acme", TENANT_SCOPE, ns, key);
        let value = format!("{{\"subject\":\"s1\",\"v\":{}1{}}}", "{\"a\":".repeat(5000), "}".repeat(5000));
        let plain = format!("{{\"value\":{value},\"created\":1,\"updated\":1,\"exp\":null,\"index\":null,\"vector\":null,\"owner\":\"a\"}}").into_bytes();
        let sealed = seal_raw(&st.tenant_key("acme").unwrap(), &plain, &k);
        let mut vk = b"v".to_vec();
        vk.extend_from_slice(&k);
        st.db.lock_exclusive().commit(&[(k, Some(sealed)), (vk, Some(1u64.to_be_bytes().to_vec()))]).unwrap();
    }

    #[test]
    fn path_value_and_increment_count_together() {
        let ops = |o: Value| apply_update(None, &[o]);
        let path = |n: usize| "/a".repeat(n);
        assert!(ops(json!({"op": "set", "path": path(MAX_VALUE_DEPTH), "value": 1})).is_ok());
        assert!(ops(json!({"op": "set", "path": path(MAX_VALUE_DEPTH + 1), "value": 1})).is_err());
        assert!(ops(json!({"op": "set", "path": path(60), "value": deep(40)})).is_ok());
        assert!(ops(json!({"op": "set", "path": path(60), "value": deep(41)})).is_err());
        assert!(ops(json!({"op": "inc", "path": path(MAX_VALUE_DEPTH), "by": 1})).is_ok());
        assert!(ops(json!({"op": "inc", "path": path(MAX_VALUE_DEPTH + 1), "by": 1})).is_err());
        assert!(ops(json!({"op": "merge", "value": deep(MAX_VALUE_DEPTH + 1)})).is_err());
        // Far beyond the limit, on a small stack: refused before anything is built.
        std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(move || assert!(apply_update(None, &[json!({"op": "set", "path": "/a".repeat(100_000), "value": 1})]).is_err()))
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn a_put_stops_at_the_limit_and_what_it_takes_reads_back() {
        let d = std::env::temp_dir().join(format!("oliviadb-deep-put-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let ns = vec!["n".to_string()];
        {
            let m = open(&d);
            let st = &m.state;
            st.put("acme", "a", &ns, "k", deep(MAX_VALUE_DEPTH), &Put::default()).unwrap();
            assert!(st.put("acme", "a", &ns, "over", deep(MAX_VALUE_DEPTH + 1), &Put::default()).is_err());
            assert!(st.append("acme", "a", &ns, deep(MAX_VALUE_DEPTH + 1), &Put::default()).is_err());
        }
        let m = open(&d);
        assert_eq!(m.state.get("acme", "a", &ns, "k").unwrap().unwrap().value, deep(MAX_VALUE_DEPTH));
        assert!(m.state.too_deep_items().unwrap().is_empty());
        drop(m);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_stored_deep_document_harms_nothing_and_can_be_removed() {
        let d = std::env::temp_dir().join(format!("oliviadb-deep-old-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let ns = vec!["n".to_string(), "m".to_string()];
        {
            let m = open(&d);
            for key in ["bad", "gone", "worse"] {
                old_record(&m.state, &ns, key);
            }
            m.state.put("acme", "a", &ns, "good", json!({"x": 1}), &Put { tenant_visible: true, ..Put::default() }).unwrap();
        }
        let m = open(&d);
        let st = &m.state;
        let found = st.too_deep_items().unwrap();
        assert_eq!(found.len(), 3);
        // The operator is told whose key removes a shared one (issue 1067); another principal
        // gets no right it does not have over a readable item.
        assert!(found[0].contains("(*, written by principal \"a\")"), "{}", found[0]);
        assert!(matches!(st.delete("acme", "b", &ns, "gone"), Err(StateError::Forbidden(_))));
        // Another principal: the listing, the search and the namespaces answer, the item says why.
        let items = st.list("acme", "b", &ns, None, 10, false).unwrap();
        assert_eq!(items.iter().map(|i| (i.key.as_str(), i.too_deep)).collect::<Vec<_>>(), [("bad", true), ("gone", true), ("good", false), ("worse", true)]);
        assert_eq!(items[0].value, Value::Null);
        assert_eq!(items[0].to_json()["unreadable"], json!(TOO_DEEP));
        assert!(items[0].value_text.as_ref().unwrap().starts_with("{\"subject\":\"s1\""));
        assert_eq!(st.search("acme", "b", &Search { prefix: vec!["n".into()], limit: 10, ..Search::default() }).unwrap().len(), 4);
        assert_eq!(st.namespaces("acme", "b", &[], &[], None, 10, 0).unwrap(), std::slice::from_ref(&ns));
        assert_eq!(st.get("acme", "b", &ns, "good").unwrap().unwrap().value, json!({"x": 1}));
        // Its owner writes one again, deletes one, and the namespace takes the last.
        st.put("acme", "a", &ns, "bad", json!(2), &Put { tenant_visible: true, ..Put::default() }).unwrap();
        assert!(st.delete("acme", "a", &ns, "gone").unwrap());
        assert_eq!(st.too_deep_items().unwrap().len(), 1);
        assert_eq!(st.delete_prefix("acme", "a", &ns, true).unwrap(), 3);
        assert!(st.too_deep_items().unwrap().is_empty());
        // The erasure of a subject still finds it.
        old_record(st, &ns, "mine");
        assert_eq!(st.erase_subject_items("acme", "s1").unwrap(), 1);
        drop(m);
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[cfg(test)]
mod erasure {
    use super::*;

    /// A write that waits for a lock when an erasure of its subject begins is refused once it has
    /// the lock: the erasure may have looked for documents before it.
    #[test]
    fn a_write_that_waited_for_a_lock_sees_the_erasure() {
        let d = std::env::temp_dir().join(format!("oliviadb-state-erasing-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let m = crate::Memory::open(crate::Config::new(&d, oliviadb_testkit::key("master-erasing"))).unwrap();
        let (st, ns) = (&m.state, vec!["prefs".to_string()]);
        let k = item_key("t", "a", &ns, "late");
        let held = st.db.hold(oliviadb_core::otx::LockSet { keys: [k].into(), spans: Default::default() }, WRITE_LOCK_WAIT).unwrap();
        let r = std::thread::scope(|s| {
            let w = s.spawn(|| st.put("t", "a", &ns, "late", json!({"subject": "Alice"}), &Put::default()));
            // Past its first check, and before the lock.
            while st.gate_reads.inflight.lock().unwrap().is_empty() {
                std::thread::yield_now();
            }
            st.mark_erasing_subject("t", "Alice");
            drop(held);
            w.join().unwrap()
        });
        assert!(matches!(&r, Err(StateError::Unavailable(e)) if e == crate::memory::ERASURE_RUNS), "{r:?}");
        assert!(st.subject_items("t", "Alice").unwrap().is_empty());
        st.unmark_erasing_subject("t", "Alice");
        st.put("t", "a", &ns, "late", json!({"subject": "Alice"}), &Put::default()).unwrap();
        drop(m);
        let _ = std::fs::remove_dir_all(&d);
    }
}
