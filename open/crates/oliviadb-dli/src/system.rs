// SPDX-License-Identifier: Apache-2.0
//! A DL/I system: the catalog of database and program descriptions (the analogue of an
//! ACB library, built from DBDGEN and PSBGEN source) and the databases themselves, kept
//! in one OliviaDB key space (one LSM tree on this node), one namespace per database.

use crate::dbd::{Dbd, GenError};
use crate::pcb::Runtime;
use crate::program::Program;
use crate::psb::Psb;
use crate::randomizer::Registry;
use crate::store::Store;
use oliviadb_core::clock::{Clock, SystemClock};
use oliviadb_core::vfs::Vfs;
use oliviadb_core::{Db, Options, Txn};
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Debug)]
pub enum Error {
    Gen(GenError),
    Engine(oliviadb_core::Error),
    NotFound(String),
    Invalid(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Gen(e) => write!(f, "{e}"),
            Error::Engine(e) => write!(f, "{e}"),
            Error::NotFound(s) => write!(f, "not found: {s}"),
            Error::Invalid(s) => write!(f, "invalid: {s}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<GenError> for Error {
    fn from(e: GenError) -> Error {
        Error::Gen(e)
    }
}

impl From<oliviadb_core::Error> for Error {
    fn from(e: oliviadb_core::Error) -> Error {
        Error::Engine(e)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// Catalog entries live in namespace 0.
pub const CATALOG_NS: [u8; 2] = [0, 0];
/// The catalog key of a database's EBCDIC key order ([`crate::keyorder::KeyOrder`]).
pub(crate) fn key_order_key(nsname: &str) -> Vec<u8> {
    [&CATALOG_NS[..], b"keyorder:", nsname.as_bytes()].concat()
}

/// The words in the error of a commit that may or may not have happened: only a restart or
/// the lifting of the write freeze settles it.
pub const OUTCOME_UNKNOWN: &str = "outcome unknown";

/// The error of a commit of `db` that failed with `e`. `failed`: the tree's writes had
/// failed before the commit. A record whose log sync failed may be on disk or not; one
/// that was never wholly written is not.
fn commit_error(db: &Db, failed: bool, e: oliviadb_core::Error) -> Error {
    if !failed && db.write_failed() && db.frozen().is_some_and(|f| f.kind == oliviadb_core::FreezeKind::Sync) {
        let text = format!("{OUTCOME_UNKNOWN}: the unit of work may or may not have been committed, read before you send it again ({e})");
        return Error::Engine(oliviadb_core::Error::Io(std::io::Error::other(text)));
    }
    Error::Engine(e)
}

/// The error of a unit of work of several stores that one of them refused: which store, and that
/// no store keeps any of it (OliviaDB/oliviadb#1042).
fn not_committed(store: &str, e: oliviadb_core::Error) -> oliviadb_core::Error {
    match e {
        oliviadb_core::Error::Io(e) => {
            oliviadb_core::Error::Io(std::io::Error::new(e.kind(), format!("store {store}: {e}; the unit of work was backed out, no store keeps any of it")))
        }
        e => e,
    }
}

/// Catalog keys of units of work that were refused and could no longer be backed out.
pub(crate) const STALE: &[u8] = b"xsk:";

/// What a resolver is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    Dbd,
    Psb,
}

/// Supplies DBDGEN or PSBGEN source by name when the system needs a definition it has not
/// been given (a PSB's databases, index databases, logically related databases).
pub type Resolver = Box<dyn FnMut(SourceKind, &str) -> Option<String> + Send>;

/// Retrieval calls of several programs share the system ([`crate::Program::call_shared`]):
/// it must be `Sync`.
const _: fn() = || {
    fn shared<T: Sync + Send>() {}
    shared::<System>();
};

/// What [`System::pitr_trees`] returns: directories, database name to ordinal, trees.
pub type PitrTrees<'a> = (Vec<String>, std::collections::BTreeMap<String, usize>, Vec<&'a mut Db>);

pub struct System {
    /// The default store (the directory the system was opened on).
    pub db: Db,
    /// The system's own directory (store 0).
    pub(crate) dir: String,
    /// Stores of databases mapped to their own paths: (path, tree).
    pub(crate) extra: Vec<(String, Db)>,
    /// Database name -> store path, from [`System::map_database`].
    mapping: HashMap<String, String>,
    vfs: Arc<dyn Vfs>,
    opts: Options,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) dbds: HashMap<String, Arc<Dbd>>,
    psbs: HashMap<String, Arc<Psb>>,
    /// Aggregates of the schema IR that DBDs were defined from ([`System::define_schema`]):
    /// their stores' tree schemas are built from them.
    aggregates: HashMap<String, Arc<oliviadb_schema::ir::Aggregate>>,
    pub(crate) stores: HashMap<String, Arc<Store>>,
    /// Set while a check or a repair opens a database to report on its randomizing module
    /// itself: [`System::store`] then does not refuse it.
    pub(crate) placement_unchecked: bool,
    resolver: Option<std::sync::Mutex<Resolver>>,
    /// DD name -> data set (`None`: dummy), for GSAM and HSAM databases.
    pub(crate) dds: HashMap<String, Option<String>>,
    /// How each data set's records were last given or written (see [`crate::dataset::Form`]).
    pub(crate) ds_form: HashMap<String, crate::dataset::Form>,
    /// Sequence for multi-store transaction ids.
    txn_seq: u64,
    /// Stores that hold a part of an unfinished unit of work, with the version their
    /// reads stop at until recovery has run ([`System::clear_freeze`]).
    doubt: Vec<(usize, u64)>,
    /// Group commit of sync points, per store (`crate::gsync`).
    groups: HashMap<usize, Arc<crate::gsync::GroupSync>>,
    /// Tests: stop a multi-store commit after this many of its durable writes (a crash).
    #[cfg(test)]
    crash_after: Option<usize>,
    pub randomizers: Registry,
    /// Index maintenance exit routines (XDFLD EXTRTN=), by name.
    pub index_exits: HashMap<String, Arc<dyn crate::index::IndexExit>>,
    /// Segment edit/compression routines (SEGM COMPRTN=) the installation declares to only
    /// compress: OliviaDB stores such segments as programs see them (expanded), which a
    /// program cannot tell from the routine's work. A routine not declared refuses its
    /// database (edit routines that change what programs see are not supported).
    pub compression_only: std::collections::HashSet<String>,
    /// Program isolation's lock table: behind its own mutex, so that calls that only read
    /// run under a shared hold of the system ([`System::locks`]).
    pub locks: crate::lock::LockManager,
    /// The lock table's count of uncommitted inserts ([`System::any_pending`]).
    pending_n: Arc<std::sync::atomic::AtomicUsize>,
    /// Lock granularity of program isolation (database record by default).
    pub lock_level: LockLevel,
    /// Online region (transactions): ROLB backs out and continues instead of AD.
    pub online: bool,
    /// The default of [`Program::set_dynamic_backout`] for programs scheduled from now on:
    /// a batch step with BKO=Y and its log on disk. Off by default, as IMS's: "The default
    /// is N" and "Y applies only if the log data set is assigned to DASD" (System
    /// Definition, GC19-3660-04, "BKO= parameter for procedures", PDF p.548; the DLIBATCH
    /// and DBBBATCH procedures code BKO=N, PDF p.629 and p.658).
    pub dynamic_backout: bool,
    /// Databases the host marked unavailable (stopped, data set not allocated).
    pub unavailable: std::collections::HashSet<String>,
    /// What INQY ENVIRON reports that only the host knows ([`crate::inqy`]).
    pub environment: crate::inqy::Environment,
    /// SNAP calls not yet taken by the host ([`System::take_snaps`]), at most [`SNAPS_KEPT`].
    snaps: std::collections::VecDeque<Snap>,
    notes: Vec<String>,
    /// PSBs whose programs reserved without a MAXQ ([`System::maxq_warned`]).
    maxq_warned: std::sync::Mutex<std::collections::BTreeSet<String>>,
    /// Fast Path and HALDB extensions ([`crate::ext`]).
    pub(crate) ext: crate::ext::Extensions,
    /// Whether this node may register layouts (see [`crate::registry`]).
    pub layout_registration: crate::registry::Registration,
    /// The most layouts the registry of a database takes from call sites (`register_call_layout`).
    pub call_layout_limit: u32,
    /// The opened stores that keep version headers (shared with the value codecs).
    pub(crate) meta_stores: crate::meta::MetaStores,
    /// The layout registry's own tree (an HA node), else the stores' catalogs.
    pub(crate) layout_tree: Option<crate::registry::LayoutTree>,
    /// Call statistics of the programs scheduled on this system.
    pub stats: crate::stats::SharedStats,
}

/// What a SNAP call asked for (see `Program`'s SNAP: the destination, the identification
/// and the options of its I/O area, and OliviaDB's text of the PCB's state).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snap {
    pub psb: String,
    /// The PCB: `i + 1` for PCB `i` of the PSB.
    pub pcb: usize,
    pub destination: String,
    pub id: String,
    pub options: String,
    pub text: String,
}

/// SNAP records a system keeps for its host.
pub const SNAPS_KEPT: usize = 1000;

/// A DBD or a program's PSB is read by columns as it always was; the reading says which
/// lines that loses something of (an agent PSB, an access profile, is refused instead).
fn warn_cut_lines(kind: &str, name: &str, src: &str) {
    for (_, why) in crate::asm::cut_lines(src) {
        eprintln!("oliviadb warning: {kind} {name}: {why}");
    }
}

impl System {
    /// A program of `psb` honours a Q command code and the PSBGEN names no MAXQ: warned once
    /// per PSB. The default is 0 ("The maximum number is 32,767. The default value is
    /// zero": System Utilities, IMS 15.5, "Program Specification Block (PSB) Generation
    /// utility"), so IMS would end the program; 0.7.1 makes the reservation.
    pub(crate) fn warn_maxq(&self, psb: &str) {
        if self.maxq_warned.lock().unwrap_or_else(|e| e.into_inner()).insert(psb.to_string()) {
            eprintln!(
                "oliviadb warning: PSB {psb}: a call with a Q command code and no MAXQ= on PSBGEN: IMS would end the program with U0779 (the default is 0). The segment is reserved; code MAXQ on the PSBGEN"
            );
        }
    }

    /// The PSBs warned about for a Q command code without MAXQ (System Utilities, IMS 15.5,
    /// "Program Specification Block (PSB) Generation utility").
    pub fn maxq_warned(&self) -> Vec<String> {
        self.maxq_warned.lock().unwrap_or_else(|e| e.into_inner()).iter().cloned().collect()
    }

    /// The lock table (program isolation); it keeps its own locks.
    /// Whether any program has an uncommitted insert (they are made with the system held
    /// alone, so a call with the system shared sees an exact answer).
    pub fn any_pending(&self) -> bool {
        self.pending_n.load(std::sync::atomic::Ordering::Acquire) > 0
    }

    pub fn locks(&self) -> &crate::lock::LockManager {
        &self.locks
    }

    /// The trees the system holds, for diagnostics (OliviaDB/oliviadb#472): its own store as
    /// `None`, then each store a database is mapped to, by its path.
    pub fn trees(&self) -> impl Iterator<Item = (Option<&str>, &Db)> {
        std::iter::once((None, &self.db)).chain(self.extra.iter().map(|(p, db)| (Some(p.as_str()), db)))
    }

    pub fn open(vfs: Arc<dyn Vfs>, dir: &str, opts: Options) -> Result<System> {
        System::open_with_clock(vfs, dir, opts, Arc::new(SystemClock))
    }

    pub fn open_with_clock(vfs: Arc<dyn Vfs>, dir: &str, mut opts: Options, clock: Arc<dyn Clock>) -> Result<System> {
        // Every store of a DL/I system leaves the record of its close (OliviaDB/oliviadb#960).
        opts.close_record = true;
        // All stores of a system share one node.
        if opts.node.is_none() {
            opts.node = Some(oliviadb_core::Node::new(opts.cache_bytes, 1024, usize::MAX));
        }
        let db = Db::open(vfs.clone(), dir, opts.clone(), clock.clone())?;
        let locks = crate::lock::LockManager::default();
        let pending_n = locks.pending_hint();
        let mut sys = System {
            db,
            dir: dir.to_string(),
            extra: vec![],
            mapping: HashMap::new(),
            vfs,
            opts,
            clock,
            dbds: HashMap::new(),
            psbs: HashMap::new(),
            aggregates: HashMap::new(),
            stores: HashMap::new(),
            placement_unchecked: false,
            resolver: None,
            dds: HashMap::new(),
            ds_form: HashMap::new(),
            randomizers: Registry::default(),
            index_exits: HashMap::new(),
            compression_only: Default::default(),
            locks,
            pending_n,
            lock_level: LockLevel::Record,
            online: false,
            dynamic_backout: false,
            unavailable: Default::default(),
            environment: Default::default(),
            snaps: Default::default(),
            notes: vec![],
            maxq_warned: Default::default(),
            ext: crate::ext::Extensions::default(),
            layout_registration: crate::registry::Registration::Allowed,
            call_layout_limit: crate::registry::MAX_DB_CALL_LAYOUTS,
            meta_stores: Default::default(),
            layout_tree: None,
            stats: crate::stats::SharedStats::new(),
            txn_seq: 0,
            doubt: vec![],
            groups: HashMap::new(),
            #[cfg(test)]
            crash_after: None,
        };
        sys.recover_store(0, false)?;
        if let Some(install) = crate::ext::PROCESS.get() {
            install(&mut sys);
        }
        Ok(sys)
    }

    /// Keep the data of database `dbd` (and of its secondary indexes) in the store at
    /// `path` instead of the system's directory: the host maps a step's database data
    /// sets this way. Must come before the database is first used.
    pub fn map_database(&mut self, dbd: &str, path: &str) -> Result<()> {
        if self.stores.contains_key(dbd) {
            return Err(Error::Invalid(format!("database {dbd} is already open in its store")));
        }
        // A damaged store is refused now, not at the first PSB that uses the database.
        Db::check_current(self.vfs.as_ref(), path)?;
        self.mapping.insert(dbd.to_string(), path.to_string());
        Ok(())
    }

    /// The trees of a point-in-time baseline taken while the system runs: every mapped store is
    /// opened (a database not used yet has its store opened now), then the system's own tree
    /// (ordinal 0) and the mapped stores in order. Returns the directories, the database name to
    /// ordinal map (as `oliviadb pitr` records it) and the trees.
    pub fn pitr_trees(&mut self) -> Result<PitrTrees<'_>> {
        let mut names: Vec<String> = self.mapping.keys().cloned().collect();
        names.sort();
        let mut maps = std::collections::BTreeMap::new();
        for n in names {
            let ix = self.db_index(&n)?;
            maps.insert(n, ix);
        }
        let mut dirs = vec![self.dir.clone()];
        dirs.extend(self.extra.iter().map(|(p, _)| p.clone()));
        let mut trees: Vec<&mut Db> = vec![&mut self.db];
        trees.extend(self.extra.iter_mut().map(|(_, d)| d));
        Ok((dirs, maps, trees))
    }

    /// Open any mapped store that already holds a store (`CURRENT` exists), without creating a
    /// new directory for an uninitialized mapping.
    pub(crate) fn open_existing_mapped_stores(&mut self) -> Result<()> {
        let mut mapped: Vec<(String, String)> = self.mapping.iter().map(|(d, p)| (d.clone(), p.clone())).collect();
        mapped.sort();
        for (dbd, path) in mapped {
            if self.vfs.exists(&format!("{path}/CURRENT")) {
                let _ = self.db_index(&dbd)?;
            }
        }
        Ok(())
    }

    /// The store index holding database `dbd` (opening its mapped store if needed).
    pub fn db_index(&mut self, dbd: &str) -> Result<usize> {
        let path = match self.mapping.get(dbd).cloned() {
            Some(p) => p,
            // Not mapped: a database related to a mapped one (logical relationship, logical
            // DBD source, secondary index) goes with it, so related data share a store.
            None => match self.related_mapping(dbd)? {
                Some(p) => {
                    self.mapping.insert(dbd.to_string(), p.clone());
                    p
                }
                None => return Ok(0),
            },
        };
        if let Some(i) = self.extra.iter().position(|(p, _)| *p == path) {
            return Ok(i + 1);
        }
        let db = Db::open(self.vfs.clone(), &path, self.opts.clone(), self.clock.clone())?;
        self.extra.push((path, db));
        let ix = self.extra.len();
        if let Err(e) = self.recover_store(ix, false) {
            // Not kept: a later call opens it again and recovers it before anyone reads it.
            self.extra.pop();
            return Err(e);
        }
        Ok(ix)
    }

    /// Commit units of work in several stores atomically (single node): each store gets
    /// its writes plus a marker holding the before-images of the keys it changes (synced),
    /// then the decision is written to the system store (synced); markers and decision
    /// are removed afterwards. A crash before the decision rolls every store back from its
    /// marker when it is next opened; after it, the markers are just removed.
    /// Commit one store's unit of work without syncing its log (group commit): the
    /// pending sync the host waits on before the program's locks are released.
    pub(crate) fn commit_unsynced(&mut self, ix: usize, ops: &Ops) -> Result<crate::gsync::PendingSync> {
        let upto = self.db_mut(ix).commit_unsynced(ops)?;
        let group = self.groups.entry(ix).or_default().clone();
        Ok(crate::gsync::PendingSync { group, ix, upto })
    }

    /// Log syncs the group commit of store `ix` made so far.
    pub fn group_syncs(&self, ix: usize) -> u64 {
        self.groups.get(&ix).map_or(0, |g| g.syncs())
    }

    pub fn commit_multi(&mut self, parts: Vec<(usize, Ops)>) -> Result<()> {
        if parts.len() == 1 {
            let (ix, ops) = parts.into_iter().next().unwrap();
            let db = self.db_mut(ix);
            let failed = db.write_failed();
            return match db.commit(&ops) {
                Ok(_) => Ok(()),
                Err(e) => Err(commit_error(db, failed, e)),
            };
        }
        self.txn_seq += 1;
        let txid = format!("{:016x}{:08x}", self.clock.now_millis(), self.txn_seq);
        // Tests: the durable writes so far, to stop at each step boundary.
        let mut _writes = 0usize;
        macro_rules! step {
            () => {
                _writes += 1;
                #[cfg(test)]
                if self.crash_after == Some(_writes) {
                    return Err(Error::Invalid("test crash".into()));
                }
            };
        }
        let marker = [&CATALOG_NS[..], b"xtx:", txid.as_bytes()].concat();
        let decision = [&CATALOG_NS[..], b"xdc:", txid.as_bytes()].concat();
        // Per prepared store: its before-images and the version before its prepare.
        let mut prepared: Vec<(usize, Vec<u8>, u64)> = vec![];
        // A recovery cut between phases must see all prepares before the decision,
        // even when separate clocks have consumed different logical counters.
        let mut after = self.db.last_ts();
        for (ix, ops) in &parts {
            let db = self.db_mut(*ix);
            let before = db.last_ts();
            let done = ops.iter().map(|(k, _)| Ok((k.clone(), db.get(k, u64::MAX)?))).collect::<Result<Vec<_>>>().and_then(|undo| {
                let u = encode_undo(&undo);
                let mut all = ops.clone();
                all.push((marker.clone(), Some(u.clone())));
                db.observe_version(after);
                Ok((db.commit(&all)?, u))
            });
            match done {
                Ok((ts, u)) => {
                    after = ts;
                    prepared.push((*ix, u, before));
                }
                Err(e) => {
                    let store = if *ix == 0 { &self.dir } else { &self.extra[*ix - 1].0 }.clone();
                    self.back_out(&marker, prepared);
                    return Err(match e {
                        Error::Engine(e) => Error::Engine(not_committed(&store, e)),
                        e => e,
                    });
                }
            }
            step!();
        }
        self.db.observe_version(after);
        let failed = self.db.write_failed();
        after = match self.db.commit(&[(decision.clone(), Some(b"c".to_vec()))]) {
            Ok(ts) => ts,
            Err(e) => {
                if self.db.write_failed() {
                    // Whether the decision is on disk is not known until the system's
                    // store is reopened: nothing of the unit is read until then.
                    for (ix, _, before) in prepared {
                        self.hold(ix, before);
                    }
                } else {
                    self.back_out(&marker, prepared);
                }
                let sync = self.db.frozen().is_some_and(|f| f.kind == oliviadb_core::FreezeKind::Sync);
                let e = match e {
                    e if !self.db.write_failed() => not_committed(&self.dir, e),
                    // The write of the decision itself failed: recovery settles the unit.
                    oliviadb_core::Error::Io(e) if !failed && !sync => oliviadb_core::Error::Io(std::io::Error::new(
                        e.kind(),
                        format!(
                            "{OUTCOME_UNKNOWN}: store {}: {e}; whether the unit of work was committed is settled when the store is reopened, read before you send it again",
                            self.dir
                        ),
                    )),
                    e => e,
                };
                return Err(commit_error(&self.db, failed, e));
            }
        };
        step!();
        // The unit of work is committed: what fails from here on is left to recovery, and
        // the decision stays for as long as a marker does.
        for (ix, ..) in &prepared {
            let db = self.db_mut(*ix);
            db.observe_version(after);
            match db.commit(&[(marker.clone(), None)]) {
                Ok(ts) => after = ts,
                Err(_) => return Ok(()),
            }
            step!();
        }
        self.db.observe_version(after);
        if self.db.commit(&[(decision, None)]).is_ok() {
            step!();
        }
        Ok(())
    }

    /// Undo the prepared stores of a unit of work that has no decision. A store that
    /// cannot be undone now (writes are frozen) keeps the unit unread until
    /// [`System::clear_freeze`] has undone it.
    fn back_out(&mut self, marker: &[u8], prepared: Vec<(usize, Vec<u8>, u64)>) {
        for (ix, undo, before) in prepared {
            if let Err(e) = self.undo(ix, marker, &undo, false) {
                self.hold(ix, before);
                if self.db.frozen().is_none() {
                    self.db.node().freeze(oliviadb_core::FreezeKind::Write, format!("a unit of work of several stores could not be undone: {e}"));
                }
            }
        }
    }

    fn hold(&mut self, ix: usize, version: u64) {
        self.db_mut(ix).set_read_ceiling(Some(version));
        self.doubt.push((ix, version));
    }

    fn undo(&mut self, ix: usize, marker: &[u8], undo: &[u8], repair: bool) -> Result<()> {
        let mut ops: Vec<(Vec<u8>, Option<Vec<u8>>)> = decode_undo(undo).ok_or_else(|| Error::Invalid("damaged transaction marker".into()))?;
        ops.push((marker.to_vec(), None));
        let db = self.db_mut(ix);
        if repair {
            db.commit_repair(&ops)?
        } else {
            db.commit(&ops)?
        };
        Ok(())
    }

    /// Whether a key of the unit prepared at version `prepared` was changed after it.
    fn written_since(&self, ix: usize, undo: &[u8], prepared: u64) -> Result<bool> {
        let db = self.db_at(ix);
        let mut it = db.iter(u64::MAX);
        for (k, _) in decode_undo(undo).ok_or_else(|| Error::Invalid("damaged transaction marker".into()))? {
            it.seek(&k)?;
            let changed = if it.valid() && it.key() == k.as_slice() { it.version() > prepared } else { db.get(&k, prepared)?.is_some() };
            if changed {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Finish multi-store commits interrupted by a crash in store `ix` (see
    /// [`System::commit_multi`]).
    /// `repair`: run while writes are frozen, before the freeze is lifted.
    fn recover_store(&mut self, ix: usize, repair: bool) -> Result<()> {
        let pre = [&CATALOG_NS[..], b"xtx:"].concat();
        let mut found = vec![];
        {
            let db = self.db_at(ix);
            let mut it = db.iter(u64::MAX);
            it.seek(&pre)?;
            while it.valid() && it.key().starts_with(&pre) {
                found.push((it.key().to_vec(), it.value().to_vec(), it.version()));
                it.next()?;
            }
        }
        for (k, u, prepared) in found {
            let txid = &k[pre.len()..];
            let decided = self.db.get(&[&CATALOG_NS[..], b"xdc:", txid].concat(), u64::MAX)?.is_some();
            if decided {
                let after = self.db.last_ts();
                let db = self.db_mut(ix);
                db.observe_version(after);
                let ops = [(k, None)];
                if repair {
                    db.commit_repair(&ops)?
                } else {
                    db.commit(&ops)?
                };
            } else if self.written_since(ix, &u, prepared)? {
                // Only a release that lifted a write freeze without recovering every store
                // leaves such a marker: the before-images are older than the data now.
                let kept = [&CATALOG_NS[..], STALE, txid].concat();
                let ops = [(kept, Some(u)), (k, None)];
                let db = self.db_mut(ix);
                if repair {
                    db.commit_repair(&ops)?
                } else {
                    db.commit(&ops)?
                };
                self.notes.push(format!("a unit of work of several stores was not backed out in store {ix}: its records were written again since (see check)"));
            } else {
                self.undo(ix, &k, &u, repair)?;
                self.notes.push(format!("rolled back an interrupted multi-store unit of work in store {ix}"));
            }
        }
        Ok(())
    }

    /// The mapping of the nearest mapped database related to `dbd` (breadth first over
    /// logical parents and children, logical DBD sources and index databases).
    fn related_mapping(&mut self, dbd: &str) -> Result<Option<String>> {
        if self.mapping.is_empty() {
            return Ok(None);
        }
        let mut seen = vec![dbd.to_string()];
        let mut queue = std::collections::VecDeque::from([dbd.to_string()]);
        while let Some(d) = queue.pop_front() {
            let Ok(def) = self.need_dbd(&d) else { continue };
            let mut rel: Vec<String> = vec![];
            for g in &def.segments {
                rel.extend(g.lparent.iter().map(|l| l.dbd.clone()));
                rel.extend(g.lchilds.iter().map(|l| l.1.clone()));
                rel.extend(g.source.iter().map(|x| x.dbd.clone()));
                rel.extend(g.xdflds.iter().map(|x| x.index_dbd.clone()));
            }
            // Mapped databases that point at this one count too.
            for (m, _) in self.mapping.clone() {
                if let Ok(md) = self.need_dbd(&m)
                    && md.segments.iter().any(|g| {
                        g.lparent.as_ref().is_some_and(|l| l.dbd == d)
                            || g.lchilds.iter().any(|l| l.1 == d)
                            || g.source.iter().any(|x| x.dbd == d)
                            || g.xdflds.iter().any(|x| x.index_dbd == d)
                    })
                {
                    rel.push(m);
                }
            }
            for r in rel {
                if r.is_empty() || seen.contains(&r) {
                    continue;
                }
                if let Some(p) = self.mapping.get(&r) {
                    return Ok(Some(p.clone()));
                }
                seen.push(r.clone());
                queue.push_back(r);
            }
        }
        Ok(None)
    }

    /// Open every configured mapping, including those not yet used by a program.
    pub fn open_mapped_stores(&mut self) -> Result<()> {
        let mut names: Vec<_> = self.mapping.keys().cloned().collect();
        names.sort_unstable();
        for name in names {
            self.db_index(&name)?;
        }
        Ok(())
    }

    /// Number of stores open (the default one and mapped ones).
    pub fn db_count(&self) -> usize {
        1 + self.extra.len()
    }

    /// Keep a SNAP call's record (the oldest goes beyond [`SNAPS_KEPT`]).
    pub fn record_snap(&mut self, s: Snap) {
        if self.snaps.len() >= SNAPS_KEPT {
            self.snaps.pop_front();
        }
        self.snaps.push_back(s);
    }

    /// The SNAP calls' records since the last time, oldest first.
    pub fn take_snaps(&mut self) -> Vec<Snap> {
        self.snaps.drain(..).collect()
    }

    pub fn db_at(&self, ix: usize) -> &Db {
        if ix == 0 { &self.db } else { &self.extra[ix - 1].1 }
    }

    pub fn db_mut(&mut self, ix: usize) -> &mut Db {
        if ix == 0 { &mut self.db } else { &mut self.extra[ix - 1].1 }
    }

    /// What a drop does for every store ([`Db::record_close`]), for a server that exits without
    /// dropping the system.
    pub fn record_close(&mut self) -> Result<()> {
        self.db.record_close()?;
        for (_, db) in &mut self.extra {
            db.record_close()?;
        }
        Ok(())
    }

    /// The system's wall clock now (milliseconds since the Unix epoch).
    pub fn now_millis(&self) -> u64 {
        self.clock.now_millis()
    }

    /// Supply definitions by name on demand (see [`Resolver`]).
    pub fn set_resolver(&mut self, r: Resolver) {
        self.resolver = Some(std::sync::Mutex::new(r));
    }

    /// Import a database description from DBDGEN source.
    pub fn define_dbd(&mut self, src: &str) -> Result<Arc<Dbd>> {
        let d = Arc::new(Dbd::parse(src)?.force_groups());
        warn_cut_lines("DBD", &d.name, src);
        self.stores.remove(&d.name);
        self.aggregates.remove(&d.name);
        self.dbds.insert(d.name.clone(), d.clone());
        Ok(d)
    }

    /// Define the databases and programs of a schema in the IR (aggregates imported from
    /// DBDGEN source, profiles from PSBGEN source; `crate::ir`): each aggregate's DBD is
    /// taken back from the IR ([`crate::ir::to_dbd`]) and its store's tree schema is built
    /// from the aggregate; each program profile gives its PSB ([`crate::ir::to_psb`]).
    /// Returns the DBD and PSB names defined.
    pub fn define_schema(&mut self, sc: &oliviadb_schema::Schema) -> Result<(Vec<String>, Vec<String>)> {
        let (mut dn, mut pn) = (vec![], vec![]);
        for a in &sc.aggregates {
            let d = Arc::new(crate::ir::to_dbd(a, &sc.indexes).map_err(|e| Error::Invalid(format!("aggregate {}: {e}", a.name)))?.force_groups());
            self.stores.remove(&d.name);
            self.aggregates.insert(d.name.clone(), Arc::new(a.clone()));
            dn.push(d.name.clone());
            self.dbds.insert(d.name.clone(), d);
        }
        for p in sc.profiles.iter().filter(|p| p.kind == oliviadb_schema::ir::PrincipalKind::Program) {
            let psb = Arc::new(crate::ir::to_psb(p).map_err(|e| Error::Invalid(format!("profile {}: {e}", p.name)))?);
            pn.push(psb.name.clone());
            self.psbs.insert(psb.name.clone(), psb);
        }
        Ok((dn, pn))
    }

    /// [`System::load_library`] through the schema IR: the directory's DBDGEN and PSBGEN
    /// sources are imported into the IR, written as `.olv` text, read back, and defined
    /// from that ([`System::define_schema`]).
    pub fn load_library_through_ir(&mut self, dir: &std::path::Path) -> Result<()> {
        let mut names: Vec<std::path::PathBuf> =
            std::fs::read_dir(dir).map_err(|e| Error::NotFound(format!("{}: {e}", dir.display())))?.filter_map(|e| e.ok().map(|e| e.path())).collect();
        names.sort();
        let (mut dbds, mut psbs) = (vec![], vec![]);
        for p in names {
            let ext = p.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase());
            let read = || std::fs::read_to_string(&p).map_err(|e| Error::NotFound(format!("{}: {e}", p.display())));
            match ext.as_deref() {
                Some("dbd") => {
                    let src = read()?;
                    let d = Dbd::parse(&src)?;
                    warn_cut_lines("DBD", &d.name, &src);
                    dbds.push(Arc::new(d));
                }
                Some("psb") => {
                    let src = read()?;
                    let p = Psb::parse(&src)?;
                    warn_cut_lines("PSB", &p.name, &src);
                    psbs.push(Arc::new(p));
                }
                _ => {}
            }
        }
        // A later definition of the same name replaces an earlier one, as load_library does.
        let last = |n: &str, all: &[String]| all.iter().rposition(|x| x == n);
        let dnames: Vec<String> = dbds.iter().map(|d| d.name.clone()).collect();
        let dbds: Vec<Arc<Dbd>> = dbds.iter().enumerate().filter(|(i, d)| last(&d.name, &dnames) == Some(*i)).map(|(_, d)| d.clone()).collect();
        let pnames: Vec<String> = psbs.iter().map(|p| p.name.clone()).collect();
        let psbs: Vec<Arc<Psb>> = psbs.iter().enumerate().filter(|(i, p)| last(&p.name, &pnames) == Some(*i)).map(|(_, p)| p.clone()).collect();
        let sc = crate::ir::library("library", 1, &dbds, &psbs);
        let text = oliviadb_schema::fmt::format(&sc);
        let back = oliviadb_schema::load(&text).map_err(|e| Error::Invalid(format!("{}: {}", dir.display(), oliviadb_schema::report("library.olv", &e))))?;
        self.define_schema(&back)?;
        Ok(())
    }

    /// Import a program specification from PSBGEN source.
    pub fn define_psb(&mut self, src: &str) -> Result<Arc<Psb>> {
        let p = Arc::new(Psb::parse(src)?);
        warn_cut_lines("PSB", &p.name, src);
        self.psbs.insert(p.name.clone(), p.clone());
        Ok(p)
    }

    /// Import every `*.dbd` and `*.psb` file of a directory (names are taken from the
    /// sources, not the file names).
    pub fn load_library(&mut self, dir: &std::path::Path) -> Result<()> {
        let mut names: Vec<std::path::PathBuf> =
            std::fs::read_dir(dir).map_err(|e| Error::NotFound(format!("{}: {e}", dir.display())))?.filter_map(|e| e.ok().map(|e| e.path())).collect();
        names.sort();
        for p in names {
            let ext = p.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase());
            let read = || std::fs::read_to_string(&p).map_err(|e| Error::NotFound(format!("{}: {e}", p.display())));
            match ext.as_deref() {
                Some("dbd") => {
                    self.define_dbd(&read()?)?;
                }
                Some("psb") => {
                    self.define_psb(&read()?)?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// A database description already imported.
    pub fn dbd(&self, name: &str) -> Option<Arc<Dbd>> {
        self.dbds.get(name).cloned()
    }

    pub fn psb(&self, name: &str) -> Option<Arc<Psb>> {
        self.psbs.get(name).cloned()
    }

    /// A database description, asking the resolver when it was not imported.
    pub fn need_dbd(&mut self, name: &str) -> Result<Arc<Dbd>> {
        if let Some(d) = self.dbds.get(name) {
            return Ok(d.clone());
        }
        if let Some(src) = self.resolver.as_mut().and_then(|r| (r.get_mut().unwrap_or_else(|e| e.into_inner()))(SourceKind::Dbd, name)) {
            let d = self.define_dbd(&src)?;
            if d.name == name {
                return Ok(d);
            }
            return Err(Error::Invalid(format!("the resolver gave DBD {} for {name}", d.name)));
        }
        Err(Error::NotFound(format!("DBD {name}")))
    }

    /// A program specification, asking the resolver when it was not imported.
    pub fn need_psb(&mut self, name: &str) -> Result<Arc<Psb>> {
        if let Some(p) = self.psbs.get(name) {
            return Ok(p.clone());
        }
        if let Some(src) = self.resolver.as_mut().and_then(|r| (r.get_mut().unwrap_or_else(|e| e.into_inner()))(SourceKind::Psb, name)) {
            let p = self.define_psb(&src)?;
            if p.name == name {
                return Ok(p);
            }
            return Err(Error::Invalid(format!("the resolver gave PSB {} for {name}", p.name)));
        }
        Err(Error::NotFound(format!("PSB {name}")))
    }

    /// The namespace registered under `name` in a store's catalog, assigned on first use.
    pub(crate) fn catalog_namespace(&mut self, ix: usize, name: &str, hash: u64) -> Result<u16> {
        self.namespace(ix, name, hash)
    }

    pub(crate) fn namespace(&mut self, ix: usize, name: &str, hash: u64) -> Result<u16> {
        let db = self.db_mut(ix);
        let mut ck = CATALOG_NS.to_vec();
        ck.extend_from_slice(name.as_bytes());
        if let Some(v) = db.get(&ck, u64::MAX)?
            && v.len() >= 2
        {
            return Ok(u16::from_be_bytes([v[0], v[1]]));
        }
        let mut nk = CATALOG_NS.to_vec();
        nk.extend_from_slice(b"next-ns");
        let next = match db.get(&nk, u64::MAX)? {
            Some(v) if v.len() >= 2 => u16::from_be_bytes([v[0], v[1]]),
            _ => 1,
        };
        // Namespaces are u16 path-key prefixes and 0 is the catalog: numbers run from 1 to
        // 65 534 (65 535 would leave no value for the counter), and the counter must never
        // wrap to 0 (docs/limits.md).
        if next == 0 || next == u16::MAX {
            return Err(Error::Invalid(format!("cannot register database {name}: this store's namespaces are exhausted ({} at most)", u16::MAX - 1)));
        }
        let mut val = next.to_be_bytes().to_vec();
        val.extend_from_slice(&hash.to_le_bytes());
        let mut t = Txn::latest();
        t.put(&ck, &val);
        t.put(&nk, &(next + 1).to_be_bytes());
        t.commit(db)?;
        Ok(next)
    }

    /// The stored database for a DBD: assigns its namespace (and those of its secondary
    /// indexes) on first use (persisted in the catalog of its store).
    pub fn store(&mut self, dbd: &str) -> Result<Arc<Store>> {
        self.store_as(dbd, dbd.to_string(), format!("dbd:{dbd}"))
    }

    /// The store of a sequential (HSAM, SHSAM) database held in data set `dataset`: each
    /// data set is its own copy of the database.
    pub fn sequential_store(&mut self, dbd: &str, dataset: &str) -> Result<Arc<Store>> {
        self.store_as(dbd, format!("{dbd}@{dataset}"), format!("seq:{dataset}"))
    }

    fn store_as(&mut self, dbd: &str, cache: String, nsname: String) -> Result<Arc<Store>> {
        if let Some(s) = self.stores.get(&cache) {
            return Ok(s.clone());
        }
        let d = self.need_dbd(dbd)?;
        self.require_extension(&d)?;
        let ix = self.db_index(dbd)?;
        // A store created from now on keeps version headers; one that exists keeps its format.
        let mk = [&CATALOG_NS[..], b"meta:", nsname.as_bytes()].concat();
        let nk = [&CATALOG_NS[..], nsname.as_bytes()].concat();
        let fresh = self.db_at(ix).get(&nk, u64::MAX)?.is_none();
        let ns = self.namespace(ix, &nsname, d.source_hash)?;
        let kk = [&CATALOG_NS[..], b"kchk:", &ns.to_be_bytes()].concat();
        if fresh {
            let mut t = Txn::latest();
            t.put(&mk, &[1]);
            t.put(&kk, &[1]);
            t.commit(self.db_mut(ix))?;
        }
        let meta = self.db_at(ix).get(&mk, u64::MAX)?.is_some();
        let keys_tracked = self.db_at(ix).get(&kk, u64::MAX)?.is_some();
        let part = if matches!(d.access, crate::dbd::Access::Phidam | crate::dbd::Access::Phdam) { self.partitions(dbd)? } else { None };
        let ir = self.aggregates.get(dbd).cloned();
        // Exit routines of segments, loaded when the database is opened (Exit Routines,
        // SC19-4217-02, "Segment edit/compression exit routines", "Loading the routine",
        // p.114; "Data Capture exit routine", p.60-61).
        for g in &d.segments {
            if let Some(c) = &g.comprtn
                && !self.compression_only.contains(c)
            {
                return Err(Error::Invalid(format!(
                    "DBD {dbd} SEGM {}: segment edit/compression routine {c} (COMPRTN=) is not supported; declare it compression-only if it only compresses (docs/limits.md)",
                    g.name
                )));
            }
            if let Some(x) = g.exits.iter().find(|x| *x != "*") {
                return Err(Error::Invalid(format!(
                    "DBD {dbd} SEGM {}: Data Capture exit routine {x} (EXIT=) is not supported; EXIT=* (logging only) is (docs/limits.md)",
                    g.name
                )));
            }
        }
        let mut st = Store::new_from(d.clone(), ns, &self.randomizers, part, ir.as_deref()).map_err(Error::Invalid)?;
        st.db_ix = ix;
        st.meta = meta;
        st.keys_tracked = keys_tracked;
        self.install_groups(&mut st, ix, &nsname)?;
        // Before any index or logical relationship reads it: the stored ranges, not the DBD's.
        if let Some(v) = self.db_at(ix).get(&key_order_key(&nsname), u64::MAX)? {
            let order = crate::keyorder::KeyOrder::from_bytes(&d, &v).map_err(Error::Invalid)?;
            // A copy made without the note (a restore from a baseline taken before the option
            // was set) gets it back.
            if !self.vfs.only_reads() {
                self.db_mut(ix).mark_ebcdic_key_order()?;
            }
            let _ = st.order.set(order);
        }
        // Roots that another module placed are not found by their keys, and new ones would go
        // where the writing module does not look: the database is not opened.
        if !self.placement_unchecked
            && let Some(why) = self.wrong_placement(&st, u64::MAX, crate::check::PLACEMENT_SAMPLE)?
        {
            return Err(Error::Invalid(format!(
                "database {dbd}: {why}; the database is not opened and nothing was written: register the module that wrote it (--randomizer NAME=LIB, OLIVIADB_DLI_RANDOMIZERS, \"randomizers\" of the dli section, or the library's callback) or restore the DBD's RMNAME= parameters"
            )));
        }
        for (si, seg) in d.segments.iter().enumerate() {
            for x in &seg.xdflds {
                let ins = self.namespace(ix, &format!("idx:{}:{}:{}", dbd, x.index_dbd, x.name), d.source_hash)?;
                let mut sx = crate::index::SecIndex::new(&d, si, x, ins).map_err(Error::Invalid)?;
                sx.db_ix = ix;
                // The routine is loaded when the database is opened (Exit Routines,
                // SC19-4217-02, "Secondary Index Database Maintenance exit routine", "Loading
                // the routine", p.108); without it the database is not opened.
                if let Some(n) = &x.extrtn {
                    let e = self
                        .index_exits
                        .get(&n.to_ascii_uppercase())
                        .ok_or_else(|| Error::Invalid(format!("DBD {dbd} XDFLD {}: index maintenance exit routine {n} (EXTRTN=) is not registered", x.name)))?;
                    sx.exit = Some(crate::index::ExitRef(n.to_ascii_uppercase(), e.clone()));
                }
                st.indexes.push(Arc::new(sx));
            }
        }
        if d.segments.iter().any(|g| g.ssptr > 0) {
            st.ssp_ns = Some(self.namespace(ix, &format!("ssp:{dbd}"), d.source_hash)?);
        }
        // Logical relationships: the parent-to-child entries live in the logical child's
        // store; the logical parent may be in another store (a unit of work that changes both
        // commits across stores: spec storage-format.md, "Units of work across trees").
        let mut lp_dbds = vec![];
        for (si, seg) in d.segments.iter().enumerate() {
            if let Some(lp) = &seg.lparent {
                let pd = self.need_dbd(&lp.dbd)?;
                let ps = pd.segment(&lp.seg).ok_or_else(|| Error::Invalid(format!("{dbd}.{}: logical parent {} not in {}", seg.name, lp.seg, lp.dbd)))?;
                let lpck_len = pd.path(ps).iter().map(|&x| pd.segments[x].key_len()).sum();
                let lns = self.namespace(ix, &format!("lcx:{dbd}:{}", seg.name), d.source_hash)?;
                let pair = pd.segments[ps].pairs.iter().find(|(c, cd, _)| *c == seg.name && *cd == dbd).and_then(|(_, _, p)| {
                    let pi = pd.segment(p)?;
                    Some(if pd.segments[pi].lparent.is_some() { crate::store::Pair::Physical { seg: pi } } else { crate::store::Pair::Virtual { seg: pi } })
                });
                st.lc_links[si] = Some(crate::store::LcLink { lp_dbd: lp.dbd.clone(), lp_seg: lp.seg.clone(), lpck_len, ns: lns, ns_ix: ix, pair });
                if lp.dbd != dbd {
                    lp_dbds.push(lp.dbd.clone());
                }
            }
            for (lc, lcdbd, index) in &seg.lchilds {
                if index.is_some() {
                    continue;
                }
                let Ok(cd) = self.need_dbd(lcdbd) else { continue };
                // A secondary index's LCHILD names an index DBD: not a logical child.
                let Some(cs) = cd.segment(lc) else { continue };
                let cseg = &cd.segments[cs];
                if cseg.lparent.as_ref().is_none_or(|l| l.seg != seg.name || l.dbd != dbd) {
                    continue;
                }
                let cix = self.db_index(lcdbd)?;
                let lns = self.namespace(cix, &format!("lcx:{lcdbd}:{lc}"), cd.source_hash)?;
                st.lp_links[si].push(crate::store::LpLink { lc_dbd: lcdbd.clone(), lc_seg: lc.clone(), ns: lns, ns_ix: cix, delete_rule: cseg.lrules[1] });
            }
        }
        if st.lc_links.iter().any(|l| l.is_some()) || st.lp_links.iter().any(|l| !l.is_empty()) {
            st.ghost_ns = Some(self.namespace(ix, &format!("ghost:{dbd}"), d.source_hash)?);
        }
        let s = Arc::new(st);
        self.stores.insert(cache, s.clone());
        if s.meta {
            self.meta_stores.write().unwrap().insert((s.db_ix, s.prefix()), s.clone());
        }
        for o in lp_dbds {
            self.store(&o)?;
        }
        Ok(s)
    }

    /// Keep the keys of database `dbd` in EBCDIC order while its programs read and write ASCII
    /// (docs/mainframe/target.md, "Key order"). Only on a database that holds no segment; the
    /// character positions of the DBD's `FIELD` statements are stored with the database and
    /// are authoritative from then on. Saying it again with the same positions changes
    /// nothing. There is no way back: a change goes through unload and load into an empty
    /// database.
    pub fn keep_ebcdic_order(&mut self, dbd: &str) -> Result<crate::keyorder::Report> {
        let d = self.need_dbd(dbd)?;
        if let Some(why) = crate::keyorder::unsupported(&d) {
            return Err(Error::Invalid(why));
        }
        let st = self.store(dbd)?;
        let order = crate::keyorder::KeyOrder::from_dbd(&d);
        let report = order.report(&d);
        if let Some(have) = st.order.get() {
            let diff = order.differences(&d, have, ("the library DBD", "the database"));
            if *have == order {
                return Ok(report);
            }
            let diff = if diff.is_empty() { "other fields".to_string() } else { diff.join("; ") };
            return Err(Error::Invalid(format!(
                "{dbd} keeps EBCDIC key order with other character positions ({diff}); a change goes through unload and load into an empty database"
            )));
        }
        if self.holds_segments(&st)? {
            return Err(Error::Invalid(format!(
                "{dbd} holds data with keys in byte order: EBCDIC key order is chosen on an empty database, before its first record; unload, then load into an empty database"
            )));
        }
        for (_, e) in self.layouts(u64::MAX)? {
            if e.layout.dbd().is_none_or(|n| n == dbd) {
                crate::keyorder::check_layout(&d, &order, &e.layout).map_err(Error::Invalid)?;
            }
        }
        // The note first: a version that does not know the option refuses the store from here.
        self.db_mut(st.db_ix).mark_ebcdic_key_order()?;
        let mut t = Txn::latest();
        t.put(&key_order_key(&format!("dbd:{dbd}")), &order.to_bytes(&d));
        t.commit(self.db_mut(st.db_ix))?;
        let _ = st.order.set(order);
        Ok(report)
    }

    /// Whether the database of `dbd` keeps EBCDIC key order.
    pub fn keeps_ebcdic_order(&mut self, dbd: &str) -> Result<bool> {
        Ok(self.store(dbd)?.order.get().is_some())
    }

    /// The databases that keep EBCDIC key order, read from the stores' catalogs (no database
    /// is opened for it).
    pub fn ebcdic_key_order_databases(&self) -> Result<Vec<String>> {
        let mut out = vec![];
        for name in self.dbds.keys() {
            let key = key_order_key(&format!("dbd:{name}"));
            for ix in 0..self.db_count() {
                if self.db_at(ix).get(&key, u64::MAX)?.is_some() {
                    out.push(name.clone());
                    break;
                }
            }
        }
        out.sort();
        Ok(out)
    }

    /// Data set groups: each secondary group of the DBD is stored under a namespace of its
    /// own, the tree is told how to route the keys, and the layout is kept in the catalog: a
    /// database that holds data keeps the layout it was loaded with (regroup it by unload and
    /// reload, `docs/storage-layout.md`).
    fn install_groups(&mut self, st: &mut Store, ix: usize, nsname: &str) -> Result<()> {
        let d = st.dbd.clone();
        let layout: Vec<u8> = d.segments.iter().map(|s| s.group as u8).collect();
        let lk = [&CATALOG_NS[..], b"layout:", nsname.as_bytes()].concat();
        let stored = self.db_at(ix).get(&lk, u64::MAX)?;
        let has_groups = layout.iter().any(|&g| g > 0);
        if stored.is_none() && !has_groups {
            return Ok(());
        }
        let was = stored.clone().unwrap_or_else(|| vec![0; layout.len()]);
        let ns_of = |sys: &mut System, g: usize| sys.namespace(ix, &format!("grp:{nsname}:{g}"), d.source_hash);
        if was != layout {
            let top = was.iter().copied().max().unwrap_or(0) as usize;
            let mut spaces = vec![st.ns];
            for g in 1..=top {
                spaces.push(ns_of(self, g)?);
            }
            for ns in spaces {
                let mut it = self.db_at(ix).iter(u64::MAX);
                it.seek(&ns.to_be_bytes())?;
                if it.valid() && it.key().starts_with(&ns.to_be_bytes()) {
                    return Err(Error::Invalid(format!(
                        "DBD {}: its data set groups changed (loaded with {:?}, declared {:?} per segment type) and the database holds data; regroup it by export and import (docs/storage-layout.md)",
                        d.name, was, layout
                    )));
                }
            }
            let mut t = Txn::latest();
            t.put(&lk, &layout);
            t.commit(self.db_mut(ix))?;
        } else if stored.is_none() {
            let mut t = Txn::latest();
            t.put(&lk, &layout);
            t.commit(self.db_mut(ix))?;
        }
        if !has_groups {
            return Ok(());
        }
        let top = layout.iter().copied().max().unwrap_or(0) as usize;
        let mut gns = vec![];
        for g in 1..=top {
            gns.push(ns_of(self, g)?);
        }
        let seg_group = layout.clone();
        let schema = st.schema.clone();
        let classify = move |key: &[u8]| -> u8 {
            let mut comps = vec![];
            if key.len() < 2 || oliviadb_core::pathkey::split(&schema, &key[2..], &mut comps).is_err() {
                return 0;
            }
            comps.last().and_then(|c| seg_group.get(c.ty)).copied().unwrap_or(0)
        };
        st.group_ns = gns.clone();
        self.db_at(ix).set_group_route(st.ns, Arc::new(oliviadb_core::route::GroupRoute::new(Arc::new(classify), gns)));
        Ok(())
    }

    /// The value codec of store tree `ix` for a writer (a program name, for its layout
    /// bindings): every store of `ix` that keeps version headers (also those opened later),
    /// each segment type of those opened now with the layout this writer records (binding,
    /// else default, else none).
    pub(crate) fn meta_codec(&mut self, ix: usize, program: Option<&str>) -> Result<Option<Arc<crate::meta::MetaCodec>>> {
        let stores: Vec<Arc<Store>> = self.stores.values().filter(|s| s.db_ix == ix && s.meta).cloned().collect();
        let mut c = crate::meta::MetaCodec::new(program.map(String::from), ix, self.meta_stores.clone());
        for st in stores {
            let mut ls = vec![];
            for seg in &st.dbd.segments {
                ls.push(self.writer_layout(program, &st.dbd.name, &seg.name)?);
            }
            c.add(&st, ls);
        }
        Ok(Some(Arc::new(c)))
    }

    /// A transaction on store `ix` that reads and writes segment data (version headers
    /// handled; written with the node types' default layouts).
    pub(crate) fn data_txn(&mut self, ix: usize) -> Result<Txn> {
        let c = self.meta_codec(ix, None)?;
        Ok(Txn::latest().with_codec(c.map(|c| c as Arc<dyn oliviadb_core::meta::ValueCodec>)))
    }

    /// Wrap segment data with the default layout header when the store keeps version headers.
    pub fn wrap_segment_data(&mut self, store: &Store, seg: usize, data: &[u8]) -> Result<Vec<u8>> {
        if !store.meta {
            return Ok(data.to_vec());
        }
        let layout = self.writer_layout(None, &store.dbd.name, &store.dbd.segments[seg].name)?;
        Ok(oliviadb_core::meta::Meta { layout, variant: None }.wrap(data))
    }

    /// A store already opened (no catalog change).
    pub fn cached_store(&self, dbd: &str) -> Option<Arc<Store>> {
        self.stores.get(dbd).cloned()
    }

    /// The key of a logical parent from its concatenated key (its store must be open).
    /// The store of a database already opened (logically related databases are opened
    /// together).
    pub(crate) fn opened(&self, dbd: &str) -> Option<Arc<Store>> {
        self.stores.get(dbd).cloned()
    }

    pub fn lp_key(&self, dbd: &str, seg: &str, ckey: &[u8]) -> Option<Vec<u8>> {
        let st = self.stores.get(dbd)?;
        st.key_from_ckey(st.dbd.segment(seg)?, ckey).ok()
    }

    /// Schedule a program with a PSB (the analogue of a batch DL/I region start).
    pub fn schedule(&mut self, psb: &str, rt: Runtime) -> Result<Program> {
        let p = self.need_psb(psb)?;
        self.stats.scheduled(&p.name);
        Program::new(self, p, rt)
    }

    /// Schedule a program under a PSB given here rather than one of the library (a PSB
    /// narrowed by the program's access profile, [`crate::enforce`]); counted under its
    /// name.
    pub fn schedule_psb(&mut self, psb: Arc<Psb>, rt: Runtime) -> Result<Program> {
        self.stats.scheduled(&psb.name);
        Program::new(self, psb, rt)
    }

    /// Schedule a read-only program that sees the databases as they were at `version`
    /// (an OliviaDB commit version, for instance from [`System::version_at`]). Its calls take
    /// no locks; updates get AM. The version must not be older than what the stores still
    /// keep (their garbage collection watermark).
    pub fn schedule_at(&mut self, psb: &str, rt: Runtime, version: u64) -> Result<Program> {
        for ix in 0..self.db_count() {
            let wm = self.db_at(ix).gc_watermark();
            if version < wm {
                return Err(Error::Invalid(format!("version {version} is older than the versions kept ({wm})")));
            }
        }
        let p = self.need_psb(psb)?;
        let mut prog = Program::new(self, p, rt)?;
        prog.set_snapshot(version);
        Ok(prog)
    }

    /// Keep the versions from `version` on for reads at a version (an "as of" window):
    /// older versions may be dropped by compaction. Never moves back.
    pub fn retain_versions_from(&mut self, version: u64) -> Result<()> {
        for ix in 0..self.db_count() {
            self.db_mut(ix).set_gc_watermark(version)?;
        }
        // The change journal goes with the versions: a change older than the window has
        // no "before" to read any more.
        self.trim_change_journal(version)
    }

    /// The write freeze of the system's node (all its stores share one): set after a
    /// failed write or sync, or a block that failed its checksum (docs/operations.md).
    pub fn frozen(&self) -> Option<oliviadb_core::Freeze> {
        self.db.frozen()
    }

    /// The operator's command after checking the storage: reopen every store whose own
    /// write failed (as after a restart: an interrupted commit's tail is recovered or
    /// dropped like a crash's), complete or undo the interrupted multi-store units of work
    /// in all open stores, then lift the node's freeze. Returns the freeze that was in
    /// force. On any error the freeze stays, what was unread stays unread, and the error
    /// is returned.
    /// Whether a commit whose outcome is unknown may be pending: what is read of the
    /// system's store now need not be what a restart shows.
    pub fn outcome_in_doubt(&self) -> bool {
        !self.doubt.is_empty() || (self.db.write_failed() && self.db.frozen().is_some_and(|f| f.kind == oliviadb_core::FreezeKind::Sync))
    }

    pub fn clear_freeze(&mut self) -> Result<Option<oliviadb_core::Freeze>> {
        for ix in 0..self.db_count() {
            self.db_mut(ix).set_read_ceiling(None);
        }
        if let Err(e) = self.repair() {
            for (ix, version) in self.doubt.clone() {
                self.db_mut(ix).set_read_ceiling(Some(version));
            }
            return Err(e);
        }
        self.doubt.clear();
        Ok(self.db.node().clear_freeze())
    }

    fn repair(&mut self) -> Result<()> {
        // All reopened first: whether a unit was decided is read from the system's store.
        for ix in 0..self.db_count() {
            if self.db_at(ix).write_failed() {
                self.db_mut(ix).reopen()?;
            }
        }
        for ix in 0..self.db_count() {
            self.recover_store(ix, true)?;
        }
        Ok(())
    }

    /// Things the system had to do differently from what the definitions asked for.
    /// Register an index maintenance exit routine under the name XDFLD EXTRTN= uses.
    pub fn register_index_exit(&mut self, name: &str, exit: Arc<dyn crate::index::IndexExit>) {
        self.index_exits.insert(name.to_ascii_uppercase(), exit);
    }

    /// Declare a segment edit/compression routine (SEGM COMPRTN=) as compression only: its
    /// segments are stored as programs see them.
    pub fn declare_compression_only(&mut self, name: &str) {
        self.compression_only.insert(name.to_ascii_uppercase());
    }

    pub fn notes(&self) -> &[String] {
        &self.notes
    }
}

/// Lock granularity of program isolation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockLevel {
    /// The database record (root and all its dependents): IMS program isolation.
    Record,
    /// The segment, with share locks on its ancestors: readers and writers of different
    /// dependents of one record run concurrently; deleting a segment waits for readers
    /// below it.
    Segment,
}

/// A batch of writes: (key, value or `None` for a delete).
pub type Ops = Vec<(Vec<u8>, Option<Vec<u8>>)>;

fn encode_undo(u: &[(Vec<u8>, Option<Vec<u8>>)]) -> Vec<u8> {
    let mut b = (u.len() as u32).to_be_bytes().to_vec();
    for (k, v) in u {
        b.extend_from_slice(&(k.len() as u32).to_be_bytes());
        b.extend_from_slice(k);
        match v {
            Some(v) => {
                b.push(1);
                b.extend_from_slice(&(v.len() as u32).to_be_bytes());
                b.extend_from_slice(v);
            }
            None => b.push(0),
        }
    }
    b
}

pub(crate) fn decode_undo(b: &[u8]) -> Option<Ops> {
    let mut p = 0;
    let u32_at = |p: &mut usize| -> Option<usize> {
        let v = u32::from_be_bytes(b.get(*p..*p + 4)?.try_into().ok()?) as usize;
        *p += 4;
        Some(v)
    };
    let n = u32_at(&mut p)?;
    // An entry takes at least 5 bytes: a damaged count does not decide how much is allocated.
    let mut out = Vec::with_capacity(n.min(b.len() / 5));
    for _ in 0..n {
        let kl = u32_at(&mut p)?;
        let k = b.get(p..p + kl)?.to_vec();
        p += kl;
        let has = *b.get(p)?;
        p += 1;
        let v = if has == 1 {
            let vl = u32_at(&mut p)?;
            let v = b.get(p..p + vl)?.to_vec();
            p += vl;
            Some(v)
        } else {
            None
        };
        out.push((k, v));
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ebcdic::Charset;
    use oliviadb_core::sim::SimVfs;

    fn open(vfs: &Arc<SimVfs>) -> System {
        let v: Arc<dyn Vfs> = vfs.clone();
        System::open(v, "sys", Options::tiny()).unwrap()
    }

    #[test]
    fn namespace_counter_refuses_when_exhausted() {
        // Before: the counter was incremented unchecked and wrapped to 0, the catalog's
        // own namespace.
        let vfs = SimVfs::new(12);
        let mut s = open(&vfs);
        let next = [&CATALOG_NS[..], b"next-ns"].concat();
        s.db.commit(&[(next, Some((u16::MAX - 1).to_be_bytes().to_vec()))]).unwrap();
        assert_eq!(s.namespace(0, "LAST", 1).unwrap(), u16::MAX - 1);
        let e = s.namespace(0, "ONEMORE", 2).unwrap_err().to_string();
        assert!(e.contains("exhausted") && e.contains("ONEMORE"), "{e}");
        // Nothing was registered for the refused name, and the existing one is kept.
        assert_eq!(s.namespace(0, "LAST", 1).unwrap(), u16::MAX - 1);
        assert!(s.namespace(0, "ONEMORE", 2).is_err());
    }

    /// A crash after each durable write of a multi-store commit (spec storage-format.md,
    /// "Units of work across trees": steps 1-4), then the stores opened again: before the
    /// decision every store has its old values, from the decision on every store has the
    /// new ones, and no marker is left either way.
    #[test]
    fn multi_store_commit_crash_at_every_step() {
        // Parts: the system store, A and B: 3 prepares, the decision, 3 marker removals, the
        // decision's removal.
        let total = 3 + 1 + 3 + 1;
        // `total`: no crash (the commit completes).
        for crash in 1..=total {
            let vfs = SimVfs::new(40 + crash as u64);
            let mut s = open(&vfs);
            s.mapping.insert("A".into(), "storeA".into());
            s.mapping.insert("B".into(), "storeB".into());
            let (a, b) = (s.db_index("A").unwrap(), s.db_index("B").unwrap());
            for ix in [0, a, b] {
                s.db_mut(ix).commit(&[(b"k".to_vec(), Some(b"old".to_vec()))]).unwrap();
            }
            s.crash_after = (crash < total).then_some(crash);
            let parts = [0, a, b].iter().map(|&ix| (ix, vec![(b"k".to_vec(), Some(b"new".to_vec())), (b"n".to_vec(), Some(b"1".to_vec()))])).collect();
            let r = s.commit_multi(parts);
            assert_eq!(r.is_err(), crash < total, "crash after write {crash}");
            drop(s);
            let mut s = open(&vfs);
            s.mapping.insert("A".into(), "storeA".into());
            s.mapping.insert("B".into(), "storeB".into());
            let (a, b) = (s.db_index("A").unwrap(), s.db_index("B").unwrap());
            let decided = crash >= 4;
            for ix in [0, a, b] {
                let db = s.db_at(ix);
                let want: &[u8] = if decided { b"new" } else { b"old" };
                assert_eq!(db.get(b"k", u64::MAX).unwrap().as_deref(), Some(want), "crash {crash}, store {ix}");
                assert_eq!(db.get(b"n", u64::MAX).unwrap().is_some(), decided, "crash {crash}, store {ix}");
                let pre = [&CATALOG_NS[..], b"xtx:"].concat();
                let mut it = db.iter(u64::MAX);
                it.seek(&pre).unwrap();
                assert!(!(it.valid() && it.key().starts_with(&pre)), "crash {crash}: a marker left in store {ix}");
            }
        }
    }

    /// A marker left behind by a release that lifted a freeze without recovering every
    /// store: what was written after its unit is newer than its before-images, which
    /// therefore are not put back, and `check` reports the unit.
    #[test]
    fn recovery_keeps_what_was_written_after_the_unit() {
        let vfs = SimVfs::new(77);
        let mut s = open(&vfs);
        s.mapping.insert("A".into(), "storeA".into());
        s.mapping.insert("B".into(), "storeB".into());
        let (a, b) = (s.db_index("A").unwrap(), s.db_index("B").unwrap());
        for ix in [0, a, b] {
            s.db_mut(ix).commit(&[(b"k".to_vec(), Some(b"old".to_vec()))]).unwrap();
        }
        // All three prepared, no decision.
        s.crash_after = Some(3);
        let parts = [0, a, b].iter().map(|&ix| (ix, vec![(b"k".to_vec(), Some(b"new".to_vec()))])).collect();
        assert!(s.commit_multi(parts).is_err());
        // Store 0 is written again, A's record is deleted, B is left as the unit wrote it.
        s.db_mut(0).commit(&[(b"k".to_vec(), Some(b"later".to_vec()))]).unwrap();
        s.db_mut(a).commit(&[(b"k".to_vec(), None)]).unwrap();
        drop(s);
        for round in 0..2 {
            let mut s = open(&vfs);
            s.mapping.insert("A".into(), "storeA".into());
            s.mapping.insert("B".into(), "storeB".into());
            let (a, b) = (s.db_index("A").unwrap(), s.db_index("B").unwrap());
            let get = |s: &System, ix| s.db_at(ix).get(b"k", u64::MAX).unwrap();
            assert_eq!(get(&s, 0).as_deref(), Some(&b"later"[..]), "open {round}");
            assert_eq!(get(&s, a), None, "open {round}");
            assert_eq!(get(&s, b).as_deref(), Some(&b"old"[..]), "open {round}");
            let found = s.check(u64::MAX, Charset::Ascii).unwrap().findings;
            let stale: Vec<usize> = found.iter().filter(|f| f.code == "unit-not-backed-out").map(|f| f.store).collect();
            assert_eq!(stale, [0, a], "open {round}: {found:?}");
        }
    }

    /// OliviaDB/oliviadb#1042: a `unit-not-backed-out` finding names the database(s), record
    /// count and stores of the unit (and `database` in JSON is not null).
    #[test]
    fn unit_not_backed_out_finding_names_databases_stores_and_records() {
        let vfs = SimVfs::new(78);
        let dbd = |name: &str| {
            format!(
                "         DBD   NAME={name},ACCESS=(HIDAM,VSAM)\n         SEGM  NAME=ITEM,PARENT=0,BYTES=12\n         FIELD NAME=(ID,SEQ,U),BYTES=4,START=1\n"
            )
        };
        let mut s = open(&vfs);
        s.define_dbd(&dbd("STOCKDB")).unwrap();
        s.define_dbd(&dbd("STOCK2DB")).unwrap();
        s.mapping.insert("STOCK2DB".into(), "store2".into());
        let ns0 = s.store("STOCKDB").unwrap().ns;
        let ix1 = s.db_index("STOCK2DB").unwrap();
        let ns1 = s.store("STOCK2DB").unwrap().ns;
        let k0 = [ns0.to_be_bytes().as_slice(), b"I001"].concat();
        let k1 = [ns1.to_be_bytes().as_slice(), b"I001"].concat();
        s.db_mut(0).commit(&[(k0.clone(), Some(b"I001OLD     ".to_vec()))]).unwrap();
        s.db_mut(ix1).commit(&[(k1.clone(), Some(b"I001OLD     ".to_vec()))]).unwrap();
        // Both stores prepared, no decision.
        s.crash_after = Some(2);
        assert!(
            s.commit_multi(vec![(0, vec![(k0.clone(), Some(b"I001NEW     ".to_vec()))]), (ix1, vec![(k1.clone(), Some(b"I001NEW     ".to_vec()))])]).is_err()
        );
        // Later write on store 0 only.
        s.db_mut(0).commit(&[(k0.clone(), Some(b"I001LATER   ".to_vec()))]).unwrap();
        drop(s);

        let mut s = open(&vfs);
        s.define_dbd(&dbd("STOCKDB")).unwrap();
        s.define_dbd(&dbd("STOCK2DB")).unwrap();
        s.mapping.insert("STOCK2DB".into(), "store2".into());
        let _ = s.db_index("STOCK2DB").unwrap();
        let rep = s.check(u64::MAX, Charset::Ascii).unwrap();
        let f = rep.findings.iter().find(|f| f.code == "unit-not-backed-out").expect("unit-not-backed-out finding");
        assert_eq!(f.database.as_deref(), Some("STOCKDB"), "{f:?}");
        assert!(f.message.contains("STOCKDB") && f.message.contains("1 record") && f.message.contains("store2") && f.message.contains("STOCK2DB"), "{f:?}");
        let json = rep.to_json().canonical();
        assert!(json.contains(r#""database":"STOCKDB""#), "{json}");
        let warnings = crate::check::stale_unit_warnings(&mut s);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(
            warnings[0].contains("unit-not-backed-out")
                && warnings[0].contains("STOCKDB")
                && warnings[0].contains("1 record")
                && warnings[0].contains("store2")
                && warnings[0].contains("STOCK2DB"),
            "{warnings:?}"
        );
    }

    /// What the caller is told must still be true after a restart: a commit that returned
    /// is there, a refused one is not, unless the refusal says the outcome is unknown.
    #[test]
    fn a_refusal_that_a_restart_could_turn_round_says_so() {
        for (stores, lost) in [(1, false), (1, true), (3, false), (3, true)] {
            for fail_at in 0.. {
                let vfs = SimVfs::new(2000 + fail_at);
                let mut s = open(&vfs);
                s.mapping.insert("A".into(), "storeA".into());
                s.mapping.insert("B".into(), "storeB".into());
                let (a, b) = (s.db_index("A").unwrap(), s.db_index("B").unwrap());
                let ixs = &[a, b, 0][..stores];
                for &ix in ixs {
                    s.db_mut(ix).commit(&[(b"k".to_vec(), Some(b"old".to_vec()))]).unwrap();
                }
                vfs.power_off_after(Some(fail_at));
                let parts = ixs.iter().map(|&ix| (ix, vec![(b"k".to_vec(), Some(b"new".to_vec()))])).collect();
                let answer = s.commit_multi(parts);
                drop(s);
                vfs.power_off_after(None);
                if lost {
                    vfs.crash();
                }
                let mut s = open(&vfs);
                s.mapping.insert("A".into(), "storeA".into());
                s.mapping.insert("B".into(), "storeB".into());
                let (a, b) = (s.db_index("A").unwrap(), s.db_index("B").unwrap());
                let got: Vec<bool> = [a, b, 0][..stores].iter().map(|&ix| s.db_at(ix).get(b"k", u64::MAX).unwrap().unwrap() == b"new").collect();
                let at = format!("{stores} stores, lost {lost}, fail at {fail_at}: {answer:?} then {got:?}");
                assert!(got.iter().all(|&n| n == got[0]), "{at}");
                match &answer {
                    Ok(()) => assert!(got[0], "{at}"),
                    Err(e) if e.to_string().contains("outcome unknown") => {}
                    Err(_) => assert!(!got[0], "{at}"),
                }
                if fail_at > 40 {
                    assert!(answer.is_ok(), "{at}");
                    break;
                }
            }
        }
    }

    /// A transfer between three stores (50 each, 150 in all) with the disk failing at each
    /// changing operation in turn, then repaired and unfrozen: nobody may read half of the
    /// transfer, before or after the unfreeze, and what is written after the unfreeze
    /// stays after a restart. `again`: the disk fails once more during the unfreeze.
    fn transfer_with_a_failing_disk(again: Option<u64>) {
        for fail_at in 0.. {
            let vfs = SimVfs::new(900 + fail_at);
            let mut s = open(&vfs);
            s.mapping.insert("A".into(), "storeA".into());
            s.mapping.insert("B".into(), "storeB".into());
            let (a, b) = (s.db_index("A").unwrap(), s.db_index("B").unwrap());
            for ix in [a, b, 0] {
                s.db_mut(ix).commit(&[(b"bal".to_vec(), Some(vec![50]))]).unwrap();
            }
            let balances = |s: &System| [a, b, 0].map(|ix| s.db_at(ix).get(b"bal", u64::MAX).unwrap().unwrap()[0]);
            let scanned = |s: &System| {
                [a, b, 0].map(|ix| {
                    let mut it = s.db_at(ix).iter(u64::MAX);
                    it.seek(b"bal").unwrap();
                    it.value()[0]
                })
            };
            let whole = |v: [u8; 3]| v == [50, 50, 50] || v == [20, 60, 70];
            vfs.power_off_after(Some(fail_at));
            let parts = [(a, 20u8), (b, 60), (0, 70)].map(|(ix, v)| (ix, vec![(b"bal".to_vec(), Some(vec![v]))])).to_vec();
            let done = s.commit_multi(parts).is_ok();
            vfs.power_off_after(None);
            assert!(whole(balances(&s)), "fail at {fail_at}: half a transfer is read: {:?}", balances(&s));
            assert_eq!(scanned(&s), balances(&s), "fail at {fail_at}");
            if let Some(n) = again {
                vfs.power_off_after(Some(n));
                if s.clear_freeze().is_err() {
                    assert!(s.frozen().is_some(), "fail at {fail_at}/{n}: a failed unfreeze lifted the freeze");
                    assert!(whole(balances(&s)), "fail at {fail_at}/{n}: {:?}", balances(&s));
                }
                vfs.power_off_after(None);
            }
            s.clear_freeze().unwrap();
            assert!(s.frozen().is_none());
            let after = balances(&s);
            assert!(whole(after), "fail at {fail_at}: after the unfreeze: {after:?}");
            // Newer writes, acknowledged: another transfer in each store.
            let newer = [after[0] - 5, after[1] + 2, after[2] + 3];
            for (ix, v) in [a, b, 0].into_iter().zip(newer) {
                s.db_mut(ix).commit(&[(b"bal".to_vec(), Some(vec![v]))]).unwrap();
            }
            drop(s);
            vfs.crash();
            let mut s = open(&vfs);
            s.mapping.insert("A".into(), "storeA".into());
            s.mapping.insert("B".into(), "storeB".into());
            s.db_index("A").unwrap();
            s.db_index("B").unwrap();
            assert_eq!(balances(&s), newer, "fail at {fail_at}: acknowledged writes undone by the restart");
            if done {
                break;
            }
        }
    }

    #[test]
    fn multi_store_commit_failure_and_unfreeze_at_every_step() {
        transfer_with_a_failing_disk(None);
    }

    #[test]
    fn multi_store_commit_unfreeze_that_fails_keeps_the_freeze() {
        for n in 0..8 {
            transfer_with_a_failing_disk(Some(n));
        }
    }

    #[test]
    fn decision_is_after_all_prepares_even_with_unequal_clocks() {
        let vfs = SimVfs::new(73);
        let clock = Arc::new(oliviadb_core::clock::ManualClock::new(100));
        let mut s = System::open_with_clock(vfs, "sys", Options::tiny(), clock).unwrap();
        s.map_database("A", "storeA").unwrap();
        let a = s.db_index("A").unwrap();
        s.db_mut(a).commit(&[(b"old".to_vec(), Some(vec![1]))]).unwrap();
        s.db_mut(a).commit(&[(b"old".to_vec(), Some(vec![2]))]).unwrap();
        // Stop after the synced decision so both prepares are still present.
        s.crash_after = Some(3);
        s.commit_multi(vec![(0, vec![(b"sys-key".to_vec(), Some(vec![1]))]), (a, vec![(b"a-key".to_vec(), Some(vec![2]))])]).unwrap_err();
        let decision = s.db.last_ts();
        assert!(decision > s.db_at(a).last_ts());
        assert_eq!(s.db_at(a).get(b"a-key", decision - 1).unwrap(), Some(vec![2]));
        assert_eq!(s.db.get(b"sys-key", decision - 1).unwrap(), Some(vec![1]));
    }

    /// OliviaDB/oliviadb#1042: a unit of work of two stores that the disk refuses says which
    /// store and that nothing of it was kept, or that the outcome is not known.
    #[test]
    fn a_refused_unit_of_two_stores_names_the_store() {
        let mut named = 0;
        for ops in 0..6 {
            let vfs = SimVfs::new(11);
            let mut s = open(&vfs);
            s.mapping.insert("A".into(), "storeA".into());
            let a = s.db_index("A").unwrap();
            vfs.power_off_after(Some(ops));
            let parts = vec![(0, vec![(b"k0".to_vec(), Some(b"v0".to_vec()))]), (a, vec![(b"ka".to_vec(), Some(b"va".to_vec()))])];
            if let Err(e) = s.commit_multi(parts) {
                let e = e.to_string();
                assert!(e.contains(OUTCOME_UNKNOWN) || (e.contains("store ") && e.contains("backed out")), "after {ops}: {e}");
                named += usize::from(e.contains("store storeA:"));
            }
        }
        assert!(named > 0, "no run failed in the second store");
    }

    #[test]
    fn multi_store_commit_and_recovery() {
        let vfs = SimVfs::new(11);
        let mut s = open(&vfs);
        s.mapping.insert("A".into(), "storeA".into());
        let a = s.db_index("A").unwrap();
        assert_eq!(a, 1);
        // Atomic commit across the system store and store A.
        s.commit_multi(vec![(0, vec![(b"k0".to_vec(), Some(b"v0".to_vec()))]), (a, vec![(b"ka".to_vec(), Some(b"va".to_vec()))])]).unwrap();
        assert_eq!(s.db_at(a).get(b"ka", u64::MAX).unwrap().as_deref(), Some(&b"va"[..]));
        // A crash after store A was prepared but before the decision: simulate the marker.
        let marker = [&CATALOG_NS[..], b"xtx:", b"t1"].concat();
        let undo = encode_undo(&[(b"ka".to_vec(), Some(b"va".to_vec())), (b"kb".to_vec(), None)]);
        s.db_mut(a).commit(&[(b"ka".to_vec(), Some(b"half".to_vec())), (b"kb".to_vec(), Some(b"new".to_vec())), (marker.clone(), Some(undo))]).unwrap();
        // A decided one in the same store: kept.
        let m2 = [&CATALOG_NS[..], b"xtx:", b"t2"].concat();
        s.db_mut(a).commit(&[(b"kc".to_vec(), Some(b"kept".to_vec())), (m2, Some(encode_undo(&[(b"kc".to_vec(), None)])))]).unwrap();
        s.db.commit(&[([&CATALOG_NS[..], b"xdc:", b"t2"].concat(), Some(b"c".to_vec()))]).unwrap();
        drop(s);
        let mut s = open(&vfs);
        s.mapping.insert("A".into(), "storeA".into());
        let a = s.db_index("A").unwrap();
        let db = s.db_at(a);
        assert_eq!(db.get(b"ka", u64::MAX).unwrap().as_deref(), Some(&b"va"[..]), "undecided: rolled back");
        assert_eq!(db.get(b"kb", u64::MAX).unwrap(), None);
        assert_eq!(db.get(b"kc", u64::MAX).unwrap().as_deref(), Some(&b"kept"[..]), "decided: kept");
        assert!(db.get(&marker, u64::MAX).unwrap().is_none());
        assert_eq!(s.notes().len(), 1);
    }
}
