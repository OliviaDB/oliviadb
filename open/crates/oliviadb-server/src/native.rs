// SPDX-License-Identifier: Apache-2.0
//! The native data plane: aggregates declared in the schema language (`spec/schema.md`)
//! served over the network API under access profiles (`docs/network-api.md`, "Native
//! aggregates").
//!
//! * Routes: `GET /v1/aggregates/<path>` reads a node (a path ending with a key) or lists
//!   the nodes of a type (a path ending with the aggregate or a type name); `POST` inserts
//!   a node, `PATCH` changes fields of one, `DELETE` deletes one with its subtree; `POST
//!   /v1/txn` runs several writes as one transaction; `GET /v1/lookup/<index>` enters an
//!   aggregate through a declared index; `POST /v1/search/<aggregate>` ranks its visible
//!   text within a token budget; `POST /v1/admin/aggregates/erase` shreds a data subject.
//!   Paths: [`keys`].
//! * Storage: a tenant's nodes of one aggregate are path keys under `a <tenant> 0x00
//!   <aggregate> 0x00` in the agent-state tree, so they replicate, sync and are admitted on
//!   a high-availability pair as agent state is. Index and reference entries live under
//!   `x <tenant> 0x00` in the same tree ([`index`]).
//! * Every stored version carries the number of the layout it was written with
//!   ([`oliviadb_core::meta`]), registered in the tree's layout registry by the first write
//!   that uses it; every read decodes a version by its writer's layout
//!   ([`oliviadb_schema::codec`]) and adds the defaults of fields a newer layout has.
//! * An aggregate with `subject` seals every node's data under a key of its data subject
//!   (the root key), held in the key store as agent memory's subject keys are; erasing
//!   the subject destroys the key, so the data in the store (history, logs) and in backups
//!   made after the erasure can no longer be decrypted; a backup of the keys taken earlier
//!   still holds the key until it is destroyed.
//! * Writes are optimistic transactions ([`oliviadb_core::otx`]) ([`mod@write`]).
//! * The change stream (`GET /v1/changes?path=<aggregate path>`) reads the tree's change
//!   journal and decodes each version by its writer's layout.
//! * [`maint`]: asynchronous indexes, the garbage collection of history per `history`.
//!
//! What a caller sees is what its profile grants: paths (403 otherwise), fields
//! (`fields(...)`, `except`), rows (`rows ... where`, with the caller's attributes), masks
//! (`mask`, `pii masked`), consistency, as-of reads and the quota.

pub(crate) mod api_doc;
pub mod build;
pub(crate) mod bulk;
mod catalog;
pub(crate) mod expiry;
mod fast;
mod fetch;
mod gap;
pub(crate) mod handle;
pub mod index;
mod keycheck;
pub(crate) mod lag;
pub(crate) use index::{open_cursor, seal_cursor};
pub mod keys;
pub mod maint;
#[cfg(test)]
mod probe;
pub mod propose;
mod query;
mod relocate;
mod rename;
#[doc(hidden)]
pub mod rows;
mod seen;
pub(crate) mod stats;
pub mod store;
mod subtree;
pub(crate) mod textix;
pub(crate) mod vector;
pub mod write;

use crate::auth::Caller;
use crate::{App, Problem};
pub use keys::pct_encode;
use keys::{Committed, Cursor, PStep, ReadView, Snap, Src, Step, internal, inv};
use oliviadb_core::Txn;
use oliviadb_core::json::Json;
use oliviadb_core::layout::Layout;
use oliviadb_core::meta::Meta;
use oliviadb_core::otx::TxReport;
use oliviadb_core::sync::RwLockExt;
use oliviadb_memory::Memory;
use oliviadb_memory::state::{NATIVE, NATIVE_JOURNAL, NATIVE_LAYOUTS};
use oliviadb_schema::codec::{Codec, layout_json};
use oliviadb_schema::guard::{Access, Decision, Guard};
use oliviadb_schema::ir::{KeyPart, MaskHow, NodeType, OnDelete, OnErase, RowCond, RowOp, Schema, Type, Verb};
use oliviadb_schema::plan::Deployed;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use store::{Store, Transaction};

/// How a transaction under a handle ended.
enum Ran<T> {
    Committed(T, TxReport),
    /// The handle has a receipt already.
    Answered(store::Receipt),
    Closed,
    Failed(Problem),
}

/// Largest listing of one call, and the default.
pub const MAX_LIST: usize = 1000;
/// The most nodes a page of a filtered listing examines (spec/native-protocol.md 4.6).
const MAX_FILTER_SCAN: usize = 1000;
pub const DEFAULT_LIST: usize = 100;
/// Largest tree (`?tree=true`) one get returns.
pub const MAX_TREE: usize = 1000;
/// Largest `depth` of a tree read.
pub const MAX_DEPTH: usize = 1000;
/// Paths of one `batchGet`, and with `tree`.
pub const MAX_BATCH: usize = 100;
pub const MAX_BATCH_TREE: usize = 10;
/// History kept at least, whatever the aggregates' `history` says: change-stream
/// consumers resume within it.
pub const MIN_HISTORY_MS: u64 = 86_400_000;

/// A `ref` field: where its value points.
pub(crate) struct RefInfo {
    pub field: String,
    /// The target's aggregate.
    pub agg: String,
    /// Relative targets (`../X`): how many levels up from the referring node the path
    /// starts; `None`: from the target aggregate's root.
    pub up: Option<usize>,
    /// The type names below the start, each a level of the value.
    pub types: Vec<String>,
    pub on_delete: OnDelete,
    pub on_erase: OnErase,
    /// The field is `optional`: an empty value means no reference and is stored as null.
    pub optional: bool,
    /// The reference is a key part of the type (spec/schema.md 4.15), at this index, not a field:
    /// its value is the key text, it is checked when the node is inserted, and it never changes.
    pub key_part: Option<usize>,
    /// `by INDEX`: the value names a node by the unique index of the target type, not by its path
    /// (spec/schema.md 4.16).
    pub by: Option<String>,
}

#[derive(Default)]
struct ReadPlan {
    path: String,
    access: &'static str,
    index: &'static str,
    visited: usize,
}

pub(crate) struct TypeInfo {
    pub name: String,
    /// `Agg/Child/...`
    pub tpath: String,
    pub key: Vec<KeyPart>,
    pub node: NodeType,
    pub parent: Option<usize>,
    pub children: Vec<usize>,
    /// The current layout, its number in the registry (0 until a write registers it) and
    /// its codec.
    pub layout_def: Layout,
    pub layout: AtomicU32,
    pub codec: Arc<Codec>,
    pub refs: Vec<RefInfo>,
    /// The type's listing index (spec/schema.md 4.8), if it declares one.
    pub listing: Option<Listing>,
    /// `expires` (spec/schema.md 4.12).
    pub expiry: Option<expiry::ExpiryInfo>,
    /// `check` rules (spec/schema.md 4.13): name, canonical text and the parsed rule, with the
    /// names they may use.
    pub checks: Vec<(String, String, oliviadb_schema::rule::Expr)>,
    pub rule_scope: oliviadb_schema::rule::Scope,
    /// `condition` declarations (spec/schema.md 4.21), asked for by name with `require`.
    pub conditions: Vec<Declared>,
}

/// A `condition` of a node type, read for evaluation.
pub(crate) struct Declared {
    pub name: String,
    pub after: bool,
    pub text: String,
    pub expr: oliviadb_schema::rule::Expr,
}

/// A type's listing index: the fields its entries carry (empty: keys only), whether they are
/// all of the type's fields, and where the others lie in a value of the current layout (they
/// are cleared in the entry).
pub(crate) struct Listing {
    pub include: Vec<String>,
    pub all: bool,
    pub zero: Vec<oliviadb_schema::codec::FieldAt>,
    /// The entries are complete for this declaration (the store's mark says so); until
    /// then listings read the nodes.
    pub built: std::sync::atomic::AtomicBool,
    /// What the entries depend on beside the declaration ([`IndexInfo::built_over`]).
    over: RwLock<String>,
}

impl Listing {
    /// What the store's mark of a complete index holds: the declaration it was built for.
    pub(crate) fn mark(&self) -> Vec<u8> {
        // Entries another release built over versions it reads otherwise are not taken for these.
        let over = self.over.read_ok();
        let sep = if over.is_empty() { "" } else { " " };
        format!("listing v1 include({}){sep}{over}", self.include.join(",")).into_bytes()
    }
}

pub(crate) use oliviadb_schema::ordered::{IdxSrc, IndexInfo};

pub(crate) struct Agg {
    /// The aggregate's declaration in the schema language (the deployed schema reduced to
    /// it, as `oliviadb schema fmt` writes it): the source text its layouts are registered
    /// with (`spec/schema.md` 4.2).
    pub source: String,
    pub name: String,
    pub core: oliviadb_core::schema::Schema,
    pub types: Vec<TypeInfo>,
    /// Nodes sealed under the data subject's key (the root key).
    pub subject: bool,
    pub history_ms: Option<u64>,
}

/// The aggregates a server serves natively, with their layouts and indexes.
pub struct Native {
    pub(crate) aggs: BTreeMap<String, Agg>,
    pub(crate) indexes: Vec<IndexInfo>,
    vectors: vector::Indexes,
    texts: textix::Indexes,
    /// Aggregates of the schema that are not served here, and why.
    refused: BTreeMap<String, String>,
    codecs: RwLock<HashMap<u32, Arc<Codec>>>,
    /// Writer layouts as they read under a deployed one ([`Native::read_codec`]), by layout
    /// number: the deployed layout's id and the codec.
    followed: RwLock<HashMap<u32, Followed>>,
    mem: Arc<Memory>,
    store: Option<Arc<dyn Store>>,
    /// History kept at least (ms; [`MIN_HISTORY_MS`] unless a test lowers it).
    pub min_history_ms: AtomicU64,
    /// Tests of an interrupted erasure: give up at this point of one (1 to 3; 0: never).
    #[doc(hidden)]
    pub erase_stop: std::sync::atomic::AtomicU8,
    /// The server's history keeper, once it has one.
    keeper: std::sync::OnceLock<Arc<oliviadb_core::retention::Keeper>>,
    /// Most nodes and most bytes (keys and values) a search reads
    /// ([`index::MAX_SEARCH_NODES`], [`index::MAX_SEARCH_BYTES`] unless a test lowers them).
    pub search_max_nodes: AtomicU64,
    pub search_max_bytes: AtomicU64,
    /// Most journal entries one trimming commit deletes, and most commits one maintenance pass
    /// makes ([`maint::TRIM_PORTION_KEYS`], no limit but its time unless a test lowers them).
    pub trim_portion_keys: AtomicU64,
    pub trim_pass_portions: AtomicU64,
    /// Some type declares `expires`.
    pub(crate) has_expiry: bool,
    /// The schema's views (spec/schema.md 4.19), resolved.
    pub(crate) views: Vec<(String, oliviadb_schema::view::Resolved)>,
    /// The time expiry is read against when a test fixed it (microseconds; 0: the server's clock).
    expiry_clock_us: std::sync::atomic::AtomicI64,
    /// Where the removal of expired nodes goes on, and what it counted.
    expiry_cursor: std::sync::Mutex<Vec<u8>>,
    /// Idempotency keys of running requests (spec/schema.md 6.4, `in-progress`).
    idem_running: write::RunningKeys,
    /// Where the last pass over the idempotency records stopped.
    idem_cursor: std::sync::Mutex<Vec<u8>>,
    pub(crate) expiry_stats: Arc<expiry::ExpiryStats>,
    /// Pages an index build commits between two log syncs (`build::GROUP_PAGES` unless a
    /// test lowers it).
    pub build_group_pages: std::sync::atomic::AtomicU32,
    // Scheduling hint only. The mark at the reader's snapshot is authoritative.
    checking_indexes: std::sync::atomic::AtomicBool,
    /// When the duplicates of an index were last written to the log.
    duplicates_logged: std::sync::Mutex<HashMap<String, std::time::Instant>>,
    /// The start could not write the index records ([`build`]).
    unwritten: std::sync::atomic::AtomicBool,
    /// The schema as deployed (canonical JSON, every node type's code in it), and whether
    /// the registry holds it.
    deployed: Vec<u8>,
    deployed_recorded: std::sync::atomic::AtomicBool,
    /// When expired idempotency records were last looked for (ms).
    /// Name and version of the schema served (the deployed one), shown by the catalog.
    schema_name: String,
    schema_version: i64,
}

/// The fields a node shows a caller, by name: masked text, or the value.
type ShownPairs = Vec<(String, Result<String, Json>)>;

/// One writer layout under deployed ones: each deployed layout's id and the codec.
type Followed = Vec<(String, Arc<Codec>)>;

/// Whether versions of `cur`'s node type were written while one of `fields` had another name.
fn renamed<'a>(written: &[Codec], cur: &Codec, fields: impl Iterator<Item = &'a String> + Clone) -> bool {
    written.iter().filter(|w| w.node_type == cur.node_type).any(|w| fields.clone().any(|f| cur.renamed_since(w, f)))
}

/// What an index over `fields` of `cur`'s node type depends on beside its declaration, by the
/// layouts the store's versions were `written` with ([`IndexInfo::built_over`]).
fn built_over<'a>(written: &[Codec], cur: &Codec, fields: impl Iterator<Item = &'a String> + Clone) -> String {
    let mut over = vec![];
    if renamed(written, cur, fields.clone()) {
        over.push("by field number".to_string());
    }
    let of_type: Vec<&Codec> = written.iter().filter(|w| w.node_type == cur.node_type).collect();
    let backfills: BTreeMap<u32, String> = fields.filter_map(|f| cur.backfill_read(&of_type, f)).map(|(n, v)| (n, v.canonical())).collect();
    over.extend(backfills.into_iter().map(|(n, v)| format!("backfill {n}={v}")));
    over.join(" ")
}

/// A node the caller sees: its fields and the layout they were written with.
type Seen = (Vec<(String, Json)>, String);

/// What a stored version holds for a reader.
pub(crate) enum Opened {
    Fields(Vec<(String, Json)>, String),
    /// The node's expiry has come (`expires`): a reader does not see it.
    Expired,
    /// The data subject was erased: its key is destroyed.
    Erased,
}

impl From<oliviadb_core::Error> for Problem {
    fn from(e: oliviadb_core::Error) -> Problem {
        match e {
            oliviadb_core::Error::Corruption(_) => Problem::new(500, "data-damaged", e.to_string()),
            e => internal(e),
        }
    }
}

pub use oliviadb_schema::codec::unservable;

// The layout registry of native data: `d/<digest>` -> number (4 bytes) and the canonical
// JSON; `n/<number>` -> digest; `next` -> the next number; `s/<digest><source>`; `x/<SHA-256
// of a source text>` -> the text.
fn rk(kind: &[u8], rest: &[u8]) -> Vec<u8> {
    [NATIVE_LAYOUTS, kind, rest].concat()
}

fn register(tx: &mut dyn Transaction, l: &Layout, source: &oliviadb_core::layout::Source) -> Result<u32, Problem> {
    let d = l.digest();
    let n = match tx.get(&rk(b"d/", &d))? {
        Some(v) => u32::from_be_bytes(v[..4].try_into().map_err(|_| oliviadb_core::Error::Corruption("layout registry entry".into()))?),
        None => {
            let n = match tx.get(&rk(b"next", b""))? {
                Some(v) => u32::from_be_bytes(v[..4].try_into().map_err(|_| oliviadb_core::Error::Corruption("layout registry next".into()))?),
                None => 1,
            };
            tx.put(&rk(b"d/", &d), &[&n.to_be_bytes()[..], l.canonical().as_bytes()].concat())?;
            tx.put(&rk(b"n/", &n.to_be_bytes()), &d)?;
            tx.put(&rk(b"next", b""), &(n + 1).to_be_bytes())?;
            n
        }
    };
    let sk = rk(b"s/", &[&d[..], source.to_json().canonical().as_bytes()].concat());
    if tx.get(&sk)?.is_none() {
        tx.put(&sk, b"")?;
    }
    if let Some(t) = &source.text {
        let xk = rk(b"x/", &oliviadb_core::sha256::digest(t.as_bytes()));
        if tx.get(&xk)?.is_none() {
            tx.put(&xk, t.as_bytes())?;
        }
    }
    Ok(n)
}

/// What a server serves over the data of `metadata`: `schema` checked against the deployed
/// schema the store records (`deployed_schema`), and that record as it is stored.
#[allow(clippy::type_complexity)]
fn resolve_schema(
    metadata: &dyn Fn(&mut dyn FnMut(&mut dyn Src) -> Result<(), Problem>) -> Result<(), Problem>,
    schema: &Schema,
) -> Result<(Option<Vec<u8>>, Schema), String> {
    let (mut recorded, mut offline) = (None, None);
    metadata(&mut |src| {
        recorded = src.get(&rk(b"deployed", b""))?;
        offline = src.get(&oliviadb_dli::registry::deployed_schema_key())?;
        Ok(())
    })
    .map_err(|e| format!("deployed schema: {}", e.detail))?;
    // Fields written without a number take theirs from what this store has deployed, before
    // anything compares the schemas by number (spec/schema.md 4.22).
    let mut layouts = vec![];
    metadata(&mut |src| {
        layouts = registered_layouts(src)?;
        Ok(())
    })
    .map_err(|e| format!("deployed schema: {}", e.detail))?;
    let floors = oliviadb_schema::numbers::highest(layouts.iter());
    let schema = &settle_numbers(schema, recorded.as_deref(), offline.as_deref(), &floors, &layouts)?;
    let mut before = None;
    // A node type the new schema drops is accepted when no node of it is stored (#591).
    let mut vacant = std::collections::BTreeSet::new();
    metadata(&mut |src| {
        recorded = src.get(&rk(b"deployed", b""))?;
        before = deployed_in(src, recorded.as_deref())?;
        if let Some(d) = &before {
            vacant = vacant_removed_types(src, &d.schema, schema)?;
        }
        Ok(())
    })
    .map_err(|e| format!("deployed schema: {}", e.detail))?;
    let schema = &deployed_schema(before.as_ref(), schema, &|a, t| vacant.contains(&(a.to_string(), t.to_string())))?;
    Ok((recorded, schema.clone()))
}

/// Whether the server of this version would deploy `schema` over the data of the memory
/// directory `dir`, without opening it for writing: the state tree is read through a view that
/// writes nothing. The refusal is the one [`Native::open`] gives. `Ok` for a directory with no
/// state tree yet.
pub fn check_schema(dir: &std::path::Path, schema: &Schema) -> Result<(), String> {
    let tree = dir.join("state");
    if !tree.join("CURRENT").is_file() {
        return Ok(());
    }
    let tree = tree.to_str().ok_or("the path is not UTF-8")?;
    let view = oliviadb_core::view::ReadView::arc(oliviadb_core::vfs::OsVfs::arc());
    let db = oliviadb_core::Db::open(view, tree, oliviadb_core::Options::default(), Arc::new(oliviadb_core::clock::SystemClock))
        .map_err(|e| format!("{tree}: {e}"))?;
    let metadata = |f: &mut dyn FnMut(&mut dyn Src) -> Result<(), Problem>| f(&mut Snap { db: &db, txn: Txn::new(u64::MAX) });
    resolve_schema(&metadata, schema).map(drop)
}

/// The deployed schema of the tree behind `src` ([`oliviadb_schema::plan::deployed_record`]):
/// the server's own record or that of a later offline step (`oliviadb schema apply`,
/// `oliviadb migrate`), whichever is newer. `served` is the server's record.
fn deployed_in(src: &mut dyn Src, served: Option<&[u8]>) -> Result<Option<Deployed>, Problem> {
    let read = |what: &str, b: &[u8]| -> Result<Schema, Problem> {
        let text = std::str::from_utf8(b).map_err(|_| internal(format!("the {what} is not UTF-8")))?;
        oliviadb_schema::canon::parse_json(text).map_err(|e| internal(format!("the {what}: {e}")))
    };
    let served = served.map(|b| read("deployed schema record", b)).transpose()?;
    let offline = src.get(&oliviadb_dli::registry::deployed_schema_key())?.map(|b| read("schema deployed by an offline step", &b)).transpose()?;
    let prefix = oliviadb_dli::registry::migration_key_prefix();
    let steps = src.scan(&prefix, oliviadb_core::pathkey::prefix_successor(&prefix).as_deref())?;
    let forced = oliviadb_dli::registry::forced_version(steps.iter().map(|(_, v)| v.as_slice()));
    let mut failed = None;
    let r = oliviadb_schema::plan::deployed_record(served, offline, forced, NATIVE, &mut |a, z| {
        src.scan(a, z).map_err(|e| {
            failed = Some(e);
            "scan failed".to_string()
        })
    });
    let mut deployed = match (r, failed) {
        (_, Some(e)) => return Err(e),
        (r, None) => r.map_err(internal)?,
    };
    if let Some(d) = &mut deployed {
        oliviadb_schema::numbers::repair(&mut d.schema, &registered_layouts(src)?);
    }
    Ok(deployed)
}

/// The layouts this store has registered.
fn registered_layouts(src: &mut dyn Src) -> Result<Vec<Layout>, Problem> {
    let mut layouts = vec![];
    for (_, v) in src.scan(&rk(b"d/", b""), Some(&rk(b"d0", b"")))? {
        if let Some(Ok((l, _))) = v.get(4..).and_then(|x| std::str::from_utf8(x).ok()).map(Layout::parse) {
            layouts.push(l);
        }
    }
    Ok(layouts)
}

/// The configured schema with every field's number: what its file or lock states, else what the
/// store's deployed record gives the name, else a new one (spec/schema.md 4.22). The result is
/// recorded with the schema, so that every node of a cluster reads the same numbers from it.
fn settle_numbers(
    configured: &Schema,
    recorded: Option<&[u8]>,
    offline: Option<&[u8]>,
    floors: &std::collections::HashMap<String, u32>,
    layouts: &[Layout],
) -> Result<Schema, String> {
    let read = |b: Option<&[u8]>| b.and_then(|b| std::str::from_utf8(b).ok()).and_then(|t| oliviadb_schema::canon::parse_json(t).ok());
    let old = match (read(recorded), read(offline)) {
        (Some(r), Some(o)) => Some(if o.version > r.version { o } else { r }),
        (r, o) => r.or(o),
    };
    let old = old.map(|mut o| {
        oliviadb_schema::numbers::repair(&mut o, layouts);
        o
    });
    let new_here = oliviadb_schema::numbers::unsettled(configured);
    let mut schema = configured.clone();
    oliviadb_schema::numbers::assign(&mut schema, &Default::default(), old.as_ref(), &|t| floors.get(t).copied().unwrap_or(0))
        .map_err(|r| format!("schema {}:\n{}", configured.name, r.iter().map(|x| x.msg.as_str()).collect::<Vec<_>>().join("\n")))?;
    if !new_here.is_empty() {
        eprintln!(
            "schema {}: no lock file states the numbers of {} field(s); they are taken from the deployed schema (commit the file `oliviadb schema lock SCHEMA.olv --against STORE` writes, spec/schema.md 4.22)",
            schema.name,
            new_here.len()
        );
    }
    Ok(schema)
}

/// The node types the deployed schema has and `configured` drops, of which no node is stored, as (aggregate,
/// type path). Looks at the data only when a type is dropped: one pass over the node keys, each read by the
/// deployed schema's own key layout (the types keep their codes), so a stored node of a dropped type is
/// found whatever its tenant and parent (#591).
fn vacant_removed_types(src: &mut dyn Src, old: &Schema, configured: &Schema) -> Result<std::collections::BTreeSet<(String, String)>, Problem> {
    let mut failed = None;
    let r = oliviadb_schema::plan::vacant_removed_types(old, configured, NATIVE, &mut |a, z| {
        src.scan(a, z).map_err(|e| {
            failed = Some(e);
            "scan failed".to_string()
        })
    });
    match (r, failed) {
        (_, Some(e)) => Err(e),
        (Ok(v), None) => Ok(v),
        (Err(m), None) => Err(internal(m)),
    }
}

/// What a refusal adds when a forced offline step was left aside: how to get out.
fn set_aside(d: &Deployed) -> String {
    if d.set_aside.is_empty() {
        return String::new();
    }
    format!(
        "\n`migrate --allow-breaking` recorded version {} with changes that the stored data does not follow:\n{}\nstart the server with a schema file of a version above {} that keeps them as version {} had them",
        d.floor,
        d.set_aside.join("\n"),
        d.floor,
        d.schema.version
    )
}

/// The schema this server deploys over what its data was written with (`spec/schema.md` 4.5,
/// "Schema evolution checks"): node types already deployed keep the codes their keys were
/// written with, a new type takes a free code between its siblings', and a change the stored
/// data cannot follow (`oliviadb_schema::plan`, breaking) is refused, naming each change.
/// Every node type's code is written out, so the record names them all.
pub(crate) fn deployed_schema(recorded: Option<&Deployed>, configured: &Schema, empty: &dyn Fn(&str, &str) -> bool) -> Result<Schema, String> {
    let mut deployed = match recorded {
        None => configured.clone(),
        Some(d) => {
            let old = &d.schema;
            // A server that has served a schema does not go back to an older version of it, breaking
            // or not: clients generated from the newer one may be running (#291).
            if old.name == configured.name && configured.version < d.floor {
                return Err(format!(
                    "schema {} version {} is older than the deployed version {}: the store holds a newer deployed schema (written by `oliviadb migrate`, \
                     `oliviadb schema apply` or a server that deployed it); start the server with the schema file of version {} or later (docs/migrations.md){}",
                    configured.name,
                    configured.version,
                    d.floor,
                    d.floor,
                    set_aside(d)
                ));
            }
            let p = oliviadb_schema::plan::plan_with(old, configured, empty);
            // The plan's rule that a new version number comes with a change is for deploying
            // with `oliviadb schema apply`; a restart with an edited file of the same number
            // is served as before. What the data or the callers cannot follow is refused.
            let refused: Vec<String> = p.changes.iter().filter(|c| c.breaking && c.what != "schema").map(|c| format!("{}: {}", c.what, c.change)).collect();
            if !refused.is_empty() {
                return Err(format!(
                    "schema {} version {} cannot replace the deployed schema {} version {} (oliviadb schema plan):\n{}{}",
                    configured.name,
                    configured.version,
                    old.name,
                    old.version,
                    refused.join("\n"),
                    set_aside(d)
                ));
            }
            p.deployed
        }
    };
    for a in &mut deployed.aggregates {
        fn fill(n: &mut oliviadb_schema::ir::NodeType, i: &mut u16) {
            *i += 1;
            if n.code.is_none() {
                n.code = Some(oliviadb_core::schema::CODE_GAP.wrapping_mul(*i));
            }
            for c in &mut n.children {
                fill(c, i);
            }
        }
        // Declared codes win; the others are the engine's pre-order codes, as before.
        if a.root.key_format == 2 {
            fill(&mut a.root, &mut 0);
        }
    }
    Ok(deployed)
}

/// A JSON value of the codec as a serde value (numbers keep their text).
pub(crate) fn sv(j: &Json) -> Value {
    match j {
        Json::Null => Value::Null,
        Json::Bool(b) => json!(b),
        Json::Int(i) => json!(i),
        Json::Num(s) => serde_json::from_str(s).unwrap_or(Value::String(s.clone())),
        Json::Str(s) => json!(s),
        Json::Arr(a) => Value::Array(a.iter().map(sv).collect()),
        Json::Obj(o) => Value::Object(o.iter().map(|(k, v)| (k.clone(), sv(v))).collect()),
    }
}

/// A version or other integer above 2^53 - 1 as a string (`docs/network-api.md`).
/// Whether the wall-clock time a version stands for (`milliseconds since 1970 << 16`, the
/// counter in the low 16 bits) has been reached on this node: a read as of such a version is
/// answerable, by the newest state when nothing was committed since.
pub(crate) fn version_is_past(v: u64) -> bool {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    (v >> 16) <= now
}

/// The 410 of a read as of a version older than the versions kept (spec/native-protocol.md 4.10):
/// it names the oldest version and the first time that can still be read.
fn below_floor(as_of: u64, kept: u64) -> Problem {
    let time = oliviadb_schema::codec::timestamp_text(((kept >> 16) as i64).saturating_mul(1000));
    Problem::new(410, "gone", format!("as_of {as_of} is older than the versions kept ({kept}, {time})"))
        .with("oldest_version", kept.to_string())
        .with("oldest_time", time)
}

/// The longest a read waits for the moment of its `as_of` to arrive (spec/native-protocol.md 4.10).
const AS_OF_WAIT_MS: u64 = 1000;

/// A read as of a moment that has not yet arrived on this node's clock waits for it, up to
/// [`AS_OF_WAIT_MS`], so that `as_of` = the client's "now" is answered by the newest state when the
/// two clocks differ by a few milliseconds (OliviaDB/oliviadb#568); a moment still further ahead is
/// `not-yet-visible` after the wait.
fn wait_until_past(a: u64) {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    let ahead = (a >> 16).saturating_sub(now);
    if ahead > 0 {
        std::thread::sleep(std::time::Duration::from_millis(ahead.min(AS_OF_WAIT_MS) + 1));
    }
}

/// `as_of` as a request gives it (spec/native-protocol.md 4.3): a version (digits), or a time, an
/// RFC 3339 date-time, which is the newest version of that millisecond (`milliseconds since 1970
/// << 16`, the counter all ones). A time that has passed with no commit since reads the newest state
/// ([`version_is_past`]); one still to come is `not-yet-visible`.
pub(crate) fn parse_as_of(text: &str) -> Result<u64, Problem> {
    if !text.is_empty() && text.bytes().all(|c| c.is_ascii_digit()) {
        return text.parse::<u64>().map_err(|_| Problem::new(400, "invalid-request", "as_of: a version or an RFC 3339 time"));
    }
    let bad = |e: String| Problem::new(400, "invalid-request", format!("as_of: a version (digits) or a time (RFC 3339, such as 2026-11-30T23:59:59Z): {e}"));
    let (micros, _) = oliviadb_schema::codec::parse_timestamp_cmp(text).map_err(bad)?;
    let ms = micros.div_euclid(1000);
    if !(0..(1i64 << 47)).contains(&ms) {
        return Err(bad(format!("{text:?} is outside the years 1970 to 6429")));
    }
    Ok(((ms as u64) << 16) | 0xFFFF)
}

/// A version (or another 64-bit value of an answer) as the OpenAPI document types it: always a
/// decimal string, whatever its size (a check-only transaction answers version `"0"`, #313).
pub(crate) fn big(v: u64) -> Value {
    json!(v.to_string())
}

// ---- JSON written straight into the answer ----
//
// Reads write their answer as JSON text from the stored nodes, with no `serde_json::Value`
// tree in between (building that tree and writing it out took 23-25 % of a large read's CPU:
// docs/benchmarks.md, "Why reads are slower"). The text is the one the `Value` path wrote:
// objects with their keys in sorted order (serde_json's default map), strings escaped by
// serde_json.

/// A JSON string.
pub(crate) fn write_str(out: &mut Vec<u8>, s: &str) {
    serde_json::to_writer(&mut *out, s).expect("writing to a vector");
}

/// [`big`], written.
pub(crate) fn write_big(out: &mut Vec<u8>, v: u64) {
    write_str(out, &v.to_string());
}

/// [`sv`], written.
pub(crate) fn write_sv(out: &mut Vec<u8>, j: &Json) {
    match j {
        Json::Null => out.extend_from_slice(b"null"),
        Json::Bool(b) => out.extend_from_slice(if *b { b"true" } else { b"false" }),
        Json::Int(i) => out.extend_from_slice(i.to_string().as_bytes()),
        Json::Num(_) => serde_json::to_writer(&mut *out, &sv(j)).expect("writing to a vector"),
        Json::Str(s) => write_str(out, s),
        Json::Arr(a) => {
            out.push(b'[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                write_sv(out, x);
            }
            out.push(b']');
        }
        Json::Obj(o) => {
            // In key order, a later duplicate replacing an earlier one, as `sv`'s map does.
            let m: BTreeMap<&str, &Json> = o.iter().map(|(k, v)| (k.as_str(), v)).collect();
            out.push(b'{');
            for (i, (k, v)) in m.into_iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                write_str(out, k);
                out.push(b':');
                write_sv(out, v);
            }
            out.push(b'}');
        }
    }
}

/// An answer: a JSON value, or JSON text written straight from stored nodes (reads).
pub enum Reply {
    Json(Value),
    Raw(Vec<u8>),
}

impl Reply {
    /// The answer as a value (the text parsed: for callers inside the process and tests).
    pub fn into_value(self) -> Value {
        match self {
            Reply::Json(v) => v,
            Reply::Raw(b) => serde_json::from_slice(&b).expect("the server writes valid JSON"),
        }
    }
}

pub(crate) use oliviadb_schema::ordered::text_of;

pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// What one caller's call may see: its profile, attributes and the tenant's token key.
pub(crate) struct View<'a> {
    pub guard: Arc<Guard>,
    pub caller: &'a Caller,
    pub tkey: [u8; 32],
    /// A write applying an approved proposal: its id, who approved it and with what reason
    /// (the audit line of the transaction names them, issue 131).
    pub via: Option<(String, String, String)>,
}

impl View<'_> {
    pub fn tenant(&self) -> &str {
        &self.caller.identity.tenant
    }
}

/// A failed native transaction: refused before it was done (503, retryable), done but
/// not confirmed (504, outcome unknown: not safe to resend blindly), or an internal error.
/// A query parameter the route does not take is refused by name (400), not ignored: a
/// misspelled `offset` or `limt` must not look like a read that worked (issue 173).
pub(crate) fn refuse_unknown_params(q: &BTreeMap<String, String>, route: &str, accepted: &[&str]) -> Result<(), Problem> {
    match q.keys().find(|k| !accepted.contains(&k.as_str())) {
        None => Ok(()),
        Some(k) => Err(Problem::new(400, "invalid-request", format!("unknown query parameter {k:?} for {route} (it takes: {})", accepted.join(", ")))
            .with("parameter", k.as_str())),
    }
}

pub(crate) fn state_problem(e: oliviadb_memory::state::StateError) -> Problem {
    use oliviadb_memory::state::StateError;
    match e {
        StateError::Unavailable(m) if Problem::model_refused(&m).is_some() => Problem::model_refused(&m).unwrap(),
        StateError::Unavailable(m) => {
            if m.contains(oliviadb_core::error::FROZEN) {
                Problem::new(503, "unavailable", m)
            } else {
                let mut p = Problem::new(503, "unavailable", format!("unavailable (retryable): {m}"));
                p.retryable = true;
                p
            }
        }
        e @ StateError::Unconfirmed { version, .. } => Problem::outcome_unknown(Some(version), e.to_string()),
        e => internal(e),
    }
}

pub(crate) fn problem_of(d: &Decision) -> Problem {
    let frozen = d.status == 503 && d.reason.contains(oliviadb_core::error::FROZEN);
    let mut p = match d.status {
        429 => Problem::new(429, "too-many-requests", format!("quota exceeded: {}", d.reason)),
        503 if frozen => Problem::new(503, "unavailable", d.reason.clone()),
        503 => Problem::new(503, "unavailable", format!("unavailable (retryable): {}", d.reason)),
        413 => Problem::new(413, "txn-too-large", format!("{}: {}", oliviadb_mcp::REFUSED_BY_PROFILE, d.reason)),
        _ => Problem::new(403, "forbidden", format!("{}: {}", oliviadb_mcp::REFUSED_BY_PROFILE, d.reason)),
    };
    p.retryable = d.status == 429 || (d.status == 503 && !frozen);
    if let Some((grant, limit)) = &d.limit {
        p = p.with("grant", grant.as_str()).with("limit", *limit);
    }
    // A transaction that crossed the profile's scope: which scope, and the records it crossed
    // (issue 94): a service tells "switch to a saga or `txn scope cross`" from "not granted".
    if let Some((scope, records)) = &d.txn {
        p = p.with("scope", scope.as_str());
        if !records.is_empty() {
            p = p.with("records", json!(records));
        }
    }
    p
}

/// Whether a row condition holds for a field value (`None`: the node has no such field).
/// `$user.<a>` is the caller's attribute `a`; with `in` an attribute holding a list
/// separated by commas gives each element. Positive conditions fail on a missing value
/// (fail closed), as agent policies do.
fn row_holds(c: &RowCond, have: Option<&str>, user: &HashMap<String, String>) -> bool {
    let vals: Vec<String> = c
        .values
        .iter()
        .flat_map(|v| match v.strip_prefix("$user.") {
            Some(a) => match user.get(&a.to_ascii_lowercase()) {
                Some(x) if c.op == RowOp::In => x.split(',').map(|s| s.trim().to_string()).collect(),
                Some(x) => vec![x.clone()],
                None => vec![],
            },
            None => vec![v.clone()],
        })
        .collect();
    match (c.op, have) {
        (RowOp::Eq, Some(h)) => vals.len() == 1 && vals[0] == h,
        (RowOp::In, Some(h)) => vals.iter().any(|v| v == h),
        // An absent field, or a `$user` attribute the caller does not have, compares to nothing.
        (RowOp::Ne, Some(h)) => !vals.is_empty() && !vals.iter().any(|v| v == h),
        _ => false,
    }
}

/// The relationship target of a `ref` type: (target aggregate, levels up or `None`, type
/// names below).
/// Moves the iterator past every key that starts with `prefix`.
fn seek_past(it: &mut Cursor<'_>, prefix: &[u8]) -> Result<(), Problem> {
    let s = oliviadb_core::pathkey::prefix_successor(prefix).ok_or_else(|| internal("a key prefix without a successor"))?;
    it.seek(&s)
}

fn ref_target(agg: &str, target: &str) -> (String, Option<usize>, Vec<String>) {
    let mut up = 0;
    let mut rest = target;
    while let Some(r) = rest.strip_prefix("../") {
        up += 1;
        rest = r;
    }
    if up > 0 {
        return (agg.to_string(), Some(up), rest.split('/').filter(|s| !s.is_empty()).map(String::from).collect());
    }
    let mut it = rest.split('/');
    let a = it.next().unwrap_or("").to_string();
    (a, None, it.map(String::from).collect())
}

impl Native {
    /// The aggregates of `schema` this server serves and their indexes. Opening writes
    /// nothing (a node that has just become primary opens before it may write): layouts
    /// are registered by the first write that uses them.
    pub fn open(mem: &Arc<Memory>, schema: &Schema) -> Result<Option<Native>, String> {
        Self::open_with_store(mem, schema, None)
    }

    pub(crate) fn open_with_store(mem: &Arc<Memory>, schema: &Schema, store: Option<Arc<dyn Store>>) -> Result<Option<Native>, String> {
        let metadata = |f: &mut dyn FnMut(&mut dyn Src) -> Result<(), Problem>| match &store {
            Some(store) => store.read(&mut |src, _| f(src)),
            None => mem.state.native_read(|db, _| f(&mut Snap { db, txn: Txn::new(u64::MAX) })),
        };
        let (recorded, schema) = resolve_schema(&metadata, schema)?;
        let schema = &schema;
        let deployed = oliviadb_schema::canon::canonical(schema).into_bytes();
        let deployed_recorded = std::sync::atomic::AtomicBool::new(recorded.as_deref() == Some(&deployed[..]));
        let mut aggs = BTreeMap::new();
        let mut refused = BTreeMap::new();
        for a in &schema.aggregates {
            if a.root.key_format != 2 {
                continue;
            }
            if let Some(why) = unservable(a) {
                refused.insert(a.name.clone(), why);
                continue;
            }
            // Placement and partitioning are physical: on one node the record's keys are
            // in key order (`docs/network-api.md`).
            let core = oliviadb_schema::core::core_schema(a, 0)?;
            let mut all = vec![];
            a.root.walk(&a.name, &mut all);
            let mut types = vec![];
            for (i, (tpath, n)) in all.iter().enumerate() {
                let parent = core.types[i].parent;
                let codec = Arc::new(Codec::of(n)?);
                let mut node = (*n).clone();
                node.children = vec![];
                let (layout_def, _) = Layout::from_json(&layout_json(n)?).map_err(|e| e.to_string())?;
                let refs = n
                    .all_fields()
                    .filter_map(|f| match &f.ty {
                        Type::Ref { target, on_delete, on_erase, by } => {
                            let (ta, up, ts) = ref_target(&a.name, target);
                            Some(RefInfo {
                                field: f.name.clone(),
                                agg: ta,
                                up,
                                types: ts,
                                on_delete: *on_delete,
                                on_erase: *on_erase,
                                optional: f.optional,
                                key_part: None,
                                by: by.clone(),
                            })
                        }
                        _ => None,
                    })
                    .chain(n.key.iter().enumerate().filter_map(|(i, k)| match &k.ty {
                        Type::Ref { target, on_delete, on_erase, by } => {
                            let (ta, up, ts) = ref_target(&a.name, target);
                            Some(RefInfo {
                                field: k.name.clone(),
                                agg: ta,
                                up,
                                types: ts,
                                on_delete: *on_delete,
                                on_erase: *on_erase,
                                optional: false,
                                key_part: Some(i),
                                by: by.clone(),
                            })
                        }
                        _ => None,
                    }))
                    .collect();
                types.push(TypeInfo {
                    name: n.name.clone(),
                    tpath: tpath.clone(),
                    key: n.key.clone(),
                    node,
                    parent,
                    children: vec![],
                    layout_def,
                    layout: Default::default(),
                    listing: listing_of(&a.name, n, &codec)?,
                    expiry: expiry::ExpiryInfo::of(n)?,
                    checks: n
                        .checks
                        .iter()
                        .map(|c| {
                            Ok((
                                c.name.clone(),
                                c.expr.clone(),
                                oliviadb_schema::rule::parse_text(&c.expr).map_err(|m| format!("{}: check {}: {m}", n.name, c.name))?,
                            ))
                        })
                        .collect::<Result<_, String>>()?,
                    conditions: n
                        .conditions
                        .iter()
                        .map(|c| {
                            Ok(Declared {
                                name: c.name.clone(),
                                after: c.after,
                                text: c.expr.clone(),
                                expr: oliviadb_schema::rule::parse_text(&c.expr).map_err(|m| format!("{}: condition {}: {m}", n.name, c.name))?,
                            })
                        })
                        .collect::<Result<_, String>>()?,
                    rule_scope: oliviadb_schema::rule::Scope::of(n),
                    codec,
                    refs,
                });
            }
            for i in 0..types.len() {
                if let Some(p) = types[i].parent {
                    types[p].children.push(i);
                }
            }
            let history_ms = a.history.as_deref().map(|h| oliviadb_schema::ir::duration_ms(h).ok_or_else(|| format!("{}: history {h}", a.name))).transpose()?;
            let only =
                Schema { name: schema.name.clone(), version: schema.version, aggregates: vec![a.clone()], indexes: vec![], views: vec![], profiles: vec![] };
            let source = oliviadb_schema::fmt::format(&only);
            aggs.insert(a.name.clone(), Agg { source, name: a.name.clone(), core, types, subject: a.subject.is_some(), history_ms });
        }
        // References into aggregates not served here cannot be checked.
        let names: Vec<String> = aggs.keys().cloned().collect();
        for n in names {
            let bad = aggs[&n].types.iter().flat_map(|t| t.refs.iter().map(move |r| (t, r))).find_map(|(t, r)| {
                let target = aggs.get(&r.agg)?;
                // Resolve the type names below the start.
                let start = match r.up {
                    None => {
                        let mut ty = 0;
                        for name in r.types.iter() {
                            ty = *target.types[ty].children.iter().find(|c| target.types[**c].name == *name)?;
                        }
                        Some(ty)
                    }
                    Some(up) => {
                        let mut ty = target.types.iter().position(|x| x.tpath == t.tpath)?;
                        for _ in 0..up {
                            ty = target.types[ty].parent?;
                        }
                        for name in &r.types {
                            ty = *target.types[ty].children.iter().find(|c| target.types[**c].name == *name)?;
                        }
                        Some(ty)
                    }
                };
                start.is_none().then(|| format!("{}.{}: no target type", t.tpath, r.field))
            });
            let missing = aggs[&n].types.iter().flat_map(|t| t.refs.iter().map(move |r| (t, r))).find(|(_, r)| !aggs.contains_key(&r.agg));
            if let Some((t, r)) = missing {
                let why = format!("{}.{}: refers to {}, which is not served natively", t.tpath, r.field, r.agg);
                aggs.remove(&n);
                refused.insert(n, why);
            } else if let Some(why) = bad {
                aggs.remove(&n);
                refused.insert(n, why);
            }
        }
        let vectors = vector::Indexes::new(mem, schema, &aggs)?;
        let texts = textix::Indexes::new(schema, &aggs)?;
        let mut indexes = vec![];
        for ix in schema.indexes.iter().filter(|i| i.ordered()) {
            let agg_name = ix.on.split('/').next().unwrap_or("");
            let Some(agg) = aggs.get(agg_name) else { continue };
            let ty = agg.types.iter().position(|t| t.tpath == ix.on).ok_or_else(|| format!("index {}: no type {}", ix.name, ix.on))?;
            indexes.push(IndexInfo::new(ix, ty, &agg.types[ty].node)?);
        }
        if aggs.is_empty() && refused.is_empty() {
            return Ok(None);
        }
        let mut codecs = HashMap::new();
        // No data subjects over a store: so its receipts (and the key records it holds) have
        // nothing an erasure would have to reach. Lifting this needs both sealed first, as
        // the key records of the server's own store are.
        if store.is_some()
            && (aggs.values().any(|a| a.subject || a.history_ms.is_some() || a.types.iter().any(|t| t.listing.is_some()))
                || indexes.iter().any(|i| i.asynchronous)
                || !vectors.is_empty())
        {
            return Err("alternate native storage does not support data subjects, history, listing indexes or asynchronous indexes".into());
        }
        metadata(&mut |src| {
            for a in aggs.values() {
                for t in &a.types {
                    if let Some(v) = src.get(&rk(b"d/", &t.layout_def.digest())).map_err(|e| internal(format!("layout registry: {}", e.detail)))? {
                        let n = u32::from_be_bytes(v.get(..4).and_then(|x| x.try_into().ok()).ok_or_else(|| internal("layout registry entry"))?);
                        t.layout.store(n, Ordering::Relaxed);
                        codecs.insert(n, t.codec.clone());
                    }
                }
            }
            Ok(())
        })
        .map_err(|e| e.detail)?;
        let aggs_have_expiry = aggs.values().any(|a| a.types.iter().any(|t| t.expiry.is_some()));
        let native = Native {
            aggs,
            indexes,
            vectors,
            texts,
            refused,
            codecs: RwLock::new(codecs),
            followed: Default::default(),
            mem: mem.clone(),
            store,
            min_history_ms: AtomicU64::new(MIN_HISTORY_MS),
            erase_stop: Default::default(),
            keeper: std::sync::OnceLock::new(),
            search_max_nodes: AtomicU64::new(index::MAX_SEARCH_NODES as u64),
            search_max_bytes: AtomicU64::new(index::MAX_SEARCH_BYTES as u64),
            trim_portion_keys: AtomicU64::new(maint::TRIM_PORTION_KEYS as u64),
            trim_pass_portions: AtomicU64::new(u64::MAX),
            has_expiry: aggs_have_expiry,
            views: schema.views.iter().filter_map(|v| oliviadb_schema::view::resolve(schema, v).ok().map(|r| (v.name.clone(), r))).collect(),
            expiry_clock_us: Default::default(),
            expiry_cursor: Default::default(),
            idem_running: Default::default(),
            idem_cursor: Default::default(),
            expiry_stats: Default::default(),
            build_group_pages: std::sync::atomic::AtomicU32::new(build::GROUP_PAGES),
            checking_indexes: std::sync::atomic::AtomicBool::new(false),
            duplicates_logged: Default::default(),
            unwritten: Default::default(),
            deployed,
            deployed_recorded,
            schema_name: schema.name.clone(),
            schema_version: schema.version,
        };
        if !native.external() {
            native.read_at(None, |mut src, _| native.note_written(&mut src)).map_err(|e| e.detail)?;
        }
        // The schema a server first serves is the deployed one from then on, written or not:
        // clients generated from it may already run, so a later schema is checked against it.
        native.deploy_indexes(recorded.as_deref(), schema).map_err(|e| format!("deployed schema: {e}"))?;
        Ok(Some(native))
    }

    pub(crate) fn external(&self) -> bool {
        self.store.is_some()
    }

    fn local_only(&self, operation: &str) -> Result<(), Problem> {
        if self.external() {
            return Err(Problem::new(501, "not-implemented", format!("{operation} is not supported by alternate native storage")));
        }
        Ok(())
    }

    fn transact<T>(&self, mut body: impl FnMut(&mut dyn Transaction) -> Result<T, Problem>) -> Result<(T, TxReport), Problem> {
        let store: &dyn Store = self.store.as_deref().unwrap_or(&self.mem.state);
        let mut result = None;
        let report = store.transact(&mut |tx| {
            result = None;
            result = Some(body(tx)?);
            Ok(())
        })?;
        Ok((result.ok_or_else(|| internal("native backend committed without running the transaction body"))?, report))
    }

    /// As [`Native::transact`], with a receipt under `name` on a store that keeps them. A
    /// refusal of the body is recorded only for a handle the writer sent (`client`).
    fn transact_named<T>(
        &self,
        name: &str,
        home: &[u8],
        hash: &str,
        client: bool,
        results: fn(&T) -> &[Value],
        mut body: impl FnMut(&mut dyn Transaction) -> Result<T, Problem>,
    ) -> Result<Ran<T>, Problem> {
        let store = self.store.as_deref().ok_or_else(|| internal("a handle without a store that keeps receipts"))?;
        let mut result = None;
        let mut refusal = None;
        let end = store.transact_named(
            name,
            home,
            hash,
            &mut |tx| {
                (result, refusal) = (None, None);
                match body(tx) {
                    Ok(done) => {
                        let data = handle::committed(results(&done));
                        result = Some(done);
                        Ok(data)
                    }
                    Err(p) => {
                        refusal = Some(p.clone());
                        Err(p)
                    }
                }
            },
            &|p| if client { handle::refused(p) } else { None },
        );
        Ok(match end {
            Ok(store::Named::Committed(report)) => {
                Ran::Committed(result.ok_or_else(|| internal("native backend committed without running the transaction body"))?, report)
            }
            Ok(store::Named::Refused) => Ran::Failed(refusal.ok_or_else(|| internal("native backend recorded a refusal the body did not make"))?),
            Ok(store::Named::Found(receipt)) => Ran::Answered(receipt),
            Ok(store::Named::Closed) => Ran::Closed,
            Err(p) => Ran::Failed(p),
        })
    }

    /// Every commit seen so far is durable, or 504 `outcome-unknown`.
    fn confirm(&self) -> Result<(), Problem> {
        self.store.as_deref().unwrap_or(&self.mem.state).confirm()
    }

    fn read_at<T>(&self, as_of: Option<u64>, mut body: impl FnMut(ReadView<'_>, u64) -> Result<T, Problem>) -> Result<T, Problem> {
        if let Some(store) = &self.store {
            if as_of.is_some() {
                self.local_only("as_of")?;
            }
            let mut result = None;
            store.read(&mut |src, visible| {
                result = Some(body(ReadView::External(&mut Committed(src)), visible)?);
                Ok(())
            })?;
            return result.ok_or_else(|| internal("native backend returned without running the read body"));
        }
        if let Some(a) = as_of {
            wait_until_past(a);
        }
        self.mem.state.native_read(|db, visible| {
            let ts = match as_of {
                // A moment that has passed with no commit since is answered with the newest state
                // (that is the state at that moment); only a moment still to come is not visible.
                Some(a) if a > visible && version_is_past(a) => visible,
                Some(a) if a > visible => {
                    let mut p = Problem::new(412, "not-yet-visible", format!("as_of {a} is newer than the newest version this node serves ({visible})"));
                    // A moment still to come: asking again once it has passed succeeds.
                    p.retryable = true;
                    return Err(p);
                }
                Some(a) if a < db.gc_watermark() => {
                    return Err(below_floor(a, db.gc_watermark()));
                }
                Some(a) => a,
                None => visible,
            };
            let view = ReadView::Tree(Snap { db, txn: Txn::new(ts) });
            // A read as of a past version sees expiry as it stood then (spec/schema.md 4.12).
            match as_of {
                Some(a) if self.has_expiry => expiry::at_version(a, || body(view, ts)),
                _ => body(view, ts),
            }
        })
    }

    /// Encoded start of an exact root record, suitable for a native range boundary.
    /// Uses the deployed schema's type codes and the same tenant namespace as requests.
    pub fn root_key(&self, tenant: &str, path: &str) -> Result<Vec<u8>, Problem> {
        let (agg, steps, list) = self.parse(path, false)?;
        let [step] = steps.as_slice() else { return Err(inv("range boundary must name one root record")) };
        let (ord, key) = match (&step.ord, &step.key) {
            (None, Some(key)) => (None, key),
            (Some(keys::Ord::Exact(ord)), Some(key)) => (Some(ord.clone()), key),
            _ => return Err(inv("range boundary must name an exact root key")),
        };
        if list.is_some() {
            return Err(inv("range boundary cannot name a listing"));
        }
        agg.key(tenant, &[Step { ty: 0, key: key.clone(), ord }])
    }

    /// Whether a path's first component is an aggregate of this data plane (served or not).
    pub fn owns(&self, path: &str) -> bool {
        let a = path.trim_matches('/').split('/').next().unwrap_or("");
        self.aggs.contains_key(a) || self.refused.contains_key(a)
    }

    /// The aggregates whose changes the caller's profile may watch.
    pub(crate) fn watchable(&self, app: &App, caller: &Caller) -> Vec<String> {
        let Ok(v) = self.view(app, caller) else { return vec![] };
        let grants = &v.guard.profile.grants;
        self.aggs.keys().filter(|a| grants.iter().any(|g| matches!(g.verb, Verb::Watch) && g.path.split('/').next() == Some(a.as_str()))).cloned().collect()
    }

    /// The aggregates served and those refused, with why (for the server's start line).
    pub fn summary(&self) -> String {
        let mut s = format!("native aggregates: {}", self.aggs.keys().cloned().collect::<Vec<_>>().join(", "));
        for (a, why) in &self.refused {
            s.push_str(&format!("; {a} not served: {why}"));
        }
        s
    }

    pub(crate) fn agg(&self, name: &str) -> Result<&Agg, Problem> {
        if let Some(why) = self.refused.get(name) {
            return Err(Problem::new(501, "not-implemented", format!("aggregate {name} is not served natively: {why}")));
        }
        self.aggs.get(name).ok_or_else(|| Problem::new(404, "not-found", format!("no aggregate {name}")))
    }

    /// Parse a request path (still percent-encoded): the aggregate, its levels, the type
    /// listed. `*` keys are allowed when `wild`.
    pub(crate) fn parse(&self, p: &str, wild: bool) -> Result<(&Agg, Vec<PStep>, Option<usize>), Problem> {
        // One leading slash says nothing else (`/Account/A1`, as our routes and 0.6.7 have it).
        // Nothing else is trimmed away: `Customer/c1/` built with an empty child id must not name
        // the customer.
        let rest = p.strip_prefix('/').filter(|r| !r.is_empty()).unwrap_or(p);
        let segs: Vec<&str> = rest.split('/').collect();
        if !p.is_empty() && segs.iter().any(|s| s.is_empty()) {
            return Err(inv(format!("{p:?}: an empty path segment (a trailing or doubled slash)")));
        }
        let agg = self.agg(&keys::unpct(segs[0])?)?;
        let (steps, list) = agg.parse_rest(&segs[1..], wild)?;
        Ok((agg, steps, list))
    }

    /// Say of every index what its entries depend on because of the stored versions: a field
    /// under another name (spec/schema.md 4.22), or no value where the field has a `backfill`
    /// (4.5); by the layouts the registry holds now. `true` when the answer changed for one of
    /// them: it has to be checked against its mark again.
    fn note_written(&self, src: &mut dyn Src) -> Result<bool, Problem> {
        let next = src.get(&rk(b"next", b""))?.and_then(|v| v.get(..4).and_then(|x| x.try_into().ok()).map(u32::from_be_bytes)).unwrap_or(1);
        let mut written: Vec<Codec> = vec![];
        for n in 1..next {
            let Some(d) = src.get(&rk(b"n/", &n.to_be_bytes()))? else { continue };
            let Some(e) = src.get(&rk(b"d/", &d))? else { continue };
            // The registry also holds layouts that are not of a schema's node types.
            let layout = std::str::from_utf8(e.get(4..).unwrap_or_default()).ok().and_then(|t| Layout::parse(t).ok());
            written.extend(layout.and_then(|(l, _)| Codec::new(&l).ok()));
        }
        let mut changed = false;
        for ix in &self.indexes {
            changed |= ix.built_over(built_over(&written, &self.aggs[&ix.agg].types[ix.ty].codec, ix.fields.iter()));
        }
        changed |= self.vectors.built_over(&self.aggs, &written);
        for t in self.aggs.values().flat_map(|a| &a.types) {
            if let Some(l) = &t.listing
                && !l.all
            {
                let now = built_over(&written, &t.codec, l.include.iter());
                let mut over = l.over.write_ok();
                if *over != now {
                    *over = now;
                    l.built.store(false, Ordering::Release);
                    changed = true;
                }
            }
        }
        Ok(changed)
    }

    /// This node starts to serve as the primary ([`crate::HaListener::activate`]): what was
    /// found at start is found again, in what has been replicated to it since, and the index
    /// marks are checked against it.
    pub fn serve_as_primary(&self) -> Result<(), String> {
        if self.external() {
            return Ok(());
        }
        let changed = self.read_at(None, |mut src, _| self.note_written(&mut src)).map_err(|p| p.detail)?;
        if changed {
            self.unwritten.store(true, Ordering::Relaxed);
        }
        self.deploy_again()
    }

    /// The codec of a registered layout number.
    pub(crate) fn codec(&self, src: &mut dyn Src, n: u32) -> Result<Arc<Codec>, Problem> {
        if let Some(c) = self.codecs.read_ok().get(&n) {
            return Ok(c.clone());
        }
        let d = src.get(&rk(b"n/", &n.to_be_bytes()))?.ok_or_else(|| internal(format!("layout number {n} is not in the registry")))?;
        let e = src.get(&rk(b"d/", &d))?.ok_or_else(|| internal(format!("layout number {n}: no registry entry")))?;
        let text = std::str::from_utf8(&e[4..]).map_err(|_| internal("layout registry entry"))?;
        let (l, _) = Layout::parse(text).map_err(internal)?;
        let c = Arc::new(Codec::new(&l).map_err(internal)?);
        // A transaction sees the numbers it has registered itself, which an abort returns to
        // the allocator: cache only confirmed registrations.
        if !self.external() && src.committed_key(&rk(b"n/", &n.to_be_bytes())) {
            self.codecs.write_ok().insert(n, c.clone());
        }
        Ok(c)
    }

    /// The codec a version written with layout number `n` is read with under `cur`, the
    /// deployed layout of its type: its bytes where the writer put them, every field by its
    /// number under the name it has now ([`Codec::follow`]). Every read of a stored version
    /// takes it, so names, grants, rules and indexes see one record.
    pub(crate) fn read_codec(&self, src: &mut dyn Src, n: u32, cur: &Codec) -> Result<Arc<Codec>, Problem> {
        if let Some(found) = self.followed.read_ok().get(&n)
            && let Some((_, c)) = found.iter().find(|(id, _)| *id == cur.id)
        {
            return Ok(c.clone());
        }
        let written = self.codec(src, n)?;
        let c = cur.follow(&written).map_or(written, Arc::new);
        if !src.committed_key(&rk(b"n/", &n.to_be_bytes())) {
            return Ok(c);
        }
        let mut all = self.followed.write_ok();
        let found = all.entry(n).or_default();
        if !found.iter().any(|(id, _)| *id == cur.id) {
            found.push((cur.id.clone(), c.clone()));
        }
        Ok(c)
    }

    /// `GET /v1/layouts/{id}`: a layout of the registry by its id (`sha256:<hex>`), as the
    /// fields a reader needs to read a node written with it under another layout of its type
    /// (`spec/sdk-dsl.md` 1, generated code reading older versions): `{"id", "node_type",
    /// "fields": [{"number", "name", "type"}]}`, the type as type descriptors write it
    /// (`spec/native-protocol.md` 5). Field names and types only, which a descriptor of the
    /// native protocol shows a caller of the type anyway (hidden fields included, with
    /// `shown` 0); no data. 404 when the registry has no such layout.
    pub(crate) fn layout_by_id(&self, app: &App, caller: &Caller, id: &str) -> Result<Value, Problem> {
        let v = self.view(app, caller)?;
        let id = keys::unpct(id)?;
        let none = || Problem::new(404, "not-found", format!("no layout {id} in the registry"));
        let hex = id.strip_prefix("sha256:").filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit())).ok_or_else(none)?;
        let digest: Vec<u8> = (0..32).map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap_or(0)).collect();
        let entry = self.read_at(None, |mut src, _| src.get(&rk(b"d/", &digest)))?;
        // The layouts of the deployed schema are known before any write registers them: a client
        // asks whether the store has had the numbering its code was generated with (spec/sdk-dsl.md 1).
        let l = match entry {
            Some(e) => {
                let text = std::str::from_utf8(e.get(4..).unwrap_or_default()).map_err(|_| internal("layout registry entry"))?;
                Layout::parse(text).map_err(internal)?.0
            }
            None => self.aggs.values().flat_map(|a| &a.types).map(|t| &t.layout_def).find(|l| l.digest()[..] == digest[..]).cloned().ok_or_else(none)?,
        };
        // A layout of a type the profile reads nowhere is answered as one that does not exist;
        // of the others, only the fields the profile shows are named.
        // Types of that name whose current layout this is, else all of that name (a layout of
        // an earlier version of the schema).
        let named = || self.aggs.values().flat_map(|a| a.types.iter().enumerate().map(move |(i, t)| (a, i, t))).filter(|x| x.2.name == l.node_type);
        let current = named().any(|x| x.2.layout_def.digest()[..] == digest[..]);
        let mut seen = seen::Seen::none();
        for (a, i, _) in named().filter(|x| !current || x.2.layout_def.digest()[..] == digest[..]) {
            seen.add(Native::seen(&v, a, i));
        }
        if !seen.any() {
            return Err(none());
        }
        let c = Codec::new(&l).map_err(internal)?;
        let fields: Vec<Value> = c
            .fields()
            .iter()
            .map(|f| {
                let (name, ty) = seen::named(&seen, &f.name, &f.ty);
                json!({"number": f.number, "name": name, "type": ty})
            })
            .collect();
        Ok(json!({"id": c.id, "node_type": c.node_type, "fields": fields}))
    }

    /// The key id of a record's data subject. Every seal and open of a subject's data asks
    /// for it here, so this is also where [`collect_subjects`] learns of them.
    pub(crate) fn subject_kek(agg: &Agg, tenant: &str, root: &Step) -> String {
        let id = format!("n:{tenant}:{}:{}", agg.name, agg.seg_text(root));
        SUBJECTS.with(|s| {
            if let Some(s) = s.borrow_mut().as_mut() {
                s.insert(id.clone());
            }
        });
        id
    }

    /// The fields of a stored version of the node under `key`, decoded by its writer's
    /// layout (with the defaults of fields the type's current layout adds when
    /// `defaults`), and the layout id; or the erasure of its subject.
    pub(crate) fn open_value(&self, src: &mut dyn Src, agg: &Agg, tenant: &str, key: &[u8], stored: &[u8], defaults: bool) -> Result<Opened, Problem> {
        let steps = agg.steps_of(&key[agg.ns(tenant).len()..])?;
        self.open_value_steps(src, agg, tenant, key, &steps, stored, defaults, false)
    }

    /// [`Native::open_value`] for what maintains a node (its index entries, its deletion) and
    /// for history: an expired node opens like any other.
    pub(crate) fn open_value_raw(&self, src: &mut dyn Src, agg: &Agg, tenant: &str, key: &[u8], stored: &[u8], defaults: bool) -> Result<Opened, Problem> {
        let steps = agg.steps_of(&key[agg.ns(tenant).len()..])?;
        self.open_value_steps_raw(src, agg, tenant, key, &steps, stored, defaults, false)
    }

    /// [`Native::open_value`] when the caller has already decoded `steps` of `key`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn open_value_steps(
        &self,
        src: &mut dyn Src,
        agg: &Agg,
        tenant: &str,
        key: &[u8],
        steps: &[Step],
        stored: &[u8],
        defaults: bool,
        scan: bool,
    ) -> Result<Opened, Problem> {
        let o = self.open_value_steps_raw(src, agg, tenant, key, steps, stored, defaults, scan)?;
        if self.has_expiry
            && let Opened::Fields(f, _) = &o
        {
            let ty = &agg.types[steps.last().unwrap().ty];
            if ty.expiry.is_some() && self.is_expired(ty, f) {
                self.note_hidden(agg);
                return Ok(Opened::Expired);
            }
        }
        Ok(o)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn open_value_steps_raw(
        &self,
        src: &mut dyn Src,
        agg: &Agg,
        tenant: &str,
        key: &[u8],
        steps: &[Step],
        stored: &[u8],
        defaults: bool,
        scan: bool,
    ) -> Result<Opened, Problem> {
        let (m, n) = Meta::decode(stored).ok_or_else(|| internal("a native node without a version header"))?;
        if m.layout == 0 {
            return Err(internal("a native node without a writer layout"));
        }
        let cur = &agg.types[steps.last().unwrap().ty].codec;
        let c = self.read_codec(src, m.layout, cur)?;
        let plain;
        let data = if agg.subject {
            let id = Self::subject_kek(agg, tenant, &steps[0]);
            let opened = if scan {
                self.mem.keys.open_for_scan(&id, &stored[n..], key)
            } else {
                self.mem.keys.kek(&id, false).and_then(|k| oliviadb_memory::crypto::open_raw(&k, &stored[n..], key))
            };
            plain = match opened {
                Ok(data) => data,
                Err(oliviadb_memory::crypto::CryptoError::Shredded(_)) => return Ok(Opened::Erased),
                Err(e) => return Err(Problem::key_store("sealed node", e)),
            };
            &plain[..]
        } else {
            &stored[n..]
        };
        let mut f = c.decode(data).map_err(internal)?;
        if cur.id != c.id {
            // A field that is required now with a `backfill` reads it where the version holds no
            // value (spec/schema.md 4.5), be it that the field was optional or that it was not there.
            cur.backfill_fields(&mut f);
            if defaults {
                f.extend(cur.defaults_since(&c));
            }
        }
        Ok(Opened::Fields(f, c.shown_id().to_string()))
    }

    /// The key of an existing record: `None` only once it was erased. A key that is lost or
    /// does not open is an error, never a record left out.
    pub(crate) fn record_key(&self, id: &str) -> Result<Option<[u8; 32]>, Problem> {
        match self.mem.keys.kek(id, false) {
            Ok(k) => Ok(Some(k)),
            Err(oliviadb_memory::crypto::CryptoError::Shredded(_)) => Ok(None),
            Err(e) => Err(Problem::key_store("sealed node", e)),
        }
    }

    /// The stored value of a node's data (sealed for a subject's record).
    pub(crate) fn seal(&self, agg: &Agg, tenant: &str, steps: &[Step], key: &[u8], layout: u32, data: &[u8]) -> Result<Vec<u8>, Problem> {
        let m = Meta { layout, variant: None };
        if !agg.subject {
            return Ok(m.wrap(data));
        }
        let id = Self::subject_kek(agg, tenant, &steps[0]);
        let k = self.mem.keys.kek(&id, steps.len() == 1).map_err(|e| match e {
            e @ oliviadb_memory::crypto::CryptoError::Shredded(_) => Problem::new(409, "conflict", format!("the data subject's key: {e}")),
            e => Problem::key_store("sealed node", e),
        })?;
        Ok(m.wrap(&oliviadb_memory::crypto::seal_raw(&k, data, key)))
    }

    pub(crate) fn view<'a>(&self, app: &App, caller: &'a Caller) -> Result<View<'a>, Problem> {
        let ap = app.access.as_ref().ok_or_else(|| Problem::new(403, "forbidden", "native data is served under access profiles only"))?;
        if caller.identity.tenant.is_empty() || caller.identity.tenant.contains('\0') {
            return Err(Problem::new(403, "forbidden", "no tenant"));
        }
        let tkey = self.mem.keys.kek(&format!("k:{}", caller.identity.tenant), true).map_err(|e| Problem::key_store("key store", e))?;
        Ok(View { guard: ap.guard(&caller.identity.principal), caller, tkey, via: None })
    }

    pub(crate) fn schema_name(&self) -> &str {
        &self.schema_name
    }

    pub(crate) fn schema_version(&self) -> i64 {
        self.schema_version
    }

    pub(crate) fn observe(app: &App, v: &View, path: &str, d: &Decision) {
        if d.observed {
            (app.observer())(&json!({
                "observe": true, "profile": v.guard.profile.name, "purpose": v.guard.profile.purpose,
                "tenant": v.caller.identity.tenant, "principal": v.caller.identity.principal, "path": path, "reason": d.reason,
            }));
        }
    }

    /// Check a call: the path, then consistency (reads), then the quota; calls let
    /// through by observe mode are recorded.
    pub(crate) fn admit(&self, app: &App, v: &View, path: &str, access: Access, read: Option<bool>) -> Result<Decision, Problem> {
        let d = v.guard.check(path, &access);
        let mut seen = vec![d.clone()];
        if let Some(as_of) = read {
            seen.push(v.guard.consistency(app.provider.freshness(), as_of));
        }
        seen.push(v.guard.quota(now_ms()));
        for x in &seen {
            if !x.allowed {
                return Err(problem_of(x));
            }
            Self::observe(app, v, path, x);
        }
        Ok(d)
    }

    /// Whether the profile's row rules for a type admit a node's fields: the conditions on its
    /// own fields, and a `via` rule, which asks whether the node its reference field names is
    /// visible (it exists, and the rules of its type and ancestors admit it; spec/schema.md 6.5).
    pub(crate) fn admits(&self, v: &View, src: &mut dyn Src, ty: &TypeInfo, fields: &[(String, Json)]) -> Result<bool, Problem> {
        self.admits_depth(v, src, ty, fields, 0)
    }

    fn admits_depth(&self, v: &View, src: &mut dyn Src, ty: &TypeInfo, fields: &[(String, Json)], depth: u8) -> Result<bool, Problem> {
        if !self.admits_fields(v, ty, fields) {
            return Ok(false);
        }
        for r in v.guard.profile.rows.iter().filter(|r| r.on == ty.tpath) {
            let Some(f) = &r.via else { continue };
            // A reference that is absent or empty reaches nothing: the record is not visible.
            let Some(Json::Str(target)) = fields.iter().find(|(k, _)| k == f).map(|(_, x)| x) else { return Ok(false) };
            if target.is_empty() {
                return Ok(false);
            }
            // The value is the target's keys (`C1`, `C1/A1`); its path alternates type names and keys.
            let Some(Type::Ref { target: tt, .. }) = ty.node.field(f).map(|x| &x.ty) else { return Ok(false) };
            let (types, keys): (Vec<&str>, Vec<&str>) = (tt.split('/').collect(), target.split('/').collect());
            if types.len() != keys.len() {
                return Ok(false);
            }
            let path = types.iter().zip(&keys).map(|(t, k)| format!("{t}/{k}")).collect::<Vec<_>>().join("/");
            // A chain of `via` rules follows the references; a loop of them reaches nothing.
            if depth >= 8 || !self.reached(v, src, &path, depth + 1)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Whether the node at `target` (a reference's path) is one the caller sees.
    fn reached(&self, v: &View, src: &mut dyn Src, target: &str, depth: u8) -> Result<bool, Problem> {
        let Ok((agg, psteps, list)) = self.parse(target, false) else { return Ok(false) };
        if list.is_some() {
            return Ok(false);
        }
        let Ok((steps, _)) = agg.resolve(src, v.tenant(), &psteps, false) else { return Ok(false) };
        let Some(last) = steps.last() else { return Ok(false) };
        let k = agg.key(v.tenant(), &steps)?;
        let Some(stored) = src.get(&k)? else { return Ok(false) };
        let ty = &agg.types[last.ty];
        match self.open_value(src, agg, v.tenant(), &k, &stored, true)? {
            Opened::Fields(f, _) => Ok(self.admits_depth(v, src, ty, &f, depth)? && self.ancestors_visible(v, src, agg, &steps, steps.len() - 1)?),
            _ => Ok(false),
        }
    }

    /// The conditions of the profile's row rules on a type's own fields.
    pub(super) fn admits_fields(&self, v: &View, ty: &TypeInfo, fields: &[(String, Json)]) -> bool {
        v.guard.profile.rows.iter().filter(|r| r.on == ty.tpath).all(|r| {
            let Some(c) = &r.cond else { return true };
            // A node whose field is absent satisfies no predicate on it (spec/schema.md 3).
            if fields.iter().any(|(k, x)| *k == c.field && matches!(x, Json::Null)) {
                return false;
            }
            // An absent field is neither equal nor unequal to anything (SQL's NULL comparison).
            let have = fields.iter().find(|(k, _)| *k == c.field).filter(|(_, x)| !matches!(x, Json::Null)).map(|(_, x)| text_of(x));
            row_holds(c, have.as_deref(), &v.caller.attrs)
        })
    }

    pub(crate) fn has_rows(v: &View, ty: &TypeInfo) -> bool {
        v.guard.profile.rows.iter().any(|r| r.on == ty.tpath)
    }

    /// Whether the first `upto` levels of a path exist where rows apply, their subjects
    /// are not erased, and the profile's rows admit them.
    pub(crate) fn ancestors_visible(&self, v: &View, src: &mut dyn Src, agg: &Agg, steps: &[Step], upto: usize) -> Result<bool, Problem> {
        for i in 0..upto {
            let ty = &agg.types[steps[i].ty];
            if !Self::has_rows(v, ty) && ty.expiry.is_none() {
                continue;
            }
            let k = agg.key(v.tenant(), &steps[..i + 1])?;
            let Some(stored) = src.get(&k)? else { return Ok(false) };
            match self.open_value(src, agg, v.tenant(), &k, &stored, true)? {
                Opened::Fields(f, _) => {
                    if Self::has_rows(v, ty) && !self.admits(v, src, ty, &f)? {
                        return Ok(false);
                    }
                }
                _ => return Ok(false),
            }
        }
        Ok(true)
    }

    /// Whether the caller sees a node at all: its fields and layout, or `None` when it has
    /// expired, its subject is erased or the profile's rows hide it. The one test for every
    /// form a node is answered in (JSON and rows); what of the fields is shown, and masked, is
    /// the grant's (`field_shown`, `mask_of`). Ancestors are [`Native::ancestors_visible`]'s.
    pub(crate) fn seen_node(&self, v: &View, src: &mut dyn Src, agg: &Agg, ty: &TypeInfo, key: &[u8], stored: &[u8]) -> Result<Option<Seen>, Problem> {
        let Opened::Fields(fields, layout) = self.open_value(src, agg, v.tenant(), key, stored, true)? else { return Ok(None) };
        Ok(self.admits(v, src, ty, &fields)?.then_some((fields, layout)))
    }

    /// A node as the caller sees it, or `None` when it is not [`Native::seen_node`].
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render(
        &self,
        v: &View,
        src: &mut dyn Src,
        agg: &Agg,
        steps: &[Step],
        key: &[u8],
        stored: &[u8],
        d: &Decision,
    ) -> Result<Option<Value>, Problem> {
        let ty = &agg.types[steps.last().unwrap().ty];
        let Some((fields, layout)) = self.seen_node(v, src, agg, ty, key, stored)? else { return Ok(None) };
        Ok(Some(json!({
            "path": agg.path_text(steps), "type": ty.name, "key": agg.key_obj(steps.last().unwrap()),
            "fields": self.shown(v, agg, ty, &fields, d), "layout": layout,
        })))
    }

    /// [`Native::render`] written straight into `out` (with `"version"` when given); false:
    /// the node is hidden, nothing written.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render_into(
        &self,
        out: &mut Vec<u8>,
        v: &View,
        src: &mut dyn Src,
        agg: &Agg,
        steps: &[Step],
        key: &[u8],
        stored: &[u8],
        d: &Decision,
        version: Option<u64>,
    ) -> Result<bool, Problem> {
        let ty = &agg.types[steps.last().unwrap().ty];
        let Some((fields, layout)) = self.seen_node(v, src, agg, ty, key, stored)? else { return Ok(false) };
        out.extend_from_slice(b"{\"fields\":");
        self.write_shown(out, v, agg, ty, &fields, d);
        out.extend_from_slice(b",\"key\":");
        agg.write_key_obj(out, steps.last().unwrap());
        out.extend_from_slice(b",\"layout\":");
        write_str(out, &layout);
        out.extend_from_slice(b",\"path\":");
        write_str(out, &agg.path_text(steps));
        out.extend_from_slice(b",\"type\":");
        write_str(out, &ty.name);
        if let Some(ts) = version {
            out.extend_from_slice(b",\"version\":");
            write_big(out, ts);
        }
        out.push(b'}');
        Ok(true)
    }

    /// [`Native::shown`], written.
    fn write_shown(&self, out: &mut Vec<u8>, v: &View, agg: &Agg, ty: &TypeInfo, fields: &[(String, Json)], d: &Decision) {
        let mut m: BTreeMap<&str, Result<String, &Json>> = BTreeMap::new();
        for (k, x) in fields {
            if d.fields.as_ref().is_some_and(|f| !f.contains(k)) || d.except.contains(k) {
                continue;
            }
            let val = match Self::mask_of(v, agg, ty, k) {
                Some(h) => Ok(oliviadb_memory::policy::mask_value(&h, &text_of(x), &v.tkey)),
                None => Err(x),
            };
            m.insert(k.as_str(), val);
        }
        out.push(b'{');
        for (i, (k, val)) in m.into_iter().enumerate() {
            if i > 0 {
                out.push(b',');
            }
            write_str(out, k);
            out.push(b':');
            match val {
                Ok(masked) => write_str(out, &masked),
                Err(x) => write_sv(out, x),
            }
        }
        out.push(b'}');
    }

    /// Whether the viewer's profile shows a field only masked (a mask rule, or `pii` fields
    /// masked for the aggregate): its stored value is not the viewer's to compare against.
    pub(crate) fn masked_for(&self, v: &View, agg: &Agg, ty: &TypeInfo, k: &str) -> bool {
        let p = &v.guard.profile;
        p.masks.iter().any(|m| m.on == ty.tpath && m.field == k)
            || (p.pii_masked.iter().any(|a| a == "*" || *a == agg.name) && ty.node.field(k).is_some_and(|f| f.pii.is_some()))
    }

    /// The fields a decision shows, masked as the profile says.
    pub(crate) fn shown(&self, v: &View, agg: &Agg, ty: &TypeInfo, fields: &[(String, Json)], d: &Decision) -> Value {
        let p = &v.guard.profile;
        let pii = p.pii_masked.iter().any(|a| a == "*" || *a == agg.name);
        let mut o = serde_json::Map::new();
        for (k, x) in fields {
            if d.fields.as_ref().is_some_and(|f| !f.contains(k)) || d.except.contains(k) {
                continue;
            }
            let how = p.masks.iter().find(|m| m.on == ty.tpath && m.field == *k).map(|m| match m.how {
                MaskHow::Redact => oliviadb_memory::policy::MaskHow::Redact,
                MaskHow::Token => oliviadb_memory::policy::MaskHow::Token,
                MaskHow::Partial(n) => oliviadb_memory::policy::MaskHow::Partial(n as usize),
                MaskHow::PartialFixed(n) => oliviadb_memory::policy::MaskHow::PartialFixed(n as usize),
            });
            let how = how.or_else(|| (pii && ty.node.field(k).is_some_and(|f| f.pii.is_some())).then_some(oliviadb_memory::policy::MaskHow::Redact));
            let val = match how {
                Some(h) => json!(oliviadb_memory::policy::mask_value(&h, &text_of(x), &v.tkey)),
                None => sv(x),
            };
            o.insert(k.clone(), val);
        }
        Value::Object(o)
    }

    /// `GET /v1/aggregates/<path>`.
    fn get(&self, app: &App, caller: &Caller, p: &str, q: &BTreeMap<String, String>) -> Result<Reply, Problem> {
        if let Some(plan) = q.get("fetch") {
            return self.get_fetched(app, caller, p, q, plan);
        }
        if let Some(field) = q.get("include") {
            return self.get_included(app, caller, p, q, field);
        }
        let Some(mode) = crate::observability::profile_mode(caller, q)? else { return self.get_as(app, caller, p, q, None) };
        let mut plan = ReadPlan::default();
        let (reply, stats) = oliviadb_observe::profile(|| self.get_with(app, caller, p, q, None, None, Some(&mut plan), None));
        Ok(crate::observability::profiled_reply(
            mode,
            json!({
                "path": plan.path, "access": plan.access, "index": plan.index, "segments_visited": plan.visited
            }),
            &stats,
            reply?,
        ))
    }

    /// `GET /v1/aggregates/<path>?include=<ref field>` (OliviaDB/oliviadb#243): the read of a node, or of a
    /// listing, with the record each node's `ref` field names read in the same answer, as the caller's
    /// own read of it (grants, masks and row rules of the target apply). Each node gets an `included`
    /// member `{field: node}`; a target the caller may not read, or that is gone, is
    /// `{field: {"error": problem}}`, never a null. A node with no value in the field has no entry.
    fn get_included(&self, app: &App, caller: &Caller, p: &str, q: &BTreeMap<String, String>, field: &str) -> Result<Reply, Problem> {
        let bad = |why: String| Problem::new(422, "invalid-request", format!("include: {why}")).with("field", field.to_string());
        // docs/multiple-hierarchies.md: a tree, a count and an ancestors read are refused, also on a leaf node.
        if let Some(k) = ["tree", "count", "ancestors", "descendants"].into_iter().find(|k| q.get(*k).is_some_and(|v| v == "true")) {
            return Err(bad(format!("answers for one node or a listing of nodes, not for a tree, a count or an ancestor read ({k}=true)")));
        }
        let mut plain = q.clone();
        plain.remove("include");
        let mut reply = self.get(app, caller, p, &plain)?.into_value();
        let nodes: Vec<&mut Value> = if reply.get("nodes").is_some_and(Value::is_array) {
            reply["nodes"].as_array_mut().unwrap().iter_mut().collect()
        } else if reply.get("fields").is_some() && reply.get("type").is_some() && reply.get("children").is_none() {
            vec![&mut reply]
        } else {
            return Err(bad("answers for one node or a listing of nodes, not for a tree, a count or an ancestor read".into()));
        };
        let (agg, _, _) = self.parse(p, false)?;
        for node in nodes {
            let tname = node["type"].as_str().unwrap_or_default().to_string();
            let ty = agg.types.iter().find(|t| t.name == tname).ok_or_else(|| internal("include: the type of a node"))?;
            let r = ty.refs.iter().find(|r| r.field == field).ok_or_else(|| bad(format!("{tname} has no ref field {field}")))?;
            if r.by.is_some() {
                return Err(bad(format!(
                    "{field} refers by the index {}: `include` follows a reference by path (the node is read through the index with a lookup)",
                    r.by.as_deref().unwrap_or_default()
                )));
            }
            if r.key_part.is_some() {
                return Err(bad(format!("{field} is a key part of {tname}; its value is in the node's path, and `include` answers a ref field")));
            }
            if r.up.is_some() {
                return Err(bad(format!("{field} is a relative reference; only a reference that starts at the target aggregate can be included")));
            }
            let Some(val) = node["fields"].get(field).and_then(Value::as_str).filter(|x| !x.is_empty()).map(str::to_string) else { continue };
            let got = self.ref_resolve(agg, &caller.identity.tenant, &[], r, &val).and_then(|(ta, steps)| {
                let tp = ta.path_text(&steps);
                self.get(app, caller, &tp, &BTreeMap::new())
            });
            let item = match got {
                Ok(t) => t.into_value(),
                Err(e) => json!({"error": e.json()}),
            };
            node["included"] = json!({ field: item });
        }
        Ok(Reply::Json(reply))
    }

    /// [`Native::get`], or in row form into `rows` (the native protocol; the answer is then
    /// in `rows`, the returned reply empty).
    pub(crate) fn get_as(&self, app: &App, caller: &Caller, p: &str, q: &BTreeMap<String, String>, rows: Option<&mut rows::RowsOut>) -> Result<Reply, Problem> {
        // A node named by its type (spec/schema.md 4.18): the same read of its full path.
        if gap::has_gap(p) {
            let v = self.view(app, caller)?;
            let full = self.expand_gap(&v, p, &Access::Get, &|full| self.would_read(&v, full), &mut 0)?;
            return self.get_as(app, caller, &full, q, rows);
        }
        self.get_with(app, caller, p, q, rows, None, None, None)
    }

    /// `POST /v1/aggregates:batchGet` (`spec/native-protocol.md` 4.4): the nodes of `paths`,
    /// every one read as `GET /v1/aggregates/<path>` would, in one snapshot. A path the caller
    /// may not read or that is not there fails alone, as an item with its problem.
    fn batch_get(&self, app: &App, caller: &Caller, o: &BTreeMap<String, Json>) -> Result<Value, Problem> {
        for k in o.keys() {
            if !matches!(k.as_str(), "paths" | "tree" | "each" | "depth" | "as_of") {
                return Err(inv(format!("{k}: not a member of a batchGet request (paths, tree, each, depth, as_of)")));
            }
        }
        let Some(Json::Arr(paths)) = o.get("paths") else { return Err(inv("paths: an array of node paths")) };
        let tree = match o.get("tree") {
            None => false,
            Some(Json::Bool(b)) => *b,
            Some(_) => return Err(inv("tree: a boolean")),
        };
        let max = if tree { MAX_BATCH_TREE } else { MAX_BATCH };
        if paths.is_empty() || paths.len() > max {
            return Err(inv(format!("paths: 1 to {max}{}", if tree { " with tree" } else { "" })));
        }
        let mut q = BTreeMap::new();
        if tree {
            q.insert("tree".to_string(), "true".to_string());
        }
        for key in ["each", "depth", "as_of"] {
            match o.get(key) {
                None => {}
                Some(Json::Int(i)) if *i >= 0 => {
                    q.insert(key.to_string(), i.to_string());
                }
                Some(Json::Num(s) | Json::Str(s)) if s.parse::<u64>().is_ok() => {
                    q.insert(key.to_string(), s.clone());
                }
                Some(Json::Str(s)) if key == "as_of" => {
                    q.insert(key.to_string(), parse_as_of(s)?.to_string());
                }
                Some(_) => return Err(inv(format!("{key}: a number{}", if key == "as_of" { ", or a time (RFC 3339)" } else { "" }))),
            }
        }
        if q.contains_key("each") && !tree {
            return Err(inv("each: only with tree=true"));
        }
        if q.contains_key("depth") && !tree {
            return Err(inv("depth: only with tree=true"));
        }
        let mut names = Vec::with_capacity(paths.len());
        for x in paths {
            let Json::Str(s) = x else { return Err(inv("paths[]: strings")) };
            names.push(s.as_str());
        }
        let as_of = q.get("as_of").and_then(|a| a.parse::<u64>().ok());
        self.read_at(as_of, |mut src, ts| {
            let mut results = Vec::with_capacity(names.len());
            for p in &names {
                let one = if p.trim_matches('/').split('/').count() % 2 == 1 {
                    Err(inv(format!("{p}: a node path (ending with a key), not a listing")))
                } else {
                    self.get_with(app, caller, p, &q, None, None, None, Some((&mut src, ts))).map(Reply::into_value)
                };
                results.push(match one {
                    Ok(node) => json!({"path": p, "status": 200, "node": node}),
                    Err(e) => json!({"path": p, "status": e.status, "error": e.json()}),
                });
            }
            Ok(json!({"results": results, "version": big(ts)}))
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn get_with(
        &self,
        app: &App,
        caller: &Caller,
        p: &str,
        q: &BTreeMap<String, String>,
        mut rows: Option<&mut rows::RowsOut>,
        transaction: Option<&mut dyn Transaction>,
        mut plan: Option<&mut ReadPlan>,
        shared: Option<(&mut dyn Src, u64)>,
    ) -> Result<Reply, Problem> {
        let v = self.view(app, caller)?;
        let (agg, psteps, list) = self.parse(p, false)?;
        refuse_unknown_params(
            q,
            "GET /v1/aggregates/<path>",
            &[
                "as_of",
                "limit",
                "after",
                "each",
                "depth",
                "tree",
                "ancestors",
                "descendants",
                "count",
                "aggregate",
                "where",
                "group_by",
                "order",
                "from",
                "to",
                "prefix",
                "profile",
                "traceparent",
            ],
        )?;
        let tenant = caller.identity.tenant.clone();
        let as_of = q.get("as_of").map(|x| parse_as_of(x)).transpose()?;
        let limit = q
            .get("limit")
            .map(|x| {
                x.parse::<usize>().map_err(|_| Problem::new(422, "invalid-request", format!("limit: a number, 1 to {MAX_LIST}")).with("limit", MAX_LIST as u64))
            })
            .transpose()?
            .unwrap_or(DEFAULT_LIST);
        if limit == 0 || limit > MAX_LIST {
            return Err(Problem::new(422, "invalid-request", format!("limit: 1 to {MAX_LIST}")).with("limit", MAX_LIST as u64));
        }
        let each = q
            .get("each")
            .map(|x| {
                x.parse::<usize>()
                    .ok()
                    .filter(|&n| (1..=MAX_LIST).contains(&n))
                    .ok_or_else(|| Problem::new(422, "invalid-request", format!("each: 1 to {MAX_LIST}")).with("limit", MAX_LIST as u64))
            })
            .transpose()?;
        // `depth` (spec/native-protocol.md 4.8): the levels below the node a tree shows.
        let depth = q
            .get("depth")
            .map(|x| {
                x.parse::<usize>().ok().filter(|&n| n <= MAX_DEPTH).ok_or_else(|| Problem::new(400, "invalid-request", format!("depth: 0 to {MAX_DEPTH}")))
            })
            .transpose()?;
        let flag = |name: &str| -> Result<bool, Problem> {
            match q.get(name).map(String::as_str) {
                None | Some("false") => Ok(false),
                Some("true") => Ok(true),
                Some(_) => Err(Problem::new(422, "invalid-request", format!("{name}: expected true or false"))),
            }
        };
        let (ancestors, descendants) = (flag("ancestors")?, flag("descendants")?);
        if ancestors || descendants {
            let clash =
                ["tree", "each", "depth", "count", "aggregate", "where", "group_by", "order", "after", "prefix", "to"].into_iter().find(|k| q.contains_key(*k));
            if list.is_some() || clash.is_some() || (ancestors && descendants) {
                return Err(Problem::new(
                    422,
                    "invalid-request",
                    match clash {
                        Some(k) => format!("ancestors and descendants answer for one node; they do not combine with {k}"),
                        None => "ancestors and descendants answer for one node (a path ending with a key), one of them per call".to_string(),
                    },
                ));
            }
            if rows.is_some() {
                return Err(internal("ancestors and descendants have no row form"));
            }
        }
        // `order=desc` (spec/native-protocol.md 4.6): a listing in reverse key order.
        let desc = match q.get("order").map(String::as_str) {
            None | Some("asc") => false,
            Some("desc") => true,
            Some(_) => return Err(Problem::new(422, "invalid-request", "order: asc or desc")),
        };
        if desc && (list.is_none() || q.get("tree").is_some_and(|t| t == "true")) {
            return Err(Problem::new(422, "invalid-request", "order applies to a listing (a path ending with a type), not to a node or a tree"));
        }
        let access = if list.is_some() { Access::List { limit: Some(limit as u64) } } else { Access::Get };
        let d = self.admit(app, &v, &agg.guard_path(&psteps, list), access, Some(as_of.is_some()))?;
        let tree = match q.get("tree").map(String::as_str) {
            None | Some("false") => false,
            Some("true") => true,
            Some(_) => return Err(Problem::new(422, "invalid-request", "tree: expected true or false")),
        };
        if depth.is_some() && !tree {
            return Err(Problem::new(400, "invalid-request", "depth: only with tree=true"));
        }
        // `count` and `where` (spec/native-protocol.md 4.5): a listing's matches or their number, over
        // at most `limit` nodes examined.
        // `aggregate` (4.7) answers like `count` and adds the aggregate of a field.
        let counting = match q.get("count").map(String::as_str) {
            None | Some("false") => false,
            Some("true") => true,
            Some(_) => return Err(Problem::new(422, "invalid-request", "count: expected true or false")),
        } || q.contains_key("aggregate")
            || q.contains_key("group_by");
        if (counting || q.contains_key("where")) && (list.is_none() || tree) {
            return Err(Problem::new(
                422,
                "invalid-request",
                "count, aggregate and where apply to a listing (a path ending with a type), not to a node or a tree",
            ));
        }
        if counting && rows.is_some() {
            return Err(internal("count has no row form"));
        }
        let hot = app.hot.as_ref().filter(|_| transaction.is_none());
        if let Some(p) = plan.as_deref_mut() {
            let ty = list.unwrap_or_else(|| psteps.last().expect("point read").ty);
            p.path.clone_from(&agg.types[ty].tpath);
            (p.access, p.index) = match (list, tree) {
                (Some(_), _) if q.contains_key("aggregate") || q.contains_key("group_by") => ("key_range_aggregate", "primary"),
                (Some(_), _) if counting => ("key_range_count", "primary"),
                (Some(_), _) if q.contains_key("where") => ("key_range_filter", "primary"),
                (Some(_), _) => ("key_range", "primary"),
                (None, _) if q.contains_key("ancestors") => ("ancestors", "primary"),
                (None, _) if q.contains_key("descendants") => ("subtree_count", "primary"),
                (None, true) => ("subtree", "primary"),
                _ => ("point", "primary"),
            };
        }
        let mut read = |mut src: ReadView<'_>, ts| -> Result<Reply, Problem> {
            let hidden = || Problem::new(404, "not-found", format!("{p}: not found"));
            let (steps, _) = agg.resolve(&mut src, &tenant, &psteps, false)?;
            match list {
                None => {
                    let mut steps = steps;
                    if !self.ancestors_visible(&v, &mut src, agg, &steps, steps.len() - 1)? {
                        return Err(hidden());
                    }
                    let k = agg.key(&tenant, &steps)?;
                    let stored = src.get(&k)?.ok_or_else(hidden)?;
                    if let Some(p) = plan.as_deref_mut() {
                        p.visited += 1;
                    }
                    if ancestors {
                        let items = self.ancestors(&v, &mut src, agg, &steps)?;
                        return Ok(Reply::Json(json!({"ancestors": items, "path": agg.path_text(&steps), "version": big(ts)})));
                    }
                    if descendants {
                        let (count, by_type, complete) = self.descendants(&v, &mut src, agg, &mut steps, &k, subtree::MAX_DESCENDANTS)?;
                        if let Some(p) = plan.as_deref_mut() {
                            p.visited += count;
                        }
                        return Ok(Reply::Json(
                            json!({"count": count, "by_type": by_type, "complete": complete, "path": agg.path_text(&steps), "version": big(ts)}),
                        ));
                    }
                    let mut out = Vec::with_capacity(512);
                    if let Some(r) = rows.as_deref_mut() {
                        r.base(if steps.len() > 1 { agg.path_text(&steps[..steps.len() - 1]) } else { String::new() });
                        if each.is_some() && !tree {
                            return Err(Problem::new(400, "invalid-request", "each: only with tree=true"));
                        }
                        let shown = if tree {
                            let mut budget = MAX_TREE;
                            self.rows_tree(r, &v, &mut src, agg, &mut steps, &k, &stored, &d, &mut budget, each, depth)?
                        } else {
                            let own = k.len() - keys::own_len(agg, &tenant, &steps)?;
                            r.node(self, &v, &mut src, agg, &steps, &k, &k[own..], &stored, &d, 0, None)?
                        };
                        if !shown {
                            return Err(hidden());
                        }
                        r.finish(Some(ts), None);
                        oliviadb_observe::collection(&agg.name);
                        if let Some(h) = hot {
                            h.note(&tenant, &agg.name, Some(&k));
                        }
                        return Ok(Reply::Json(Value::Null));
                    }
                    let mut plans = fast::Plans::default();
                    let shown = if tree {
                        let mut budget = MAX_TREE;
                        let path = agg.path_text(&steps);
                        let shown =
                            self.tree_into(&mut out, &v, &mut src, agg, &mut steps, &path, &k, &stored, &d, Some(ts), &mut budget, each, depth, &mut plans)?;
                        if let Some(p) = plan.as_deref_mut() {
                            p.visited += MAX_TREE - budget;
                        }
                        shown
                    } else {
                        if each.is_some() {
                            return Err(Problem::new(400, "invalid-request", "each: only with tree=true"));
                        }
                        self.render_planned(&mut fast::Plans::default(), &mut out, &v, &mut src, agg, &steps, None, &k, &stored, &d, Some(ts))?
                    };
                    if !shown {
                        return Err(hidden());
                    }
                    if !plans.1.is_empty() {
                        // The listings `each` cut, each with the `next` that continues it, as a
                        // member of the node: "next" sorts after "layout" and before "path".
                        let mut cuts = std::mem::take(&mut plans.1);
                        cuts.sort();
                        let mut m = Vec::new();
                        m.extend_from_slice(b"\"next\":{");
                        for (i, (p, n)) in cuts.iter().enumerate() {
                            if i > 0 {
                                m.push(b',');
                            }
                            write_str(&mut m, p);
                            m.push(b':');
                            write_str(&mut m, n);
                        }
                        m.extend_from_slice(b"},");
                        let at = out.windows(8).rposition(|w| w == b",\"path\":").map(|i| i + 1).ok_or_else(|| internal("a tree without a path"))?;
                        out.splice(at..at, m);
                    }
                    oliviadb_observe::collection(&agg.name);
                    if let Some(h) = hot {
                        h.note(&tenant, &agg.name, Some(&k));
                    }
                    Ok(Reply::Raw(out))
                }
                Some(ty) => {
                    if !self.ancestors_visible(&v, &mut src, agg, &steps, steps.len())? {
                        return Err(hidden());
                    }
                    let tinfo = &agg.types[ty];
                    // Leading key parts given as text (`prefix`, `to`).
                    let parts_of = |name: &str| -> Result<Vec<_>, Problem> {
                        match q.get(name) {
                            None => Ok(vec![]),
                            Some(x) => {
                                let parts: Vec<&str> = x.split(',').collect();
                                if parts.len() > tinfo.key.len() {
                                    return Err(inv(format!("{name}: at most {} key parts", tinfo.key.len())));
                                }
                                tinfo
                                    .key
                                    .iter()
                                    .zip(parts)
                                    .map(|(kp, x)| oliviadb_schema::codec::key_from_text(&kp.ty, &keys::unpct(x)?).map_err(|e| inv(format!("{name}: {e}"))))
                                    .collect()
                            }
                        }
                    };
                    let prefix = parts_of("prefix")?;
                    let filter = self.parse_filter(&v, agg, tinfo, &d, q)?;
                    // What the index advisor counts: a read that tests a condition on every node it examines.
                    let scan_fields = filter.as_ref().map(query::Filter::index_fields);
                    let mut aggregate = self.parse_aggregate(&v, agg, tinfo, &d, q)?;
                    let mut grouping = self.parse_group_by(&v, agg, tinfo, &d, q, aggregate.as_ref())?;
                    // With `count` the page is `limit` nodes examined, whatever they match. With
                    // `where` alone it is at most `limit` matches of at most `MAX_FILTER_SCAN`
                    // nodes examined (spec/native-protocol.md 4.6). `next` continues after the
                    // last one examined. Where `rows` rules apply, the nodes they hide are not
                    // in `scanned`, a counted page is `limit` nodes they admit, and `next`
                    // never names a hidden one.
                    let filtering = filter.is_some() && !counting;
                    let single = filter.is_some() || counting;
                    let ruled = single && Self::has_rows(&v, tinfo);
                    // `to`: the listing goes through the nodes whose first key parts equal these
                    // and ends before the first that sorts after them (listing order).
                    let to = parts_of("to")?;
                    let to_end =
                        if q.contains_key("to") { oliviadb_core::pathkey::prefix_successor(&agg.level_prefix(&tenant, &steps, ty, &to)?) } else { None };
                    // `from` (inclusive): the listing starts at the first node whose first key parts sort
                    // at or after these; in a descending listing it is the lower end.
                    let from_key = if q.contains_key("from") { Some(agg.level_prefix(&tenant, &steps, ty, &parts_of("from")?)?) } else { None };
                    // What a sealed `next` is bound to: the caller and the listing.
                    let cursor_aad = {
                        let listing = agg.level_prefix(&tenant, &steps, ty, &[])?;
                        let mut a = format!("{tenant}\0{}\0", caller.identity.principal).into_bytes();
                        a.extend_from_slice(&listing);
                        a
                    };
                    let mut after = match q.get("after") {
                        // An empty `after` is the `next` of a listing a cut tree never started.
                        None => None,
                        Some(x) if x.is_empty() => None,
                        // A `next` of a page that stopped on a node the caller may not see.
                        Some(x) if x.starts_with('!') => {
                            let k = index::open_cursor(&app.cursor_key, &cursor_aad, &x[1..]).ok_or_else(|| {
                                inv("after: the next of an earlier answer of this listing (a sealed one only for the caller and store it was made for)")
                            })?;
                            Some([&agg.ns(&tenant)[..], &k[..]].concat())
                        }
                        Some(x) => {
                            let ps = agg.parse_seg(ty, x, false)?;
                            let mut s = steps.clone();
                            let (r, _) = agg.resolve(&mut src, &tenant, &[ps], false).map_err(|_| inv("after: a key (and ~ordinal) of the type"))?;
                            s.extend(r);
                            Some(agg.key(&tenant, &s)?)
                        }
                    };
                    let base = agg.level_prefix(&tenant, &steps, ty, &prefix)?;
                    let ns = agg.ns(&tenant).len();
                    // {"next": ..., "nodes": [...], "version": ...}, the nodes written as they
                    // are read.
                    let mut out = Vec::with_capacity(256 * limit.min(64) + 64);
                    out.extend_from_slice(b"{\"nodes\":[");
                    let mut count = 0;
                    let mut scanned = 0usize;
                    // Nodes gone through, the hidden ones too.
                    let mut read = 0usize;
                    let mut last: Option<Step> = None;
                    let mut plans = fast::Plans::default();
                    let parent_len = if steps.is_empty() { 0 } else { agg.key(&tenant, &steps)?.len() - ns };
                    let parent_path = (!steps.is_empty()).then(|| agg.path_text(&steps));
                    if let Some(r) = rows.as_deref_mut() {
                        r.base(parent_path.clone().unwrap_or_default());
                    }
                    let mut s = steps.clone();
                    // The listing index (spec/schema.md 4.8) serves the read when it carries every
                    // field the caller's profile shows of the type, masks or tests in a row rule.
                    let listing_from = tinfo
                        .listing
                        .as_ref()
                        .filter(|l| !l.include.is_empty() && tinfo.expiry.is_none() && listing_covers(&v, &d, tinfo, l))
                        .filter(|_| !single && !desc && !LISTING_INDEX_OFF.load(std::sync::atomic::Ordering::Relaxed))
                        .filter(|l| self.listing_built(&mut src, agg, ty, l))
                        .map(|_| index::listing_prefix(&tenant, &agg.name, agg.core.types[ty].code));
                    if let Some(p) = plan.as_deref_mut()
                        && listing_from.is_some()
                    {
                        p.index = "listing";
                    }
                    if listing_from.is_some() {
                        LISTING_INDEX_READS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    }
                    // Rows may hide nodes: read on until the page is full or the type ends.
                    loop {
                        let want = if counting {
                            if ruled { limit - scanned } else { limit }
                        } else if filtering {
                            // Grows with what was examined, so that sparse matches take few reads.
                            (limit - count).max(read).min(MAX_FILTER_SCAN - read)
                        } else {
                            limit - count
                        };
                        let page = match &listing_from {
                            // The type's listing index carries every field this read needs.
                            Some(lp) => keys::listing_entries(&mut src, lp, ns, &base, to_end.as_deref(), after.as_deref(), from_key.as_deref(), want)?,
                            None if desc => {
                                keys::children_rev(&mut src, agg, ns, &base, to_end.as_deref(), steps.len() + 1, after.as_deref(), from_key.as_deref(), want)?
                            }
                            None => keys::children(
                                &mut src,
                                agg,
                                ns,
                                &base,
                                to_end.as_deref(),
                                steps.len() + 1,
                                after.as_deref(),
                                from_key.as_deref(),
                                want,
                                tinfo.children.is_empty(),
                            )?,
                        };
                        charge(page.len())?;
                        if let Some(p) = plan.as_deref_mut() {
                            p.visited += page.len();
                        }
                        let full = page.len() == want;
                        // The last node examined, whether the caller may see it, and whether the
                        // filtered page stopped before the end of what was read.
                        let mut examined: Option<&[u8]> = None;
                        let mut visible = true;
                        let mut stopped = false;
                        for (k, val) in &page {
                            if filtering && (count == limit || read == MAX_FILTER_SCAN) {
                                stopped = true;
                                break;
                            }
                            examined = Some(k);
                            visible = true;
                            if single {
                                read += 1;
                                scanned += usize::from(!ruled);
                                let hit = match self.open_value(&mut src, agg, &tenant, k, val, true)? {
                                    Opened::Fields(f, _) => {
                                        visible = self.admits(&v, &mut src, tinfo, &f)?;
                                        scanned += usize::from(ruled && visible);
                                        let hit = visible && filter.as_ref().map_or(Ok(true), |x| x.matches(&f))?;
                                        if let (true, Some(a)) = (hit, aggregate.as_mut()) {
                                            a.add(&f)?;
                                        }
                                        if let (true, Some(g)) = (hit, grouping.as_mut()) {
                                            g.add(&f)?;
                                        }
                                        hit
                                    }
                                    Opened::Erased | Opened::Expired => {
                                        visible = false;
                                        false
                                    }
                                };
                                if counting {
                                    count += usize::from(hit);
                                }
                                if counting || !hit {
                                    continue;
                                }
                            }
                            // The parent's levels and path text are known: decode the child's
                            // level only (in row form its type only; the subject key of a
                            // sealed aggregate comes from the root's step, already decoded).
                            let c = if rows.is_some() && !(agg.subject && steps.is_empty()) {
                                agg.child_type(&k[ns..], parent_len, steps.last().map(|s| s.ty))?
                            } else {
                                agg.child_step(&k[ns..], parent_len, steps.last().map(|s| s.ty))?
                            };
                            // The path text only for JSON (rows carry the key parts).
                            let cpath = if rows.is_none() { agg.child_path(parent_path.as_deref(), &c) } else { String::new() };
                            s.push(c);
                            let at = out.len();
                            if count > 0 {
                                out.push(b',');
                            }
                            let shown = match rows.as_deref_mut() {
                                Some(r) => r.node(self, &v, &mut src, agg, &s, k, &k[ns + parent_len..], val, &d, 0, None),
                                None => self.render_planned(&mut plans, &mut out, &v, &mut src, agg, &s, Some(&cpath), k, val, &d, None),
                            };
                            last = s.pop();
                            if shown? {
                                count += 1;
                            } else {
                                visible = false;
                                out.truncate(at);
                            }
                        }
                        if let Some((k, _)) = page.last() {
                            after = Some(k.clone());
                        }
                        if filtering && !stopped && full && count < limit && read < MAX_FILTER_SCAN {
                            continue;
                        }
                        if counting && ruled && full && scanned < limit {
                            continue;
                        }
                        // More to read: the page stopped early, or filled the last read.
                        let more = if filtering { stopped || (full && (count == limit || read == MAX_FILTER_SCAN)) } else { counting && full };
                        let next_text = match examined {
                            Some(k) if more && visible => Some(agg.seg_text(&agg.child_step(&k[ns..], parent_len, steps.last().map(|s| s.ty))?)),
                            Some(k) if more => Some(format!("!{}", index::seal_cursor(&app.cursor_key, &cursor_aad, &k[ns..]))),
                            _ => None,
                        };
                        if single && let Some(f) = &scan_fields {
                            app.metrics.usage.scan(&agg.name, ty, f, false, scanned as u64, count as u64);
                        }
                        if counting {
                            oliviadb_observe::collection(&agg.name);
                            if let Some(h) = hot {
                                h.note(&tenant, &agg.name, None);
                            }
                            let mut answer = json!({"count": count, "next": next_text, "scanned": scanned, "version": big(ts)});
                            if let Some(a) = &aggregate {
                                answer["aggregate"] = a.answer();
                            }
                            if let Some(g) = &grouping {
                                answer["groups"] = g.answer();
                            }
                            return Ok(Reply::Json(answer));
                        }
                        if (!full || count == limit || single)
                            && let Some(r) = rows.as_deref_mut()
                        {
                            // `next`: the last child's level, its key values decoded now.
                            let next = match page.last() {
                                _ if single => next_text.clone(),
                                Some((k, _)) if full => Some(agg.seg_text(&agg.child_step(&k[ns..], parent_len, steps.last().map(|s| s.ty))?)),
                                _ => None,
                            };
                            r.finish(Some(ts), next.as_deref());
                            oliviadb_observe::collection(&agg.name);
                            if let Some(h) = hot {
                                h.note(&tenant, &agg.name, None);
                            }
                            return Ok(Reply::Json(Value::Null));
                        }
                        if !full || count == limit || single {
                            // "next" sorts before "nodes": the object is put together around them.
                            let mut head = Vec::with_capacity(out.len() + 64);
                            head.extend_from_slice(b"{\"next\":");
                            match (&next_text, last.filter(|_| full && !single)) {
                                (Some(t), _) => write_str(&mut head, t),
                                (None, Some(l)) => write_str(&mut head, &agg.seg_text(&l)),
                                (None, None) => head.extend_from_slice(b"null"),
                            }
                            head.push(b',');
                            head.extend_from_slice(&out[1..]);
                            head.extend_from_slice(b"],\"version\":");
                            write_big(&mut head, ts);
                            head.push(b'}');
                            oliviadb_observe::collection(&agg.name);
                            if let Some(h) = hot {
                                h.note(&tenant, &agg.name, None);
                            }
                            return Ok(Reply::Raw(head));
                        }
                    }
                }
            }
        };
        if let Some((src, ts)) = shared {
            read(ReadView::External(src), ts)
        } else if let Some(tx) = transaction {
            let ts = tx.read_ts();
            read(ReadView::External(tx), ts)
        } else {
            self.read_at(as_of, read)
        }
    }

    /// A node with its subtree (`children` by type, each a listing the profile must grant;
    /// at most `each` children per listing, the first in key order; at most `budget` nodes
    /// below the root), written into `out`: `{"children": {Type: [...]}, "fields", ...}`, keys
    /// and types in sorted order. False: the node is hidden, nothing written.
    ///
    /// One pass over the subtree's keys in key order (a subtree is one range of keys in
    /// pre-order, `oliviadb_core::pathkey`), keys and values borrowed from the iterator: a
    /// listing that is not granted, a hidden node's subtree and the children of a listing
    /// past `each` are skipped with one seek each. Each leaf is written once, straight into
    /// `out`; a node with children keeps its own members aside until its children are written
    /// (`children` sorts first). Listings come in key order, which is the order of the child
    /// types' codes; where that is not the order of their names, that node's subtree is
    /// written by [`Native::tree_into_nested`]. The text is the nested writer's, byte for byte.
    #[allow(clippy::too_many_arguments)]
    fn tree_into(
        &self,
        out: &mut Vec<u8>,
        v: &View,
        src: &mut ReadView<'_>,
        agg: &Agg,
        steps: &mut Vec<Step>,
        path: &str,
        key: &[u8],
        stored: &[u8],
        d: &Decision,
        version: Option<u64>,
        budget: &mut usize,
        each: Option<usize>,
        depth: Option<usize>,
        plans: &mut fast::Plans,
    ) -> Result<bool, Problem> {
        /// A node whose children are being written.
        struct Open {
            key: Vec<u8>,
            path: String,
            /// The node's own members, from its `{` on.
            own: Vec<u8>,
            /// The granted child listings by type name: type, grant.
            lists: Vec<(usize, Decision)>,
            /// The first listing not yet begun.
            next: usize,
            /// The listing being written: its index, children read, children shown.
            cur: Option<(usize, usize, usize)>,
            /// The key text of the last child `each` lets through, the `next` of the listing if it is cut.
            last: Option<String>,
        }
        let empty = |out: &mut Vec<u8>, o: &Open, upto: usize| {
            for j in o.next..upto {
                if j > 0 {
                    out.push(b',');
                }
                write_str(out, &agg.types[o.lists[j].0].name);
                out.extend_from_slice(b":[]");
            }
        };
        let close = |out: &mut Vec<u8>, o: &Open| {
            if o.cur.is_some() {
                out.push(b']');
            }
            empty(out, o, o.lists.len());
            out.extend_from_slice(b"},");
            out.extend_from_slice(&o.own[1..]);
        };
        // The granted listings of a node by type name, and whether their key order (the
        // order of the types' codes) is that of their names.
        let base = steps.len();
        let lists = |steps: &[Step]| -> (Vec<(usize, Decision)>, bool) {
            let ty = steps.last().unwrap().ty;
            // `depth`: the node `depth` levels below the start shows no children.
            if agg.types[ty].children.is_empty() || depth.is_some_and(|d| steps.len() - base >= d) {
                return (vec![], true);
            }
            let ps: Vec<PStep> = steps.iter().map(|s| PStep { ty: s.ty, key: Some(s.key.clone()), ord: None }).collect();
            let mut l: Vec<(usize, Decision)> = agg.types[ty]
                .children
                .iter()
                .filter_map(|&c| {
                    let cd = v.guard.check(&agg.guard_path(&ps, Some(c)), &Access::List { limit: None });
                    cd.allowed.then_some((c, cd))
                })
                .collect();
            l.sort_by(|a, b| agg.types[a.0].name.cmp(&agg.types[b.0].name));
            let in_order = l.windows(2).all(|w| agg.core.types[w[0].0].code < agg.core.types[w[1].0].code);
            (l, in_order)
        };
        let tenant = v.tenant().to_string();
        let ns = agg.ns(&tenant).len();
        let (l, in_order) = lists(steps);
        if !in_order {
            return self.tree_into_nested(out, v, src, agg, steps, path, key, stored, d, version, budget, each, depth, plans);
        }
        let mut own = Vec::with_capacity(256);
        if !self.render_planned(plans, &mut own, v, src, agg, steps, Some(path), key, stored, d, version)? {
            return Ok(false);
        }
        if l.is_empty() {
            out.extend_from_slice(&own);
            return Ok(true);
        }
        let root_at = out.len();
        let depth0 = steps.len();
        out.extend_from_slice(b"{\"children\":{");
        let mut stack = vec![Open { key: key.to_vec(), path: path.to_string(), own, lists: l, next: 0, cur: None, last: None }];
        // The subtree's range only: sources with nothing in it leave the merge (plan step 4).
        let mut it = src.cursor(&oliviadb_core::pathkey::key_successor(key), oliviadb_core::pathkey::prefix_successor(key))?;
        let res = (|| -> Result<(), Problem> {
            while let Some(top) = stack.last_mut() {
                if !it.valid() || !it.key().starts_with(&top.key) {
                    // The node's subtree ends here.
                    close(out, top);
                    stack.pop();
                    if !stack.is_empty() {
                        steps.pop();
                    }
                    continue;
                }
                let k = it.key();
                let body = &k[ns..];
                let ptype = steps.last().unwrap().ty;
                let c = oliviadb_core::pathkey::comp_at(&agg.core, body, top.key.len() - ns, Some(ptype)).map_err(internal)?;
                if c.end != body.len() {
                    // Below a node that is not stored: not in the tree, as the nested
                    // writer's listings (by level) skip it.
                    it.advance()?;
                    continue;
                }
                // The child type's prefix, to skip its listing.
                let type_end = ns + c.start + 2;
                let Some(li) = top.lists.iter().position(|l| l.0 == c.ty) else {
                    let p = k[..type_end].to_vec();
                    seek_past(&mut it, &p)?;
                    continue;
                };
                if top.cur.is_none_or(|x| x.0 != li) {
                    if li < top.next {
                        return Err(internal("a listing out of key order"));
                    }
                    if top.cur.is_some() {
                        out.push(b']');
                    }
                    empty(out, top, li);
                    if li > 0 {
                        out.push(b',');
                    }
                    write_str(out, &agg.types[c.ty].name);
                    out.extend_from_slice(b":[");
                    top.next = li + 1;
                    top.cur = Some((li, 0, 0));
                    top.last = None;
                }
                let (_, _, shown) = top.cur.as_mut().unwrap();
                // `each` and a cut's `next` go by the children shown, so that neither tells of
                // the ones `rows` rules hide.
                if each.is_some_and(|e| *shown >= e) {
                    // The listing goes on past `each`: say where, as a plain listing's `next`.
                    if let Some(n) = top.last.take() {
                        plans.1.push((format!("{}/{}", top.path, agg.types[c.ty].name), n));
                    }
                    let p = k[..type_end].to_vec();
                    seek_past(&mut it, &p)?;
                    continue;
                }
                if *budget == 0 {
                    // The tree has used its nodes: the listing is cut after the last child shown
                    // (an empty `next` when it showed none: list it from its start).
                    let n = top.last.take().unwrap_or_default();
                    plans.1.push((format!("{}/{}", top.path, agg.types[c.ty].name), n));
                    let p = k[..type_end].to_vec();
                    seek_past(&mut it, &p)?;
                    continue;
                }
                *budget -= 1;
                let s = agg.child_step(body, top.key.len() - ns, Some(ptype))?;
                let seg = agg.seg_text(&s);
                let cpath = agg.child_path(Some(&top.path), &s);
                let comma = *shown > 0;
                let pi = stack.len() - 1;
                let cd = &stack[pi].lists[li].1;
                steps.push(s);
                if agg.types[c.ty].children.is_empty() {
                    // A leaf: written once, in place.
                    let at = out.len();
                    if comma {
                        out.push(b',');
                    }
                    if self.render_planned(plans, out, v, src, agg, steps, Some(&cpath), k, it.value(), cd, None)? {
                        stack[pi].cur.as_mut().unwrap().2 += 1;
                        stack[pi].last = Some(seg);
                    } else {
                        out.truncate(at);
                    }
                    steps.pop();
                    it.advance()?;
                    continue;
                }
                let (l, in_order) = lists(steps);
                let at = out.len();
                if comma {
                    out.push(b',');
                }
                let shown_now = if !in_order {
                    let (k, val) = (k.to_vec(), it.value().to_vec());
                    let r = self.tree_into_nested(
                        out,
                        v,
                        src,
                        agg,
                        steps,
                        &cpath,
                        &k,
                        &val,
                        cd,
                        None,
                        budget,
                        each,
                        depth.map(|d| d - (steps.len() - base)),
                        plans,
                    )?;
                    steps.pop();
                    seek_past(&mut it, &k)?;
                    r
                } else {
                    let mut own = Vec::with_capacity(256);
                    if !self.render_planned(plans, &mut own, v, src, agg, steps, Some(&cpath), k, it.value(), cd, None)? {
                        steps.pop();
                        let p = k.to_vec();
                        seek_past(&mut it, &p)?;
                        false
                    } else if l.is_empty() {
                        out.extend_from_slice(&own);
                        steps.pop();
                        let p = k.to_vec();
                        seek_past(&mut it, &p)?;
                        true
                    } else {
                        out.extend_from_slice(b"{\"children\":{");
                        let o = Open { key: k.to_vec(), path: cpath, own, lists: l, next: 0, cur: None, last: None };
                        it.advance()?;
                        stack.push(o);
                        true
                    }
                };
                if shown_now {
                    stack[pi].cur.as_mut().unwrap().2 += 1;
                    stack[pi].last = Some(seg);
                } else {
                    out.truncate(at);
                }
            }
            Ok(())
        })();
        if let Err(e) = res {
            steps.truncate(depth0);
            out.truncate(root_at);
            return Err(e);
        }
        Ok(true)
    }

    /// The tree writer before plan step 3: a listing per child type per node, each node
    /// buffered and copied. [`Native::tree_into`] writes with it the subtrees whose child
    /// types' key order is not their names' order; the tests compare the two writers.
    #[allow(clippy::too_many_arguments)]
    fn tree_into_nested(
        &self,
        out: &mut Vec<u8>,
        v: &View,
        src: &mut ReadView<'_>,
        agg: &Agg,
        steps: &mut Vec<Step>,
        path: &str,
        key: &[u8],
        stored: &[u8],
        d: &Decision,
        version: Option<u64>,
        budget: &mut usize,
        each: Option<usize>,
        depth: Option<usize>,
        plans: &mut fast::Plans,
    ) -> Result<bool, Problem> {
        let mut node = Vec::with_capacity(256);
        if !self.render_planned(plans, &mut node, v, src, agg, steps, Some(path), key, stored, d, version)? {
            return Ok(false);
        }
        let ty = steps.last().unwrap().ty;
        let tenant = v.tenant().to_string();
        let ns = agg.ns(&tenant).len();
        let ps: Vec<PStep> = steps.iter().map(|s| PStep { ty: s.ty, key: Some(s.key.clone()), ord: None }).collect();
        let mut types: Vec<usize> = agg.types[ty].children.clone();
        // The listings are read in key order (the order of the child types' codes, which is the
        // native protocol's order of nodes), so that a tree cut at the limit keeps the same nodes
        // as the native tree read; the answer's members stay in the order of the names.
        types.sort_by_key(|c| agg.core.types[*c].code);
        if depth == Some(0) {
            types.clear();
        }
        let mut lists: Vec<(String, Vec<u8>)> = Vec::new();
        for c in types {
            let cd = v.guard.check(&agg.guard_path(&ps, Some(c)), &Access::List { limit: None });
            if !cd.allowed {
                continue;
            }
            let mut kids = Vec::new();
            write_str(&mut kids, &agg.types[c].name);
            kids.extend_from_slice(b":[");
            let base = agg.level_prefix(&tenant, steps, c, &[])?;
            // Where `rows` rules hide children, more than `each` must be read to show `each`.
            let want = each.filter(|_| !Self::has_rows(v, &agg.types[c])).map_or(*budget + 1, |e| (e + 1).min(*budget + 1));
            let all = keys::children(src, agg, ns, &base, None, steps.len() + 1, None, None, want, agg.types[c].children.is_empty())?;
            let mut n = 0;
            let mut last = None;
            for (k, val) in all {
                if each.is_some_and(|e| n >= e) {
                    // One more child than `each` exists: the listing is cut after the last shown.
                    if let Some(l) = last.take() {
                        plans.1.push((format!("{path}/{}", agg.types[c].name), l));
                    }
                    break;
                }
                if *budget == 0 {
                    plans.1.push((format!("{path}/{}", agg.types[c].name), last.take().unwrap_or_default()));
                    break;
                }
                *budget -= 1;
                // The parent's levels and path text are known: decode the child's level only.
                let s = agg.child_step(&k[ns..], key.len() - ns, Some(ty))?;
                let seg = agg.seg_text(&s);
                let cpath = agg.child_path(Some(path), &s);
                let at = kids.len();
                if n > 0 {
                    kids.push(b',');
                }
                steps.push(s);
                let shown = self.tree_into_nested(&mut kids, v, src, agg, steps, &cpath, &k, &val, &cd, None, budget, each, depth.map(|d| d - 1), plans);
                steps.pop();
                if shown? {
                    n += 1;
                    last = Some(seg);
                } else {
                    kids.truncate(at);
                }
            }
            kids.push(b']');
            lists.push((agg.types[c].name.clone(), kids));
        }
        lists.sort_by(|a, b| a.0.cmp(&b.0));
        let any = !lists.is_empty();
        let mut kids = Vec::new();
        for (i, (_, l)) in lists.iter().enumerate() {
            kids.push(if i == 0 { b'{' } else { b',' });
            kids.extend_from_slice(l);
        }
        if any {
            kids.push(b'}');
            out.extend_from_slice(b"{\"children\":");
            out.extend_from_slice(&kids);
            out.push(b',');
            out.extend_from_slice(&node[1..]);
        } else {
            out.extend_from_slice(&node);
        }
        Ok(true)
    }

    /// The change stream of native data under `paths` (patterns: `*` for any key), as the
    /// caller sees it, after `from` (`start`, `now`, or a record's position).
    pub fn changes(&self, app: &App, caller: &Caller, paths: &[String], from: &str, limit: usize) -> Result<(Vec<Value>, String), Problem> {
        self.changes_with(app, caller, paths, from, limit, &mut |n, v, db, pats, k, ver, i| n.change_record(v, db, pats, k, ver, i))
    }

    /// The change records in binary form (spec/native-protocol.md 6.2): each a CHANGE body,
    /// the descriptors its nodes need sent through `out` first.
    pub(crate) fn changes_rows(
        &self,
        app: &App,
        caller: &Caller,
        paths: &[String],
        from: &str,
        limit: usize,
        out: &mut rows::RowsOut,
    ) -> Result<(Vec<Vec<u8>>, String), Problem> {
        self.changes_with(app, caller, paths, from, limit, &mut |n, v, db, pats, k, ver, i| n.change_body(out, v, db, pats, k, ver, i))
    }

    #[allow(clippy::type_complexity)]
    fn changes_with<T>(
        &self,
        app: &App,
        caller: &Caller,
        paths: &[String],
        from: &str,
        limit: usize,
        rec: &mut dyn FnMut(&Self, &View, &oliviadb_core::Db, &[(&Agg, Vec<PStep>, Option<usize>)], &[u8], u64, usize) -> Result<Option<T>, Problem>,
    ) -> Result<(Vec<T>, String), Problem> {
        self.local_only("aggregate changes")?;
        need(caller, oliviadb_mcp::Profile::Read, "the change stream needs the read scope")?;
        let v = self.view(app, caller)?;
        let mut pats = vec![];
        for p in paths {
            if p.split('/').any(|seg| seg == "**") {
                return Err(Problem::new(
                    422,
                    "invalid-request",
                    format!("path {p:?}: use a native path prefix or * for a key (for example Customer/*); ** is only a grant pattern"),
                ));
            }
            let (agg, steps, list) = self.parse(p, true)?;
            self.admit(app, &v, &agg.guard_path(&steps, list), Access::Watch, None)?;
            pats.push((agg, steps, list));
        }
        let bad_pos = || Problem::new(400, "invalid-request", format!("from: start, now or a position, not {from:?}"));
        let tenant = caller.identity.tenant.clone();
        let tp = [NATIVE, tenant.as_bytes(), &[0]].concat();
        self.mem.state.native_read(|db, visible| -> Result<(Vec<T>, String), Problem> {
            let wm = db.gc_watermark();
            // Test fault `stop-delivery-after-commit`: the stream gives nothing and stays where it
            // was (the records are delivered once the fault is cleared).
            #[cfg(feature = "test-hooks")]
            if from != "now"
                && let Some(h) = app.test_hooks.as_ref().filter(|h| h.delivery_stopped(&tenant))
            {
                h.note_withheld(&tenant);
                return Ok((vec![], if from == "start" { format!("agg_{wm}") } else { from.to_string() }));
            }
            let (mut after, mut skip) = match from {
                "start" => (wm, None),
                "now" => return Ok((vec![], format!("agg_{visible}"))),
                p => {
                    let r = p.strip_prefix("agg_").ok_or_else(bad_pos)?;
                    match r.split_once('_') {
                        None => (r.parse::<u64>().map_err(|_| bad_pos())?, None),
                        Some((ver, i)) => {
                            let ver: u64 = ver.parse().map_err(|_| bad_pos())?;
                            (ver.saturating_sub(1), Some((ver, i.parse::<usize>().map_err(|_| bad_pos())?)))
                        }
                    }
                }
            };
            if skip.map_or(after, |(ver, _)| ver) > visible {
                return Err(crate::cdc::position_ahead(from, &format!("agg_{visible}")));
            }
            if oliviadb_core::journal::position_lost(db, NATIVE_JOURNAL, after, wm).map_err(internal)? {
                // spec native-protocol.md 4, "A position that is too old": name the oldest one accepted.
                return Err(Problem::new(410, "gone", format!("position {from} is older than the versions kept ({wm})"))
                    .with("reason", "position-expired")
                    .with("position", from)
                    .with("oldest_position", format!("agg_{wm}")));
            }
            let mut out = vec![];
            let mut pos = match skip {
                Some((ver, i)) => format!("agg_{ver}_{i}"),
                None => format!("agg_{after}"),
            };
            loop {
                let es = oliviadb_core::journal::entries(db, NATIVE_JOURNAL, after, visible, 64).map_err(internal)?;
                if es.is_empty() {
                    return Ok((out, pos));
                }
                for e in es {
                    let mine: Vec<&Vec<u8>> = e.keys.iter().filter(|k| k.starts_with(&tp)).collect();
                    for (i, k) in mine.iter().enumerate() {
                        if skip.is_some_and(|(sv, si)| sv == e.version && i <= si) {
                            continue;
                        }
                        if let Some(r) = rec(self, &v, db, &pats, k, e.version, i)? {
                            out.push(r);
                            if out.len() >= limit {
                                let p = if i + 1 == mine.len() { format!("agg_{}", e.version) } else { format!("agg_{}_{i}", e.version) };
                                return Ok((out, p));
                            }
                        }
                    }
                    skip = None;
                    after = e.version;
                    pos = format!("agg_{}", e.version);
                }
            }
        })
    }

    /// The fields a node shows the caller, for comparing a change's two sides without JSON
    /// (the same decisions as [`Native::shown`]).
    fn shown_pairs(&self, v: &View, agg: &Agg, ty: &TypeInfo, fields: &[(String, Json)], d: &Decision) -> ShownPairs {
        let mut m: BTreeMap<String, Result<String, Json>> = BTreeMap::new();
        for (k, x) in fields {
            if d.fields.as_ref().is_some_and(|f| !f.contains(k)) || d.except.contains(k) {
                continue;
            }
            let val = match Self::mask_of(v, agg, ty, k) {
                Some(h) => Ok(oliviadb_memory::policy::mask_value(&h, &text_of(x), &v.tkey)),
                None => Err(x.clone()),
            };
            m.insert(k.clone(), val);
        }
        m.into_iter().collect()
    }

    /// [`Native::change_record`] as a CHANGE body (spec/native-protocol.md 6.2).
    #[allow(clippy::too_many_arguments)]
    fn change_body(
        &self,
        out: &mut rows::RowsOut,
        v: &View,
        db: &oliviadb_core::Db,
        pats: &[(&Agg, Vec<PStep>, Option<usize>)],
        k: &[u8],
        version: u64,
        ordinal: usize,
    ) -> Result<Option<Vec<u8>>, Problem> {
        let tenant = v.tenant();
        let rest = &k[NATIVE.len() + tenant.len() + 1..];
        let Some(z) = rest.iter().position(|&b| b == 0) else { return Ok(None) };
        let Ok(aname) = std::str::from_utf8(&rest[..z]) else { return Ok(None) };
        let Some(agg) = self.aggs.get(aname) else { return Ok(None) };
        let steps = agg.steps_of(&k[agg.ns(tenant).len()..])?;
        let under = pats.iter().any(|(a, ps, list)| {
            std::ptr::eq(*a, agg)
                && steps.len() >= ps.len() + list.is_some() as usize
                && ps.iter().zip(&steps).all(|(p, s)| {
                    p.ty == s.ty
                        && p.key.as_ref().is_none_or(|pk| *pk == s.key)
                        && match &p.ord {
                            Some(keys::Ord::Exact(o)) => s.ord.as_ref() == Some(o),
                            _ => true,
                        }
                })
                && list.is_none_or(|l| steps[ps.len()].ty == l)
        });
        if !under {
            return Ok(None);
        }
        let ps: Vec<PStep> = steps.iter().map(|s| PStep { ty: s.ty, key: Some(s.key.clone()), ord: None }).collect();
        let d = v.guard.check(&agg.guard_path(&ps, None), &Access::Watch);
        if !d.allowed {
            return Ok(None);
        }
        let (b, a) = oliviadb_core::journal::before_after(db, k, version).map_err(|e| Problem::new(410, "gone", e.to_string()))?;
        let ty = &agg.types[steps.last().unwrap().ty];
        let mut erased = false;
        // Each side: what it shows the caller, as JSON's record decides it.
        let mut side = |stored: &Option<Vec<u8>>, at: u64| -> Result<Option<ShownPairs>, Problem> {
            let Some(s) = stored else { return Ok(None) };
            let mut src = Snap { db, txn: Txn::new(at) };
            if !self.ancestors_visible(v, &mut src, agg, &steps, steps.len() - 1)? {
                return Ok(None);
            }
            match self.open_value_raw(&mut src, agg, tenant, k, s, false)? {
                Opened::Expired => Ok(None),
                Opened::Erased => {
                    erased = true;
                    Ok(None)
                }
                Opened::Fields(f, _) => {
                    if !self.admits(v, &mut src, ty, &f)? {
                        return Ok(None);
                    }
                    Ok(Some(self.shown_pairs(v, agg, ty, &f, &d)))
                }
            }
        };
        let before = side(&b, version - 1)?;
        let after = side(&a, version)?;
        let op: u8 = match (&before, &after) {
            (None, None) if erased && b.is_some() && a.is_none() => 3,
            (None, None) => return Ok(None),
            (Some(x), Some(y)) if x == y => return Ok(None),
            (None, Some(_)) => 1,
            (Some(_), None) => 3,
            _ => 2,
        };
        let id = oliviadb_core::sha256::digest(&[b"agg".as_slice(), &version.to_be_bytes(), k].concat());
        let own = k.len() - keys::own_len(agg, tenant, &steps)?;
        let n = steps.len();
        let parent = if n > 1 { agg.path_text(&steps[..n - 1]) } else { String::new() };
        let mut body = vec![u8::from(before.is_some()) | (u8::from(after.is_some()) << 1) | (u8::from(erased && before.is_none() && after.is_none()) << 2)];
        crate::wire::put_lp(&mut body, format!("agg_{version}_{ordinal}").as_bytes());
        body.extend_from_slice(&version.to_be_bytes());
        body.push(op);
        body.extend_from_slice(&id[..16]);
        crate::wire::put_lp(&mut body, parent.as_bytes());
        // An erased record has no node to carry its identity (no descriptor, no component), so
        // it follows the parent: the node's path, its type and its key as JSON text, as the
        // HTTP record's `path`, `type` and `node_key` (spec native-protocol.md 6.2).
        if body[0] & 4 != 0 {
            crate::wire::put_lp(&mut body, agg.path_text(&steps).as_bytes());
            crate::wire::put_lp(&mut body, ty.name.as_bytes());
            crate::wire::put_lp(&mut body, agg.key_obj(steps.last().unwrap()).to_string().as_bytes());
        }
        for (shown, stored, at) in [(before.is_some(), &b, version - 1), (after.is_some(), &a, version)] {
            if let (true, Some(s)) = (shown, stored) {
                let mut src = Snap { db, txn: Txn::new(at) };
                out.history = true;
                let written = out.node(self, v, &mut src, agg, &steps, k, &k[own..], s, &d, 0, None);
                out.history = false;
                written?;
                body.extend_from_slice(&out.take_nodes());
            }
        }
        Ok(Some(body))
    }

    fn change_record(
        &self,
        v: &View,
        db: &oliviadb_core::Db,
        pats: &[(&Agg, Vec<PStep>, Option<usize>)],
        k: &[u8],
        version: u64,
        ordinal: usize,
    ) -> Result<Option<Value>, Problem> {
        let tenant = v.tenant();
        let rest = &k[NATIVE.len() + tenant.len() + 1..];
        let Some(z) = rest.iter().position(|&b| b == 0) else { return Ok(None) };
        let Ok(aname) = std::str::from_utf8(&rest[..z]) else { return Ok(None) };
        let Some(agg) = self.aggs.get(aname) else { return Ok(None) };
        let ns = agg.ns(tenant).len();
        let steps = agg.steps_of(&k[ns..])?;
        // Under one of the patterns (a twin type's pattern level matches its key)?
        let under = pats.iter().any(|(a, ps, list)| {
            std::ptr::eq(*a, agg)
                && steps.len() >= ps.len() + list.is_some() as usize
                && ps.iter().zip(&steps).all(|(p, s)| {
                    p.ty == s.ty
                        && p.key.as_ref().is_none_or(|pk| *pk == s.key)
                        && match &p.ord {
                            Some(keys::Ord::Exact(o)) => s.ord.as_ref() == Some(o),
                            _ => true,
                        }
                })
                && list.is_none_or(|l| steps[ps.len()].ty == l)
        });
        if !under {
            return Ok(None);
        }
        let ps: Vec<PStep> = steps.iter().map(|s| PStep { ty: s.ty, key: Some(s.key.clone()), ord: None }).collect();
        let d = v.guard.check(&agg.guard_path(&ps, None), &Access::Watch);
        if !d.allowed {
            return Ok(None);
        }
        let (b, a) = oliviadb_core::journal::before_after(db, k, version).map_err(|e| Problem::new(410, "gone", e.to_string()))?;
        let ty = &agg.types[steps.last().unwrap().ty];
        let mut layout = None;
        let mut erased = false;
        // The node's removal by expiry: its last version was expired when the delete committed.
        let mut expired_before = false;
        // The writer's codec of each side that is shown: history answers under the names the
        // version was written with (the rules above are applied to the names of now).
        let mut side = |stored: Option<Vec<u8>>, at: u64| -> Result<Option<(Value, Arc<Codec>)>, Problem> {
            let Some(s) = stored else { return Ok(None) };
            let mut src = Snap { db, txn: Txn::new(at) };
            if !self.ancestors_visible(v, &mut src, agg, &steps, steps.len() - 1)? {
                return Ok(None);
            }
            match self.open_value_raw(&mut src, agg, tenant, k, &s, false)? {
                Opened::Expired => Ok(None),
                Opened::Erased => {
                    erased = true;
                    Ok(None)
                }
                Opened::Fields(f, _) => {
                    if !self.admits(v, &mut src, ty, &f)? {
                        return Ok(None);
                    }
                    let (m, _) = Meta::decode(&s).ok_or_else(|| internal("a native node without a version header"))?;
                    let written = self.read_codec(&mut src, m.layout, &ty.codec)?;
                    layout = Some(written.id.clone());
                    if at < version && ty.expiry.is_some() {
                        // The instant is read as every reader reads it, a backfill included.
                        let mut all = f.clone();
                        all.extend(ty.codec.defaults_since(&written));
                        expired_before |= self.is_expired_at(ty, &all, expiry::last_us_of(version));
                    }
                    Ok(Some((self.shown(v, agg, ty, &f, &d), written)))
                }
            }
        };
        let before = side(b.clone(), version - 1)?;
        let after = side(a.clone(), version)?;
        let op = match (&before, &after) {
            // A node of an erased subject deleted: reported without its data.
            (None, None) if erased && b.is_some() && a.is_none() => "delete",
            (None, None) => return Ok(None),
            (Some((x, _)), Some((y, _))) if x == y => return Ok(None),
            (None, Some(_)) => "insert",
            (Some(_), None) => "delete",
            _ => "replace",
        };
        let id = oliviadb_core::sha256::digest(&[b"agg".as_slice(), &version.to_be_bytes(), k].concat());
        let mut r = json!({
            "key": oliviadb_core::sha256::hex(&id[..16]), "position": format!("agg_{version}_{ordinal}"), "collection": agg.name,
            "path": agg.path_text(&steps), "type": ty.name, "node_key": agg.key_obj(steps.last().unwrap()), "op": op,
            "version": big(version), "layout": layout,
        });
        if erased && before.is_none() && after.is_none() {
            r["erased"] = json!(true);
        }
        // Removed because it expired, not deleted by a user (as DynamoDB's stream marks a TTL deletion).
        if op == "delete" && expired_before {
            r["expired"] = json!(true);
        }
        for (side, shown) in [("before", before), ("after", after)] {
            if let Some((Value::Object(o), c)) = shown {
                r[side] = Value::Object(o.into_iter().map(|(k, x)| (c.written_name(&k).to_string(), x)).collect());
            }
        }
        Ok(Some(r))
    }
}

pub(crate) fn body_obj(body: &[u8]) -> Result<BTreeMap<String, Json>, Problem> {
    let text = std::str::from_utf8(body).map_err(|_| Problem::new(400, "malformed-json", "not UTF-8"))?;
    match Json::parse_decimals(text) {
        Ok(Json::Obj(o)) => Ok(o),
        Ok(_) => Err(Problem::new(400, "malformed-json", "the body must be a JSON object")),
        Err(e) => Err(Problem::new(400, "malformed-json", e.to_string())),
    }
}

pub(crate) fn need(caller: &Caller, p: oliviadb_mcp::Profile, what: &str) -> Result<(), Problem> {
    if caller.identity.profiles.contains(&p) {
        return Ok(());
    }
    let hint = if caller.identity.profiles.is_empty() { oliviadb_mcp::NO_SCOPE } else { "" };
    Err(Problem::new(403, "forbidden", format!("{what}{hint}")))
}

/// Whether a request is a read that finishes in microseconds: one node without its
/// subtree, a lookup of a full key of a unique index, or a listing with a limit of at most
/// `INLINE_LIMIT` nodes (run under [`inline`]'s budget of nodes read, since nodes the
/// profile hides do not count toward the limit). The server runs such reads on the task that
/// received them instead of handing them to the blocking pool, whose hand-off cost about a
/// fifth of a card lookup's CPU in the profile (docs/benchmarks.md, "Why reads are slower")
/// and, measured on a local server with 16 clients, about 60 us of the 90 us of CPU of a
/// week's range of transactions. The rule of thumb for code between two `.await`s is "no more
/// than 10 to 100 microseconds" (Alice Ryhl, "Async: What is blocking?",
/// <https://ryhl.io/blog/async-what-is-blocking/>; Tokio's documentation, "CPU-bound tasks and
/// blocking code", <https://docs.rs/tokio>): a node read is a few microseconds, a listing of 64
/// nodes tens; a subtree, a longer listing or a search is not bounded so.
pub fn small_read(app: &App, method: &str, path: &str, q: &BTreeMap<String, String>) -> bool {
    // One key of agent state (`POST /v1/state/get`, MCP `state_get`): one node of the state
    // tree, read by its key like an aggregate's node.
    if method == "POST" && path == "/v1/state/get" {
        return true;
    }
    if app.native.as_ref().is_some_and(|n| n.external()) {
        return false;
    }
    if method != "GET" {
        return false;
    }
    let Some(n) = &app.native else { return false };
    if let Some(ix) = path.strip_prefix("/v1/lookup/") {
        // A full key of a unique index: at most one record.
        let parts = q.get("key").map_or(0, |k| k.split(',').count());
        // A legacy check may wait up to 100 ms. Keep that off the receiving task.
        return n.indexes.iter().any(|i| i.name == ix && i.unique && parts == i.parts.len()) && !n.checking_indexes.load(Ordering::Relaxed);
    }
    // `Agg/key[/Type/key]...`: an even number of segments names a node, an odd one a listing.
    let Some(p) = path.strip_prefix("/v1/aggregates/") else { return false };
    // A tree and a fetch plan read many listings: not on the receiving task.
    if q.contains_key("tree") || q.contains_key("fetch") {
        return false;
    }
    if p.split('/').count() % 2 == 0 {
        return true;
    }
    // A listing with a small limit: tried on the task under a budget of nodes read
    // ([`inline`]); one that reads past it (nodes the profile hides) goes to the pool.
    q.get("limit").and_then(|l| l.parse::<usize>().ok()).is_some_and(|l| l <= INLINE_LIMIT)
}

impl Native {
    /// Whether a type's listing index is complete in `src`: the store's mark of the current
    /// declaration ([`Native::build_listing`] writes it). Read from the reader's own snapshot
    /// each time: one older than the build sees no mark, and lists the nodes.
    pub(crate) fn listing_built(&self, src: &mut dyn Src, agg: &Agg, ty: usize, l: &Listing) -> bool {
        let ok = src.get(&index::listing_mark_key(&agg.name, agg.core.types[ty].code)).ok().flatten().is_some_and(|m| m == l.mark());
        if ok {
            l.built.store(true, std::sync::atomic::Ordering::Release);
        }
        ok
    }
}

/// Test hook: listings read the nodes even where a listing index could serve them (a test
/// compares the two answers).
#[doc(hidden)]
pub static LISTING_INDEX_OFF: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static LISTING_INDEX_READS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Listings answered from a listing index since the process started.
pub fn listing_index_reads() -> u64 {
    LISTING_INDEX_READS.load(std::sync::atomic::Ordering::Relaxed)
}

pub(crate) fn record_listing_index_read() {
    LISTING_INDEX_READS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// Whether a listing index's entries carry every field a read under `d` needs of the type:
/// the fields the grant shows (all but `except`, or its `fields(...)`; masked ones among
/// them) and those the profile's `rows` rules on the type test.
pub(crate) fn listing_covers(v: &View, d: &Decision, ty: &TypeInfo, l: &Listing) -> bool {
    if l.all {
        return true;
    }
    let has = |f: &str| l.include.iter().any(|x| x == f);
    let shown_ok =
        ty.node.all_fields().filter(|f| d.fields.as_ref().is_none_or(|fs| fs.contains(&f.name)) && !d.except.contains(&f.name)).all(|f| has(&f.name));
    let rows_ok = v.guard.profile.rows.iter().filter(|r| r.on == ty.tpath).all(|r| r.via.is_none() && r.cond.as_ref().is_none_or(|c| has(&c.field)));
    shown_ok && rows_ok
}

/// The listing index a type declares, with the fields its entries clear.
fn listing_of(agg: &str, n: &NodeType, codec: &Codec) -> Result<Option<Listing>, String> {
    let Some(include) = &n.listing_index else { return Ok(None) };
    let names: Vec<String> = n.all_fields().map(|f| f.name.clone()).collect();
    let all = !include.is_empty() && names.iter().all(|f| include.contains(f));
    let mut zero = vec![];
    if !include.is_empty() && !all {
        // Fields outside the list are cleared in the entry, located in the plain layout;
        // a type with variants has no fixed place for them.
        let at = codec
            .fields_at()
            .ok_or_else(|| format!("{agg}/{}: a listing index that includes some fields of a type with variants is not supported yet", n.name))?;
        zero = at.into_iter().filter(|(f, _)| !include.contains(f)).map(|(_, a)| a).collect();
    }
    Ok(Some(Listing { include: include.clone(), all, zero, built: Default::default(), over: Default::default() }))
}

/// The largest listing limit [`small_read`] lets run on the receiving task.
const INLINE_LIMIT: usize = 64;

thread_local! {
    /// The subject keys asked for on this thread since [`collect_subjects`] (`None`: nobody
    /// is collecting).
    static SUBJECTS: std::cell::RefCell<Option<std::collections::BTreeSet<String>>> = const { std::cell::RefCell::new(None) };
}

/// Start collecting the subjects whose data this thread touches.
fn collect_subjects() {
    SUBJECTS.with(|s| *s.borrow_mut() = Some(Default::default()));
}

/// Stop collecting: the key ids since [`collect_subjects`].
fn collected_subjects() -> Vec<String> {
    SUBJECTS.with(|s| s.borrow_mut().take()).unwrap_or_default().into_iter().collect()
}

thread_local! {
    /// Nodes a read run by [`inline`] may still read before it gives up (`None`: no bound),
    /// and whether it gave up.
    static INLINE_BUDGET: std::cell::Cell<(Option<usize>, bool)> = const { std::cell::Cell::new((None, false)) };
}

/// Runs `f` (a read [`small_read`] accepted) on this thread under a budget of nodes read:
/// `Err` with what it returned when the read went past the budget and stopped with an error
/// (it changed nothing: run it again on the blocking pool), else `Ok`. A listing reads nodes
/// the caller's profile hides until its page is full, so its limit alone does not bound it.
pub fn inline<T>(f: impl FnOnce() -> T) -> Result<T, T> {
    INLINE_BUDGET.with(|b| b.set((Some(2 * INLINE_LIMIT + 64), false)));
    let r = f();
    let (_, spent) = INLINE_BUDGET.with(|b| b.replace((None, false)));
    if spent {
        INLINE_FALLBACKS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Err(r)
    } else {
        Ok(r)
    }
}

static INLINE_FALLBACKS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Reads [`inline`] gave up on (they went past the budget and ran again on the pool), since
/// the process started.
pub fn inline_fallbacks() -> u64 {
    INLINE_FALLBACKS.load(std::sync::atomic::Ordering::Relaxed)
}

/// Charge `n` nodes read to the budget of an [`inline`] read: an error once it is spent.
fn charge(n: usize) -> Result<(), Problem> {
    INLINE_BUDGET.with(|b| match b.get() {
        (None, _) => Ok(()),
        (Some(left), _) if left >= n => {
            b.set((Some(left - n), false));
            Ok(())
        }
        (Some(_), _) => {
            b.set((Some(0), true));
            Err(Problem::new(503, "unavailable", "a read run on the receiving task went past its budget"))
        }
    })
}

/// `GET /v1/aggregates/<path>` in row form (the native protocol's GET route): the same checks
/// as [`handle_reply`], the answer written into `rows`.
pub(crate) fn get_rows(app: &App, caller: &Caller, path: &str, q: &BTreeMap<String, String>, rows: &mut rows::RowsOut) -> Result<(), Problem> {
    let n =
        app.native.as_ref().ok_or_else(|| Problem::new(404, "not-found", "this server serves no native aggregates (configure a schema that declares some)"))?;
    need(caller, oliviadb_mcp::Profile::Read, "reads need the read scope (oliviadb.read)")?;
    n.get_as(app, caller, path, q, Some(rows)).map(|_| ())
}

/// `GET /v1/lookup/<index>` in row form (the native protocol's LOOKUP route).
pub(crate) fn lookup_rows(app: &App, caller: &Caller, index: &str, q: &BTreeMap<String, String>, rows: &mut rows::RowsOut) -> Result<(), Problem> {
    let n =
        app.native.as_ref().ok_or_else(|| Problem::new(404, "not-found", "this server serves no native aggregates (configure a schema that declares some)"))?;
    need(caller, oliviadb_mcp::Profile::Read, "reads need the read scope (oliviadb.read)")?;
    n.lookup_as(app, caller, index, q, Some(rows)).map(|_| ())
}

/// `POST /v1/search/<aggregate>` in row form (the native protocol's SEARCH route).
pub(crate) fn search_rows(app: &App, caller: &Caller, aggregate: &str, body: &[u8], rows: &mut rows::RowsOut) -> Result<(), Problem> {
    let n =
        app.native.as_ref().ok_or_else(|| Problem::new(404, "not-found", "this server serves no native aggregates (configure a schema that declares some)"))?;
    need(caller, oliviadb_mcp::Profile::Read, "reads need the read scope (oliviadb.read)")?;
    n.search_as(app, caller, aggregate, &body_obj(body)?, Some(rows)).map(|_| ())
}

/// Serve a native route: `(status, body)`, or `None` when the route is not one.
pub fn handle(app: &App, caller: &Caller, method: &str, path: &str, q: &BTreeMap<String, String>, body: &[u8]) -> Option<Result<(u16, Value), Problem>> {
    handle_reply(app, caller, method, path, q, body).map(|r| r.map(|(st, rep)| (st, rep.into_value())))
}

/// [`handle`], with reads answered as JSON text written straight from the stored nodes.
pub fn handle_reply(app: &App, caller: &Caller, method: &str, path: &str, q: &BTreeMap<String, String>, body: &[u8]) -> Option<Result<(u16, Reply), Problem>> {
    handle_cond(app, caller, method, path, q, body, None)
}

/// The validator of a node's representation as a caller reads it (`ETag`, RFC 9110 8.8.3): a
/// digest of the answer without its `version` (the read snapshot, which changes with every
/// commit of anything). `body` is the node answer, with or without that member; `None` for
/// any other answer (a listing, a tree, a count).
pub fn node_etag(body: &[u8]) -> Option<String> {
    if !body.starts_with(b"{\"fields\":") || !body.ends_with(b"}") {
        return None;
    }
    let mut end = body.len() - 1;
    if let Some(i) = body.windows(11).rposition(|w| w == b",\"version\":") {
        let tail = &body[i + 11..end];
        if tail.iter().all(u8::is_ascii_digit) || (tail.len() > 1 && tail[0] == b'"' && tail[tail.len() - 1] == b'"') {
            end = i;
        }
    }
    Some(format!("\"{}\"", oliviadb_core::sha256::hex(&oliviadb_core::sha256::digest(&body[..end])[..16])))
}

/// What `If-Match` and `If-None-Match` of a node write say (RFC 9110 13.1).
#[derive(Debug, Clone)]
pub enum Cond {
    /// `If-Match`: the node must exist and its validator be one of these (`*`: any node).
    Match(Vec<String>),
    /// `If-None-Match: *`: the node must not exist.
    NoneMatchAny,
}

/// The answer of a one-node write, with `replayed` when the request had an idempotency key.
fn replayed(r: &Value, mut answer: Value) -> Value {
    // A receipt too small for the results: what is left of the answer is the version.
    if r.get("results_omitted").is_some() {
        answer = json!({"version": r["version"], "results_omitted": true});
    }
    for member in ["replayed", "txn_id"] {
        if let Some(x) = r.get(member) {
            answer[member] = x.clone();
        }
    }
    answer
}

/// [`handle_reply`] for a write that carries `If-Match` or `If-None-Match`: the condition
/// is checked inside the write's transaction, against the node as that transaction reads it.
pub fn handle_cond(
    app: &App,
    caller: &Caller,
    method: &str,
    path: &str,
    q: &BTreeMap<String, String>,
    body: &[u8],
    cond: Option<Cond>,
) -> Option<Result<(u16, Reply), Problem>> {
    let rest = path.strip_prefix("/v1/aggregates/");
    let lookup = path.strip_prefix("/v1/lookup/");
    let find = path.strip_prefix("/v1/find/");
    let search = path.strip_prefix("/v1/search/");
    let vector = path.strip_prefix("/v1/vector-search/");
    let text_search = path.strip_prefix("/v1/text-search/");
    let layout = path.strip_prefix("/v1/layouts/");
    let proposals = path == "/v1/proposals" || path.starts_with("/v1/proposals/");
    if rest.is_none()
        && !proposals
        && lookup.is_none()
        && find.is_none()
        && search.is_none()
        && vector.is_none()
        && text_search.is_none()
        && layout.is_none()
        && path != "/v1/txn"
        && path != "/v1/aggregates:batchGet"
        && path != "/v1/openapi/schema.json"
        && path != "/v1/admin/aggregates/erase"
    {
        return None;
    }
    let Some(n) = &app.native else {
        return Some(Err(Problem::new(404, "not-found", "this server serves no native aggregates (configure a schema that declares some)")));
    };
    let read = "reads need the read scope (oliviadb.read)";
    let execute = || {
        // Every route takes only the parameters it names (the list reads and lookups check
        // their own); `traceparent` and `profile` are read for all of them.
        let common = ["traceparent", "profile"];
        if proposals {
            if !app.proposals {
                return Err(Problem::new(404, "not-found", "proposals are switched off on this server (\"proposals\": false)"));
            }
            if method == "GET" && path.strip_prefix("/v1/proposals").unwrap_or("").trim_matches('/').is_empty() {
                refuse_unknown_params(q, "GET /v1/proposals", &["status", "limit", "after", "traceparent", "profile"])?;
            } else {
                refuse_unknown_params(q, &format!("{method} {path}"), &common)?;
            }
            let (st, v) = propose::handle(n, app, caller, method, path.strip_prefix("/v1/proposals").unwrap_or(""), q, body)?;
            return Ok((st, Reply::Json(v)));
        }
        if let Some(ix) = lookup {
            need(caller, oliviadb_mcp::Profile::Read, read)?;
            return Ok((200, Reply::Json(n.lookup(app, caller, ix, q)?)));
        }
        if path == "/v1/openapi/schema.json" {
            need(caller, oliviadb_mcp::Profile::Read, read)?;
            if method != "GET" {
                return Err(Problem::method_not_allowed("GET", "the schema's OpenAPI document is read with GET"));
            }
            refuse_unknown_params(q, "GET /v1/openapi/schema.json", &common)?;
            return Ok((200, Reply::Json(n.openapi_for(app, caller)?)));
        }
        if let Some(ty) = find {
            need(caller, oliviadb_mcp::Profile::Read, read)?;
            if method != "GET" {
                return Err(Problem::method_not_allowed("GET", "find uses GET"));
            }
            return Ok((200, Reply::Json(n.find(app, caller, ty, q)?)));
        }
        // The routes that check their own parameters: lookup, vector search, a read of an
        // aggregate path.
        if lookup.is_none() && find.is_none() && vector.is_none() && text_search.is_none() && !(method == "GET" && rest.is_some()) && !proposals {
            // A transaction also takes its idempotency key (header `Idempotency-Key`, or the
            // native request parameter `idempotency-key`).
            // So does a write of one node (`POST`, `PUT`, `PATCH`, `DELETE`).
            let writes = method == "POST" && path == "/v1/txn" || rest.is_some() && matches!(method, "POST" | "PUT" | "PATCH" | "DELETE");
            let accepted: &[&str] = if writes { &["traceparent", "profile", "idempotency-key", "txn-id"] } else { &common };
            refuse_unknown_params(q, &format!("{method} {path}"), accepted)?;
        }
        if let Some(id) = layout {
            need(caller, oliviadb_mcp::Profile::Read, read)?;
            if method != "GET" {
                return Err(Problem::method_not_allowed("GET", "layouts are read with GET"));
            }
            return Ok((200, Reply::Json(n.layout_by_id(app, caller, id)?)));
        }
        if let Some(ix) = text_search {
            need(caller, oliviadb_mcp::Profile::Read, read)?;
            if method != "POST" {
                return Err(Problem::method_not_allowed("POST", "text search uses POST"));
            }
            if !q.is_empty() {
                return Err(inv("text search arguments belong in the request body"));
            }
            return Ok((200, Reply::Json(n.text_search(app, caller, &keys::unpct(ix)?, &body_obj(body)?)?)));
        }
        if let Some(ix) = vector {
            need(caller, oliviadb_mcp::Profile::Read, read)?;
            if method != "POST" {
                return Err(Problem::method_not_allowed("POST", "vector search uses POST"));
            }
            if !q.is_empty() {
                return Err(inv("vector search arguments belong in the request body"));
            }
            return Ok((200, Reply::Json(n.vector_search(app, caller, &keys::unpct(ix)?, &body_obj(body)?)?)));
        }
        if let Some(a) = search {
            need(caller, oliviadb_mcp::Profile::Read, read)?;
            return Ok((200, Reply::Json(n.search(app, caller, a, &body_obj(body)?)?)));
        }
        if path == "/v1/aggregates:batchGet" {
            need(caller, oliviadb_mcp::Profile::Read, read)?;
            if method != "POST" {
                return Err(Problem::method_not_allowed("POST", "batchGet uses POST"));
            }
            return Ok((200, Reply::Json(n.batch_get(app, caller, &body_obj(body)?)?)));
        }
        if path == "/v1/admin/aggregates/erase" {
            need(caller, oliviadb_mcp::Profile::Admin, "erasure needs the admin scope")?;
            let (st, v) = n.erase(app, caller, &body_obj(body)?)?;
            return Ok((st, Reply::Json(v)));
        }
        let idem = q.get("idempotency-key").map(String::as_str);
        let txn_id = q.get("txn-id").map(String::as_str);
        let write_one = |op: write::WriteOp| {
            let ops = [op];
            n.write_keyed(app, caller, &ops, n.write_key(caller, idem, txn_id, &ops)?)
        };
        match (method, rest) {
            ("GET", Some(p)) => {
                need(caller, oliviadb_mcp::Profile::Read, read)?;
                Ok((200, n.get(app, caller, p, q)?))
            }
            ("POST", Some(p)) => {
                let o = body_obj(body)?;
                let r = write_one(write::WriteOp::from_body("insert", p, &o)?.with_cond(&cond))?;
                let mut reply = json!({"path": r["results"][0]["path"], "version": r["version"]});
                if let Some(v) = r["results"][0].get("values") {
                    reply["values"] = v.clone();
                }
                Ok((201, Reply::Json(replayed(&r, reply))))
            }
            ("PUT", Some(p)) => {
                // The node's whole value: an update when it exists, an insert when not, each under its
                // own grant (the `put` of POST /v1/txn); 201 when it was inserted.
                let o = body_obj(body)?;
                let r = write_one(write::WriteOp::from_body("put", p, &o)?.with_cond(&cond))?;
                let st = if r["results"][0]["op"] == "insert" { 201 } else { 200 };
                let mut reply = json!({"path": r["results"][0]["path"], "op": r["results"][0]["op"], "version": r["version"]});
                if let Some(v) = r["results"][0].get("values") {
                    reply["values"] = v.clone();
                }
                Ok((st, Reply::Json(replayed(&r, reply))))
            }
            ("PATCH", Some(p)) => {
                let o = body_obj(body)?;
                let r = write_one(write::WriteOp::from_body("update", p, &o)?.with_cond(&cond))?;
                let mut reply = json!({"path": r["results"][0]["path"], "version": r["version"]});
                // `returning` (and `add`): the fields after the operation (spec/native-protocol.md, "returning").
                if let Some(v) = r["results"][0].get("values") {
                    reply["values"] = v.clone();
                }
                Ok((200, Reply::Json(replayed(&r, reply))))
            }
            ("DELETE", Some(p)) => {
                // The body is the `delete` operation's members (`where`, `if_version`, `scope`, `if_exists`),
                // read by the code of the transaction's operation, unknown members refused (issue 579). No body is
                // an unguarded delete.
                let o = if body.iter().all(u8::is_ascii_whitespace) { BTreeMap::new() } else { body_obj(body)? };
                let r = write_one(write::WriteOp::from_body("delete", p, &o)?.with_cond(&cond))?;
                Ok((200, Reply::Json(replayed(&r, json!({"path": r["results"][0]["path"], "deleted": r["results"][0]["deleted"], "version": r["version"]})))))
            }
            ("POST", None) => {
                let o = body_obj(body)?;
                // A member of the transaction that is not taken is refused, not dropped: a
                // misspelled `idempotency_key` would let a repeat write again. A null says nothing.
                const MEMBERS: [&str; 6] = ["ops", "idempotency_key", "txn_id", "lookup", "profile", "traceparent"];
                if let Some((k, _)) = o.iter().find(|(k, v)| !matches!(v, Json::Null) && !MEMBERS.contains(&k.as_str())) {
                    return Err(Problem::new(
                        422,
                        "invalid-request",
                        format!("unknown member {k:?} of a transaction (it takes: ops, idempotency_key, txn_id, lookup)"),
                    )
                    .with("member", k.as_str()));
                }
                let lookup = match o.get("lookup") {
                    None => false,
                    Some(Json::Bool(b)) => *b,
                    Some(_) => return Err(inv("lookup: true or false")),
                };
                let ops: &[Json] = match o.get("ops") {
                    Some(Json::Arr(ops)) if !lookup => ops,
                    None if lookup => &[],
                    _ if lookup => return Err(inv("lookup: a lookup of a key takes no ops")),
                    _ => return Err(inv("ops: an array")),
                };
                let mut list = vec![];
                for x in ops {
                    let Json::Obj(x) = x else { return Err(inv("ops[]: objects")) };
                    let op = x.get("op").and_then(|v| v.as_str()).ok_or_else(|| inv("ops[].op missing"))?;
                    let p = x.get("path").and_then(|v| v.as_str()).ok_or_else(|| inv("ops[].path missing"))?;
                    list.push(write::WriteOp::from_body(op, p, x)?);
                }
                let from_body = match o.get("idempotency_key") {
                    None | Some(Json::Null) => None,
                    Some(Json::Str(k)) => Some(k.as_str()),
                    Some(_) => return Err(inv("idempotency_key: a string")),
                };
                // The header `Idempotency-Key` (HTTP) or the parameter `idempotency-key` (native).
                let key = match (from_body, q.get("idempotency-key").map(String::as_str)) {
                    (Some(a), Some(b)) if a != b => {
                        return Err(inv(format!("idempotency_key: the body says {a:?} and the header or parameter {b:?}")));
                    }
                    (a, b) => a.or(b),
                };
                let from_body = match o.get("txn_id") {
                    None => None,
                    Some(Json::Str(k)) => Some(k.as_str()),
                    Some(_) => return Err(inv("txn_id: a string")),
                };
                // The header `OliviaDB-Txn-Id` (HTTP) or the parameter `txn-id` (native).
                let handle = match (from_body, txn_id) {
                    (Some(a), Some(b)) if a != b => return Err(inv("txn_id: the body and the header or parameter name two handles")),
                    (a, b) => a.or(b),
                };
                if lookup {
                    if let Some(handle) = handle {
                        if key.is_some() {
                            return Err(inv("lookup: a txn_id or an idempotency_key, not both"));
                        }
                        return Ok((200, Reply::Json(n.lookup_txn(app, caller, handle)?)));
                    }
                    let key = key.ok_or_else(|| inv("lookup: give the idempotency_key to look up"))?;
                    return Ok((200, Reply::Json(n.lookup_key(app, caller, key)?)));
                }
                let key = n.write_key(caller, key, handle, &list)?;
                Ok((200, Reply::Json(n.write_keyed(app, caller, &list, key)?)))
            }
            (_, None) => Err(Problem::method_not_allowed("POST", format!("{method} {path}"))),
            (_, Some(_)) => Err(Problem::method_not_allowed("GET, POST, PUT, PATCH, DELETE", format!("{method} {path}"))),
        }
    };
    Some(if method == "GET" && rest.is_some() || !q.contains_key("profile") {
        execute()
    } else {
        use crate::observability::{ProfileMode, profile_mode, profiled_reply};
        (|| match profile_mode(caller, q)? {
            None => execute(),
            Some(ProfileMode::Stats) => {
                let (result, stats) = oliviadb_observe::profile(execute);
                let (status, reply) = result?;
                Ok((status, profiled_reply(ProfileMode::Stats, Value::Null, &stats, reply)))
            }
            Some(ProfileMode::Explain) => Err(inv("explain=plan: use GET on an aggregate path")),
        })()
    })
}

#[cfg(test)]
mod offline_hint_tests {
    use super::*;

    /// Issue 598: the refusal to start on an older schema file does not say an offline step is the only way a newer
    /// schema got into the store.
    /// spec/schema.md 4.22: a server without a lock numbers by the deployed record, whatever the
    /// order of its file, so that nodes of a cluster agree once the record is written.
    #[test]
    fn a_server_without_a_lock_takes_numbers_from_the_deployed_record() {
        let load = |v: u32, body: &str| oliviadb_schema::load(&format!("schema s version {v}\naggregate A {{\n  key id: string(4)\n{body}}}\n")).unwrap();
        let record = oliviadb_schema::canon::canonical(&load(1, "  a: string(4)\n  b: string(4)\n")).into_bytes();
        let numbers = |s: &Schema| s.aggregates[0].root.all_fields().map(|f| (f.name.clone(), f.number)).collect::<Vec<_>>();
        let file = load(2, "  c: int32 optional\n  b: string(4)\n  a: string(4)\n");
        let got = settle_numbers(&file, Some(&record), None, &Default::default(), &[]).unwrap();
        assert_eq!(numbers(&got), [("c".to_string(), 3), ("b".to_string(), 2), ("a".to_string(), 1)]);
        // A number that a layout of this store already used is not given again.
        let floors = [("A".to_string(), 7)].into_iter().collect();
        assert_eq!(numbers(&settle_numbers(&file, Some(&record), None, &floors, &[]).unwrap())[0].1, 8);
        // A rename that does not say so does not start.
        let renamed = load(2, "  full: string(4) optional\n  b: string(4)\n");
        let settled = settle_numbers(&renamed, Some(&record), None, &Default::default(), &[]).unwrap();
        let served = oliviadb_schema::canon::parse_json(std::str::from_utf8(&record).unwrap()).unwrap();
        let served = Deployed { schema: served, floor: 1, set_aside: vec![] };
        let e = deployed_schema(Some(&served), &settled, &|_, _| false).unwrap_err();
        assert!(e.contains("renamed from a") && e.contains("removed a"), "{e}");
    }

    #[test]
    fn the_older_schema_refusal_names_every_way_the_store_got_a_newer_schema() {
        let sc = |v: u32| oliviadb_schema::load(&format!("schema s version {v}\naggregate A {{\n  key id: string(4)\n}}\n")).unwrap();
        let deployed = Deployed { schema: sc(2), floor: 2, set_aside: vec![] };
        let e = deployed_schema(Some(&deployed), &sc(1), &|_, _| false).unwrap_err();
        assert!(e.contains("older than the deployed version 2"), "{e}");
        assert!(e.contains("a server that deployed it"), "{e}");
        assert!(!e.contains("moved the store to it"), "{e}");
    }
}
