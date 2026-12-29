// SPDX-License-Identifier: Apache-2.0
//! Cosine kNN over derived aggregate data. A chunk and its checkpoint are one
//! commit. Model calls and graph construction never hold the tree lock. Returned
//! scores use only vectors whose input matches a currently visible, unmasked field.

mod ann;
mod hnsw;

use super::keys::{Cursor, ReadView, Snap, Src, internal, inv};
use super::query::Filter;
use super::{Agg, NATIVE, NATIVE_JOURNAL, Native, Opened, PStep, Step, big};
use crate::auth::Caller;
use crate::{App, Problem};
use oliviadb_core::sync::{MutexExt, RwLockExt};
use oliviadb_core::{Db, Txn, journal, json::Json, otx::TxPolicy, pathkey::prefix_successor, sha256::digest};
use oliviadb_memory::crypto::{open_raw, seal_raw};
use oliviadb_memory::text::{ApproxTokens, Embedder, HashEmbedder, TokenCounter};
use oliviadb_observe::{Phase as SpanPhase, phase};
use oliviadb_schema::codec::Codec;
use oliviadb_schema::guard::Access;
use oliviadb_schema::ir::Schema;
use serde_json::{Value, json};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrder};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, Instant};

const DATA: &[u8] = b"\xff\xffV";
const MARK: &[u8] = b"\xff\xffW";
const CHUNK: usize = 256;
const PAGES_PER_PASS: usize = 16;
const MAX_DIMS: usize = 2048;
const MAX_TEXT_BYTES: usize = 8192;
const MAX_ROWS: usize = 1_000_000;
/// A filtered search starts with this graph breadth, then widens by the share of candidates
/// that pass the filter until it expects `FILTER_DEPTH` matches per requested neighbor.
const FILTER_EF0: usize = 1024;
const FILTER_DEPTH: usize = 8;
/// A filtered search stops widening once its best results have been the same for this many
/// rounds (each round doubles the breadth at least).
const FILTER_STEADY: usize = 2;
const MAX_SCAN_BYTES: u64 = 4 << 30;
const MAX_NEIGHBORS: usize = 100;
const MAX_BUDGET: u64 = 100_000;
const READ_PAGE: usize = 2048;
const READ_PAGE_BYTES: usize = 4 << 20;
const MAX_FILTERS: usize = 8;
const MAX_WAIT_MS: u64 = 5000;
const MAX_ACTIVE: usize = 4;
/// The most searches (waiting for a version or scanning) one caller has at once, so that one
/// caller cannot hold every slot or every waiting thread of the process.
const MAX_PER_CALLER: usize = 2;

#[derive(Default)]
pub(super) struct Indexes {
    indexes: BTreeMap<String, Index>,
    worker: Mutex<()>,
    wake: Condvar,
    published: Mutex<()>,
    readers: AtomicUsize,
    callers: Mutex<BTreeMap<(String, String), usize>>,
}

impl Index {
    fn fingerprint(&self) -> [u8; 32] {
        let over = self.over.read_ok();
        if over.is_empty() { self.declared } else { digest(&[&self.declared[..], over.as_bytes()].concat()) }
    }
}

struct Index {
    agg: String,
    ty: usize,
    fields: Vec<String>,
    model: Arc<dyn Embedder>,
    /// The digest of what the entries are made from ([`Index::fingerprint`]).
    declared: [u8; 32],
    /// What the entries depend on beside `declared`, by the stored versions.
    over: RwLock<String>,
    ann: Option<ann::Ann>,
}

impl Indexes {
    pub(super) fn new(mem: &oliviadb_memory::Memory, schema: &Schema, aggs: &BTreeMap<String, Agg>) -> Result<Self, String> {
        let mut out = Self::default();
        let count = schema.indexes.iter().filter(|ix| ix.vector.is_some()).count();
        if count == 0 {
            return Ok(out);
        }
        let params = hnsw::Params::from_env()?;
        let cache_bytes = hnsw::cache_bytes()? / count;
        for ix in &schema.indexes {
            let Some(v) = &ix.vector else { continue };
            let (name, _) = ix.on.split_once('/').unwrap_or((&ix.on, ""));
            let agg = aggs.get(name).ok_or_else(|| format!("vector index {}: {name} is not served natively", ix.name))?;
            let ty = agg.types.iter().position(|t| t.tpath == ix.on).ok_or_else(|| format!("vector index {}: no such type {}", ix.name, ix.on))?;
            let configured = mem.embedder();
            let model: Arc<dyn Embedder> = match v.embedder.as_deref() {
                None => configured.clone(),
                Some(m) if m == configured.model_id() => configured.clone(),
                Some("lexical" | "oliviadb-hash-v1") => Arc::new(HashEmbedder { dims: 256 }),
                Some(m) => return Err(format!("vector index {}: embedder {m} is not configured (default: {})", ix.name, configured.model_id())),
            };
            if !(1..=MAX_DIMS).contains(&model.dims()) {
                return Err(format!("vector index {}: embedder must have 1–{MAX_DIMS} dimensions", ix.name));
            }
            let fields: Vec<_> = ix.parts.iter().map(|p| p.field.clone()).collect();
            let shape = json!([
                "aggregate-vector-v1",
                ix.on,
                agg.core.types[ty].code,
                agg.types[ty].layout_def.digest(),
                agg.subject,
                fields,
                v.pii,
                model.model_id(),
                model.dims()
            ]);
            let declared = digest(shape.to_string().as_bytes());
            let ann = (!agg.subject && v.pii.is_empty() && cache_bytes > 0).then(|| ann::Ann::new(params, cache_bytes));
            out.indexes.insert(ix.name.clone(), Index { agg: name.into(), ty, fields, model, declared, over: Default::default(), ann });
        }
        Ok(out)
    }

    /// An index of a field that `written` versions have under another name, or have no value
    /// for where it has a `backfill`, is built again as the ordered ones are
    /// ([`oliviadb_schema::ordered::IndexInfo::built_over`]).
    pub(super) fn built_over(&self, aggs: &BTreeMap<String, Agg>, written: &[Codec]) -> bool {
        let mut changed = false;
        for ix in self.indexes.values() {
            let cur = &aggs[&ix.agg].types[ix.ty].codec;
            let now = super::built_over(written, cur, ix.fields.iter());
            let mut over = ix.over.write_ok();
            changed |= *over != now;
            *over = now;
        }
        changed
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.indexes.is_empty()
    }

    fn published(&self) {
        let _held = oliviadb_memory::Held::new();
        let _lock = self.published.lock_ok();
        self.wake.notify_all();
    }
}

fn prefix(name: &str) -> Vec<u8> {
    [DATA, name.as_bytes(), b"\0"].concat()
}

fn mark_key(name: &str) -> Vec<u8> {
    [MARK, name.as_bytes()].concat()
}

pub(super) fn cursor<'a>(db: &'a Db, at: u64, prefix: &[u8], after: &[u8]) -> Result<Cursor<'a>, Problem> {
    // Appending zero advances past exactly the last key, not past its descendants.
    let next = (!after.is_empty()).then(|| [after, b"\0"].concat());
    ReadView::Tree(Snap { db, txn: Txn::new(at) }).cursor(next.as_deref().unwrap_or(prefix), prefix_successor(prefix))
}

enum Phase {
    Clear,
    Build { at: u64, after: Vec<u8> },
    Replay { applied: u64, offset: usize },
}

struct Mark {
    fingerprint: [u8; 32],
    phase: Phase,
}

fn encode_mark(mark: &Mark) -> Vec<u8> {
    let mut out = mark.fingerprint.to_vec();
    match &mark.phase {
        Phase::Clear => out.push(0),
        Phase::Build { at, after } => {
            out.push(1);
            out.extend_from_slice(&at.to_be_bytes());
            out.extend_from_slice(after);
        }
        Phase::Replay { applied, offset } => {
            out.push(2);
            out.extend_from_slice(&applied.to_be_bytes());
            out.extend_from_slice(&(*offset as u64).to_be_bytes());
        }
    }
    out
}

fn decode_mark(raw: &[u8]) -> Result<Mark, Problem> {
    let bad = || internal("invalid vector index checkpoint");
    let digest: [u8; 32] = raw.get(..32).ok_or_else(bad)?.try_into().unwrap();
    let version = || raw.get(33..41).map(|v| u64::from_be_bytes(v.try_into().unwrap())).ok_or_else(bad);
    let phase = match raw.get(32) {
        Some(0) if raw.len() == 33 => Phase::Clear,
        Some(1) if raw.len() >= 41 => Phase::Build { at: version()?, after: raw[41..].to_vec() },
        Some(2) if raw.len() == 49 => {
            Phase::Replay { applied: version()?, offset: usize::try_from(u64::from_be_bytes(raw[41..].try_into().unwrap())).map_err(internal)? }
        }
        _ => return Err(bad()),
    };
    Ok(Mark { fingerprint: digest, phase })
}

struct Source {
    key: Vec<u8>,
    seal: Option<[u8; 32]>,
    texts: Vec<Option<String>>,
}

type Ops = Vec<(Vec<u8>, Option<Vec<u8>>)>;

enum Page {
    Work(Vec<Source>, Phase),
    Clear(Ops, Phase),
    Idle,
}

fn doc_text(text: &str) -> Option<&str> {
    let text = text.trim();
    (!text.is_empty()).then(|| &text[..text.floor_char_boundary(MAX_TEXT_BYTES.min(text.len()))])
}

impl Native {
    /// Where each vector index stands, for the lag metrics.
    pub(super) fn vector_positions(&self, db: &Db, at: u64, out: &mut Vec<super::lag::Position>) -> Result<(), Problem> {
        for (name, ix) in &self.vectors.indexes {
            let raw = Txn::new(at).get(db, &mark_key(name)).map_err(internal)?;
            let mark = raw.as_deref().map(decode_mark).transpose()?.filter(|m| m.fingerprint == ix.fingerprint());
            let (applied, building) = match mark.map(|m| m.phase) {
                Some(Phase::Replay { applied, .. }) => (applied, applied < db.gc_watermark()),
                Some(Phase::Build { at, .. }) => (at, true),
                Some(Phase::Clear) | None => (0, true),
            };
            out.push(super::lag::Position { index: name.clone(), kind: "vector", applied, building });
        }
        Ok(())
    }

    /// The aggregate and type index of a vector index.
    pub(super) fn vectors_index_type(&self, name: &str) -> Option<(String, usize)> {
        self.vectors.indexes.get(name).map(|i| (i.agg.clone(), i.ty))
    }

    pub(crate) fn has_vector_indexes(&self) -> bool {
        !self.vectors.is_empty()
    }

    fn vector_source(&self, snap: &mut Snap<'_>, name: &str, ix: &Index, k: &[u8], raw: Option<&[u8]>) -> Result<Option<Source>, Problem> {
        let Some((tenant, agg_name)) = Self::owner(k) else { return Ok(None) };
        if agg_name != ix.agg {
            return Ok(None);
        }
        let agg = &self.aggs[&agg_name];
        let steps = agg.steps_of(&k[agg.ns(&tenant).len()..])?;
        if steps.last().is_none_or(|s| s.ty != ix.ty) {
            return Ok(None);
        }
        let mut s = Source { key: [prefix(name).as_slice(), tenant.as_bytes(), b"\0", k].concat(), seal: None, texts: vec![] };
        if let Some(raw) = raw {
            if agg.subject {
                let Some(kek) = self.record_key(&Self::subject_kek(agg, &tenant, &steps[0]))? else { return Ok(Some(s)) };
                s.seal = Some(kek);
            }
            if let Opened::Fields(fields, _) = self.open_value_raw(snap, agg, &tenant, k, raw, true)? {
                s.texts = ix.fields.iter().map(|name| field(&fields, name).and_then(Json::as_str).and_then(doc_text).map(str::to_string)).collect();
            }
        }
        Ok(Some(s))
    }

    fn vector_page(&self, db: &Db, visible: u64, name: &str, ix: &Index, mark: Option<&Mark>) -> Result<Page, Problem> {
        let min = db.gc_watermark();
        let phase = match mark {
            Some(m) if m.fingerprint == ix.fingerprint() => &m.phase,
            _ => &Phase::Clear,
        };
        let mut page = Vec::new();
        match phase {
            Phase::Build { at, after } if (min..=visible).contains(at) => {
                let mut scan = cursor(db, *at, NATIVE, after)?;
                let mut src = Snap { db, txn: Txn::new(*at) };
                let mut last = vec![];
                for _ in 0..CHUNK {
                    if !scan.valid() {
                        break;
                    }
                    if let Some(s) = self.vector_source(&mut src, name, ix, scan.key(), Some(scan.value()))? {
                        page.push(s);
                    }
                    last = scan.key().to_vec();
                    scan.advance()?;
                }
                let next = if scan.valid() { Phase::Build { at: *at, after: last } } else { Phase::Replay { applied: *at, offset: 0 } };
                Ok(Page::Work(page, next))
            }
            Phase::Replay { applied, offset } if (min..=visible).contains(applied) => {
                // Bound the text and work gathered, including for large subtree deletes.
                let entries = journal::entries(db, NATIVE_JOURNAL, *applied, visible, 16).map_err(internal)?;
                if entries.is_empty() {
                    return Ok(Page::Idle);
                }
                let mut keys = BTreeSet::new();
                let mut through = *applied;
                let mut skip = *offset;
                let mut next = None;
                for e in entries {
                    if skip > e.keys.len() {
                        return Err(internal("vector index journal offset"));
                    }
                    let end = (skip + (CHUNK - keys.len())).min(e.keys.len());
                    keys.extend(e.keys[skip..end].iter().cloned());
                    if end < e.keys.len() {
                        next = Some(Phase::Replay { applied: through, offset: end });
                        break;
                    }
                    through = e.version;
                    skip = 0;
                    if keys.len() >= CHUNK {
                        break;
                    }
                }
                // For a partially applied commit the index is unqueryable. Take that
                // commit's version (not the newest) so its resume has identical input.
                let at = if next.is_some() {
                    journal::entries(db, NATIVE_JOURNAL, through, visible, 1)
                        .map_err(internal)?
                        .first()
                        .ok_or_else(|| internal("missing vector journal commit"))?
                        .version
                } else {
                    through
                };
                let mut src = Snap { db, txn: Txn::new(at) };
                for k in keys {
                    let raw = src.get(&k)?;
                    if let Some(s) = self.vector_source(&mut src, name, ix, &k, raw.as_deref())? {
                        page.push(s);
                    }
                }
                Ok(Page::Work(page, next.unwrap_or(Phase::Replay { applied: through, offset: 0 })))
            }
            _ => {
                let mut scan = cursor(db, visible, &prefix(name), b"")?;
                let mut ops = vec![];
                while scan.valid() && ops.len() < CHUNK {
                    ops.push((scan.key().to_vec(), None));
                    scan.advance()?;
                }
                let next = if scan.valid() { Phase::Clear } else { Phase::Build { at: visible, after: vec![] } };
                Ok(Page::Clear(ops, next))
            }
        }
    }

    fn vector_commit(&self, key: &[u8], expected: Option<&[u8]>, ops: &Ops, marker: Option<&[u8]>) -> Result<bool, Problem> {
        let (wrote, _) = self
            .mem
            .state
            .native_transact(TxPolicy::default(), |tx| {
                if tx.get(key)?.as_deref() != expected {
                    return Ok(false);
                }
                for (k, v) in ops {
                    match v {
                        Some(v) => tx.put(k, v),
                        None => tx.delete(k),
                    }
                }
                match marker {
                    Some(v) => tx.put(key, v),
                    None => tx.delete(key),
                }
                Ok(true)
            })
            .map_err(super::state_problem)?;
        if wrote {
            self.vectors.published();
        }
        Ok(wrote)
    }

    pub(super) fn maintain_vectors(&self) -> Result<usize, Problem> {
        self.local_only("vector index maintenance")?;
        let Ok(_one) = self.vectors.worker.try_lock() else { return Ok(0) };
        let _phase = phase(SpanPhase::VectorIndex);
        let mut n = 0;
        let removed = self.mem.state.native_read(|db, at| -> Result<_, Problem> {
            let mut keys = cursor(db, at, MARK, b"")?;
            let mut removed = vec![];
            while keys.valid() {
                let name = std::str::from_utf8(&keys.key()[MARK.len()..]).map_err(internal)?;
                if !self.vectors.indexes.contains_key(name) {
                    removed.push((name.to_owned(), keys.value().to_vec()));
                }
                keys.advance()?;
            }
            Ok(removed)
        })?;
        for (name, marker) in removed {
            let (ops, remaining) = self.mem.state.native_read(|db, at| -> Result<_, Problem> {
                let mut scan = cursor(db, at, &prefix(&name), b"")?;
                let mut ops = vec![];
                while scan.valid() && ops.len() < CHUNK * PAGES_PER_PASS {
                    ops.push((scan.key().to_vec(), None));
                    scan.advance()?;
                }
                Ok((ops, scan.valid()))
            })?;
            // An identical declaration can return before cleanup finishes. Mark the
            // remainder as incomplete in the same commit that removes the first page.
            let mark = if remaining { Some(Mark { fingerprint: decode_mark(&marker)?.fingerprint, phase: Phase::Clear }) } else { None };
            if self.vector_commit(&mark_key(&name), Some(&marker), &ops, mark.as_ref().map(encode_mark).as_deref())? {
                n += ops.len();
            }
        }
        // A provider error stalls its own checkpoint but not other indexes.
        let mut error = None;
        for (name, ix) in &self.vectors.indexes {
            match self.advance_vector(name, ix) {
                Ok(writes) => n += writes,
                Err(p) => error = Some(p),
            }
        }
        error.map_or(Ok(n), Err)
    }

    fn advance_vector(&self, name: &str, ix: &Index) -> Result<usize, Problem> {
        let mut n = 0;
        let key = mark_key(name);
        let data = prefix(name);
        for _ in 0..PAGES_PER_PASS {
            let (raw, page, visible, gc) = self.mem.state.native_read(|db, visible| -> Result<_, Problem> {
                let raw = Txn::new(visible).get(db, &key).map_err(internal)?;
                let current = raw.as_deref().map(decode_mark).transpose()?;
                Ok((raw, self.vector_page(db, visible, name, ix, current.as_ref())?, visible, db.gc_watermark()))
            })?;
            if !matches!(page, Page::Clear(..))
                && let (Some(ann), Some(checkpoint)) = (&ix.ann, &raw)
                && let Some((at, after)) = ann.resume_at(checkpoint, visible, gc)
            {
                let (ops, more) = self.mem.state.native_read(|db, visible| -> Result<_, Problem> {
                    check_snapshot(db, visible, at)?;
                    let mut scan = cursor(db, at, &data, &after)?;
                    let mut ops = Vec::new();
                    while scan.valid() && ops.len() < CHUNK {
                        ops.push((scan.key().to_vec(), Some(scan.value().to_vec())));
                        scan.advance()?;
                    }
                    Ok((ops, scan.valid()))
                })?;
                ann.hydrate(&data, ix.model.dims(), &ops, more)?;
                if more {
                    continue;
                }
            }
            let (ops, phase, clear) = match page {
                Page::Idle => break,
                Page::Clear(ops, phase) => (ops, phase, true),
                Page::Work(page, phase) => (embed(ix, page)?, phase, false),
            };
            let checkpoint = encode_mark(&Mark { fingerprint: ix.fingerprint(), phase });
            if self.vector_commit(&key, raw.as_deref(), &ops, Some(&checkpoint))? {
                n += ops.len();
                if let Some(ann) = &ix.ann {
                    ann.committed(&data, ix.model.dims(), &ops, checkpoint, clear)?;
                }
            }
        }
        Ok(n)
    }
}

pub(super) fn field<'a>(fields: &'a [(String, Json)], name: &str) -> Option<&'a Json> {
    fields.iter().find(|(k, _)| k == name).map(|(_, v)| v)
}

fn normalize(v: &mut [f32]) -> Result<bool, ()> {
    let norm = v.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>().sqrt();
    if !norm.is_finite() {
        return Err(());
    }
    if norm == 0.0 {
        return Ok(false);
    }
    for x in v {
        *x = (f64::from(*x) / norm) as f32;
    }
    Ok(true)
}

fn sql_problem(e: String) -> Problem {
    if let Some(detail) = e.strip_prefix("57014:") {
        return Problem::new(499, "statement-canceled", detail);
    }
    Problem::new(413, "vector-index-limit", e.strip_prefix("54000:").unwrap_or(&e))
}

fn unavailable(detail: impl Into<String>) -> Problem {
    let detail = detail.into();
    Problem { retryable: !detail.contains(oliviadb_core::error::FROZEN), ..Problem::new(503, "unavailable", detail) }
}

fn embed(ix: &Index, page: Vec<Source>) -> Result<Ops, Problem> {
    let docs: Vec<_> = page.iter().flat_map(|r| r.texts.iter().filter_map(Option::as_deref)).collect();
    let mut vectors = Vec::with_capacity(docs.len());
    for batch in docs.chunks(64) {
        let output = {
            let _phase = phase(SpanPhase::Embed);
            oliviadb_memory::no_lock("vector index embedder");
            ix.model.try_embed_batch(batch).map_err(|_| unavailable("vector index embedder failed"))?
        };
        if output.len() != batch.len() {
            return Err(unavailable("vector index embedder returned the wrong batch size"));
        }
        vectors.extend(output);
    }
    let mut vectors = vectors.into_iter();
    let mut ops = Vec::with_capacity(page.len());
    for s in page {
        let mut bytes = vec![0];
        for (i, text) in s.texts.into_iter().enumerate() {
            if let Some(text) = text {
                let mut v = vectors.next().unwrap();
                if v.len() != ix.model.dims() {
                    return Err(unavailable("vector index embedder returned the wrong dimension"));
                }
                if normalize(&mut v).map_err(|()| unavailable("vector index embedder returned non-finite components"))? {
                    bytes[0] |= 1 << i;
                    bytes.extend_from_slice(&digest(text.as_bytes()));
                    for x in v {
                        bytes.extend_from_slice(&x.to_le_bytes());
                    }
                }
            }
        }
        let value = if bytes[0] == 0 {
            None
        } else if let Some(key) = s.seal {
            Some(seal_raw(&key, &bytes, &s.key))
        } else {
            Some(bytes)
        };
        ops.push((s.key, value));
    }
    Ok(ops)
}

struct Query<'a> {
    text: Option<&'a str>,
    raw_vector: Option<&'a [Json]>,
    limit: usize,
    budget: Option<u64>,
    filters: Option<&'a BTreeMap<String, Json>>,
    cond: Option<&'a Json>,
    min_version: Option<u64>,
    wait: Duration,
    rerank: bool,
    exact: bool,
    ef_search: Option<usize>,
}

fn bounded(body: &BTreeMap<String, Json>, name: &str, min: u64, max: u64) -> Result<Option<u64>, Problem> {
    body.get(name)
        .map(|x| {
            x.as_int()
                .and_then(|i| u64::try_from(i).ok())
                .filter(|n| (min..=max).contains(n))
                .ok_or_else(|| inv(format!("{name}: expected an integer in {min}..={max}")))
        })
        .transpose()
}

impl<'a> Query<'a> {
    fn parse(body: &'a BTreeMap<String, Json>) -> Result<Self, Problem> {
        if let Some(k) = body.keys().find(|k| {
            !matches!(k.as_str(), "query" | "vector" | "filter" | "where" | "limit" | "budget" | "min_version" | "wait_ms" | "rerank" | "exact" | "ef_search")
        }) {
            return Err(inv(format!("unknown vector search argument {k}")));
        }
        let (text, raw_vector) = match (body.get("query"), body.get("vector")) {
            (Some(Json::Str(s)), None) if !s.trim().is_empty() && s.len() <= MAX_TEXT_BYTES => (Some(s.as_str()), None),
            (None, Some(Json::Arr(v))) => (None, Some(v.as_slice())),
            _ => return Err(inv(format!("provide exactly one of query (1–{MAX_TEXT_BYTES} bytes of text) or vector (an array of numbers)"))),
        };
        let filters = body
            .get("filter")
            .map(|v| match v {
                Json::Obj(o) if o.len() <= MAX_FILTERS => Ok(o),
                _ => Err(inv(format!("filter: expected an object with at most {MAX_FILTERS} ordinary fields"))),
            })
            .transpose()?;
        let min_version = body
            .get("min_version")
            .map(|v| v.as_int().and_then(|i| u64::try_from(i).ok()).or_else(|| v.as_str()?.parse().ok()).ok_or_else(|| inv("min_version: expected a version")))
            .transpose()?;
        let wait = bounded(body, "wait_ms", 0, MAX_WAIT_MS)?;
        let rerank = body.get("rerank").map(|v| v.as_bool().ok_or_else(|| inv("rerank: expected a boolean"))).transpose()?.unwrap_or(false);
        if rerank && text.is_none() {
            return Err(inv("rerank requires a text query"));
        }
        let exact = body.get("exact").map(|v| v.as_bool().ok_or_else(|| inv("exact: expected a boolean"))).transpose()?.unwrap_or(false);
        let ef_search = bounded(body, "ef_search", 1, hnsw::MAX_EF as u64)?.map(|n| n as usize);
        if exact && ef_search.is_some() {
            return Err(inv("ef_search cannot be used with exact search"));
        }
        Ok(Self {
            text,
            raw_vector,
            limit: bounded(body, "limit", 1, MAX_NEIGHBORS as u64)?.unwrap_or(10) as usize,
            budget: bounded(body, "budget", 1, MAX_BUDGET)?,
            filters,
            cond: body.get("where"),
            min_version,
            wait: Duration::from_millis(wait.unwrap_or(if min_version.is_some() { 2000 } else { 0 })),
            rerank,
            exact,
            ef_search,
        })
    }

    fn vector(&self, model: &dyn Embedder) -> Result<Vec<f32>, Problem> {
        let dims = model.dims();
        let mut v = if let Some(text) = self.text {
            let _phase = phase(SpanPhase::Embed);
            model.try_embed_query(text).map_err(|_| unavailable("vector search embedder failed"))?
        } else {
            let raw = self.raw_vector.unwrap();
            if raw.len() != dims {
                return Err(inv(format!("vector: expected {dims} components")));
            }
            raw.iter()
                .map(|x| match x {
                    Json::Int(i) => Ok(*i as f32),
                    Json::Num(s) => s.parse::<f32>().map_err(|_| inv("invalid vector component")),
                    _ => Err(inv("vector: expected numeric components")),
                })
                .collect::<Result<_, _>>()?
        };
        if v.len() != dims {
            return Err(unavailable("vector search embedder returned the wrong dimension"));
        }
        match normalize(&mut v) {
            Ok(true) => Ok(v),
            Ok(false) => Err(inv("query vector is zero")),
            Err(()) if self.text.is_some() => Err(unavailable("vector search embedder returned non-finite components")),
            Err(()) => Err(inv("vector components must be finite")),
        }
    }
}

pub(super) fn visible_field(d: &super::Decision, name: &str) -> bool {
    d.fields.as_ref().is_none_or(|f| f.iter().any(|x| x == name)) && !d.except.iter().any(|x| x == name)
}

/// What the caller's `get` grants show of type `ty`: the fields and `except` that hold for
/// each of its nodes. A search grant names no fields, so what a search may use is decided
/// by this. Grant paths match type names and the presence of keys, not key values: the
/// guard is asked about a representative path, so the first matching get grant and the
/// profile-wide exceptions are handled exactly as for an actual row.
pub(super) fn get_decision(view: &super::View<'_>, agg: &Agg, ty: usize) -> super::Decision {
    let mut types = vec![ty];
    while let Some(parent) = agg.types[*types.last().unwrap()].parent {
        types.push(parent);
    }
    let steps: Vec<_> = types.into_iter().rev().map(|ty| PStep { ty, key: None, ord: None }).collect();
    view.guard.check(&agg.guard_path(&steps, None), &Access::Get)
}

fn ann_admission(view: &super::View<'_>, agg: &Agg, ix: &Index, masked: &[bool], q: &Query<'_>, cond: Option<&Filter>) -> Option<super::Decision> {
    if ix.ann.is_none() || q.exact || masked.contains(&true) {
        return None;
    }
    let mut types = vec![ix.ty];
    while let Some(parent) = agg.types[*types.last().unwrap()].parent {
        types.push(parent);
    }
    if types.iter().any(|&i| Native::has_rows(view, &agg.types[i])) {
        return None;
    }
    let d = get_decision(view, agg, ix.ty);
    (d.allowed
        && !d.observed
        && ix.fields.iter().all(|f| visible_field(&d, f))
        && q.filters.is_none_or(|filters| filters.keys().all(|f| visible_field(&d, f) && Native::mask_of(view, agg, &agg.types[ix.ty], f).is_none()))
        && cond.is_none_or(|c| c.fields().iter().all(|f| visible_field(&d, f) && Native::mask_of(view, agg, &agg.types[ix.ty], f).is_none())))
    .then_some(d)
}

fn cosine(query: &[f32], encoded: &[u8]) -> f64 {
    query.iter().zip(encoded.as_chunks::<4>().0).map(|(&q, &b)| f64::from(q) * f64::from(f32::from_le_bytes(b))).sum::<f64>().clamp(-1.0, 1.0)
}

struct Hit {
    key: Vec<u8>,
    score: f64,
    rerank_score: Option<f32>,
    passage: String,
}

impl PartialEq for Hit {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}
impl Eq for Hit {}
impl PartialOrd for Hit {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Hit {
    fn cmp(&self, other: &Self) -> Ordering {
        // Least similar (or, on a tie, last in key order) is at the top of the heap.
        other.score.total_cmp(&self.score).then_with(|| self.key.cmp(&other.key))
    }
}

struct CallerSlot<'a>(&'a Mutex<BTreeMap<(String, String), usize>>, (String, String));
impl<'a> CallerSlot<'a> {
    fn take(m: &'a Mutex<BTreeMap<(String, String), usize>>, who: (String, String)) -> Result<Self, Problem> {
        let mut g = m.lock().unwrap_or_else(|e| e.into_inner());
        let n = g.entry(who.clone()).or_insert(0);
        if *n >= MAX_PER_CALLER {
            return Err(Problem {
                retryable: true,
                ..Problem::new(429, "rate-limited", format!("this caller already has {MAX_PER_CALLER} vector searches running; retry when one ends"))
            });
        }
        *n += 1;
        Ok(Self(m, who))
    }
}
impl Drop for CallerSlot<'_> {
    fn drop(&mut self) {
        let mut g = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = g.get_mut(&self.1) {
            *n -= 1;
            if *n == 0 {
                g.remove(&self.1);
            }
        }
    }
}

struct Reader<'a>(&'a AtomicUsize);
impl Drop for Reader<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, AtomicOrder::Release);
    }
}

fn check_snapshot(db: &Db, visible: u64, version: u64) -> Result<(), Problem> {
    if !(db.gc_watermark()..=visible).contains(&version) {
        return Err(unavailable("vector search snapshot is no longer available"));
    }
    Ok(())
}

fn applied(db: &Db, at: u64, name: &str, ix: &Index) -> Result<Option<(u64, Vec<u8>)>, Problem> {
    let raw = Txn::new(at).get(db, &mark_key(name)).map_err(internal)?;
    let Some(raw) = raw else { return Ok(None) };
    let m = decode_mark(&raw)?;
    Ok(match m.phase {
        Phase::Replay { applied, offset: 0 } if m.fingerprint == ix.fingerprint() && (db.gc_watermark()..=at).contains(&applied) => Some((applied, raw)),
        _ => None,
    })
}

impl Native {
    pub(crate) fn vector_search(&self, app: &App, caller: &Caller, name: &str, body: &BTreeMap<String, Json>) -> Result<Value, Problem> {
        self.vector_search_budget(app, caller, name, body, None)
    }

    pub(crate) fn vector_search_budget(
        &self,
        app: &App,
        caller: &Caller,
        name: &str,
        body: &BTreeMap<String, Json>,
        sql: Option<&oliviadb_sql::scan::Budget>,
    ) -> Result<Value, Problem> {
        let sql_check = || sql.map_or(Ok(()), |b| b.check().map_err(sql_problem));
        self.local_only("vector search")?;
        let view = self.view(app, caller)?;
        let ix = self.vectors.indexes.get(name).ok_or_else(|| Problem::new(404, "not-found", "no such vector index"))?;
        let agg = &self.aggs[&ix.agg];
        let mut q = Query::parse(body)?;
        if q.budget.is_none() {
            let grants = view.guard.profile.grants.iter().filter(|g| g.verb == oliviadb_schema::ir::Verb::Search && g.path == agg.name);
            if !grants.clone().any(|g| g.budget.is_none()) {
                q.budget = grants.filter_map(|g| g.budget).max().map(|b| b.min(MAX_BUDGET));
            }
        }
        let grant = self.admit(app, &view, &agg.name, Access::Search { budget: q.budget }, Some(false))?;
        if grant.observed {
            return Err(Problem::new(403, "forbidden", "vector search needs a search grant"));
        }
        let ty = &agg.types[ix.ty];
        if let Some(filters) = q.filters {
            for (name, value) in filters {
                if ix.fields.contains(name) || ty.node.field(name).is_none() {
                    return Err(inv(format!("filter {name}: expected a non-indexed value field of {}", ty.tpath)).with("field", name.clone()));
                }
                if matches!(value, Json::Obj(_) | Json::Arr(_) | Json::Null) {
                    return Err(inv(format!("filter {name}: expected a scalar value")));
                }
            }
        }
        let cond = match q.cond {
            Some(j) => Some(Self::parse_where(&view, agg, ty, &get_decision(&view, agg, ix.ty), "where", j)?),
            None => None,
        };
        let reranker = if q.rerank { Some(self.mem.reranker().ok_or_else(|| inv("no reranker is configured"))?) } else { None };
        // A version the node has not committed cannot be reached by waiting for it.
        if let Some(m) = q.min_version {
            let latest = self.mem.state.native_read(|_, at| at);
            if m > latest {
                return Err(inv(format!("min_version {m} is above the latest committed version {latest}")));
            }
        }
        // One caller holds at most MAX_PER_CALLER searches, waiting included.
        let _caller = CallerSlot::take(&self.vectors.callers, (view.tenant().to_string(), caller.identity.principal.clone()))?;
        // The wait holds no process-wide slot: only the scan below does.
        let until = Instant::now() + q.wait;
        let held = oliviadb_memory::Held::new();
        let mut lock = self.vectors.published.lock_ok();
        loop {
            sql_check()?;
            let at = self.mem.state.native_read(|db, at| applied(db, at, name, ix))?;
            if at.as_ref().is_some_and(|(a, _)| q.min_version.is_none_or(|m| *a >= m)) {
                break;
            }
            let remaining = until.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(unavailable(if at.is_none() { "vector index is building or replaying" } else { "vector index has not applied min_version" }));
            }
            (lock, _) = self.vectors.wake.wait_timeout(lock, remaining.min(Duration::from_millis(100))).unwrap();
        }
        drop(lock);
        drop(held);
        // The query's vector before one of the node's search slots is taken.
        oliviadb_memory::no_lock("vector search embedder");
        let query = q.vector(ix.model.as_ref())?;
        let slots = &self.vectors.readers;
        slots
            .try_update(AtomicOrder::Acquire, AtomicOrder::Relaxed, |n| (n < MAX_ACTIVE).then_some(n + 1))
            .map_err(|_| unavailable("vector search concurrency limit"))?;
        let reader_slot = Reader(slots);
        let tenant = view.tenant();
        let ns = agg.ns(tenant);
        let search_prefix = [prefix(name).as_slice(), tenant.as_bytes(), b"\0"].concat();
        let take = if reranker.is_some() { q.limit.max(80) } else { q.limit };
        let ((mark, checkpoint), version) = self.mem.state.native_read(|db, version| -> Result<_, Problem> {
            let mark = applied(db, version, name, ix)?
                .filter(|(a, _)| q.min_version.is_none_or(|m| *a >= m))
                .ok_or_else(|| unavailable("vector index changed readiness; retry"))?;
            Ok((mark, version))
        })?;
        let mut best = BinaryHeap::<Hit>::with_capacity(take);
        let (mut rows, mut bytes) = (0, 0u64);
        let mut after = Vec::new();
        let masked: Vec<_> = ix.fields.iter().map(|f| Self::mask_of(&view, agg, ty, f).is_some()).collect();
        let ann_decision = ann_admission(&view, agg, ix, &masked, &q, cond.as_ref());
        let filtered = q.filters.is_some_and(|f| !f.is_empty()) || cond.is_some();
        let mut ef_used = q.ef_search.or(filtered.then_some(FILTER_EF0));
        let ann_search = |ef: Option<usize>| {
            let Some(ann) = &ix.ann else { return Ok(None) };
            ann.candidates(&checkpoint, tenant, &query, (ef, take, filtered), || sql.map_or(Ok(()), |b| b.charge(false).map_err(sql_problem)))
        };
        let mut candidates = if ann_decision.is_some() { ann_search(ef_used)?.map(Vec::into_iter) } else { None };
        // Rows the graph search already put through the filter and the tree: a wider search skips them.
        let (mut seen, mut examined, mut passed, mut complete) = (HashSet::<Vec<u8>>::new(), 0usize, 0usize, true);
        // What the reply's `examined` counts: the entries whose record the caller may see.
        // `examined` itself counts every entry opened and steers the widening of the graph search.
        let mut visible_examined = 0usize;
        let (mut prior, mut steady) = (Vec::<Vec<u8>>::new(), 0usize);
        let widest = ix.ann.as_ref().map_or(0, |a| a.widest());
        // One MVCC version throughout. Copy small pages out of the tree and score them
        // without the tree's lock; indexing and writes can commit during the scan.
        loop {
            let (page, more) = if let Some(rows) = &mut candidates {
                let page = rows.by_ref().take(CHUNK).map(|row| ([search_prefix.as_slice(), row.key.as_ref()].concat(), row.encode())).collect();
                (page, !rows.as_slice().is_empty())
            } else {
                self.mem.state.native_read(|db, visible| -> Result<_, Problem> {
                    check_snapshot(db, visible, version)?;
                    let mut page = Vec::new();
                    let mut scan = cursor(db, version, &search_prefix, &after)?;
                    let mut size = 0;
                    while scan.valid() && page.len() < READ_PAGE {
                        size += scan.key().len() + scan.value().len();
                        if size > READ_PAGE_BYTES && !page.is_empty() {
                            break;
                        }
                        page.push((scan.key().to_vec(), scan.value().to_vec()));
                        scan.advance()?;
                    }
                    Ok((page, scan.valid()))
                })?
            };
            for (key, stored) in page {
                if let Some(b) = sql {
                    b.charge(false).map_err(sql_problem)?;
                }
                rows += 1;
                bytes += stored.len() as u64;
                if rows > MAX_ROWS || bytes > MAX_SCAN_BYTES {
                    return Err(Problem::new(413, "vector-index-limit", "vector scan exceeds its entry or byte limit"));
                }
                after.clear();
                after.extend_from_slice(&key);
                if candidates.is_some() {
                    seen.insert(key.clone());
                }
                let k = &key[search_prefix.len()..];
                let relative = k.strip_prefix(&*ns).ok_or_else(|| internal("vector node namespace"))?;
                let (exact_steps, decision);
                let d = if candidates.is_some() {
                    exact_steps = None;
                    ann_decision.as_ref().unwrap()
                } else {
                    let steps = agg.steps_of(relative)?;
                    let path: Vec<PStep> = steps.iter().map(|s: &Step| PStep { ty: s.ty, key: Some(s.key.clone()), ord: None }).collect();
                    decision = view.guard.check(&agg.guard_path(&path, None), &Access::Get);
                    exact_steps = Some(steps);
                    &decision
                };
                if d.allowed && !d.observed {
                    let payload;
                    let encoded = if agg.subject {
                        if let Some(key) = self.record_key(&Self::subject_kek(agg, tenant, &exact_steps.as_ref().unwrap()[0]))? {
                            payload = open_raw(&key, &stored, &after).map_err(|_| internal("invalid sealed vector"))?;
                            Some(payload.as_slice())
                        } else {
                            None
                        }
                    } else {
                        Some(stored.as_slice())
                    };
                    if let Some(encoded) = encoded {
                        let (&present, mut data) = encoded.split_first().ok_or_else(|| internal("empty vector row"))?;
                        let slot = 32 + query.len() * 4;
                        if data.len() != slot * present.count_ones() as usize {
                            return Err(internal("vector row size"));
                        }
                        let mut scores = [(0usize, &[][..], 0.0); 8];
                        let mut scored = 0;
                        for (i, f) in ix.fields.iter().enumerate() {
                            if present & (1 << i) != 0 {
                                let (v, tail) = data.split_at(slot);
                                data = tail;
                                if !masked[i] && visible_field(d, f) {
                                    scores[scored] = (i, &v[..32], cosine(&query, &v[32..]));
                                    scored += 1;
                                }
                            }
                        }
                        let could_win = |score: f64, best: &BinaryHeap<Hit>| {
                            best.len() < take || best.peek().is_some_and(|h| score.total_cmp(&h.score).then_with(|| h.key.as_slice().cmp(k)).is_gt())
                        };
                        // This bound can discard only entries that could never enter the
                        // heap, even if every field still matches and the row is visible.
                        let scores = &scores[..scored];
                        if !scores.iter().any(|(_, _, s)| could_win(*s, &best)) {
                            continue;
                        }
                        let fields = self.mem.state.native_read(|db, visible| -> Result<_, Problem> {
                            check_snapshot(db, visible, version)?;
                            let mut snap = Snap { db, txn: Txn::new(version) };
                            let Some(raw) = snap.get(k)? else { return Ok(None) };
                            let Opened::Fields(fields, _) = self.open_value(&mut snap, agg, tenant, k, &raw, true)? else { return Ok(None) };
                            if let Some(steps) = &exact_steps
                                && (!self.admits(&view, &mut snap, ty, &fields)? || !self.ancestors_visible(&view, &mut snap, agg, steps, steps.len() - 1)?)
                            {
                                return Ok(None);
                            }
                            Ok(Some(fields))
                        })?;
                        examined += 1;
                        visible_examined += usize::from(fields.is_some());
                        let met = match (&fields, &cond) {
                            (Some(fields), Some(c)) => {
                                c.fields().iter().all(|f| visible_field(d, f) && Self::mask_of(&view, agg, ty, f).is_none()) && c.matches(fields)?
                            }
                            _ => true,
                        };
                        if let Some(fields) = fields
                            && met
                            && q.filters.is_none_or(|o| {
                                o.iter().all(|(f, x)| {
                                    visible_field(d, f) && Self::mask_of(&view, agg, ty, f).is_none() && field(&fields, f).is_some_and(|v| v == x)
                                })
                            })
                        {
                            passed += 1;
                            let matched = scores.iter().filter_map(|(i, hash, score)| {
                                let text = field(&fields, &ix.fields[*i]).and_then(Json::as_str).and_then(doc_text)?;
                                (*hash == digest(text.as_bytes())).then_some((*score, text))
                            });
                            if let Some(score) = matched.clone().map(|p| p.0).max_by(f64::total_cmp).filter(|s| could_win(*s, &best)) {
                                let passage = if reranker.is_some() { matched.map(|p| p.1).collect::<Vec<_>>().join("\n") } else { String::new() };
                                if best.len() == take {
                                    best.pop();
                                }
                                best.push(Hit { key: k.to_vec(), score, rerank_score: None, passage });
                            }
                        }
                    }
                }
            }
            if !more {
                if candidates.is_some() {
                    // Selective filters, staleness and multiple matching fields can all reduce
                    // the number of usable graph candidates. Widen the graph search by the share
                    // that qualified, before any scan: an explicit ef_search is the caller's choice.
                    let share = if examined == 0 { 1.0 } else { passed as f64 / examined as f64 };
                    let expected = (seen.len() as f64 * share) as usize;
                    let mut top: Vec<Vec<u8>> = best.iter().map(|h| h.key.clone()).collect();
                    top.sort_unstable();
                    steady = if top == prior { steady + 1 } else { 0 };
                    prior = top;
                    // Short: too few matches, or too few of them to trust that the graph has
                    // surfaced the nearest ones (the best have changed within the last rounds).
                    let short = best.len() < take || (filtered && (expected < FILTER_DEPTH * take || steady < FILTER_STEADY));
                    let used = ef_used.unwrap_or(0);
                    if short && q.ef_search.is_none() && used < widest.max(FILTER_EF0) {
                        let need = (FILTER_DEPTH * take) as f64 / share.max(1e-4);
                        let next = (need.ceil() as usize)
                            .clamp(used.max(FILTER_EF0) * 2, widest.max(FILTER_EF0) * 2)
                            .min(used.max(FILTER_EF0) * 16)
                            .min(widest.max(FILTER_EF0));
                        ef_used = Some(next);
                        if let Some(wider) = ann_search(ef_used)? {
                            candidates = Some(
                                wider
                                    .into_iter()
                                    .filter(|c| !seen.contains(&[search_prefix.as_slice(), c.key.as_ref()].concat()))
                                    .collect::<Vec<_>>()
                                    .into_iter(),
                            );
                            continue;
                        }
                        candidates = None;
                    } else if best.len() < take {
                        if ix.ann.as_ref().is_some_and(|a| !a.scan_is_cheap(tenant)) {
                            complete = false;
                        } else {
                            candidates = None;
                        }
                    }
                    if candidates.is_none() {
                        best.clear();
                        after.clear();
                        (rows, bytes) = (0, 0);
                        (examined, passed, visible_examined) = (0, 0, 0);
                        continue;
                    }
                }
                break;
            }
        }
        let search_method = if candidates.is_some() { "hnsw" } else { "exact" };
        let mut hits = best.into_sorted_vec();
        if let (Some(model), Some(text)) = (reranker, q.text)
            && !hits.is_empty()
        {
            // Nor is a slot held while the reranker answers.
            drop(reader_slot);
            oliviadb_memory::no_lock("vector search reranker");
            let texts: Vec<_> = hits.iter().map(|h| h.passage.as_str()).collect();
            let scores = {
                let _phase = phase(SpanPhase::Rerank);
                model.try_score(text, &texts).map_err(|_| unavailable("vector search reranker failed"))?
            };
            if scores.len() != hits.len() || scores.iter().any(|x| !x.is_finite()) {
                return Err(unavailable("vector search reranker returned invalid scores"));
            }
            for (hit, score) in hits.iter_mut().zip(scores) {
                hit.rerank_score = Some(score);
            }
            // Stable ties retain the exact kNN order.
            hits.sort_by(|a, b| b.rerank_score.unwrap().total_cmp(&a.rerank_score.unwrap()));
        }
        sql_check()?;
        self.mem.state.native_read(|db, visible| -> Result<Value, Problem> {
            check_snapshot(db, visible, version)?;
            let mut snap = Snap { db, txn: Txn::new(version) };
            let mut used = 0;
            let mut results = Vec::new();
            for hit in hits.into_iter().take(q.limit) {
                let k = &hit.key;
                let steps = agg.steps_of(&k[ns.len()..])?;
                let path: Vec<_> = steps.iter().map(|s| PStep { ty: s.ty, key: Some(s.key.clone()), ord: None }).collect();
                let d = view.guard.check(&agg.guard_path(&path, None), &Access::Get);
                let Some(raw) = snap.get(k)? else { continue };
                let Some(mut node) = self.render(&view, &mut snap, agg, &steps, k, &raw, &d)? else { continue };
                node["distance"] = json!(1.0 - hit.score);
                if let Some(score) = hit.rerank_score {
                    node["rerank_score"] = json!(score);
                }
                let cost = ApproxTokens.count(&node.to_string()) as u64;
                if used + cost > q.budget.unwrap_or(MAX_BUDGET) {
                    break;
                }
                used += cost;
                results.push(node);
            }
            let mut reply = json!({"results": results, "version": big(version), "applied_through": big(mark), "tokens": used, "search_method": search_method});
            if filtered {
                reply["examined"] = json!(visible_examined);
                reply["matched"] = json!(passed);
            }
            if !complete {
                reply["complete"] = json!(false);
            }
            Ok(reply)
        })
    }
}
