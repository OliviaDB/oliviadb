// SPDX-License-Identifier: Apache-2.0
//! The integrity check of a DL/I system's stores (`oliviadb check`, docs/operations.md): read
//! only, at one version (an MVCC snapshot, so it runs beside programs and on a standby).
//!
//! * Storage: every table of every store scrubbed from its file (block, index and filter
//!   checksums, entry order, counts and key ranges against the manifest:
//!   [`oliviadb_core::Db::check`]); the node's write freeze.
//! * Catalog: every namespace that holds data is named in the store's catalog; a database
//!   whose DBD source changed since its namespace was assigned.
//! * Each physical database in key order: every path key parses by the DBD (each component
//!   a child of the one before), no segment without its parent (orphans), the sequence
//!   field in the data equal to the key in the path key, the data length allowed by the
//!   DBD, every layout number a version names held by the registry.
//! * Secondary indexes and logical relationships both ways: the entries every source
//!   segment and logical child needs are there with the right target, and every stored
//!   entry is needed by one; every logical child's logical parent exists; physically
//!   paired logical children exist in pairs.
//!
//! * Record locality (issue 436): for each database, the stored bytes of a database record
//!   (a root and its dependents, one contiguous key range) against the store's block size, the
//!   share of records that cannot fit one block, the segment types a record spans, and an
//!   information finding `locality-order` where a child type sits in hierarchic order behind a
//!   sibling whose occurrences fill the record.
//!
//! Findings carry a severity, a stable code, the database and the key (hexadecimal).

use crate::ebcdic::Charset;
use crate::store::{LCX_LOGICALLY_DELETED, Pair, Store};
use crate::system::{CATALOG_NS, Error, Result, STALE, System};
use oliviadb_core::json::Json;
use oliviadb_core::table::hexs;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Info,
    Warning,
    Error,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Info => "info",
            Severity::Warning => "warning",
            Severity::Error => "error",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Finding {
    pub severity: Severity,
    /// Stable identifier of the kind of finding (`orphan`, `index-missing`, ...).
    pub code: &'static str,
    /// The store (0: the system's own directory).
    pub store: usize,
    pub database: Option<String>,
    /// The stored key concerned, in hexadecimal.
    pub key: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, Default)]
pub struct DbSummary {
    pub name: String,
    pub segments: u64,
    pub index_entries: u64,
    pub link_entries: u64,
    pub locality: Locality,
    /// A hashed database without a segment: there was nothing to compare its randomizing
    /// module with.
    pub no_placement: bool,
}

/// What a check says of [`DbSummary::no_placement`].
pub const NO_PLACEMENT: &str = "empty, nothing to compare";

/// Upper bounds, in blocks, of the record-size classes of [`Locality::classes`]; the last class
/// is everything above the last bound.
pub const LOCALITY_CLASSES: [u64; 4] = [1, 2, 4, 16];

/// What one segment type takes in the records of a database.
#[derive(Debug, Clone, Default)]
pub struct TypeLocality {
    pub name: String,
    pub level: u8,
    pub segments: u64,
    /// Stored bytes (key and value) of all its segments.
    pub bytes: u64,
    /// Records that hold at least one occurrence.
    pub records: u64,
    /// Sum over those records of the stored bytes before the first occurrence in the record.
    pub first_offset_sum: u64,
}

impl TypeLocality {
    /// Mean stored bytes between the start of a record and its first occurrence of this type.
    pub fn mean_first_offset(&self) -> u64 {
        self.first_offset_sum.checked_div(self.records).unwrap_or(0)
    }
}

/// The size of the database records of one database against the block size of its store. The
/// bytes are the stored entries as the engine counts them before block compression (the
/// block size is a limit on those), so "blocks" is the least number of data blocks the record
/// needs, not a count of the blocks it touches: that depends on where the record falls in its
/// blocks and is what `stats.blocks.data_blocks` of a call reports.
#[derive(Debug, Clone, Default)]
pub struct Locality {
    pub block_size: u64,
    pub records: u64,
    pub bytes: u64,
    pub max_record_bytes: u64,
    /// Records needing more than one block.
    pub multi_block: u64,
    /// Records by least blocks needed: up to 1, 2, 4 and 16 blocks ([`LOCALITY_CLASSES`]), and more.
    pub classes: [u64; 5],
    /// The types in hierarchic order.
    pub types: Vec<TypeLocality>,
    /// Data set groups other than the primary one: each holds some types apart from the
    /// record's range, so a whole-record read costs one more range each (not counted above).
    pub secondary_groups: u64,
}

impl Locality {
    fn finish_record(&mut self, bytes: u64) {
        self.records += 1;
        self.bytes += bytes;
        self.max_record_bytes = self.max_record_bytes.max(bytes);
        let blocks = bytes.div_ceil(self.block_size.max(1)).max(1);
        if blocks > 1 {
            self.multi_block += 1;
        }
        let class = LOCALITY_CLASSES.iter().position(|&b| blocks <= b).unwrap_or(LOCALITY_CLASSES.len());
        self.classes[class] += 1;
    }

    pub fn to_json(&self) -> Json {
        let mut m = BTreeMap::new();
        m.insert("block_size".into(), Json::Int(self.block_size as i64));
        m.insert("records".into(), Json::Int(self.records as i64));
        m.insert("record_bytes_mean".into(), Json::Int(self.bytes.checked_div(self.records).unwrap_or(0) as i64));
        m.insert("record_bytes_max".into(), Json::Int(self.max_record_bytes as i64));
        m.insert("records_over_one_block".into(), Json::Int(self.multi_block as i64));
        m.insert("secondary_groups".into(), Json::Int(self.secondary_groups as i64));
        let names = ["1", "2", "3-4", "5-16", "17+"];
        m.insert("records_by_blocks_needed".into(), Json::Obj(names.iter().zip(self.classes).map(|(n, c)| (n.to_string(), Json::Int(c as i64))).collect()));
        let ts = self
            .types
            .iter()
            .map(|t| {
                let mut o = BTreeMap::new();
                o.insert("segment".into(), Json::Str(t.name.clone()));
                o.insert("level".into(), Json::Int(t.level as i64));
                o.insert("segments".into(), Json::Int(t.segments as i64));
                o.insert("bytes".into(), Json::Int(t.bytes as i64));
                o.insert("records".into(), Json::Int(t.records as i64));
                o.insert("first_offset_mean".into(), Json::Int(t.mean_first_offset() as i64));
                Json::Obj(o)
            })
            .collect();
        m.insert("types".into(), Json::Arr(ts));
        Json::Obj(m)
    }

    pub fn to_text(&self) -> String {
        if self.records == 0 {
            return String::new();
        }
        let pct = |n: u64| n as f64 * 100.0 / self.records as f64;
        let mut s = format!(
            "  record locality: {} records, mean {} bytes, largest {} bytes, block size {}; {} ({:.1}%) need more than one block\n",
            self.records,
            self.bytes / self.records,
            self.max_record_bytes,
            self.block_size,
            self.multi_block,
            pct(self.multi_block)
        );
        let names = ["1 block", "2 blocks", "3-4 blocks", "5-16 blocks", "17+ blocks"];
        let parts: Vec<String> = names.iter().zip(self.classes).filter(|c| c.1 > 0).map(|(n, c)| format!("{n}: {c}")).collect();
        s += &format!("    records by blocks needed: {}\n", parts.join(", "));
        if self.secondary_groups > 0 {
            s += &format!(
                "    {} secondary data set group(s): a whole-record read takes one more range for each group it has segments in\n",
                self.secondary_groups
            );
        }
        for t in &self.types {
            s += &format!(
                "    {:<10} level {} {:>10} segments {:>12} bytes, first occurrence {} bytes into a record\n",
                t.name,
                t.level,
                t.segments,
                t.bytes,
                t.mean_first_offset()
            );
        }
        s
    }
}

#[derive(Debug, Clone, Default)]
pub struct StoreSummary {
    pub path: String,
    pub tables: u64,
    pub blocks: u64,
    pub entries: u64,
    pub last_version: u64,
}

#[derive(Debug, Clone, Default)]
pub struct CheckReport {
    /// The version the databases were read at.
    pub version: u64,
    pub stores: Vec<StoreSummary>,
    pub databases: Vec<DbSummary>,
    pub findings: Vec<Finding>,
    /// Findings left out after [`MAX_PER_KIND`] of one code in one database.
    pub suppressed: u64,
}

/// Findings of one code in one database reported in full; the rest are counted.
pub const MAX_PER_KIND: usize = 100;

impl CheckReport {
    pub fn worst(&self) -> Option<Severity> {
        self.findings.iter().map(|f| f.severity).max()
    }

    /// The exit code of `oliviadb check`: 0 clean (or information only), 1 warnings, 2 errors.
    pub fn exit_code(&self) -> i32 {
        match self.worst() {
            Some(Severity::Error) => 2,
            Some(Severity::Warning) => 1,
            _ => 0,
        }
    }

    pub fn count(&self, code: &str) -> usize {
        self.findings.iter().filter(|f| f.code == code).count()
    }

    pub fn to_json(&self) -> Json {
        let mut o = BTreeMap::new();
        o.insert("version".into(), Json::Str(self.version.to_string()));
        o.insert("result".into(), Json::Str(self.worst().map_or("clean", |s| if s == Severity::Info { "clean" } else { s.as_str() }).into()));
        o.insert("exit_code".into(), Json::Int(self.exit_code() as i64));
        let stores = self
            .stores
            .iter()
            .map(|s| {
                let mut m = BTreeMap::new();
                m.insert("path".into(), Json::Str(s.path.clone()));
                m.insert("tables".into(), Json::Int(s.tables as i64));
                m.insert("blocks".into(), Json::Int(s.blocks as i64));
                m.insert("entries".into(), Json::Int(s.entries as i64));
                m.insert("last_version".into(), Json::Str(s.last_version.to_string()));
                Json::Obj(m)
            })
            .collect();
        o.insert("stores".into(), Json::Arr(stores));
        let dbs = self
            .databases
            .iter()
            .map(|d| {
                let mut m = BTreeMap::new();
                m.insert("name".into(), Json::Str(d.name.clone()));
                m.insert("segments".into(), Json::Int(d.segments as i64));
                m.insert("index_entries".into(), Json::Int(d.index_entries as i64));
                m.insert("link_entries".into(), Json::Int(d.link_entries as i64));
                m.insert("locality".into(), d.locality.to_json());
                if d.no_placement {
                    m.insert("randomizing_module".into(), Json::Str(NO_PLACEMENT.into()));
                }
                Json::Obj(m)
            })
            .collect();
        o.insert("databases".into(), Json::Arr(dbs));
        let fs = self
            .findings
            .iter()
            .map(|f| {
                let mut m = BTreeMap::new();
                m.insert("severity".into(), Json::Str(f.severity.as_str().into()));
                m.insert("code".into(), Json::Str(f.code.into()));
                m.insert("store".into(), Json::Int(f.store as i64));
                m.insert("database".into(), f.database.clone().map_or(Json::Null, Json::Str));
                m.insert("key".into(), f.key.clone().map_or(Json::Null, Json::Str));
                m.insert("message".into(), Json::Str(f.message.clone()));
                Json::Obj(m)
            })
            .collect();
        o.insert("findings".into(), Json::Arr(fs));
        o.insert("suppressed".into(), Json::Int(self.suppressed as i64));
        Json::Obj(o)
    }

    pub fn to_text(&self) -> String {
        let mut s = format!("oliviadb check at version {}\n", self.version);
        for (i, st) in self.stores.iter().enumerate() {
            s += &format!("store {i} {}: {} tables, {} blocks, {} entries, last version {}\n", st.path, st.tables, st.blocks, st.entries, st.last_version);
        }
        for d in &self.databases {
            s += &format!("database {}: {} segments, {} index entries, {} logical-link entries\n", d.name, d.segments, d.index_entries, d.link_entries);
            if d.no_placement {
                s += &format!("  randomizing module: {NO_PLACEMENT}\n");
            }
            s += &d.locality.to_text();
        }
        for f in &self.findings {
            s += &format!(
                "{} {} store {}{}{}: {}\n",
                f.severity.as_str().to_uppercase(),
                f.code,
                f.store,
                f.database.as_ref().map_or(String::new(), |d| format!(" {d}")),
                f.key.as_ref().map_or(String::new(), |k| format!(" key {k}")),
                f.message
            );
        }
        if self.suppressed > 0 {
            s += &format!("{} more findings not listed\n", self.suppressed);
        }
        s += &format!(
            "result: {} ({} errors, {} warnings)\n",
            match self.exit_code() {
                0 => "clean",
                1 => "warnings",
                _ => "errors",
            },
            self.findings.iter().filter(|f| f.severity == Severity::Error).count(),
            self.findings.iter().filter(|f| f.severity == Severity::Warning).count()
        );
        s
    }
}

/// A key in a finding, shown only with `--show-keys`.
fn shown(k: &[u8]) -> String {
    oliviadb_core::db::key_text(|| hexs(k))
}

/// A stored segment whose path skips levels of the DBD (a child type directly under a
/// grandparent or higher): what a path insert with command code D on some levels only left
/// behind in releases up to 0.6.10 (IMS 15.6 Application Programming APIs, "D command code":
/// every segment from the first D down is inserted).
#[derive(Debug, Clone)]
pub struct Misplaced {
    /// The store it is in (0: the system's).
    pub store: usize,
    pub database: String,
    /// The database record: roots counted from 1 in database order.
    pub root: u64,
    /// The segment type it was stored as.
    pub segment: String,
    pub key: Vec<u8>,
    /// The stored value, and the segment's data in it.
    pub value: Vec<u8>,
    pub data: Vec<u8>,
    /// False for a logical child or parent: it is left.
    pub removable: bool,
}

/// The type of the last segment of the path key `key` (without its namespace) when the key
/// is sound but for levels of the DBD it skips.
fn skipped_levels(st: &Store, key: &[u8]) -> Option<usize> {
    let types = &st.schema.types;
    let (mut pos, mut prev, mut skipped) = (0, None, false);
    while pos < key.len() {
        let code = key.get(pos..pos + 2)?;
        let ty = st.schema.by_code(u16::from_be_bytes([code[0], code[1]]))?;
        let parent = types[ty].parent;
        if parent != prev {
            // The type before must be an ancestor of the parent the DBD gives this one.
            let above = prev?;
            let mut t = parent?;
            while t != above {
                t = types[t].parent?;
            }
            skipped = true;
        }
        pos = oliviadb_core::pathkey::comp_at(&st.schema, key, pos, parent).ok()?.end;
        prev = Some(ty);
    }
    prev.filter(|_| skipped)
}

struct Sink {
    /// The segment being read, counted in key sequence in its database: where a finding is.
    at: Option<u64>,
    findings: Vec<Finding>,
    per: HashMap<(String, &'static str), usize>,
    suppressed: u64,
}

impl Sink {
    fn add(&mut self, severity: Severity, code: &'static str, store: usize, db: Option<&str>, key: Option<&[u8]>, message: String) {
        let n = self.per.entry((db.unwrap_or("").to_string(), code)).or_default();
        *n += 1;
        // A segment that does not parse is damage to repair place by place: every one is named.
        if *n > MAX_PER_KIND && code != "bad-path-key" {
            self.suppressed += 1;
            return;
        }
        let mut message = message;
        if key.is_some()
            && let Some(n) = self.at
        {
            message.push_str(&format!(" (segment {n} of the database in key sequence)"));
        }
        let key = key.filter(|_| oliviadb_core::db::show_keys()).map(hexs);
        self.findings.push(Finding { severity, code, store, database: db.map(String::from), key, message });
    }
}

/// A namespace entry of a store's catalog: `[0,0] name` -> namespace (2 bytes) and the
/// DBD source hash (8 bytes).
fn catalog(db: &oliviadb_core::Db, at: u64) -> Result<BTreeMap<u16, (String, u64)>> {
    let mut out = BTreeMap::new();
    let mut it = db.iter(at);
    it.seek(&CATALOG_NS)?;
    while it.valid() && it.key().starts_with(&CATALOG_NS) {
        let name = String::from_utf8_lossy(&it.key()[2..]).to_string();
        let v = it.value();
        // Other catalog records: the layout registry (L/), multi-store commit markers and
        // decisions, header flags, HALDB partitions, the namespace counter.
        let other = ["L/", "xtx:", "xdc:", "xsk:", "meta:", "kchk:", "knonplain:", "keyorder:", "part:", "next-ns", "uow:", "bulk:"];
        if v.len() == 10 && !other.iter().any(|k| name.starts_with(k)) {
            let ns = u16::from_be_bytes([v[0], v[1]]);
            out.insert(ns, (name, u64::from_le_bytes(v[2..10].try_into().unwrap())));
        }
        it.next()?;
    }
    Ok(out)
}

/// The first key after every key that starts with `p`.
fn after_prefix(mut p: Vec<u8>) -> Option<Vec<u8>> {
    while p.last() == Some(&0xff) {
        p.pop();
    }
    *p.last_mut()? += 1;
    Some(p)
}

/// (physical parent key, logical parent key).
type KeyPair = (Vec<u8>, Vec<u8>);

/// What the segment pass of one database collected for the cross checks.
#[derive(Default)]
struct Pass {
    /// Auxiliary entries the segments need: stored key -> value (index: target and
    /// source key; logical child under its parent: empty).
    expected: BTreeMap<Vec<u8>, Vec<u8>>,
    /// Physically paired logical children: (segment index) -> (physical parent key,
    /// logical parent key) of each occurrence.
    paired: HashMap<usize, Vec<KeyPair>>,
}

/// Database name owning a catalog entry (`dbd:<D>`, `idx:<D>:...`, `lcx:<D>:...`).
fn db_of_catalog_name(name: &str) -> Option<&str> {
    if let Some(rest) = name.strip_prefix("dbd:") {
        Some(rest)
    } else if let Some(rest) = name.strip_prefix("idx:").or_else(|| name.strip_prefix("lcx:")) {
        rest.split(':').next().filter(|s| !s.is_empty())
    } else {
        None
    }
}

/// Databases listed as `dbd:*` in a store's catalog, sorted.
fn store_databases(cat: &BTreeMap<u16, (String, u64)>) -> Vec<String> {
    cat.values().filter_map(|(n, _)| n.strip_prefix("dbd:").map(str::to_string)).collect::<BTreeSet<_>>().into_iter().collect()
}

/// Databases touched and record count decoded from a `unit-not-backed-out` (`xsk:`) undo value.
fn stale_detail(cat: &BTreeMap<u16, (String, u64)>, undo_bytes: &[u8]) -> (Vec<String>, usize) {
    let Some(ops) = crate::system::decode_undo(undo_bytes) else {
        return (vec![], 0);
    };
    let mut dbs = BTreeSet::new();
    for (k, _) in &ops {
        if k.len() >= 2 {
            let ns = u16::from_be_bytes([k[0], k[1]]);
            if let Some((name, _)) = cat.get(&ns)
                && let Some(dbd) = db_of_catalog_name(name)
            {
                dbs.insert(dbd.to_string());
            }
        }
    }
    (dbs.into_iter().collect(), ops.len())
}

fn format_stale_here(dbs: &[String], records: usize) -> String {
    let rec = if records == 1 { "1 record".to_string() } else { format!("{records} records") };
    match dbs.len() {
        0 => rec,
        1 => format!("database {}, {rec}", dbs[0]),
        _ => format!("databases {}, {rec}", dbs.join(", ")),
    }
}

fn format_store_summary(ix: usize, path: &str, dbs: &[String]) -> String {
    if dbs.is_empty() { format!("store {ix} {path}") } else { format!("store {ix} {path}: {}", dbs.join(", ")) }
}

/// One start-up warning per `unit-not-backed-out` (`xsk:`) marker across store 0 and any
/// existing mapped stores (OliviaDB/oliviadb#1042): names the unit id, affected store(s),
/// databases and record counts, and any other stores of the system.
pub fn stale_unit_warnings(sys: &mut System) -> Vec<String> {
    let _ = sys.open_existing_mapped_stores();
    let n = sys.db_count();
    let cats: Vec<BTreeMap<u16, (String, u64)>> = (0..n).map(|ix| catalog(sys.db_at(ix), u64::MAX).unwrap_or_default()).collect();
    let store_dbs: Vec<Vec<String>> = cats.iter().map(store_databases).collect();
    let pre = [&CATALOG_NS[..], STALE].concat();
    let mut by_unit: BTreeMap<String, Vec<(usize, Vec<String>, usize)>> = BTreeMap::new();
    for (ix, cat) in cats.iter().enumerate() {
        let db = sys.db_at(ix);
        let mut it = db.iter(u64::MAX);
        if it.seek(&pre).is_err() {
            continue;
        }
        while it.valid() && it.key().starts_with(&pre) {
            let unit = String::from_utf8_lossy(&it.key()[pre.len()..]).into_owned();
            let (dbs, records) = stale_detail(cat, it.value());
            by_unit.entry(unit).or_default().push((ix, dbs, records));
            if it.next().is_err() {
                break;
            }
        }
    }
    by_unit
        .into_iter()
        .map(|(unit, hits)| {
            let hit_ixs: BTreeSet<usize> = hits.iter().map(|(ix, _, _)| *ix).collect();
            let parts: Vec<String> = hits
                .iter()
                .map(|(ix, dbs, records)| format!("store {ix} {} ({})", sys.store_path(*ix), format_stale_here(dbs, *records)))
                .collect();
            let others: Vec<String> = (0..n)
                .filter(|j| !hit_ixs.contains(j))
                .map(|j| format_store_summary(j, &sys.store_path(j), &store_dbs[j]))
                .collect();
            if others.is_empty() {
                format!(
                    "unit-not-backed-out: unit of work {unit} of several stores was refused but not backed out in {}; run oliviadb check and compare the databases of the unit",
                    parts.join(", ")
                )
            } else {
                format!(
                    "unit-not-backed-out: unit of work {unit} of several stores was refused but not backed out in {} (other stores: {}); run oliviadb check and compare the databases of the unit",
                    parts.join(", "),
                    others.join("; ")
                )
            }
        })
        .collect()
}

/// The file a check leaves in a system's directory when it finds `bad-path-key`, so that a server
/// says so at its start without reading every segment; a clean check removes it.
pub const DAMAGE_MARK: &str = "DAMAGED-PATH-KEYS";

/// What a warning about noted damage says, after the program's name.
pub const DAMAGE_WARNING: &str = "a check of this DL/I store found bad-path-key damage: reads that meet it are refused; see docs/runbooks/incidents.md, \"A DL/I database damaged by a path insert\"";

/// Leave or take away [`DAMAGE_MARK`] in `dir`. A directory that cannot be written keeps what it
/// has: the check's findings are reported either way.
pub fn note_damage(dir: &std::path::Path, damaged: bool) {
    let mark = dir.join(DAMAGE_MARK);
    if damaged {
        let _ = std::fs::write(mark, "");
    } else {
        let _ = std::fs::remove_file(mark);
    }
}

/// [`note_damage`] by what a check found. A check that did not read every database keeps the
/// note: the damage may be in the one it did not read.
pub fn note_findings(dir: &std::path::Path, rep: &CheckReport) {
    let damaged = rep.findings.iter().any(|f| f.code == "bad-path-key");
    if damaged || !rep.findings.iter().any(|f| f.code == "database-unusable") {
        note_damage(dir, damaged);
    }
}

/// A database that has data and was not read, and why.
#[derive(Debug, Clone)]
pub struct Unread {
    pub store: usize,
    pub database: String,
    pub reason: String,
    /// The randomizing module given for it is not the one that placed its roots.
    pub wrong_module: bool,
}

/// What [`System::scan_misplaced`] read.
#[derive(Debug)]
pub struct MisplacedScan {
    pub found: Vec<Misplaced>,
    /// How many databases with data were read.
    pub read: usize,
    pub unread: Vec<Unread>,
}

/// How many roots of a database are compared when it is opened and by
/// [`System::refuse_wrong_placement`].
pub(crate) const PLACEMENT_SAMPLE: u64 = 1000;

impl System {
    /// Why the randomizing module of `st` is not the one that placed its roots, when it is not:
    /// the first `limit` roots as of `at` are compared by the block and anchor point the store
    /// holds them under. A store does not name the module that wrote it; its keys tell.
    pub(crate) fn wrong_placement(&mut self, st: &Store, at: u64, limit: u64) -> Result<Option<String>> {
        let Some((_, rm)) = &st.randomizer else { return Ok(None) };
        let module = rm.module.clone();
        let pre = st.prefix();
        let mut it = self.db_at(st.db_ix).iter(at);
        it.seek(&pre)?;
        let mut comps = vec![];
        let (mut roots, mut elsewhere) = (0u64, 0u64);
        while roots < limit && it.valid() && it.key().starts_with(&pre) {
            let key = it.key();
            if st.split(key, &mut comps) && comps.len() == 1 {
                let c = comps[0];
                let held = &key[c.key_start - usize::from(st.schema.types[c.ty].bucket_len)..c.key_start];
                match st.bucket(c.ty, &key[c.key_start..c.key_end]) {
                    Ok(b) => elsewhere += u64::from(b != held),
                    Err(e) => return Ok(Some(format!("randomizing module {module}: {e}"))),
                }
                roots += 1;
                // Past the rest of a record that has more: only roots are compared.
                if let Some(end) = st.root_end(key) {
                    let record = key[..end].to_vec();
                    it.next()?;
                    if it.valid()
                        && it.key().starts_with(&record)
                        && let Some(after) = after_prefix(record)
                    {
                        it.seek(&after)?;
                    }
                    continue;
                }
            }
            it.next()?;
        }
        Ok((elsewhere > 0).then(|| {
            format!(
                "randomizing module {module} does not place the roots where the store holds them ({elsewhere} of the {roots} roots compared are in another block or anchor point): it is not the module that wrote the database, or the DBD's RMNAME= parameters changed since"
            )
        }))
    }

    /// Refuse when the module of a hashed database with data is not the one that wrote it.
    /// A database that cannot be opened is left to the call that needs it. For commands that
    /// read some or write: a root placed by another module is not found by its key again.
    pub fn refuse_wrong_placement(&mut self) -> Result<()> {
        let (_, unread) = self.physical_stores(u64::MAX, PLACEMENT_SAMPLE)?;
        match unread.into_iter().find(|u| u.wrong_module) {
            Some(u) => Err(Error::Invalid(format!("database {}: {}; nothing was changed", u.database, u.reason))),
            None => Ok(()),
        }
    }

    /// The stores of the physical databases that have data, and the databases with data that
    /// are not read: no DBD in the libraries, one that cannot be opened by it, or a
    /// randomizing module that did not write it (`sample` roots are compared).
    fn physical_stores(&mut self, at: u64, sample: u64) -> Result<(Vec<Arc<Store>>, Vec<Unread>)> {
        let mut unread = vec![];
        let mut names: Vec<String> = self.dbds.keys().cloned().collect();
        names.sort();
        let mut stores: Vec<Arc<Store>> = vec![];
        for n in &names {
            let d = self.dbds[n].clone();
            if matches!(
                d.access,
                crate::dbd::Access::Logical
                    | crate::dbd::Access::Index
                    | crate::dbd::Access::Psindex
                    | crate::dbd::Access::Gsam
                    | crate::dbd::Access::Hsam
                    | crate::dbd::Access::Shsam
            ) {
                continue;
            }
            let ix = self.db_index(n)?;
            let ck = [&CATALOG_NS[..], b"dbd:", n.as_bytes()].concat();
            if self.db_at(ix).get(&ck, u64::MAX)?.is_none() {
                continue;
            }
            let unusable = |reason, wrong_module| Unread { store: ix, database: n.clone(), reason, wrong_module };
            self.placement_unchecked = true;
            let opened = self.store(n);
            self.placement_unchecked = false;
            match opened {
                Ok(s) => match self.wrong_placement(&s, at, sample)? {
                    None => stores.push(s),
                    Some(why) => unread.push(unusable(why, true)),
                },
                Err(e) => unread.push(unusable(format!("cannot open the database by its DBD: {e}"), false)),
            }
        }
        // What the catalog of a store names and no library defines.
        for ix in 0..self.db_count() {
            let db = self.db_at(ix);
            for (ns, (name, _)) in catalog(db, u64::MAX)? {
                let Some(dbd) = name.strip_prefix("dbd:") else { continue };
                if self.dbds.contains_key(dbd) {
                    continue;
                }
                let mut it = db.iter(at);
                it.seek(&ns.to_be_bytes())?;
                if it.valid() && it.key().starts_with(&ns.to_be_bytes()) {
                    let reason = "its DBD is in none of the libraries given (--lib)".to_string();
                    unread.push(Unread { store: ix, database: dbd.to_string(), reason, wrong_module: false });
                }
            }
        }
        // One that did not pass is not left open: a later program call compares it again.
        for u in unread.iter().filter(|u| u.wrong_module) {
            if let Some(s) = self.stores.remove(&u.database) {
                self.meta_stores.write().unwrap().remove(&(s.db_ix, s.prefix()));
            }
        }
        Ok((stores, unread))
    }

    /// Every segment a path insert of a release up to 0.6.10 left under the wrong parent, in
    /// all databases, in key order.
    /// An error when a database with data was not read: the list would not be of every one
    /// ([`System::scan_misplaced`] says which and reads the others).
    pub fn misplaced_segments(&mut self) -> Result<Vec<Misplaced>> {
        let scan = self.scan_misplaced()?;
        match scan.unread.first() {
            Some(u) => Err(Error::Invalid(format!("database {} not read: {}", u.database, u.reason))),
            None => Ok(scan.found),
        }
    }

    /// [`System::misplaced_segments`] of the databases that can be read, and the ones that
    /// cannot.
    pub fn scan_misplaced(&mut self) -> Result<MisplacedScan> {
        let (stores, unread) = self.physical_stores(u64::MAX, u64::MAX)?;
        let read = stores.len();
        // A logical child or parent has partners that removing it alone would leave behind.
        let related: BTreeSet<(String, String)> = self
            .dbds
            .values()
            .flat_map(|d| d.segments.iter().filter_map(move |s| Some((d, s, s.lparent.as_ref()?))))
            .flat_map(|(d, s, p)| [(d.name.clone(), s.name.clone()), (p.dbd.clone(), p.seg.clone())])
            .collect();
        let mut out = vec![];
        for st in stores {
            let pre = st.prefix();
            let db = self.db_at(st.db_ix);
            let mut it = db.iter(u64::MAX);
            it.seek(&pre)?;
            let mut comps = vec![];
            let mut roots = 0u64;
            while it.valid() && it.key().starts_with(&pre) {
                let key = it.key();
                if st.split(key, &mut comps) {
                    roots += u64::from(comps.len() == 1);
                } else if let Some(ty) = skipped_levels(&st, &key[pre.len()..]) {
                    let s = &st.dbd.segments[ty];
                    out.push(Misplaced {
                        store: st.db_ix,
                        database: st.dbd.name.clone(),
                        root: roots,
                        segment: s.name.clone(),
                        key: key.to_vec(),
                        value: it.value().to_vec(),
                        data: st.data(it.value()).to_vec(),
                        removable: !related.contains(&(st.dbd.name.clone(), s.name.clone())),
                    });
                }
                it.next()?;
            }
        }
        Ok(MisplacedScan { found: out, read, unread })
    }

    /// Delete the removable ones of `found` ([`System::misplaced_segments`]): one commit per
    /// store, so a death leaves each store as it was or repaired. Returns how many.
    pub fn remove_misplaced(&mut self, found: &[Misplaced]) -> Result<usize> {
        let mut n = 0;
        for ix in 0..self.db_count() {
            let ops: Vec<_> = found.iter().filter(|m| m.removable && m.store == ix).map(|m| (m.key.clone(), None)).collect();
            if !ops.is_empty() {
                self.db_mut(ix).commit(&ops)?;
                n += ops.len();
            }
        }
        Ok(n)
    }

    /// Check the databases of this system (those of the imported DBDs that have data in a
    /// store) and the stores themselves, reading at version `at` (`u64::MAX`: the latest).
    /// `cs` is the character set of NULLVAL in secondary indexes. Read-only: it assigns no
    /// namespace and writes nothing.
    pub fn check(&mut self, at: u64, cs: Charset) -> Result<CheckReport> {
        let rep = self.check_read(at, cs)?;
        if at == u64::MAX {
            note_findings(std::path::Path::new(&self.dir), &rep);
        }
        Ok(rep)
    }

    /// Whether the last [`System::check`] of this system found a path key that does not parse.
    pub fn damage_noted(&self) -> bool {
        std::path::Path::new(&self.dir).join(DAMAGE_MARK).exists()
    }

    fn check_read(&mut self, at: u64, cs: Charset) -> Result<CheckReport> {
        let mut sink = Sink { at: None, findings: vec![], per: HashMap::new(), suppressed: 0 };
        let mut rep = CheckReport::default();
        let (stores, unread) = self.physical_stores(at, u64::MAX)?;
        for u in unread {
            sink.add(Severity::Error, "database-unusable", u.store, Some(&u.database), None, u.reason);
        }
        // Storage and catalog of every store.
        let mut version = 0;
        let cats: Vec<BTreeMap<u16, (String, u64)>> = (0..self.db_count()).map(|ix| catalog(self.db_at(ix), at)).collect::<Result<_>>()?;
        let store_dbs: Vec<Vec<String>> = cats.iter().map(store_databases).collect();
        for (ix, cat) in cats.iter().enumerate() {
            let db = self.db_at(ix);
            let t = db.check();
            rep.stores.push(StoreSummary {
                path: self.store_path(ix),
                tables: t.tables,
                blocks: t.blocks,
                entries: t.entries + t.memtable_entries,
                last_version: t.last_ts,
            });
            version = version.max(t.last_ts);
            for p in t.problems {
                sink.add(Severity::Error, "storage", ix, None, None, p);
            }
            if let Some(f) = db.frozen() {
                sink.add(Severity::Warning, "frozen", ix, None, None, format!("writes frozen since {} ({}): {}", f.at_millis, f.kind.as_str(), f.detail));
            }
            let pre = [&CATALOG_NS[..], STALE].concat();
            let mut it = db.iter(at);
            it.seek(&pre)?;
            while it.valid() && it.key().starts_with(&pre) {
                let unit = String::from_utf8_lossy(&it.key()[pre.len()..]).into_owned();
                let (dbs, records) = stale_detail(cat, it.value());
                let db_field = (!dbs.is_empty()).then(|| dbs.join(", "));
                let what_here = format_stale_here(&dbs, records);
                let others: Vec<String> =
                    (0..self.db_count()).filter(|&j| j != ix).map(|j| format_store_summary(j, &self.store_path(j), &store_dbs[j])).collect();
                let message = if others.is_empty() {
                    format!(
                        "unit of work {unit} of several stores was refused but not backed out here (store {ix} {}: {what_here}), and its records were written again since: compare the databases of the unit",
                        self.store_path(ix)
                    )
                } else {
                    format!(
                        "unit of work {unit} of several stores was refused but not backed out here (store {ix} {}: {what_here}), and its records were written again since: compare with the other stores ({})",
                        self.store_path(ix),
                        others.join("; ")
                    )
                };
                sink.add(Severity::Error, "unit-not-backed-out", ix, db_field.as_deref(), Some(it.key()), message);
                it.next()?;
            }
            for (ns, (name, hash)) in cat {
                if let Some(dbd) = name.strip_prefix("dbd:")
                    && let Some(d) = self.dbds.get(dbd)
                    && d.source_hash != *hash
                {
                    sink.add(Severity::Warning, "dbd-changed", ix, Some(dbd), None, format!("namespace {ns} was assigned for another source of DBD {dbd}"));
                }
            }
            // Every namespace with data named in the catalog (one seek per namespace).
            let mut it = db.iter(at);
            let mut next: u32 = 1;
            while next <= u16::MAX as u32 {
                it.seek(&(next as u16).to_be_bytes())?;
                if !it.valid() || it.key().len() < 2 {
                    break;
                }
                let ns = u16::from_be_bytes([it.key()[0], it.key()[1]]);
                if !cat.contains_key(&ns) {
                    sink.add(
                        Severity::Error,
                        "unknown-namespace",
                        ix,
                        None,
                        Some(it.key()),
                        format!("data in namespace {ns}, which the catalog does not name"),
                    );
                }
                next = ns as u32 + 1;
            }
        }
        rep.version = if at == u64::MAX { version } else { at };
        // Physical databases.
        let mut passes: Vec<Pass> = vec![];
        for st in &stores {
            let (mut sum, pass) = self.check_segments(st, at, cs, &mut sink)?;
            sum.no_placement = st.randomizer.is_some() && sum.segments == 0;
            rep.databases.push(sum);
            passes.push(pass);
        }
        for (i, st) in stores.iter().enumerate() {
            let (ie, le) = self.check_aux(st, at, &passes[i].expected, &mut sink)?;
            rep.databases[i].index_entries = ie;
            rep.databases[i].link_entries = le;
        }
        // Physical pairing: A under X pointing to P needs B under P pointing to X.
        for (i, st) in stores.iter().enumerate() {
            for (si, l) in st.lc_links.iter().enumerate() {
                let Some(l) = l else { continue };
                let Some(Pair::Physical { seg: pi }) = l.pair else { continue };
                let Some(j) = stores.iter().position(|s| s.dbd.name == l.lp_dbd) else { continue };
                let mine: BTreeSet<KeyPair> = passes[i].paired.get(&si).cloned().unwrap_or_default().into_iter().collect();
                let theirs: BTreeSet<KeyPair> = passes[j].paired.get(&pi).cloned().unwrap_or_default().into_iter().map(|(a, b)| (b, a)).collect();
                // Delete rule L on the paired type deletes one side only (Database
                // Administration, "Delete rules"): an unpaired child is then expected.
                let one_sided = stores[j].dbd.segments[pi].lrules[1] == b'L';
                for (parent, lp) in mine.difference(&theirs) {
                    sink.add(
                        if one_sided { Severity::Info } else { Severity::Error },
                        if one_sided { "pair-one-sided" } else { "pair-missing" },
                        st.db_ix,
                        Some(&st.dbd.name),
                        Some(parent),
                        format!(
                            "logical child {} under this parent points to {} {} key {}, which has no paired {} pointing back",
                            st.dbd.segments[si].name,
                            l.lp_dbd,
                            l.lp_seg,
                            shown(lp),
                            stores[j].dbd.segments[pi].name
                        ),
                    );
                }
            }
        }
        rep.findings = sink.findings;
        rep.suppressed = sink.suppressed;
        Ok(rep)
    }

    fn check_segments(&self, st: &Arc<Store>, at: u64, cs: Charset, sink: &mut Sink) -> Result<(DbSummary, Pass)> {
        let ix = st.db_ix;
        let dbn = st.dbd.name.clone();
        let db = self.db_at(ix);
        let pre = st.prefix();
        let mut it = db.iter(at);
        it.seek(&pre)?;
        let mut comps = vec![];
        let mut path: Vec<Option<Vec<u8>>> = vec![];
        let mut sum = DbSummary { name: dbn.clone(), ..Default::default() };
        let mut pass = Pass::default();
        let mut known_layouts: HashMap<u32, bool> = HashMap::new();
        sum.locality.block_size = db.options().block_size as u64;
        sum.locality.secondary_groups = st.dbd.groups.len().saturating_sub(1) as u64;
        sum.locality.types = st.dbd.segments.iter().map(|g| TypeLocality { name: g.name.clone(), level: g.level, ..Default::default() }).collect();
        let (mut rec_bytes, mut seen_in_record) = (0u64, vec![false; st.dbd.segments.len()]);
        // Root segments read so far: which database record a finding is in.
        let mut roots = 0u64;
        let lp_key = |d: &str, s: &str, ck: &[u8]| self.lp_key(d, s, ck);
        while it.valid() && it.key().starts_with(&pre) {
            let key = it.key().to_vec();
            sum.segments += 1;
            sink.at = Some(sum.segments);
            if let Err(e) = oliviadb_core::pathkey::split(&st.schema, &key[pre.len()..], &mut comps) {
                let hint = if skipped_levels(st, &key[pre.len()..]).is_some() {
                    ". `oliviadb check --remove-bad-paths --dry-run` lists what can be removed"
                } else {
                    ""
                };
                sink.add(
                    Severity::Error,
                    "bad-path-key",
                    ix,
                    Some(&dbn),
                    Some(&key),
                    format!(
                        "root {roots} of database {dbn} (roots counted from 1 in database order) holds a segment whose path key does not parse by the DBD: {e}{hint}"
                    ),
                );
                it.next()?;
                continue;
            }
            st.split(&key, &mut comps);
            let depth = comps.len();
            let ty = comps[depth - 1].ty;
            roots += u64::from(depth == 1);
            let seg = &st.dbd.segments[ty];
            // Parentage: every ancestor is the segment last seen at its level; every
            // segment under a missing ancestor is reported.
            if let Some((_, c)) = comps[..depth - 1].iter().enumerate().find(|(d, c)| path.get(*d).and_then(|p| p.as_deref()) != Some(&key[..c.end])) {
                sink.add(
                    Severity::Error,
                    "orphan",
                    ix,
                    Some(&dbn),
                    Some(&key),
                    format!("segment {} has no parent {} (key {})", seg.name, st.dbd.segments[c.ty].name, shown(&key[..c.end])),
                );
            }
            path.resize(depth - 1, None);
            path.push(Some(key.clone()));
            let stored = it.value();
            // Record locality: a root starts a record; every segment adds its stored entry.
            if depth == 1 && rec_bytes > 0 {
                sum.locality.finish_record(rec_bytes);
                rec_bytes = 0;
                seen_in_record.iter_mut().for_each(|b| *b = false);
            }
            let tl = &mut sum.locality.types[ty];
            tl.segments += 1;
            tl.bytes += (key.len() + stored.len()) as u64;
            if !seen_in_record[ty] {
                seen_in_record[ty] = true;
                tl.records += 1;
                tl.first_offset_sum += rec_bytes;
            }
            rec_bytes += (key.len() + stored.len()) as u64;
            let data = st.data(stored);
            // Data length by the DBD.
            if seg.is_variable() {
                // The minimum of BYTES= is the space a segment takes, not a bound on its
                // length (Database Administration, SC19-3652-04, "How variable-length
                // segments are stored and processed", PDF p.392): only the size field and
                // the maximum are checked.
                if data.len() < 2 || data.len() > seg.bytes {
                    sink.add(
                        Severity::Error,
                        "bad-length",
                        ix,
                        Some(&dbn),
                        Some(&key),
                        format!("variable-length segment {} holds {} bytes, the DBD allows 2 to {}", seg.name, data.len(), seg.bytes),
                    );
                } else {
                    // The check is not told the byte order of binary data: either will do.
                    let ll = [data[0], data[1]];
                    if ![u16::from_be_bytes(ll), u16::from_le_bytes(ll)].iter().any(|n| usize::from(*n) == data.len()) {
                        sink.add(
                            Severity::Error,
                            "bad-length",
                            ix,
                            Some(&dbn),
                            Some(&key),
                            format!("variable-length segment {} holds {} bytes, its size field says {}", seg.name, data.len(), u16::from_be_bytes(ll)),
                        );
                    }
                }
            } else if data.len() != seg.bytes {
                sink.add(
                    Severity::Error,
                    "bad-length",
                    ix,
                    Some(&dbn),
                    Some(&key),
                    format!("segment {} holds {} bytes, the DBD says {}", seg.name, data.len(), seg.bytes),
                );
            }
            // The sequence field in the data is the key in the path key.
            let c = comps[depth - 1];
            if c.key_end > c.key_start && seg.seq_field().is_some() {
                // Read back through the database's key order, this also verifies that order:
                // the stored key is the data's key translated as it must be.
                let k = st.key_bytes(&key, &c);
                let d = st.key_of(ty, data);
                if d.len() == k.len() && d != &k[..] {
                    sink.add(
                        Severity::Error,
                        "key-mismatch",
                        ix,
                        Some(&dbn),
                        Some(&key),
                        format!("segment {}: sequence field {} in the data, {} in the path key", seg.name, shown(d), shown(&k)),
                    );
                }
            }
            // The writer's layout is held by the registry.
            let meta = st.meta_of(stored);
            if meta.layout != 0 {
                let ok = match known_layouts.get(&meta.layout) {
                    Some(&b) => b,
                    None => {
                        let b = self.layout_in(ix, meta.layout, u64::MAX)?.is_some();
                        known_layouts.insert(meta.layout, b);
                        b
                    }
                };
                if !ok {
                    sink.add(
                        Severity::Error,
                        "unknown-layout",
                        ix,
                        Some(&dbn),
                        Some(&key),
                        format!("segment {} names layout {}, which the registry does not hold", seg.name, meta.layout),
                    );
                }
            }
            // Auxiliary entries this segment needs.
            for (k, v) in st.index_writes(&key, None, Some(data), cs, &lp_key).map_err(crate::system::Error::Invalid)? {
                if let Some(v) = v {
                    pass.expected.insert(k, v);
                }
            }
            if let Some(l) = &st.lc_links[ty] {
                let lpk = data.get(..l.lpck_len).and_then(|ck| self.lp_key(&l.lp_dbd, &l.lp_seg, ck));
                match lpk {
                    None => sink.add(
                        Severity::Error,
                        "logical-parent-missing",
                        ix,
                        Some(&dbn),
                        Some(&key),
                        format!("logical child {}: its logical parent's key does not resolve in {}", seg.name, l.lp_dbd),
                    ),
                    Some(lpk) => {
                        // The logical parent is read in its own database's store.
                        let lst = self.cached_store(&l.lp_dbd);
                        let ldb = lst.as_ref().map_or(db, |s| self.db_at(s.db_ix));
                        let exists = ldb.get(&lpk, at)?.is_some()
                            || lst.as_ref().and_then(|s| s.ghost_key(&lpk)).map(|g| ldb.get(&g, at)).transpose()?.flatten().is_some();
                        if !exists {
                            sink.add(
                                Severity::Error,
                                "logical-parent-missing",
                                ix,
                                Some(&dbn),
                                Some(&key),
                                format!("logical child {}: logical parent {} {} key {} does not exist", seg.name, l.lp_dbd, l.lp_seg, shown(&lpk)),
                            );
                        }
                        if matches!(l.pair, Some(Pair::Physical { .. })) && depth > 1 {
                            pass.paired.entry(ty).or_default().push((key[..comps[depth - 2].end].to_vec(), lpk));
                        }
                    }
                }
            }
            it.next()?;
        }
        sink.at = None;
        if rec_bytes > 0 {
            sum.locality.finish_record(rec_bytes);
        }
        self.locality_advice(st, &sum.locality, sink);
        Ok((sum, pass))
    }

    /// `locality-order` (information): a child type whose first occurrence lies, on average, more
    /// than a block into the record because an earlier sibling type, with its dependents, takes
    /// at least a block of every record. The position of a segment in a record follows hierarchic
    /// order (the order of the SEGM statements), and twins of a type are unbounded, so what is
    /// declared behind such a type is not in the first block of the record. Whether it matters
    /// depends on how often programs read it: confirm with `stats.blocks` of the calls
    /// (docs/storage-layout.md, "Whole-record reads").
    fn locality_advice(&self, st: &Arc<Store>, l: &Locality, sink: &mut Sink) {
        if l.records == 0 || l.block_size == 0 {
            return;
        }
        let segs = &st.dbd.segments;
        // Stored bytes of a type and of all its dependents.
        let mut sub: Vec<u64> = l.types.iter().map(|t| t.bytes).collect();
        for i in (0..segs.len()).rev() {
            if let Some(p) = segs[i].parent {
                sub[p] += sub[i];
            }
        }
        let dbn = &st.dbd.name;
        for x in 0..segs.len() {
            let Some(p) = segs[x].parent else { continue };
            if l.types[x].records == 0 || l.types[x].mean_first_offset() < l.block_size {
                continue;
            }
            let Some(y) = (0..x).filter(|&y| segs[y].parent == Some(p)).find(|&y| sub[y] / l.records >= l.block_size && sub[y] > sub[x]) else { continue };
            sink.add(
                Severity::Info,
                "locality-order",
                st.db_ix,
                Some(dbn),
                None,
                format!(
                    "segment {} begins on average {} bytes into a record (block size {}) because {} and its dependents, declared before it under {}, take {} bytes per record; \
                     declare {} before {} if programs read it often",
                    segs[x].name,
                    l.types[x].mean_first_offset(),
                    l.block_size,
                    segs[y].name,
                    segs[p].name,
                    sub[y] / l.records,
                    segs[x].name,
                    segs[y].name
                ),
            );
        }
    }

    /// Compare the stored secondary-index and logical-link entries of a database with the
    /// ones its segments need; returns the stored counts (index, links).
    fn check_aux(&self, st: &Arc<Store>, at: u64, expected: &BTreeMap<Vec<u8>, Vec<u8>>, sink: &mut Sink) -> Result<(u64, u64)> {
        let ix = st.db_ix;
        let dbn = st.dbd.name.clone();
        let db = self.db_at(ix);
        let mut spaces: Vec<(u16, bool, String)> = st.indexes.iter().map(|x| (x.ns, true, format!("secondary index {} ({})", x.name, x.xdfld))).collect();
        for (si, l) in st.lc_links.iter().enumerate() {
            if let Some(l) = l {
                spaces.push((l.ns, false, format!("logical child {} under {} {}", st.dbd.segments[si].name, l.lp_dbd, l.lp_seg)));
            }
        }
        let (mut ie, mut le) = (0, 0);
        for (ns, is_index, what) in spaces {
            let pre = ns.to_be_bytes();
            let mut seen: BTreeSet<Vec<u8>> = BTreeSet::new();
            let mut it = db.iter(at);
            it.seek(&pre)?;
            while it.valid() && it.key().starts_with(&pre) {
                let k = it.key().to_vec();
                if is_index {
                    ie += 1;
                } else {
                    le += 1;
                }
                seen.insert(k.clone());
                match expected.get(&k) {
                    Some(v) if is_index && v.as_slice() != it.value() => {
                        sink.add(
                            Severity::Error,
                            "index-wrong-target",
                            ix,
                            Some(&dbn),
                            Some(&k),
                            format!("{what}: the entry points to {}, the source needs {}", shown(it.value()), shown(v)),
                        );
                    }
                    Some(_) => {}
                    None => {
                        // A logical child kept aside after a physical delete (still reached
                        // from its logical parent) needs its entry too.
                        let ghost_ok = !is_index && {
                            let lp_len = u16::from_be_bytes([k[2], k[3]]) as usize;
                            let child = &k[4 + lp_len..];
                            st.ghost_key(child).map(|g| db.get(&g, at)).transpose()?.flatten().is_some()
                                || (it.value() == LCX_LOGICALLY_DELETED && db.get(child, at)?.is_some())
                        };
                        if !ghost_ok {
                            sink.add(
                                Severity::Error,
                                if is_index { "index-extra" } else { "link-extra" },
                                ix,
                                Some(&dbn),
                                Some(&k),
                                format!("{what}: the entry is needed by no segment (its source is gone or its field value differs)"),
                            );
                        }
                    }
                }
                it.next()?;
            }
            for k in expected.range(pre.to_vec()..).take_while(|(k, _)| k.starts_with(&pre)).map(|(k, _)| k) {
                if !seen.contains(k) {
                    sink.add(
                        Severity::Error,
                        if is_index { "index-missing" } else { "link-missing" },
                        ix,
                        Some(&dbn),
                        Some(k),
                        format!("{what}: the entry a segment needs is not stored"),
                    );
                }
            }
        }
        Ok((ie, le))
    }

    /// The directory of store `ix`.
    pub fn store_path(&self, ix: usize) -> String {
        if ix == 0 { self.dir.clone() } else { self.extra[ix - 1].0.clone() }
    }
}
