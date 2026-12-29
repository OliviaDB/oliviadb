// SPDX-License-Identifier: Apache-2.0
//! The layout registry (`spec/schema.md` 4.2): layouts kept inside the database, in the
//! catalog of the store that holds the node type's database.
//!
//! * Immutable and content-addressed: a layout's identity is the SHA-256 of its canonical
//!   JSON without `source`; registering it again gives the same entry. Entries are never
//!   changed or removed.
//! * Local numbers: each layout gets a number per store, from 1 in registration order;
//!   stored versions carry the number (0: none recorded).
//! * Sources are metadata: every source that registered a layout is kept with it; adding
//!   one changes neither the identity nor the number.
//! * Defaults and bindings: per node type, the layout writers use when they give none
//!   (versioned like any data, so a read as of a version sees the default valid then); per
//!   (program, node type), the layout a program writes with (the semantic catalog's
//!   copybook binding).
//! * Versioned: entries are keys of a tree, read at a version like everything else. The
//!   tree is the catalog of the database's store, or, on an HA node, a replicated tree of
//!   its own ([`LayoutTree`]: the node's layout class, shipped semi-synchronously, so a
//!   registration is acknowledged once the standby holds it and numbers are the same on
//!   both nodes). Only a node that may write registers: a standby refuses
//!   ([`LayoutTree`]'s admission, [`Registration`] without HA).
//!
//! Catalog keys (namespace 0): `L/d/<digest>` → number (u32 BE) ‖ canonical JSON;
//! `L/n/<number>` → digest; `L/next` → the next number; `L/s/<digest><source JSON>` → ""
//! (one per source); `L/x/<SHA-256 of a source text>` → the text (written once, shared by
//! every source with the same text); `L/def/<DBD> 0x00 <segment>` → number; `L/bind/<program>
//! 0x00 <DBD> 0x00 <segment>` → number.

use crate::system::{CATALOG_NS, Error, Result, System};
use oliviadb_core::Db;
use oliviadb_core::json::Json;
use oliviadb_core::layout::{Layout, Source};
use std::sync::{Arc, Mutex};

/// Whether this node registers layouts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Registration {
    /// A primary or a single node.
    Allowed,
    /// A standby, or a standby promoted to primary: registration is refused (with the
    /// reason) until it is a replicated operation; existing layouts are used as they are.
    Refused(String),
}

/// A registered layout.
#[derive(Debug, Clone)]
pub struct LayoutEntry {
    pub number: u32,
    pub digest: [u8; 32],
    pub layout: Layout,
    pub sources: Vec<Source>,
}

/// Said once: `Error::Invalid` writes "invalid: " itself.
fn layout_error(e: oliviadb_core::Error) -> Error {
    match e {
        oliviadb_core::Error::Invalid(m) => Error::Invalid(m),
        e => Error::Invalid(e.to_string()),
    }
}

impl LayoutEntry {
    pub fn id(&self) -> String {
        format!("sha256:{}", oliviadb_core::sha256::hex(&self.digest))
    }
}

fn key(parts: &[&[u8]]) -> Vec<u8> {
    let mut k = CATALOG_NS.to_vec();
    k.extend_from_slice(b"L/");
    for p in parts {
        k.extend_from_slice(p);
    }
    k
}

/// Writes of the registry: keys and values.
pub type Ops = Vec<(Vec<u8>, Option<Vec<u8>>)>;

/// Whether a registration may be written now, and how it is made durable on the replica.
pub type Admit = Arc<dyn Fn() -> std::result::Result<(), String> + Send + Sync>;
/// Wait until the replica holds the registry up to a version.
pub type Wait = Arc<dyn Fn(u64) -> std::result::Result<(), String> + Send + Sync>;

/// A registry kept in a replicated tree of its own (an HA node's layout class): writes are
/// committed to the tree (whose commit tap ships them), admitted only while the node may
/// write (`admit`: a standby refuses), and acknowledged once the standby holds them
/// (`wait`). Without HA the registry is in the catalog of the database's store.
#[derive(Clone)]
pub struct LayoutTree {
    pub db: Arc<Mutex<Db>>,
    pub admit: Option<Admit>,
    pub wait: Option<Wait>,
}

impl LayoutTree {
    pub fn new(db: Arc<Mutex<Db>>) -> LayoutTree {
        LayoutTree { db, admit: None, wait: None }
    }

    /// Register a layout (without checks against a DBD: the caller made them).
    pub fn register(&self, json: &str) -> Result<LayoutEntry> {
        let (layout, source) = Layout::parse(json).map_err(layout_error)?;
        let (entry, ops) = plan_register(&self.db.lock().unwrap(), layout, source)?;
        if !ops.is_empty() {
            self.commit(&ops)?;
        } else if let (Some(a), Some(w)) = (&self.admit, &self.wait) {
            // Registered before, perhaps by a call whose acknowledgement failed: answered
            // once the standby holds the registry as it is now. A standby holds it already;
            // a primary that may not write now (blocked, lease lapsed) answers retryably.
            match a() {
                Ok(()) => {
                    let ts = self.db.lock().unwrap().last_ts();
                    w(ts).map_err(|why| Error::Invalid(format!("layout registration not acknowledged by the standby: {why}")))?;
                }
                Err(why) if why.starts_with("not primary") => {}
                Err(why) => return Err(Error::Invalid(format!("layout registration not acknowledged: {why}"))),
            }
        }
        Ok(entry)
    }

    fn commit(&self, ops: &Ops) -> Result<()> {
        if let Some(a) = &self.admit {
            a().map_err(|why| Error::Invalid(format!("layout registration is refused on this node: {why}")))?;
        }
        let ts = self.db.lock().unwrap().commit(ops)?;
        if let Some(w) = &self.wait {
            w(ts).map_err(|why| Error::Invalid(format!("layout registration not acknowledged by the standby: {why}")))?;
        }
        Ok(())
    }

    pub fn by_number(&self, number: u32, at: u64) -> Result<Option<LayoutEntry>> {
        entry_by_number(&self.db.lock().unwrap(), number, at)
    }

    pub fn by_digest(&self, digest: &[u8; 32], at: u64) -> Result<Option<LayoutEntry>> {
        entry_by_digest(&self.db.lock().unwrap(), digest, at)
    }
}

/// The writes that register a layout in a registry tree (none when it and its source are
/// there), and the entry it has then. The number is the tree's next one.
pub fn plan_register(db: &Db, layout: Layout, source: Option<Source>) -> Result<(LayoutEntry, Ops)> {
    let digest = layout.digest();
    let source_key = source.as_ref().map(|s| key(&[b"s/", &digest, s.to_json().canonical().as_bytes()]));
    // The source's text, under the SHA-256 of its bytes (once for all sources that share it).
    let mut text_op = None;
    let source = source.map(|mut s| {
        if let Some(t) = s.text.take() {
            let k = key(&[b"x/", &oliviadb_core::sha256::digest(t.as_bytes())]);
            text_op = Some((k, t.into_bytes()));
        }
        s
    });
    let text_op = match text_op {
        Some((k, t)) if db.get(&k, u64::MAX)?.is_none() => Some((k, Some(t))),
        _ => None,
    };
    if let Some(mut e) = entry_by_digest(db, &digest, u64::MAX)? {
        let mut ops: Ops = text_op.into_iter().collect();
        if let (Some(k), Some(s)) = (source_key, source)
            && !e.sources.contains(&s)
        {
            ops.push((k, Some(vec![])));
            e.sources.push(s);
            e.sources.sort();
        }
        return Ok((e, ops));
    }
    let next = match db.get(&key(&[b"next"]), u64::MAX)? {
        Some(v) if v.len() == 4 => u32::from_be_bytes([v[0], v[1], v[2], v[3]]),
        _ => 1,
    };
    if next == u32::MAX {
        return Err(Error::Invalid("the registry's layout numbers are exhausted".into()));
    }
    let mut val = next.to_be_bytes().to_vec();
    val.extend_from_slice(layout.canonical().as_bytes());
    let mut ops: Ops = vec![
        (key(&[b"d/", &digest]), Some(val)),
        (key(&[b"n/", &next.to_be_bytes()]), Some(digest.to_vec())),
        (key(&[b"next"]), Some((next + 1).to_be_bytes().to_vec())),
    ];
    if let Some(k) = source_key {
        ops.push((k, Some(vec![])));
    }
    ops.extend(text_op);
    Ok((LayoutEntry { number: next, digest, layout, sources: source.into_iter().collect() }, ops))
}

/// The most layouts the registry of one database takes from programs' call sites.
pub const MAX_DB_CALL_LAYOUTS: u32 = 4096;
/// The most sources (copybook texts) a layout keeps from call sites.
pub const MAX_LAYOUT_SOURCES: usize = 16;

/// The entry with this digest in a registry tree, as of a version.
pub fn entry_by_digest(db: &Db, digest: &[u8], at: u64) -> Result<Option<LayoutEntry>> {
    let Some(v) = db.get(&key(&[b"d/", digest]), at)? else { return Ok(None) };
    if v.len() < 4 || digest.len() != 32 {
        return Err(Error::Invalid("layout registry: a damaged entry".into()));
    }
    let number = u32::from_be_bytes([v[0], v[1], v[2], v[3]]);
    let text = std::str::from_utf8(&v[4..]).map_err(|_| Error::Invalid("layout registry: an entry is not UTF-8".into()))?;
    let (layout, _) = Layout::parse(text).map_err(|e| Error::Invalid(e.to_string()))?;
    let pre = key(&[b"s/", digest]);
    let mut sources = vec![];
    let mut it = db.iter(at);
    it.seek(&pre)?;
    while it.valid() && it.key().starts_with(&pre) {
        if let Ok(t) = std::str::from_utf8(&it.key()[pre.len()..])
            && let Ok(j) = Json::parse(t)
            && let Ok(s) = Source::from_json(&j)
        {
            sources.push(s);
        }
        it.next()?;
    }
    sources.sort();
    let mut d = [0u8; 32];
    d.copy_from_slice(digest);
    Ok(Some(LayoutEntry { number, digest: d, layout, sources }))
}

/// The entry with this number in a registry tree, as of a version.
pub fn entry_by_number(db: &Db, number: u32, at: u64) -> Result<Option<LayoutEntry>> {
    let Some(d) = db.get(&key(&[b"n/", &number.to_be_bytes()]), at)? else { return Ok(None) };
    entry_by_digest(db, &d, at)
}

/// Every entry of a registry tree in number order, as of a version.
pub fn entries(db: &Db, at: u64) -> Result<Vec<LayoutEntry>> {
    let pre = key(&[b"n/"]);
    let mut digests = vec![];
    let mut it = db.iter(at);
    it.seek(&pre)?;
    while it.valid() && it.key().starts_with(&pre) {
        digests.push(it.value().to_vec());
        it.next()?;
    }
    let mut out = vec![];
    for d in digests {
        out.extend(entry_by_digest(db, &d, at)?);
    }
    Ok(out)
}

/// The source text with this digest (`sha256:<hex>`, as a source names it) in a registry
/// tree, as of a version; none when no registration carried it.
pub fn source_text(db: &Db, digest: &str, at: u64) -> Result<Option<String>> {
    let Some(raw) = parse_digest(digest) else { return Ok(None) };
    let Some(v) = db.get(&key(&[b"x/", &raw]), at)? else { return Ok(None) };
    String::from_utf8(v).map(Some).map_err(|_| Error::Invalid("layout registry: a source text is not UTF-8".into()))
}

/// The 32 bytes of a `sha256:<64 hex digits>` digest.
pub fn parse_digest(id: &str) -> Option<[u8; 32]> {
    let h = id.strip_prefix("sha256:").filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))?;
    let mut d = [0u8; 32];
    for (i, b) in d.iter_mut().enumerate() {
        *b = u8::from_str_radix(&h[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(d)
}

fn get_number(db: &Db, k: &[u8], at: u64) -> Result<Option<u32>> {
    Ok(db.get(k, at)?.filter(|v| v.len() == 4).map(|v| u32::from_be_bytes([v[0], v[1], v[2], v[3]])))
}

fn def_key(dbd: &str, segment: &str) -> Vec<u8> {
    key(&[b"def/", dbd.as_bytes(), &[0], segment.as_bytes()])
}

fn bind_key(program: &str, dbd: &str, segment: &str) -> Vec<u8> {
    key(&[b"bind/", program.as_bytes(), &[0], dbd.as_bytes(), &[0], segment.as_bytes()])
}

/// The key, in a tree that holds the layout registry, of the schema deployed with
/// `oliviadb schema apply` and `oliviadb migrate` (what [`System::deployed_schema`] reads).
/// A server that serves native aggregates from the tree reads it at its start (#291).
pub fn deployed_schema_key() -> Vec<u8> {
    key(&[b"schema"])
}

/// The prefix of the keys of the records of `oliviadb migrate`'s schema steps.
pub fn migration_key_prefix() -> Vec<u8> {
    key(&[b"migration/"])
}

/// The highest schema version that one of `records` (the values under
/// [`migration_key_prefix`]) says was applied with `--allow-breaking`.
pub fn forced_version<'a>(records: impl Iterator<Item = &'a [u8]>) -> Option<i64> {
    records
        .filter_map(|r| std::str::from_utf8(r).ok().and_then(|t| Json::parse(t).ok()))
        .filter(|r| r.get("breaking_allowed").and_then(Json::as_bool) == Some(true))
        .filter_map(|r| r.get("version").and_then(Json::as_int))
        .max()
}

impl System {
    /// Keep the layout registry in a tree of its own (an HA node's replicated layout
    /// class) instead of the stores' catalogs.
    pub fn set_layout_tree(&mut self, tree: Option<LayoutTree>) {
        self.layout_tree = tree;
    }

    /// Run `f` on the registry tree that serves store tree `ix`.
    fn with_registry<R>(&self, ix: usize, f: impl FnOnce(&Db) -> R) -> R {
        match &self.layout_tree {
            Some(t) => f(&t.db.lock().unwrap()),
            None => f(self.db_at(ix)),
        }
    }

    fn registry_commit(&mut self, ix: usize, ops: &Ops) -> Result<()> {
        if ops.is_empty() {
            return Ok(());
        }
        self.check_registration()?;
        match self.layout_tree.clone() {
            Some(t) => t.commit(ops),
            None => {
                self.db_mut(ix).commit(ops)?;
                Ok(())
            }
        }
    }

    /// The schema deployed with `oliviadb schema apply` (`spec/schema.md` 4.5: its canonical
    /// JSON, kept with the layout registry, so it is backed up, replicated and read as of a
    /// version like the layouts), as of a version.
    pub fn deployed_schema(&self, at: u64) -> Result<Option<String>> {
        let v = self.with_registry(0, |db| db.get(&key(&[b"schema"]), at))?;
        v.map(|b| String::from_utf8(b).map_err(|_| Error::Invalid("the deployed schema is not UTF-8".into()))).transpose()
    }

    /// Record a schema as deployed (its canonical JSON; the caller has planned it).
    pub fn deploy_schema(&mut self, canonical: &str) -> Result<()> {
        self.registry_commit(0, &vec![(key(&[b"schema"]), Some(canonical.as_bytes().to_vec()))])
    }

    /// The record of a schema step of `oliviadb migrate` (docs/migrations.md): its JSON, kept
    /// with the deployed schema in the layout registry.
    pub fn migration_step(&self, name: &str) -> Result<Option<String>> {
        let v = self.with_registry(0, |db| db.get(&key(&[b"migration/", name.as_bytes()]), u64::MAX))?;
        v.map(|b| String::from_utf8(b).map_err(|_| Error::Invalid("a migration record is not UTF-8".into()))).transpose()
    }

    /// Record a schema as deployed and, in the same registry commit, the migration step that
    /// deployed it: after a crash both are there or neither is, so a step is never half done.
    pub fn deploy_schema_step(&mut self, canonical: &str, step: &str, record: &str) -> Result<()> {
        self.registry_commit(
            0,
            &vec![(key(&[b"schema"]), Some(canonical.as_bytes().to_vec())), (key(&[b"migration/", step.as_bytes()]), Some(record.as_bytes().to_vec()))],
        )
    }

    fn layout_store(&mut self, dbd: &str) -> Result<usize> {
        Ok(self.store(dbd)?.db_ix)
    }

    /// Register a layout (JSON, with or without `source`) for a node type of database
    /// `dbd`: the existing entry when the same layout is registered (the source is added),
    /// else a new one with the next number.
    pub fn register_layout(&mut self, dbd: &str, json: &str) -> Result<LayoutEntry> {
        self.register_bounded(dbd, json, u32::MAX, usize::MAX)
    }

    /// [`System::register_layout`] for the layout a program's call site sends: a new layout is
    /// refused once the registry holds `call_layout_limit` of them, and a known layout keeps no
    /// more than [`MAX_LAYOUT_SOURCES`] copybook texts. A layout already there always answers.
    pub fn register_call_layout(&mut self, dbd: &str, json: &str) -> Result<LayoutEntry> {
        self.register_bounded(dbd, json, self.call_layout_limit, MAX_LAYOUT_SOURCES)
    }

    fn register_bounded(&mut self, dbd: &str, json: &str, layouts: u32, sources: usize) -> Result<LayoutEntry> {
        let (layout, source) = Layout::parse(json).map_err(layout_error)?;
        let st = self.store(dbd)?;
        let Some(seg) = st.dbd.segment(&layout.node_type) else {
            return Err(Error::Invalid(format!("layout for {}: database {dbd} has no such segment", layout.node_type)));
        };
        if let Some(d) = layout.dbd()
            && d != dbd
        {
            return Err(Error::Invalid(format!("layout for {}: it names database {d}, not {dbd}", layout.node_type)));
        }
        let max = st.dbd.segments[seg].bytes;
        if layout.length > max {
            return Err(Error::Invalid(format!("layout for {}: {} bytes, the segment has at most {max}", layout.node_type, layout.length)));
        }
        if let Some(order) = st.order.get() {
            crate::keyorder::check_layout(&st.dbd, order, &layout).map_err(Error::Invalid)?;
        }
        let ix = st.db_ix;
        let (entry, ops) = self.with_registry(ix, |db| plan_register(db, layout, source))?;
        let new = ops.iter().any(|(k, _)| *k == key(&[b"next"]));
        if new && entry.number > layouts {
            return Err(Error::Invalid(format!(
                "layout for {}: the registry of database {dbd} holds {layouts} layouts, the most it takes from call sites",
                entry.layout.node_type
            )));
        }
        if !new && entry.sources.len() > sources {
            return Ok(entry);
        }
        self.registry_commit(ix, &ops)?;
        Ok(entry)
    }

    fn check_registration(&self) -> Result<()> {
        match &self.layout_registration {
            Registration::Allowed => Ok(()),
            Registration::Refused(why) => Err(Error::Invalid(format!("layout registration is refused on this node: {why}"))),
        }
    }

    /// The layout with this local number in the registry serving store tree `ix`, as of a version.
    pub fn layout_in(&self, ix: usize, number: u32, at: u64) -> Result<Option<LayoutEntry>> {
        self.with_registry(ix, |db| entry_by_number(db, number, at))
    }

    /// The default layout of a node type in the registry serving store tree `ix`, as of a version.
    pub fn default_in(&self, ix: usize, dbd: &str, segment: &str, at: u64) -> Result<Option<u32>> {
        self.with_registry(ix, |db| get_number(db, &def_key(dbd, segment), at))
    }

    /// The layout with this digest in the registry of database `dbd`.
    pub fn layout_by_digest(&mut self, dbd: &str, digest: &[u8; 32]) -> Result<Option<LayoutEntry>> {
        let ix = self.layout_store(dbd)?;
        self.with_registry(ix, |db| entry_by_digest(db, digest, u64::MAX))
    }

    /// Every layout of the registries of this system's stores (each store's own, or the one
    /// layout tree of an HA node), as of a version: (store tree index, entry), in store and
    /// number order. Read only.
    pub fn layouts(&self, at: u64) -> Result<Vec<(usize, LayoutEntry)>> {
        let trees = if self.layout_tree.is_some() { 1 } else { self.db_count() };
        let mut out = vec![];
        for ix in 0..trees {
            out.extend(self.with_registry(ix, |db| entries(db, at))?.into_iter().map(|e| (ix, e)));
        }
        Ok(out)
    }

    /// A source text the registry serving store tree `ix` keeps, by its digest.
    pub fn layout_source_text(&self, ix: usize, digest: &str, at: u64) -> Result<Option<String>> {
        self.with_registry(ix, |db| source_text(db, digest, at))
    }

    /// The layout with this local number in the registry of database `dbd`, as of a version.
    pub fn layout_by_number(&mut self, dbd: &str, number: u32, at: u64) -> Result<Option<LayoutEntry>> {
        let ix = self.layout_store(dbd)?;
        self.layout_in(ix, number, at)
    }

    fn set_number(&mut self, dbd: &str, k: Vec<u8>, number: u32) -> Result<()> {
        let ix = self.layout_store(dbd)?;
        if self.layout_in(ix, number, u64::MAX)?.is_none() {
            return Err(Error::NotFound(format!("layout number {number} in the registry of {dbd}")));
        }
        self.registry_commit(ix, &vec![(k, Some(number.to_be_bytes().to_vec()))])
    }

    /// Make a registered layout the default of a node type from now on (earlier versions keep
    /// the default valid when they were written).
    pub fn set_default_layout(&mut self, dbd: &str, segment: &str, number: u32) -> Result<()> {
        self.set_number(dbd, def_key(dbd, segment), number)
    }

    /// The default layout of a node type as of a version.
    pub fn default_layout(&mut self, dbd: &str, segment: &str, at: u64) -> Result<Option<u32>> {
        let ix = self.layout_store(dbd)?;
        self.default_in(ix, dbd, segment, at)
    }

    /// Bind the layout a program writes a node type with (the semantic catalog's binding of
    /// the program's I/O area for the segment).
    pub fn bind_layout(&mut self, program: &str, dbd: &str, segment: &str, number: u32) -> Result<()> {
        self.set_number(dbd, bind_key(program, dbd, segment), number)
    }

    /// The layout a program writes a node type with, if bound.
    pub fn bound_layout(&mut self, program: &str, dbd: &str, segment: &str) -> Result<Option<u32>> {
        let ix = self.layout_store(dbd)?;
        self.with_registry(ix, |db| get_number(db, &bind_key(program, dbd, segment), u64::MAX))
    }

    /// The layout a write by `program` of a node type records: its binding, else the node
    /// type's default, else none (0).
    pub fn writer_layout(&mut self, program: Option<&str>, dbd: &str, segment: &str) -> Result<u32> {
        if let Some(p) = program
            && let Some(n) = self.bound_layout(p, dbd, segment)?
        {
            return Ok(n);
        }
        Ok(self.default_layout(dbd, segment, u64::MAX)?.unwrap_or(0))
    }
}
