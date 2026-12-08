// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! The LSM tree of one key range: write-ahead log, memtable, levelled immutable tables,
//! manifest. Versions live in the key (MVCC): every committed write is stored under
//! (key, commit timestamp), reads name a timestamp and see the newest version at or
//! below it.
//!
//! Determinism: flushes are triggered by the size of the memtable as counted from the
//! operations, compactions by table sizes and a round-robin pointer kept in the
//! manifest, and version garbage collection by a watermark set explicitly. With
//! [`Options::background`] off nothing depends on memory pressure, wall time or thread
//! timing, so the same operations give the same tables (the simulator runs this way).
//!
//! Background work ([`Options::background`] on, the default): a full memtable becomes
//! immutable and stays readable while a background thread writes it as a level-0 table;
//! the committing thread only switches to a new memtable and a new log. Compactions run on
//! a second background thread. Finished work is installed in the manifest by the next
//! commit (or [`Db::maintain`]), so the manifest, the table set and the log numbers change
//! only under the caller's `&mut`. Writers stall only at the documented limits:
//! [`Options::max_immutable_memtables`] memtables waiting for their flush, or
//! [`Options::l0_stop_trigger`] tables on level 0. Crash safety is the log's: an immutable
//! memtable's log is retired only after its table is in the manifest, so a crash during a
//! flush or a compaction replays the logs again, and table files the manifest does not
//! name are removed at open.

use crate::clock::{Clock, Hlc};
use crate::error::{Error, Result};
use crate::manifest::{self, Edit};
use crate::memtable::{IKey, Memtable};
use crate::node::{Freeze, FreezeKind, Node};
use crate::table::{Table, TableBuilder, TableIter, TableMeta, cmp_ikey};
use crate::vfs::{VFile, Vfs, join};
use crate::wal;
use std::cmp::Ordering;
use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering as AtOrd};
use std::thread::JoinHandle;

#[derive(Debug, Clone)]
pub struct Options {
    /// Flush the memtable when its counted size reaches this.
    pub memtable_bytes: usize,
    pub block_size: usize,
    pub bloom_bits_per_key: usize,
    /// Compact level 0 into level 1 when it holds this many tables.
    pub l0_compaction_trigger: usize,
    pub level1_bytes: u64,
    pub level_ratio: u64,
    pub table_target_bytes: usize,
    pub max_levels: usize,
    pub cache_bytes: usize,
    /// Sync the log on every commit (durability). Off only for bulk loads and tests.
    pub sync: bool,
    pub manifest_rotate_bytes: u64,
    /// Node-wide resources shared with other trees (block cache, open files, memtable
    /// budget); `None`: a node of this tree's own, sized by `cache_bytes`.
    pub node: Option<Arc<Node>>,
    /// Flush memtables and compact on background threads (see the module comment). Off:
    /// in the committing thread, deterministic (simulator, tests).
    pub background: bool,
    /// Background mode: how many full memtables may wait for their flush before a commit
    /// that fills another one stalls until the oldest is written (at least 1).
    pub max_immutable_memtables: usize,
    /// Background mode: a commit that fills a memtable stalls while level 0 holds this
    /// many tables, until a compaction has made room. (Flushes already under way still
    /// add their tables: level 0 holds at most this plus `max_immutable_memtables`.)
    pub l0_stop_trigger: usize,
    /// Keys whose history is kept only up to the tree's short watermark (they are not
    /// recorded in the change journal either)
    /// ([`Db::set_short_watermark`]) instead of the history watermark: derived entries no
    /// one reads at an older version (agent memory's recall index). `None`: every key keeps
    /// the history the watermark allows.
    pub short_history: Option<ShortHistory>,
}

/// Which keys keep the short history (see [`Options::short_history`]).
#[derive(Clone)]
pub struct ShortHistory(pub Arc<KeyPredicate>);

/// A test on a key.
pub type KeyPredicate = dyn Fn(&[u8]) -> bool + Send + Sync;

impl std::fmt::Debug for ShortHistory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ShortHistory(..)")
    }
}

impl Default for Options {
    fn default() -> Options {
        Options {
            memtable_bytes: 8 << 20,
            block_size: 16 << 10,
            bloom_bits_per_key: 10,
            l0_compaction_trigger: 4,
            level1_bytes: 64 << 20,
            level_ratio: 10,
            table_target_bytes: 8 << 20,
            max_levels: 7,
            cache_bytes: 64 << 20,
            sync: true,
            manifest_rotate_bytes: 4 << 20,
            node: None,
            background: true,
            max_immutable_memtables: 2,
            l0_stop_trigger: 12,
            short_history: None,
        }
    }
}

impl Options {
    /// Small sizes so that tests and the simulator exercise flushes and compactions;
    /// flushes and compactions in the committing thread (deterministic).
    pub fn tiny() -> Options {
        Options {
            memtable_bytes: 16 << 10,
            block_size: 512,
            l0_compaction_trigger: 3,
            level1_bytes: 64 << 10,
            level_ratio: 4,
            table_target_bytes: 16 << 10,
            max_levels: 5,
            cache_bytes: 256 << 10,
            manifest_rotate_bytes: 64 << 10,
            background: false,
            ..Options::default()
        }
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Stats {
    pub commits: u64,
    pub flushes: u64,
    pub compactions: u64,
    pub bytes_logged: u64,
    pub bytes_flushed: u64,
    pub bytes_compacted: u64,
    /// Commits that waited for background work at a limit of [`Options`], and how long
    /// they waited in total (microseconds).
    pub stalls: u64,
    pub stall_micros: u64,
}

type Tab = (TableMeta, Arc<Table>);

/// A full memtable waiting for its flush, and the log that holds its commits.
struct Imm {
    mem: Arc<Memtable>,
    wal_seq: u64,
}

/// A failure of background work: the error and, for a failed write of a table file,
/// what failed (the tree is then poisoned when the result is installed).
struct JobError {
    write: Option<String>,
    e: Error,
}

type JobResult<T> = std::result::Result<T, JobError>;

/// What a flush job wrote.
struct FlushOut {
    meta: TableMeta,
    table: Arc<Table>,
    bytes: u64,
}

/// A compaction chosen by the foreground: inputs, the tables of the next level they
/// overlap, whether nothing below overlaps (tombstones may go), the watermark.
struct CompactPlan {
    level: usize,
    inputs: Vec<Tab>,
    overlaps: Vec<Tab>,
    bottommost: bool,
    wm: u64,
    /// The short watermark and the keys it applies to ([`Options::short_history`]).
    short: Option<(u64, ShortHistory)>,
    hi: Vec<u8>,
}

/// What a compaction job wrote.
struct CompactOut {
    plan: CompactPlan,
    tables: Vec<Tab>,
    bytes: u64,
}

/// What background jobs need of the tree (cloned into the thread).
#[derive(Clone)]
struct Env {
    vfs: Arc<dyn Vfs>,
    dir: String,
    node: Arc<Node>,
    block_size: usize,
    bloom_bits_per_key: usize,
    table_target_bytes: usize,
    ids: Arc<AtomicU64>,
    cancel: Arc<AtomicBool>,
}

pub struct Db {
    vfs: Arc<dyn Vfs>,
    dir: String,
    opts: Options,
    clock: Arc<dyn Clock>,
    hlc: Hlc,
    /// The commit in progress leaves its log sync to the caller (`commit_unsynced`).
    defer_sync: bool,
    /// A commit was left unsynced on a tree opened with `sync`: a log switch hands the old
    /// log to later syncers, as for a tree opened without it.
    left_unsynced: bool,
    mem: Memtable,
    /// Full memtables waiting for their flush, oldest first (background mode).
    imm: VecDeque<Imm>,
    flushing: Option<JoinHandle<JobResult<FlushOut>>>,
    compacting: Option<JoinHandle<JobResult<CompactOut>>>,
    /// A compaction failed (corruption): none starts again before the next flush.
    compaction_held: bool,
    /// Set when the tree is dropped or reopened: running jobs stop early.
    cancel: Arc<AtomicBool>,
    /// Logs of waiting memtables holding commits no sync has covered yet (trees without
    /// per-commit sync), by sequence: a log syncer syncs them too, so the switch to a new
    /// log needs no sync under the lock. `old_synced`: the newest of them a syncer synced.
    unsynced: Vec<(u64, Arc<crate::vfs::Syncer>)>,
    old_synced: Arc<AtomicU64>,
    wal: Box<dyn VFile>,
    wal_seq: u64,
    levels: Vec<Vec<Tab>>,
    manifest: Box<dyn VFile>,
    manifest_seq: u64,
    manifest_len: u64,
    /// The next table id (background jobs take ids from it too).
    ids: Arc<AtomicU64>,
    log_number: u64,
    gc_watermark: u64,
    /// Watermark of the keys with a short history (not persisted: 0 after an open).
    short_watermark: u64,
    compact_ptr: Vec<Vec<u8>>,
    node: Arc<Node>,
    poisoned: bool,
    epoch: u64,
    background_error: Option<String>,
    /// Called with every local commit after its log append (replication).
    tap: Option<CommitTap>,
    /// Key prefix of the change journal ([`crate::journal`]), when kept, and the key
    /// prefix it is kept for (empty: every key).
    journal: Option<(Vec<u8>, Vec<u8>)>,
    /// Newest version other readers may see (replicated watermark); `None`: all.
    visible_limit: Option<u64>,
    pub stats: Stats,
    /// The exclusive hold on the store's directory ([`Vfs::lock_store`]), for as long as
    /// the tree is open.
    store_lock: crate::vfs::StoreLock,
}

/// A commit observer: the version and the batch of every local commit, called after the
/// batch is in the log (before it is synced when the tree syncs separately).
pub type CommitTap = Arc<dyn Fn(u64, &[(Vec<u8>, Option<Vec<u8>>)]) + Send + Sync>;

/// The longest CURRENT file read: it holds one manifest name and a newline (about 30 bytes).
const CURRENT_MAX: u64 = 4096;

fn table_name(id: u64) -> String {
    format!("t-{id:08}.sst")
}
fn wal_name(seq: u64) -> String {
    format!("wal-{seq:08}.log")
}
fn manifest_name(seq: u64) -> String {
    format!("MANIFEST-{seq:08}")
}

impl Db {
    /// Open (or create) the tree stored in `dir`. The tree holds the store exclusively
    /// while it is open: a store open in another process, or already open in this one,
    /// fails with [`Error::InUse`] ([`Vfs::lock_store`]).
    pub fn open(vfs: Arc<dyn Vfs>, dir: &str, opts: Options, clock: Arc<dyn Clock>) -> Result<Db> {
        vfs.mkdir_all(dir)?;
        let lock = vfs.lock_store(dir)?;
        let mut db = Db::open_held(vfs, dir, opts, clock)?;
        db.store_lock = lock;
        Ok(db)
    }

    /// [`Db::open`] for a caller that holds the store already.
    fn open_held(vfs: Arc<dyn Vfs>, dir: &str, opts: Options, clock: Arc<dyn Clock>) -> Result<Db> {
        let current = join(dir, "CURRENT");
        if !vfs.exists(&current) {
            return Db::create(vfs, dir, opts, clock);
        }
        let cur = {
            let f = vfs.open(&current)?;
            // CURRENT holds one manifest name; a longer file is damaged, not a size to allocate.
            let n = f.len()?;
            if n > CURRENT_MAX {
                return Err(Error::Corruption(format!("CURRENT holds {n} bytes, a manifest name is at most {CURRENT_MAX}")));
            }
            let mut b = vec![0u8; n as usize];
            f.read_at(0, &mut b)?;
            String::from_utf8(b).map_err(|_| Error::Corruption("CURRENT is not text".into()))?
        };
        let mname = cur.trim();
        let manifest_seq: u64 =
            mname.strip_prefix("MANIFEST-").and_then(|s| s.parse().ok()).ok_or_else(|| Error::Corruption(format!("CURRENT names {mname:?}")))?;
        let mut mf = vfs.open(&join(dir, mname))?;
        let (batches, valid) = manifest::read_all(mf.as_ref())?;
        if valid < mf.len()? {
            mf.truncate(valid)?;
            mf.sync()?;
        }
        let mut metas: Vec<BTreeMap<u64, TableMeta>> = vec![BTreeMap::new(); opts.max_levels];
        let (mut log_number, mut next_id, mut last_ts, mut wm) = (0, 1, 0, 0);
        let mut ptrs = vec![vec![]; opts.max_levels];
        for b in batches {
            for e in b {
                match e {
                    Edit::AddTable { level, meta } => {
                        let l = level as usize;
                        if l >= opts.max_levels {
                            return Err(Error::Corruption("manifest: level out of range".into()));
                        }
                        metas[l].insert(meta.id, meta);
                    }
                    Edit::RemoveTable { level, id } => {
                        metas.get_mut(level as usize).map(|m| m.remove(&id));
                    }
                    Edit::LogNumber(n) => log_number = n,
                    Edit::NextId(n) => next_id = n,
                    Edit::LastTs(n) => last_ts = last_ts.max(n),
                    Edit::GcWatermark(n) => wm = n,
                    Edit::CompactPointer { level, key } => {
                        if let Some(p) = ptrs.get_mut(level as usize) {
                            *p = key
                        }
                    }
                }
            }
        }
        let node = opts.node.clone().unwrap_or_else(|| Node::new(opts.cache_bytes, 1024, usize::MAX));
        let mut levels: Vec<Vec<Tab>> = vec![vec![]; opts.max_levels];
        for (l, m) in metas.into_iter().enumerate() {
            for (_, meta) in m {
                let t = Table::open(meta.id, vfs.clone(), &join(dir, &table_name(meta.id)), node.clone())?;
                levels[l].push((meta, Arc::new(t)));
            }
            if l == 0 {
                levels[0].sort_by_key(|t| std::cmp::Reverse(t.0.id)); // newest first
            } else {
                levels[l].sort_by(|a, b| a.0.smallest.cmp(&b.0.smallest));
            }
        }
        let mut hlc = Hlc::new(last_ts);
        // Replay logs not yet in tables, oldest first.
        let names = vfs.list(dir)?;
        let mut wals: Vec<u64> = names
            .iter()
            .filter_map(|n| n.strip_prefix("wal-").and_then(|s| s.strip_suffix(".log")).and_then(|s| s.parse().ok()))
            .filter(|&s| s >= log_number)
            .collect();
        wals.sort();
        let mut mem = Memtable::default();
        let mut wal_file: Option<(u64, Box<dyn VFile>)> = None;
        for seq in &wals {
            let mut f = vfs.open(&join(dir, &wal_name(*seq)))?;
            let (recs, valid) = wal::read_all(f.as_ref())?;
            for r in recs {
                hlc.observe(r.ts);
                for (k, v) in &r.ops {
                    mem.insert(k, r.ts, v.as_deref());
                }
            }
            if valid < f.len()? {
                f.truncate(valid)?;
                f.sync()?;
            }
            wal_file = Some((*seq, f));
        }
        let (wal_seq, wal) = match wal_file {
            Some(w) => w,
            None => {
                let seq = log_number.max(1);
                let mut f = vfs.create(&join(dir, &wal_name(seq)))?;
                f.sync()?;
                vfs.sync_dir(dir)?;
                (seq, f)
            }
        };
        let manifest_len = mf.len()?;
        node.mem_add(mem.bytes());
        let mut db = Db {
            node,
            vfs,
            dir: dir.to_string(),
            opts,
            clock,
            hlc,
            defer_sync: false,
            left_unsynced: false,
            mem,
            imm: VecDeque::new(),
            flushing: None,
            compacting: None,
            compaction_held: false,
            cancel: Arc::default(),
            unsynced: vec![],
            old_synced: Arc::default(),
            wal,
            wal_seq,
            levels,
            manifest: mf,
            manifest_seq,
            manifest_len,
            ids: Arc::new(AtomicU64::new(next_id)),
            log_number,
            gc_watermark: wm,
            short_watermark: 0,
            compact_ptr: ptrs,
            poisoned: false,
            epoch: 0,
            background_error: None,
            tap: None,
            journal: None,
            visible_limit: None,
            stats: Stats::default(),
            store_lock: crate::vfs::StoreLock::none(),
        };
        db.remove_orphans()?;
        Ok(db)
    }

    fn create(vfs: Arc<dyn Vfs>, dir: &str, opts: Options, clock: Arc<dyn Clock>) -> Result<Db> {
        let mut wal = vfs.create(&join(dir, &wal_name(1)))?;
        wal.sync()?;
        let mut mf = vfs.create(&join(dir, &manifest_name(1)))?;
        let mut buf = vec![];
        manifest::encode_batch(&[Edit::LogNumber(1), Edit::NextId(1)], &mut buf)?;
        mf.append(&buf)?;
        mf.sync()?;
        let tmp = join(dir, "CURRENT.tmp");
        let mut c = vfs.create(&tmp)?;
        c.append(format!("{}\n", manifest_name(1)).as_bytes())?;
        c.sync()?;
        // Close the temporary name before publishing it, including on Windows.
        drop(c);
        vfs.rename(&tmp, &join(dir, "CURRENT"))?;
        vfs.sync_dir(dir)?;
        let max_levels = opts.max_levels;
        Ok(Db {
            node: opts.node.clone().unwrap_or_else(|| Node::new(opts.cache_bytes, 1024, usize::MAX)),
            vfs,
            dir: dir.to_string(),
            opts,
            clock,
            hlc: Hlc::default(),
            defer_sync: false,
            left_unsynced: false,
            mem: Memtable::default(),
            imm: VecDeque::new(),
            flushing: None,
            compacting: None,
            compaction_held: false,
            cancel: Arc::default(),
            unsynced: vec![],
            old_synced: Arc::default(),
            wal,
            wal_seq: 1,
            levels: vec![vec![]; max_levels],
            manifest: mf,
            manifest_seq: 1,
            manifest_len: buf.len() as u64,
            ids: Arc::new(AtomicU64::new(1)),
            log_number: 1,
            gc_watermark: 0,
            short_watermark: 0,
            compact_ptr: vec![vec![]; max_levels],
            poisoned: false,
            epoch: 0,
            background_error: None,
            tap: None,
            journal: None,
            visible_limit: None,
            stats: Stats::default(),
            store_lock: crate::vfs::StoreLock::none(),
        })
    }

    fn remove_orphans(&mut self) -> Result<()> {
        let live: std::collections::HashSet<u64> = self.levels.iter().flatten().map(|t| t.0.id).collect();
        for n in self.vfs.list(&self.dir)? {
            let dead = if let Some(id) = n.strip_prefix("t-").and_then(|s| s.strip_suffix(".sst")).and_then(|s| s.parse::<u64>().ok()) {
                !live.contains(&id)
            } else if let Some(s) = n.strip_prefix("wal-").and_then(|s| s.strip_suffix(".log")).and_then(|s| s.parse::<u64>().ok()) {
                s < self.log_number
            } else if let Some(s) = n.strip_prefix("MANIFEST-").and_then(|s| s.parse::<u64>().ok()) {
                s != self.manifest_seq
            } else {
                n == "CURRENT.tmp"
            };
            if dead {
                let _ = self.vfs.remove(&join(&self.dir, &n));
            }
        }
        Ok(())
    }

    pub fn options(&self) -> &Options {
        &self.opts
    }

    /// Highest committed version.
    pub fn last_ts(&self) -> u64 {
        self.hlc.last()
    }

    /// A counter that changes whenever the visible contents or the table set change.
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Whether this tree refuses writes: its own write failed (it must be reopened), or
    /// its node is frozen ([`Node::freeze`]).
    pub fn is_poisoned(&self) -> bool {
        self.poisoned || self.node.is_frozen()
    }

    /// Whether this tree's own write or sync failed (it refuses writes until
    /// [`Db::reopen`], even after the node's freeze is lifted).
    pub fn write_failed(&self) -> bool {
        self.poisoned
    }

    /// The node's write freeze, if any (see [`Freeze`]).
    pub fn frozen(&self) -> Option<Freeze> {
        self.node.frozen()
    }

    fn poison(&mut self, kind: FreezeKind, what: &str, e: &Error) {
        self.poisoned = true;
        self.node.freeze(kind, format!("{}: {what}: {e}", self.dir));
    }

    /// Reopen the tree from its files, as after a restart: the way back from a failed
    /// write once the operator has checked the storage. What a failed commit left in the
    /// log is recovered like a crash's tail (its outcome was unknown to the caller). The
    /// node, commit tap, visible limit and statistics are kept. The node's freeze is not
    /// lifted here ([`Node::clear_freeze`]).
    pub fn reopen(&mut self) -> Result<()> {
        // Running jobs write files the fresh tree must not meet (it removes orphans and
        // reuses table ids from the manifest): stop them first.
        self.abandon_jobs();
        let mut opts = self.opts.clone();
        opts.node = Some(self.node.clone());
        // The hold on the store passes to the fresh tree.
        let mut fresh = Db::open_held(self.vfs.clone(), &self.dir.clone(), opts, self.clock.clone())?;
        fresh.store_lock = std::mem::replace(&mut self.store_lock, crate::vfs::StoreLock::none());
        let tap = self.tap.take();
        let (vl, stats) = (self.visible_limit, self.stats);
        fresh.epoch = self.epoch + 1;
        *self = fresh;
        self.tap = tap;
        self.visible_limit = vl;
        self.stats = stats;
        Ok(())
    }

    /// The last error of a flush or compaction that ran after a successful commit (in
    /// background mode: whose result a later commit installed).
    pub fn background_error(&self) -> Option<&str> {
        self.background_error.as_deref()
    }

    /// Commit a batch atomically; returns its version. The batch is durable when this
    /// returns (if `sync` is on).
    pub fn commit(&mut self, ops: &[(Vec<u8>, Option<Vec<u8>>)]) -> Result<u64> {
        if self.is_poisoned() {
            return Err(Error::Poisoned);
        }
        if ops.is_empty() {
            return Ok(self.hlc.last());
        }
        self.commit_with(|_| ops.to_vec())
    }

    /// Commit a batch without syncing the log, on a tree opened with `sync` as well: the
    /// batch is visible at once and durable once a sync covers its version (`log_syncer`
    /// without the tree's lock, or `sync_log`). Group commit: many such commits, one sync.
    pub fn commit_unsynced(&mut self, ops: &[(Vec<u8>, Option<Vec<u8>>)]) -> Result<u64> {
        self.defer_sync = true;
        let r = self.commit(ops);
        self.defer_sync = false;
        if r.is_ok() {
            self.left_unsynced = true;
        }
        r
    }

    /// Commit a batch built knowing its version (records that carry their own
    /// transaction time without a second write). `build` must not be empty-handed: an
    /// empty batch still takes a version.
    pub fn commit_with(&mut self, build: impl FnOnce(u64) -> Vec<(Vec<u8>, Option<Vec<u8>>)>) -> Result<u64> {
        if self.is_poisoned() {
            return Err(Error::Poisoned);
        }
        let ts = self.hlc.next(self.clock.as_ref());
        let mut ops = build(ts);
        if let Some((p, only)) = &self.journal {
            // Keys with a short history are derived entries, not changes: not journalled.
            let rec = match &self.opts.short_history {
                Some(sh) => {
                    let kept: Vec<(Vec<u8>, Option<Vec<u8>>)> = ops.iter().filter(|(k, _)| !(sh.0)(k)).map(|(k, _)| (k.clone(), None)).collect();
                    crate::journal::record_of(p, only, ts, &kept)
                }
                None => crate::journal::record_of(p, only, ts, &ops),
            };
            if let Some(rec) = rec {
                ops.push(rec);
            }
        }
        self.commit_at(ts, &ops)?;
        if let Some(t) = &self.tap {
            t(ts, &ops);
        }
        Ok(ts)
    }

    /// Apply a batch committed elsewhere at version `ts` (a replication follower): logged
    /// and applied as a local commit with that version, which must be newer than every
    /// version this tree has. The commit tap is not called.
    pub fn apply_replicated(&mut self, ts: u64, ops: &[(Vec<u8>, Option<Vec<u8>>)]) -> Result<()> {
        if self.is_poisoned() {
            return Err(Error::Poisoned);
        }
        if ts <= self.hlc.last() {
            return Err(Error::Invalid(format!("replicated version {ts} is not newer than {}", self.hlc.last())));
        }
        self.hlc.observe(ts);
        self.commit_at(ts, ops)
    }

    /// Keep a change journal under key prefix `prefix` ([`crate::journal`]): every
    /// commit from now on also writes, in the same atomic batch, the keys it changed.
    /// `None` stops it. Not persisted: whoever opens the tree sets it each time. A
    /// replicated batch ([`Db::apply_replicated`]) carries the primary's record already.
    pub fn set_change_journal(&mut self, prefix: Option<Vec<u8>>) {
        self.journal = prefix.map(|p| (p, vec![]));
    }

    /// Like [`Db::set_change_journal`], but only keys starting with `only` are recorded
    /// (a tree that holds data of several layers journals the layer that streams it).
    pub fn set_change_journal_of(&mut self, prefix: Vec<u8>, only: Vec<u8>) {
        self.journal = Some((prefix, only));
    }

    /// Observe commits: see [`CommitTap`]. `None` removes the tap.
    pub fn set_commit_tap(&mut self, tap: Option<CommitTap>) {
        self.tap = tap;
    }

    /// Limit what other readers may see to versions at or below `ts` (the replicated
    /// watermark of a primary: a write is visible once a standby holds it); `None` lifts
    /// the limit. Readers ask [`Db::visible_ts`] for the version to read at.
    pub fn set_visible_limit(&mut self, ts: Option<u64>) {
        self.visible_limit = ts;
    }

    /// The version a reader that must not see unreplicated writes reads at.
    pub fn visible_ts(&self) -> u64 {
        self.visible_limit.unwrap_or(u64::MAX)
    }

    fn commit_at(&mut self, ts: u64, ops: &[(Vec<u8>, Option<Vec<u8>>)]) -> Result<()> {
        let mut buf = Vec::with_capacity(64 + ops.iter().map(|(k, v)| k.len() + v.as_ref().map_or(0, |v| v.len()) + 4).sum::<usize>());
        // A batch too large for one log record is refused here, before anything is
        // written or changed (the version taken for it is simply skipped).
        wal::encode(ts, ops, &mut buf)?;
        if let Err(e) = self.wal.append(&buf) {
            self.poison(FreezeKind::Write, "log append", &e);
            return Err(e);
        }
        // A synced commit after unsynced ones that a log switch left in older logs syncs
        // those logs first: no synced commit may survive a crash that loses an older one.
        if self.opts.sync
            && !self.defer_sync
            && let Err(e) = if self.left_unsynced && !self.unsynced.is_empty() { self.sync_log().map(|_| ()) } else { self.wal.sync() }
        {
            self.poison(FreezeKind::Sync, "log sync", &e);
            return Err(e);
        }
        self.stats.commits += 1;
        self.stats.bytes_logged += buf.len() as u64;
        let before = self.mem.bytes();
        for (k, v) in ops {
            self.mem.insert(k, ts, v.as_deref());
        }
        self.node.mem_add(self.mem.bytes() - before);
        self.epoch += 1;
        if self.opts.background {
            // The commit is durable already; what fails here is kept for the caller, as
            // below. A commit waits only at the limits (see `rotate`).
            if let Err(e) = self.background_step() {
                self.background_error = Some(e.to_string());
            }
            return Ok(());
        }
        // Flush at the tree's own quota (deterministic: counted from the operations), or
        // earlier when the node's memtable budget is exceeded and this tree holds a fair
        // share of it (a node-local decision; with replication it becomes a logged
        // command).
        let over = self.node.over_budget() && self.mem.bytes() >= self.opts.memtable_bytes / 8;
        if self.mem.bytes() >= self.opts.memtable_bytes || over {
            // The commit is durable already; a failing flush must not make it look
            // failed. An I/O failure poisons the engine (later writes are refused); a
            // corruption found while compacting aborts that compaction, which is retried
            // at the next flush. Either way the error is kept for the caller to inspect.
            if let Err(e) = self.flush() {
                self.background_error = Some(e.to_string());
            }
        }
        Ok(())
    }

    fn write_manifest(&mut self, edits: &[Edit]) -> Result<()> {
        if self.is_poisoned() {
            return Err(Error::Poisoned);
        }
        if self.manifest_len >= self.opts.manifest_rotate_bytes {
            return self.rotate_manifest(edits);
        }
        let mut buf = vec![];
        manifest::encode_batch(edits, &mut buf)?;
        if let Err(e) = self.manifest.append(&buf) {
            self.poison(FreezeKind::Write, "manifest append", &e);
            return Err(e);
        }
        if let Err(e) = self.manifest.sync() {
            self.poison(FreezeKind::Sync, "manifest sync", &e);
            return Err(e);
        }
        self.manifest_len += buf.len() as u64;
        Ok(())
    }

    /// Write a fresh manifest holding the whole state plus `edits`, then switch CURRENT.
    fn rotate_manifest(&mut self, edits: &[Edit]) -> Result<()> {
        let seq = self.manifest_seq + 1;
        let mut snapshot = vec![
            Edit::LogNumber(self.log_number),
            Edit::NextId(self.ids.load(AtOrd::SeqCst)),
            Edit::LastTs(self.hlc.last()),
            Edit::GcWatermark(self.gc_watermark),
        ];
        for (l, lv) in self.levels.iter().enumerate() {
            for (m, _) in lv {
                snapshot.push(Edit::AddTable { level: l as u8, meta: m.clone() });
            }
        }
        for (l, k) in self.compact_ptr.iter().enumerate() {
            if !k.is_empty() {
                snapshot.push(Edit::CompactPointer { level: l as u8, key: k.clone() });
            }
        }
        snapshot.extend_from_slice(edits);
        let mut buf = vec![];
        manifest::encode_batch(&snapshot, &mut buf)?;
        let r: Result<Box<dyn VFile>> = (|| {
            let mut f = self.vfs.create(&join(&self.dir, &manifest_name(seq)))?;
            f.append(&buf)?;
            f.sync()?;
            let tmp = join(&self.dir, "CURRENT.tmp");
            let mut c = self.vfs.create(&tmp)?;
            c.append(format!("{}\n", manifest_name(seq)).as_bytes())?;
            c.sync()?;
            drop(c);
            self.vfs.rename(&tmp, &join(&self.dir, "CURRENT"))?;
            self.vfs.sync_dir(&self.dir)?;
            Ok(f)
        })();
        match r {
            Ok(f) => {
                let old = manifest_name(self.manifest_seq);
                self.manifest = f;
                self.manifest_seq = seq;
                self.manifest_len = buf.len() as u64;
                let _ = self.vfs.remove(&join(&self.dir, &old));
                Ok(())
            }
            Err(e) => {
                self.poison(FreezeKind::Write, "manifest rotation", &e);
                Err(e)
            }
        }
    }

    fn env(&self) -> Env {
        Env {
            vfs: self.vfs.clone(),
            dir: self.dir.clone(),
            node: self.node.clone(),
            block_size: self.opts.block_size,
            bloom_bits_per_key: self.opts.bloom_bits_per_key,
            table_target_bytes: self.opts.table_target_bytes,
            ids: self.ids.clone(),
            cancel: self.cancel.clone(),
        }
    }

    /// Poison the tree for a failed table write; the error either way.
    fn job_failed(&mut self, je: JobError) -> Error {
        if let Some(what) = &je.write {
            self.poison(FreezeKind::Write, what, &je.e);
        }
        je.e
    }

    /// A handle that syncs the current log without the tree's lock, and the last version
    /// it covers once it returns: group commit for trees opened without `sync` (commit
    /// under the lock, sync outside it, acknowledge after). `None` where the file system
    /// cannot hand out such a handle: use `sync_log`.
    pub fn log_syncer(&self) -> Option<(crate::vfs::Syncer, u64)> {
        if self.is_poisoned() {
            return None;
        }
        let cur = self.wal.syncer()?;
        let done = self.old_synced.load(AtOrd::SeqCst);
        let old: Vec<(u64, Arc<crate::vfs::Syncer>)> = self.unsynced.iter().filter(|(q, _)| *q > done).cloned().collect();
        if old.is_empty() {
            return Some((cur, self.hlc.last()));
        }
        let mark = self.old_synced.clone();
        let sync: crate::vfs::Syncer = Box::new(move || {
            for (_, s) in &old {
                s()?;
            }
            mark.fetch_max(old.last().map_or(0, |o| o.0), AtOrd::SeqCst);
            cur()
        });
        Some((sync, self.hlc.last()))
    }

    /// Sync the log: every commit so far is durable when this returns (group commit:
    /// trees opened without `sync` commit many batches, then sync once). Returns the
    /// last version covered.
    pub fn sync_log(&mut self) -> Result<u64> {
        if self.is_poisoned() {
            return Err(Error::Poisoned);
        }
        let last = self.hlc.last();
        let done = self.old_synced.load(AtOrd::SeqCst);
        let r = self.unsynced.iter().filter(|(q, _)| *q > done).try_for_each(|(_, s)| s()).and_then(|_| self.wal.sync());
        if let Err(e) = r {
            self.poison(FreezeKind::Sync, "log sync", &e);
            return Err(e);
        }
        self.unsynced.clear();
        Ok(last)
    }

    /// Turn the memtable into a level-0 table and start a new log, then compact what is
    /// due; in background mode first wait for and install all background work. Everything
    /// committed is in tables when this returns.
    pub fn flush(&mut self) -> Result<()> {
        if self.is_poisoned() {
            return Err(Error::Poisoned);
        }
        self.wait_background()?;
        if self.mem.is_empty() {
            return Ok(());
        }
        let id = self.ids.fetch_add(1, AtOrd::SeqCst);
        let (bytes, meta) = build_table(&self.mem, id, self.opts.block_size, self.opts.bloom_bits_per_key);
        let table = match write_table(&self.env(), &bytes, id) {
            Ok(t) => t,
            Err(je) => {
                self.ids.store(id, AtOrd::SeqCst);
                return Err(self.job_failed(je));
            }
        };
        let new_seq = self.wal_seq + 1;
        let new_wal = (|| {
            let mut f = self.vfs.create(&join(&self.dir, &wal_name(new_seq)))?;
            f.sync()?;
            self.vfs.sync_dir(&self.dir)?;
            Ok(f)
        })();
        let new_wal = match new_wal {
            Ok(f) => f,
            Err(e) => {
                self.poison(FreezeKind::Write, "new log", &e);
                return Err(e);
            }
        };
        let max_ts = self.mem.max_ts;
        self.write_manifest(&[Edit::AddTable { level: 0, meta: meta.clone() }, Edit::LogNumber(new_seq), Edit::NextId(id + 1), Edit::LastTs(max_ts)])?;
        let old = wal_name(self.wal_seq);
        self.log_number = new_seq;
        self.wal = new_wal;
        self.wal_seq = new_seq;
        let _ = self.vfs.remove(&join(&self.dir, &old));
        self.stats.flushes += 1;
        self.stats.bytes_flushed += bytes.len() as u64;
        self.levels[0].insert(0, (meta, table));
        self.node.mem_sub(self.mem.bytes());
        self.mem = Memtable::default();
        self.epoch += 1;
        self.maybe_compact()
    }

    fn level_target(&self, l: usize) -> u64 {
        let mut t = self.opts.level1_bytes;
        for _ in 1..l {
            t = t.saturating_mul(self.opts.level_ratio);
        }
        t
    }

    /// The compaction that is due, if any: level 0 at its trigger, else the first level
    /// above its target size (round robin over its tables).
    fn pick_compaction(&self) -> Option<(usize, Vec<Tab>)> {
        if self.levels[0].len() >= self.opts.l0_compaction_trigger {
            return Some((0, self.levels[0].clone()));
        }
        for l in 1..self.opts.max_levels - 1 {
            let size: u64 = self.levels[l].iter().map(|t| t.0.size).sum();
            if size > self.level_target(l) {
                let ptr = &self.compact_ptr[l];
                let pick = self.levels[l].iter().position(|t| t.0.smallest.as_slice() > ptr.as_slice()).unwrap_or(0);
                return Some((l, vec![self.levels[l][pick].clone()]));
            }
        }
        None
    }

    fn maybe_compact(&mut self) -> Result<()> {
        while let Some((level, inputs)) = self.pick_compaction() {
            self.compact(level, inputs)?;
        }
        Ok(())
    }

    fn overlapping(&self, level: usize, lo: &[u8], hi: &[u8]) -> Vec<Tab> {
        self.levels[level].iter().filter(|t| t.0.largest.as_slice() >= lo && t.0.smallest.as_slice() <= hi).cloned().collect()
    }

    fn plan_compaction(&self, level: usize, inputs: Vec<Tab>) -> CompactPlan {
        // The last level is rewritten in place (`compact_full`).
        let out_level = (level + 1).min(self.opts.max_levels - 1);
        let lo = inputs.iter().map(|t| t.0.smallest.clone()).min().unwrap();
        let hi = inputs.iter().map(|t| t.0.largest.clone()).max().unwrap();
        let overlaps = if out_level == level { vec![] } else { self.overlapping(out_level, &lo, &hi) };
        let lo2 = overlaps.iter().map(|t| t.0.smallest.clone()).chain([lo.clone()]).min().unwrap();
        let hi2 = overlaps.iter().map(|t| t.0.largest.clone()).chain([hi.clone()]).max().unwrap();
        let bottommost = (out_level + 1..self.opts.max_levels).all(|l| self.overlapping(l, &lo2, &hi2).is_empty());
        let short = self.opts.short_history.clone().map(|p| (self.short_watermark.max(self.gc_watermark), p));
        CompactPlan { level, inputs, overlaps, bottommost, wm: self.gc_watermark, short, hi }
    }

    /// Compact in the calling thread.
    fn compact(&mut self, level: usize, inputs: Vec<Tab>) -> Result<()> {
        let plan = self.plan_compaction(level, inputs);
        let first_id = self.ids.load(AtOrd::SeqCst);
        match run_compaction(plan, &self.env()) {
            Ok(out) => self.install_compaction(out),
            Err(je) => {
                // Ids of tables that were not installed are taken again (determinism).
                if self.flushing.is_none() && self.compacting.is_none() {
                    self.ids.store(first_id, AtOrd::SeqCst);
                }
                Err(self.job_failed(je))
            }
        }
    }

    /// Put a compaction's output in the manifest and the levels, retire its inputs.
    fn install_compaction(&mut self, out: CompactOut) -> Result<()> {
        let CompactOut { plan, tables: new_tabs, bytes } = out;
        let CompactPlan { level, inputs, overlaps, hi, .. } = plan;
        let out_level = (level + 1).min(self.opts.max_levels - 1);
        let mut edits = vec![];
        for t in &inputs {
            edits.push(Edit::RemoveTable { level: level as u8, id: t.0.id });
        }
        for t in &overlaps {
            edits.push(Edit::RemoveTable { level: out_level as u8, id: t.0.id });
        }
        for (m, _) in &new_tabs {
            edits.push(Edit::AddTable { level: out_level as u8, meta: m.clone() });
        }
        edits.push(Edit::NextId(self.ids.load(AtOrd::SeqCst)));
        if level > 0 {
            edits.push(Edit::CompactPointer { level: level as u8, key: hi.clone() });
        }
        self.write_manifest(&edits)?;
        if level > 0 {
            self.compact_ptr[level] = hi;
        }
        let dead: std::collections::HashSet<u64> = inputs.iter().chain(overlaps.iter()).map(|t| t.0.id).collect();
        self.levels[level].retain(|t| !dead.contains(&t.0.id));
        self.levels[out_level].retain(|t| !dead.contains(&t.0.id));
        self.levels[out_level].extend(new_tabs);
        self.levels[out_level].sort_by(|a, b| a.0.smallest.cmp(&b.0.smallest));
        for t in inputs.iter().chain(overlaps.iter()) {
            t.1.forget();
        }
        for id in dead {
            let _ = self.vfs.remove(&join(&self.dir, &table_name(id)));
        }
        self.stats.bytes_compacted += bytes;
        self.stats.compactions += 1;
        self.epoch += 1;
        Ok(())
    }

    // ---- Background work (Options::background) ----

    /// After a commit: install finished work, start what is due, and switch to a new
    /// memtable when this one is full.
    fn background_step(&mut self) -> Result<()> {
        self.maintain()?;
        // The node's memtable budget flushes early only a tree with no flush pending
        // (its waiting memtables still count against the budget until written).
        let over = self.imm.is_empty() && self.node.over_budget() && self.mem.bytes() >= self.opts.memtable_bytes / 8;
        if self.mem.bytes() >= self.opts.memtable_bytes || over {
            self.rotate()?;
        }
        Ok(())
    }

    /// Install background work that has finished and start what is due, without waiting.
    /// Commits do this themselves; an owner whose tree sees no commits for a while may
    /// call it to retire written memtables and logs sooner. Background mode only (a no-op
    /// otherwise).
    pub fn maintain(&mut self) -> Result<()> {
        if self.flushing.as_ref().is_some_and(|h| h.is_finished()) {
            self.finish_flush()?;
        }
        if self.compacting.as_ref().is_some_and(|h| h.is_finished()) {
            self.finish_compaction()?;
        }
        self.schedule()
    }

    /// Wait for every background job, install its result, and flush every waiting
    /// memtable. Background mode only (a no-op otherwise).
    pub fn wait_background(&mut self) -> Result<()> {
        loop {
            if self.flushing.is_some() {
                self.finish_flush()?;
            } else if self.compacting.is_some() {
                self.finish_compaction()?;
            } else if !self.imm.is_empty() {
                if self.is_poisoned() {
                    return Err(Error::Poisoned);
                }
                self.start_flush()?;
            } else {
                return Ok(());
            }
        }
    }

    /// Full memtables waiting for (or in) their flush.
    pub fn immutable_memtables(&self) -> usize {
        self.imm.len()
    }

    /// Whether a background flush or compaction is running or finished but not yet
    /// installed.
    pub fn background_busy(&self) -> bool {
        self.flushing.is_some() || self.compacting.is_some()
    }

    /// Switch to a new memtable and log; the full one waits for its flush. Stalls first
    /// while the limits of the options are reached.
    fn rotate(&mut self) -> Result<()> {
        let t0 = std::time::Instant::now();
        let mut stalled = false;
        let r = self.make_room(&mut stalled);
        if stalled {
            self.node.stall_end();
            self.stats.stalls += 1;
            self.stats.stall_micros += t0.elapsed().as_micros() as u64;
        }
        r?;
        // Commits not yet synced (group commit) are in the log that goes with this
        // memtable: later log syncers sync it too (see `log_syncer`); where the file
        // system has no such handle, sync it now.
        if !self.opts.sync || self.left_unsynced {
            let done = self.old_synced.load(AtOrd::SeqCst);
            self.unsynced.retain(|(q, _)| *q > done);
            match self.wal.syncer() {
                Some(s) => self.unsynced.push((self.wal_seq, Arc::new(s))),
                None => {
                    if let Err(e) = self.wal.sync() {
                        self.poison(FreezeKind::Sync, "log sync", &e);
                        return Err(e);
                    }
                }
            }
        }
        let new_seq = self.wal_seq + 1;
        // Not created ahead: a log file that exists before its turn would be copied
        // empty by a backup that lists the directory before the switch and read full
        // after it (`oliviadb-ops` backup).
        let new_wal = (|| {
            let mut f = self.vfs.create(&join(&self.dir, &wal_name(new_seq)))?;
            f.sync()?;
            self.vfs.sync_dir(&self.dir)?;
            Ok(f)
        })();
        let new_wal = match new_wal {
            Ok(f) => f,
            Err(e) => {
                self.poison(FreezeKind::Write, "new log", &e);
                return Err(e);
            }
        };
        let mem = std::mem::take(&mut self.mem);
        self.imm.push_back(Imm { mem: Arc::new(mem), wal_seq: self.wal_seq });
        self.wal = new_wal;
        self.wal_seq = new_seq;
        self.epoch += 1;
        self.schedule()
    }

    /// Wait while the limits of the options are reached (`stalled` set at the first wait).
    fn make_room(&mut self, stalled: &mut bool) -> Result<()> {
        let mut stall = |me: &Self| {
            if !*stalled {
                *stalled = true;
                me.node.stall_begin();
            }
        };
        while self.imm.len() >= self.opts.max_immutable_memtables.max(1) {
            stall(self);
            if self.flushing.is_none() {
                self.start_flush()?;
            }
            self.finish_flush()?;
            self.schedule()?;
        }
        while self.levels[0].len() >= self.opts.l0_stop_trigger.max(1) {
            self.schedule()?;
            if self.compacting.is_none() {
                break; // nothing can make room now (a failed compaction): go on
            }
            stall(self);
            self.finish_compaction()?;
        }
        Ok(())
    }

    /// Start the flush of the oldest waiting memtable and a compaction that is due, when
    /// none of that kind runs.
    fn schedule(&mut self) -> Result<()> {
        if !self.opts.background || self.is_poisoned() {
            return Ok(());
        }
        if self.flushing.is_none() && !self.imm.is_empty() {
            self.start_flush()?;
        }
        if self.compacting.is_none()
            && !self.compaction_held
            && let Some((level, inputs)) = self.pick_compaction()
        {
            let plan = self.plan_compaction(level, inputs);
            let env = self.env();
            let h = std::thread::Builder::new().name("oliviadb-compact".into()).spawn(move || run_compaction(plan, &env))?;
            self.compacting = Some(h);
        }
        Ok(())
    }

    fn start_flush(&mut self) -> Result<()> {
        let mem = self.imm.front().expect("a waiting memtable").mem.clone();
        let env = self.env();
        let id = self.ids.fetch_add(1, AtOrd::SeqCst);
        let h = std::thread::Builder::new().name("oliviadb-flush".into()).spawn(move || {
            if env.cancel.load(AtOrd::Relaxed) {
                return Err(JobError { write: None, e: Error::Invalid("flush cancelled".into()) });
            }
            let (bytes, meta) = build_table(&mem, id, env.block_size, env.bloom_bits_per_key);
            let table = write_table(&env, &bytes, id)?;
            Ok(FlushOut { meta, table, bytes: bytes.len() as u64 })
        })?;
        self.flushing = Some(h);
        Ok(())
    }

    /// Wait for the running flush and install its table: the manifest names it and the
    /// next log, then the memtable and its log go.
    fn finish_flush(&mut self) -> Result<()> {
        let Some(h) = self.flushing.take() else { return Ok(()) };
        let out = match h.join() {
            Ok(r) => r,
            Err(p) => std::panic::resume_unwind(p),
        };
        let out = out.map_err(|je| self.job_failed(je))?;
        let next_log = self.imm.get(1).map_or(self.wal_seq, |i| i.wal_seq);
        let max_ts = self.imm.front().expect("the flushed memtable").mem.max_ts;
        self.write_manifest(&[
            Edit::AddTable { level: 0, meta: out.meta.clone() },
            Edit::LogNumber(next_log),
            Edit::NextId(self.ids.load(AtOrd::SeqCst)),
            Edit::LastTs(max_ts),
        ])?;
        let done = self.imm.pop_front().expect("the flushed memtable");
        // Its commits are in a synced table now.
        self.unsynced.retain(|(q, _)| *q != done.wal_seq);
        self.log_number = next_log;
        let _ = self.vfs.remove(&join(&self.dir, &wal_name(done.wal_seq)));
        self.stats.flushes += 1;
        self.stats.bytes_flushed += out.bytes;
        self.levels[0].insert(0, (out.meta, out.table));
        self.node.mem_sub(done.mem.bytes());
        self.epoch += 1;
        self.compaction_held = false;
        Ok(())
    }

    /// Wait for the running compaction and install its output.
    fn finish_compaction(&mut self) -> Result<()> {
        let Some(h) = self.compacting.take() else { return Ok(()) };
        let out = match h.join() {
            Ok(r) => r,
            Err(p) => std::panic::resume_unwind(p),
        };
        match out {
            Ok(out) => self.install_compaction(out),
            Err(je) => {
                self.compaction_held = true;
                Err(self.job_failed(je))
            }
        }
    }

    /// Stop running jobs and wait for them, discarding their results (their files are
    /// orphans, removed at the next open; the logs still hold the data).
    fn abandon_jobs(&mut self) {
        self.cancel.store(true, AtOrd::SeqCst);
        if let Some(h) = self.flushing.take() {
            let _ = h.join();
        }
        if let Some(h) = self.compacting.take() {
            let _ = h.join();
        }
    }
    /// Versions at or below `ts` that are shadowed by a newer version at or below `ts`
    /// may be dropped by later compactions. Readers must not read below the watermark.
    pub fn set_gc_watermark(&mut self, ts: u64) -> Result<()> {
        if ts <= self.gc_watermark {
            return Ok(());
        }
        self.write_manifest(&[Edit::GcWatermark(ts)])?;
        self.gc_watermark = ts;
        Ok(())
    }

    /// Which keys keep the short history from now on (see [`Options::short_history`]).
    pub fn set_short_history(&mut self, p: Option<ShortHistory>) {
        self.opts.short_history = p;
    }

    /// Versions of keys with a short history ([`Options::short_history`]) at or below `ts`
    /// that are shadowed by a newer version at or below `ts` may be dropped by later
    /// compactions, whatever the history watermark; readers must not read such keys below
    /// it. Kept in memory only: after an open it starts at 0 (the history watermark rules).
    pub fn set_short_watermark(&mut self, ts: u64) {
        self.short_watermark = self.short_watermark.max(ts);
    }

    pub fn gc_watermark(&self) -> u64 {
        self.gc_watermark
    }

    /// Compact everything down to the last non-empty level (tests, maintenance).
    pub fn compact_all(&mut self) -> Result<()> {
        self.flush()?;
        for l in 0..self.opts.max_levels - 1 {
            let inputs = self.levels[l].clone();
            if inputs.is_empty() {
                continue;
            }
            self.compact(l, inputs)?;
        }
        Ok(())
    }

    /// [`Db::compact_all`], then the last level rewritten in place: afterwards no live
    /// table holds a version the watermarks let go (a deleted key below them is in no
    /// table), and no log holds anything a table does not (the flush retired the logs).
    pub fn compact_full(&mut self) -> Result<()> {
        self.compact_all()?;
        let last = self.opts.max_levels - 1;
        let inputs = self.levels[last].clone();
        if !inputs.is_empty() {
            self.compact(last, inputs)?;
        }
        Ok(())
    }

    /// Newest value of `key` at or below `ts` (`u64::MAX`: latest).
    pub fn get(&self, key: &[u8], ts: u64) -> Result<Option<Vec<u8>>> {
        if let Some(v) = self.mem.get(key, ts) {
            return Ok(v.map(|v| v.to_vec()));
        }
        for i in self.imm.iter().rev() {
            if let Some(v) = i.mem.get(key, ts) {
                return Ok(v.map(|v| v.to_vec()));
            }
        }
        for (_, t) in &self.levels[0] {
            if let Some(v) = t.get(key, ts)? {
                return Ok(v);
            }
        }
        for lv in &self.levels[1..] {
            let i = lv.partition_point(|t| t.0.largest.as_slice() < key);
            if let Some((m, t)) = lv.get(i)
                && m.smallest.as_slice() <= key
                && let Some(v) = t.get(key, ts)?
            {
                return Ok(v);
            }
        }
        Ok(None)
    }

    /// A cursor over the keys visible at `ts`.
    pub fn iter(&self, ts: u64) -> DbIter<'_> {
        let mut srcs = vec![Src::Mem(MemSrc { mem: &self.mem, it: None, cur: None })];
        for i in self.imm.iter().rev() {
            srcs.push(Src::Mem(MemSrc { mem: &i.mem, it: None, cur: None }));
        }
        for (_, t) in &self.levels[0] {
            srcs.push(Src::Tab(TableIter::new(t)));
        }
        for lv in &self.levels[1..] {
            if !lv.is_empty() {
                srcs.push(Src::Lvl(LevelIter { tables: lv, idx: 0, it: None }));
            }
        }
        DbIter { srcs, ts, key: vec![], val: vec![], vts: 0, valid: false, upper: None, active: vec![] }
    }

    /// The next page of a reading of the stored versions (about `max_bytes`, at least one
    /// version unless none is left; empty once [`VersionCursor::done`]).
    pub fn next_versions(&self, cur: &mut VersionCursor, max_bytes: usize) -> Result<Vec<Version>> {
        self.iter(u64::MAX).versions_page(cur, max_bytes)
    }

    fn is_empty_tree(&self) -> bool {
        self.mem.is_empty() && self.imm.is_empty() && self.levels.iter().all(|l| l.is_empty()) && self.flushing.is_none() && self.compacting.is_none()
    }

    /// Start a [`BulkLoad`]: the tree must be empty (no version stored).
    pub fn bulk_load(&self) -> Result<BulkLoad> {
        if self.is_poisoned() {
            return Err(Error::Poisoned);
        }
        if !self.is_empty_tree() {
            return Err(Error::Invalid("a bulk load needs an empty tree".into()));
        }
        Ok(BulkLoad {
            env: self.env(),
            b: TableBuilder::new(self.opts.block_size, self.opts.bloom_bits_per_key),
            tables: vec![],
            last: None,
            max_ts: 0,
            entries: 0,
            bytes: 0,
            peak: 0,
        })
    }

    /// Install a [`BulkLoad`]'s tables in the last level, in one manifest edit that also
    /// records `last_ts` as the tree's newest version (it must not be below a loaded
    /// version) and raises the garbage collection watermark to `gc_watermark` (the source's,
    /// so that reads below it are refused here as there). The tree must still be empty.
    pub fn finish_bulk_load(&mut self, mut load: BulkLoad, last_ts: u64, gc_watermark: u64) -> Result<()> {
        if self.is_poisoned() {
            return Err(Error::Poisoned);
        }
        if !self.is_empty_tree() {
            return Err(Error::Invalid("a bulk load needs an empty tree".into()));
        }
        if load.max_ts > last_ts {
            return Err(Error::Invalid(format!("bulk load holds version {} above the newest version {last_ts}", load.max_ts)));
        }
        if load.b.entries() > 0 {
            load.write_table()?;
        }
        let last = self.opts.max_levels - 1;
        let mut edits: Vec<Edit> = load.tables.iter().map(|(m, _)| Edit::AddTable { level: last as u8, meta: m.clone() }).collect();
        edits.push(Edit::NextId(self.ids.load(AtOrd::SeqCst)));
        edits.push(Edit::LastTs(last_ts.max(self.hlc.last())));
        let wm = gc_watermark.max(self.gc_watermark);
        if wm > self.gc_watermark {
            edits.push(Edit::GcWatermark(wm));
        }
        self.write_manifest(&edits)?;
        self.hlc.observe(last_ts);
        self.gc_watermark = wm;
        self.levels[last] = std::mem::take(&mut load.tables);
        self.levels[last].sort_by(|a, b| a.0.smallest.cmp(&b.0.smallest));
        self.stats.bytes_compacted += load.bytes;
        self.epoch += 1;
        Ok(())
    }

    /// Tables per level (for tests and monitoring).
    pub fn level_counts(&self) -> Vec<usize> {
        self.levels.iter().map(|l| l.len()).collect()
    }

    /// Memory this tree holds itself: memtable and its tables' indexes (cached blocks
    /// and filters are the node's, see [`Node::cache_used`]).
    pub fn mem_usage(&self) -> usize {
        self.mem.bytes() + self.imm.iter().map(|i| i.mem.bytes()).sum::<usize>() + self.levels.iter().flatten().map(|t| t.1.mem_size()).sum::<usize>()
    }

    pub fn cache_stats(&self) -> (u64, u64) {
        self.node.cache.stats()
    }

    pub fn node(&self) -> &Arc<Node> {
        &self.node
    }

    /// The storage check of the tree (`oliviadb check`): every table scrubbed from its file
    /// ([`Table::scrub`]: checksums of every block, index and filter partition, entry
    /// order), each table's entry count, smallest and largest key and newest version
    /// against the manifest, the tables of each level below 0 in key order without
    /// overlaps, and no table newer than the tree's last version. Read-only.
    pub fn check(&self) -> TreeCheck {
        let mut c = TreeCheck {
            last_ts: self.hlc.last(),
            memtable_entries: (self.mem.len() + self.imm.iter().map(|i| i.mem.len()).sum::<usize>()) as u64,
            ..Default::default()
        };
        for (l, lv) in self.levels.iter().enumerate() {
            let mut prev_largest: Option<&[u8]> = None;
            for (m, t) in lv {
                c.tables += 1;
                let s = t.scrub();
                c.blocks += s.blocks;
                c.entries += s.entries;
                let at = format!("table {} (level {l})", table_name(m.id));
                for p in &s.problems {
                    c.problems.push(format!("{at}: {p}"));
                }
                if s.problems.is_empty() {
                    if s.entries != m.entries {
                        c.problems.push(format!("{at}: {} entries, the manifest says {}", s.entries, m.entries));
                    }
                    if s.smallest.as_ref().is_some_and(|(k, ts)| *k != m.smallest || *ts != m.smallest_ts)
                        || s.largest.as_ref().is_some_and(|(k, ts)| *k != m.largest || *ts != m.largest_ts)
                    {
                        c.problems.push(format!("{at}: key range differs from the manifest"));
                    }
                    if s.max_ts != m.max_ts {
                        c.problems.push(format!("{at}: newest version {} , the manifest says {}", s.max_ts, m.max_ts));
                    }
                }
                if m.max_ts > c.last_ts {
                    c.problems.push(format!("{at}: holds version {} above the tree's last version {}", m.max_ts, c.last_ts));
                }
                if l > 0 {
                    if let Some(p) = prev_largest
                        && p >= m.smallest.as_slice()
                    {
                        c.problems.push(format!("{at}: overlaps or precedes the table before it on level {l}"));
                    }
                    prev_largest = Some(&m.largest);
                }
            }
        }
        c
    }

    /// Fault-free full scan of every stored entry (all versions), for checks.
    pub fn verify(&self) -> Result<u64> {
        let mut n = 0;
        for lv in &self.levels {
            for (m, t) in lv {
                let mut it = TableIter::new(t);
                it.seek_first()?;
                let mut c = 0;
                while it.valid() {
                    c += 1;
                    it.next()?;
                }
                if c != m.entries {
                    return Err(Error::Corruption(format!("table {}: {} entries, manifest says {}", m.id, c, m.entries)));
                }
                n += c;
            }
        }
        Ok(n + self.mem.len() as u64 + self.imm.iter().map(|i| i.mem.len() as u64).sum::<u64>())
    }
}

/// The bytes and description of the table holding a memtable.
fn build_table(mem: &Memtable, id: u64, block_size: usize, bloom_bits_per_key: usize) -> (Vec<u8>, TableMeta) {
    let mut b = TableBuilder::new(block_size, bloom_bits_per_key);
    for (k, v) in mem.iter() {
        b.add(&k.key, k.ver.0, v.as_deref());
    }
    b.finish(id)
}

/// Write a table file and sync it.
fn write_table(env: &Env, bytes: &[u8], id: u64) -> JobResult<Arc<Table>> {
    let path = join(&env.dir, &table_name(id));
    let r = (|| {
        let mut f = env.vfs.create(&path)?;
        f.append(bytes)?;
        f.sync()?;
        Ok(())
    })();
    if let Err(e) = r {
        return Err(JobError { write: Some(format!("table {}", table_name(id))), e });
    }
    Table::open_written(id, env.vfs.clone(), &path, env.node.clone(), bytes).map(Arc::new).map_err(|e| JobError { write: None, e })
}

/// Merge a compaction's tables and write its output (any thread). Table ids come from
/// the tree's counter.
fn run_compaction(plan: CompactPlan, env: &Env) -> JobResult<CompactOut> {
    let je = |e: Error| JobError { write: None, e };
    let wm = plan.wm;
    // Merge every entry of the inputs in internal-key order.
    let srcs: Vec<Arc<Table>> = plan.inputs.iter().chain(plan.overlaps.iter()).map(|t| t.1.clone()).collect();
    let mut its: Vec<TableIter> = srcs.iter().map(|t| TableIter::new(t)).collect();
    for it in its.iter_mut() {
        it.seek_first().map_err(je)?;
    }
    // Each output table is written as soon as it is full: holding them all until the end
    // made a compaction's whole output resident at once (hundreds of MiB for a compaction
    // into a large level).
    let mut tables = vec![];
    let mut bytes_out = 0;
    let mut write_out = |bytes: Vec<u8>, meta: TableMeta| -> JobResult<()> {
        let t = write_table(env, &bytes, meta.id)?;
        bytes_out += bytes.len() as u64;
        tables.push((meta, t));
        Ok(())
    };
    let mut b = TableBuilder::new(env.block_size, env.bloom_bits_per_key);
    let mut cur_key: Option<Vec<u8>> = None;
    let mut kept_old = false;
    let mut key_wm = wm;
    let mut n: u64 = 0;
    loop {
        n += 1;
        if n.is_multiple_of(4096) && env.cancel.load(AtOrd::Relaxed) {
            return Err(je(Error::Invalid("compaction cancelled".into())));
        }
        let mut best: Option<usize> = None;
        for (i, it) in its.iter().enumerate() {
            if !it.valid() {
                continue;
            }
            best = match best {
                None => Some(i),
                Some(j) => {
                    if cmp_ikey(it.key(), it.ts(), its[j].key(), its[j].ts()) == Ordering::Less {
                        Some(i)
                    } else {
                        Some(j)
                    }
                }
            };
        }
        let Some(i) = best else { break };
        let (key, ts) = (its[i].key().to_vec(), its[i].ts());
        let val = its[i].value().map(|v| v.to_vec());
        its[i].next().map_err(je)?;
        let new_key = cur_key.as_deref() != Some(key.as_slice());
        if new_key {
            key_wm = match &plan.short {
                Some((swm, p)) if (p.0)(&key) => *swm,
                _ => wm,
            };
            // Split outputs only between keys, so a key's versions share one table.
            if b.approx_size() >= env.table_target_bytes && b.entries() > 0 {
                let full = std::mem::replace(&mut b, TableBuilder::new(env.block_size, env.bloom_bits_per_key));
                let (bytes, meta) = full.finish(env.ids.fetch_add(1, AtOrd::SeqCst));
                write_out(bytes, meta)?;
            }
            cur_key = Some(key.clone());
            kept_old = false;
        }
        let emit = if ts > key_wm {
            true
        } else if !kept_old {
            kept_old = true;
            !(val.is_none() && plan.bottommost)
        } else {
            false
        };
        if emit {
            b.add(&key, ts, val.as_deref());
        }
    }
    if b.entries() > 0 {
        let (bytes, meta) = b.finish(env.ids.fetch_add(1, AtOrd::SeqCst));
        write_out(bytes, meta)?;
    }
    drop(write_out);
    drop(its);
    Ok(CompactOut { plan, tables, bytes: bytes_out })
}

/// What [`Db::check`] found.
#[derive(Debug, Default, Clone)]
pub struct TreeCheck {
    pub tables: u64,
    pub blocks: u64,
    /// Entries (all versions) in tables.
    pub entries: u64,
    pub memtable_entries: u64,
    pub last_ts: u64,
    pub problems: Vec<String>,
}

impl Drop for Db {
    fn drop(&mut self) {
        self.abandon_jobs();
        self.node.mem_sub(self.mem.bytes() + self.imm.iter().map(|i| i.mem.bytes()).sum::<usize>());
    }
}

struct MemSrc<'a> {
    mem: &'a Memtable,
    it: Option<std::collections::btree_map::Range<'a, IKey, Option<Vec<u8>>>>,
    cur: Option<(&'a IKey, &'a Option<Vec<u8>>)>,
}

struct LevelIter<'a> {
    tables: &'a [Tab],
    idx: usize,
    it: Option<TableIter<'a>>,
}

impl<'a> LevelIter<'a> {
    /// Position at the first entry at or after (`key`, version `ts`) in internal-key order.
    fn seek_at(&mut self, key: &[u8], ts: u64) -> Result<()> {
        let idx = self.tables.partition_point(|t| t.0.largest.as_slice() < key);
        // Still in the table the iterator is in: seek with it (no new table iterator). A
        // search of the current block first (before the table's index) was tried and dropped:
        // a listing's skip over a child's subtree leaves the block nearly always (a customer's
        // subtree is several blocks), and the failed search cost the probe's page about 20%.
        if idx == self.idx
            && let Some(it) = self.it.as_mut()
        {
            it.seek(key, ts)?;
            if it.valid() {
                return Ok(());
            }
        }
        self.idx = idx;
        self.it = None;
        while self.idx < self.tables.len() {
            let mut it = TableIter::new(&self.tables[self.idx].1);
            it.seek(key, ts)?;
            if it.valid() {
                self.it = Some(it);
                return Ok(());
            }
            self.idx += 1;
        }
        Ok(())
    }
    fn next(&mut self) -> Result<()> {
        let Some(it) = self.it.as_mut() else {
            return Ok(());
        };
        it.next()?;
        if it.valid() {
            return Ok(());
        }
        self.it = None;
        while self.idx + 1 < self.tables.len() {
            self.idx += 1;
            let mut it = TableIter::new(&self.tables[self.idx].1);
            it.seek_first()?;
            if it.valid() {
                self.it = Some(it);
                return Ok(());
            }
        }
        Ok(())
    }
}

/// An internal entry: key, version, value (`None`: tombstone).
type Entry<'e> = (&'e [u8], u64, Option<&'e [u8]>);

enum Src<'a> {
    Mem(MemSrc<'a>),
    Tab(TableIter<'a>),
    Lvl(LevelIter<'a>),
}

impl<'a> Src<'a> {
    fn seek(&mut self, key: &[u8]) -> Result<()> {
        self.seek_at(key, u64::MAX)
    }
    /// Position at the first entry at or after (`key`, version `ts`) in internal-key order.
    fn seek_at(&mut self, key: &[u8], ts: u64) -> Result<()> {
        match self {
            Src::Mem(m) => {
                let mut it = m.mem.range_from_at(key, ts);
                m.cur = it.next();
                m.it = Some(it);
                Ok(())
            }
            Src::Tab(t) => t.seek(key, ts),
            Src::Lvl(l) => l.seek_at(key, ts),
        }
    }
    fn next(&mut self) -> Result<()> {
        match self {
            Src::Mem(m) => {
                m.cur = m.it.as_mut().and_then(|i| i.next());
                Ok(())
            }
            Src::Tab(t) => t.next(),
            Src::Lvl(l) => l.next(),
        }
    }
    #[inline]
    fn cur(&self) -> Option<Entry<'_>> {
        match self {
            Src::Mem(m) => m.cur.map(|(k, v)| (k.key.as_slice(), k.ver.0, v.as_deref())),
            Src::Tab(t) => t.valid().then(|| (t.key(), t.ts(), t.value())),
            Src::Lvl(l) => l.it.as_ref().filter(|i| i.valid()).map(|t| (t.key(), t.ts(), t.value())),
        }
    }
}

/// One stored version: key, version, value (`None`: a tombstone).
pub type Version = (Vec<u8>, u64, Option<Vec<u8>>);

/// A reading of a tree's stored versions (every version of every key, tombstones included,
/// as far as compaction kept them) in pages of bounded size: [`Db::next_versions`] returns
/// the next page and moves the cursor. Only the cursor's position is kept between pages,
/// not a hold on the tree: the tree goes on committing, flushing and compacting in between,
/// and each page reads it as it is then. Versions newer than the bound given at the start
/// are left out, so the whole reading is the tree's history up to that version; a version
/// the garbage collection watermark lets go may be dropped by a compaction between pages
/// (read [`Db::gc_watermark`] when the reading ends: versions above it are all there).
///
/// Order: internal-key order, key ascending and each key's versions newest first, the
/// order of a table, so [`BulkLoad`] takes the pages as they come.
#[derive(Debug, Clone)]
pub struct VersionCursor {
    upto: u64,
    after: Option<(Vec<u8>, u64)>,
    done: bool,
    read: u64,
}

impl VersionCursor {
    /// A reading of the versions at or below `upto` (the tree's [`Db::last_ts`] when the
    /// reading starts: the history as of then).
    pub fn new(upto: u64) -> VersionCursor {
        VersionCursor { upto, after: None, done: false, read: 0 }
    }

    /// The version bound.
    pub fn upto(&self) -> u64 {
        self.upto
    }

    /// Every version has been returned.
    pub fn done(&self) -> bool {
        self.done
    }

    /// Versions returned so far.
    pub fn read(&self) -> u64 {
        self.read
    }
}

/// A load of versions into an empty tree, in internal-key order (key ascending, each
/// key's versions newest first: the order of [`VersionCursor`]), whatever the order of the
/// versions themselves. Versions go straight into tables of the last level, written as each
/// fills ([`Options::table_target_bytes`], split only between keys as a compaction does),
/// so memory holds one table's bytes at most, whatever the size of the load; nothing is
/// logged. The tree sees none of it until [`Db::finish_bulk_load`] puts the tables in its
/// manifest in one edit, so a crash before that leaves the tree empty (the files written are
/// orphans, removed at the next open).
///
/// Used to rebuild a replica from another tree's history: replicated commits
/// ([`Db::apply_replicated`]) must come in version order, which a reading in key order is
/// not.
pub struct BulkLoad {
    env: Env,
    b: TableBuilder,
    tables: Vec<Tab>,
    last: Option<(Vec<u8>, u64)>,
    max_ts: u64,
    entries: u64,
    bytes: u64,
    /// The largest buffered table seen (bytes).
    peak: usize,
}

impl BulkLoad {
    /// Add a version; it must follow the previous one in internal-key order.
    pub fn add(&mut self, key: &[u8], ts: u64, val: Option<&[u8]>) -> Result<()> {
        if let Some((lk, lt)) = &self.last {
            if cmp_ikey(lk, *lt, key, ts) != Ordering::Less {
                return Err(Error::Invalid(format!(
                    "bulk load out of order: {} version {ts} does not follow {} version {lt}",
                    crate::table::hexs(key),
                    crate::table::hexs(lk)
                )));
            }
            // A full table is written when the key changes: a key's versions share one
            // table (tables of a level do not overlap in keys).
            if lk.as_slice() != key && self.b.approx_size() >= self.env.table_target_bytes {
                self.write_table()?;
            }
        }
        self.b.add(key, ts, val);
        self.peak = self.peak.max(self.b.approx_size());
        self.max_ts = self.max_ts.max(ts);
        self.entries += 1;
        match &mut self.last {
            Some((lk, lt)) => {
                lk.clear();
                lk.extend_from_slice(key);
                *lt = ts;
            }
            None => self.last = Some((key.to_vec(), ts)),
        }
        Ok(())
    }

    fn write_table(&mut self) -> Result<()> {
        let full = std::mem::replace(&mut self.b, TableBuilder::new(self.env.block_size, self.env.bloom_bits_per_key));
        let (bytes, meta) = full.finish(self.env.ids.fetch_add(1, AtOrd::SeqCst));
        let t = write_table(&self.env, &bytes, meta.id).map_err(|je| je.e)?;
        self.bytes += bytes.len() as u64;
        self.tables.push((meta, t));
        Ok(())
    }

    /// Bytes of the table being built (held in memory until it is written).
    pub fn buffered_bytes(&self) -> usize {
        self.b.approx_size()
    }

    /// The most bytes a table being built held at once during this load.
    pub fn peak_buffered_bytes(&self) -> usize {
        self.peak
    }

    /// Versions added.
    pub fn entries(&self) -> u64 {
        self.entries
    }
}

/// Cursor over the user keys visible at a timestamp, in key order.
pub struct DbIter<'a> {
    srcs: Vec<Src<'a>>,
    ts: u64,
    key: Vec<u8>,
    val: Vec<u8>,
    /// The version of the current value.
    vts: u64,
    valid: bool,
    /// Keys at or above this are not returned ([`DbIter::set_upper_bound`]).
    upper: Option<Vec<u8>>,
    /// The sources that have entries below the bound, by index: a read of one range
    /// usually finds it in one source (one level of tables), and the merge then compares
    /// with that source only.
    active: Vec<usize>,
}

impl<'a> DbIter<'a> {
    /// The iteration ends before `upper` (exclusive): no key at or above it is returned,
    /// and sources whose next entry is at or above it are left out of the merge. Takes
    /// effect at the next [`DbIter::seek`]. As RocksDB's `iterate_upper_bound`
    /// (`ReadOptions`, rocksdb/include/rocksdb/options.h).
    pub fn set_upper_bound(&mut self, upper: Option<Vec<u8>>) {
        self.upper = upper;
    }

    fn below_upper(&self, s: usize) -> bool {
        match self.srcs[s].cur() {
            None => false,
            Some((k, _, _)) => self.upper.as_deref().is_none_or(|u| k < u),
        }
    }

    /// Position at the first visible key >= `key`.
    ///
    /// A forward seek (past the current key) leaves alone every source whose next entry is
    /// already at or past `key`: its entries before that one were consumed, so they lie at or
    /// before the current key, below `key`, and that entry is the first at or past `key`.
    /// Listings that skip each child's subtree seek forward once per child; most sources hold
    /// nothing of the subtree and need no new search.
    pub fn seek(&mut self, key: &[u8]) -> Result<()> {
        let forward = self.valid && key > self.key.as_slice();
        for s in self.srcs.iter_mut() {
            if forward && s.cur().is_none_or(|(k, _, _)| k >= key) {
                continue;
            }
            s.seek(key)?;
        }
        // The vector is reused (a listing seeks once per child).
        let mut active = std::mem::take(&mut self.active);
        active.clear();
        active.extend((0..self.srcs.len()).filter(|&s| self.below_upper(s)));
        self.active = active;
        self.settle()
    }

    // A fallible cursor step, not an Iterator.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Result<()> {
        self.settle()
    }

    pub fn valid(&self) -> bool {
        self.valid
    }
    pub fn key(&self) -> &[u8] {
        &self.key
    }
    pub fn value(&self) -> &[u8] {
        &self.val
    }

    /// The version (commit timestamp) of the current value.
    pub fn version(&self) -> u64 {
        self.vts
    }

    fn min_src(&self) -> Option<usize> {
        let mut best: Option<(usize, &[u8], u64)> = None;
        for &i in &self.active {
            if let Some((k, t, _)) = self.srcs[i].cur() {
                match best {
                    Some((_, bk, bt)) if cmp_ikey(k, t, bk, bt) != Ordering::Less => {}
                    _ => best = Some((i, k, t)),
                }
            }
        }
        best.map(|b| b.0)
    }

    /// Every stored version of every key (newest per key first), tombstones included:
    /// the tree's history as far as compaction kept it (replication snapshots that keep
    /// "as of" reads working).
    pub fn all_versions(&mut self) -> Result<Vec<Version>> {
        for s in self.srcs.iter_mut() {
            s.seek(&[])?;
        }
        let mut out: Vec<Version> = vec![];
        self.upper = None;
        self.active = (0..self.srcs.len()).collect();
        while let Some(i) = self.min_src() {
            let (k, t, v) = self.srcs[i].cur().unwrap();
            // The same version in two places (a flush in progress): keep the first.
            if out.last().is_none_or(|(lk, lt, _)| lk.as_slice() != k || *lt != t) {
                out.push((k.to_vec(), t, v.map(|x| x.to_vec())));
            }
            self.srcs[i].next()?;
        }
        Ok(out)
    }

    /// The stored versions after the cursor's position, at or below its version bound, in
    /// internal-key order, until about `max_bytes` (at least one version unless none is
    /// left); the cursor moves past them. See [`VersionCursor`].
    fn versions_page(&mut self, cur: &mut VersionCursor, max_bytes: usize) -> Result<Vec<Version>> {
        let mut out: Vec<Version> = vec![];
        if cur.done {
            return Ok(out);
        }
        match &cur.after {
            None => {
                for s in self.srcs.iter_mut() {
                    s.seek(&[])?;
                }
            }
            // What follows (k, t): the older versions of k, then the next keys (the
            // smallest key after k is k followed by a zero byte).
            Some((k, t)) if *t > 0 => {
                for s in self.srcs.iter_mut() {
                    s.seek_at(k, t - 1)?;
                }
            }
            Some((k, _)) => {
                let mut next = k.clone();
                next.push(0);
                for s in self.srcs.iter_mut() {
                    s.seek_at(&next, u64::MAX)?;
                }
            }
        }
        self.upper = None;
        self.active = (0..self.srcs.len()).collect();
        let mut bytes = 0;
        while bytes < max_bytes.max(1) {
            let Some(i) = self.min_src() else {
                cur.done = true;
                break;
            };
            let (k, t, v) = self.srcs[i].cur().unwrap();
            // Versions committed after the reading began are not part of it; the same
            // version in two places (a flush in progress) goes once.
            let dup = out.last().is_some_and(|(lk, lt, _)| lk.as_slice() == k && *lt == t);
            if t <= cur.upto && !dup {
                bytes += k.len() + v.map_or(0, |x| x.len()) + 16;
                out.push((k.to_vec(), t, v.map(|x| x.to_vec())));
            }
            self.srcs[i].next()?;
        }
        if let Some((k, t, _)) = out.last() {
            cur.after = Some((k.clone(), *t));
        }
        cur.read += out.len() as u64;
        Ok(out)
    }

    /// Advance to the next user key that has a live version at the read timestamp.
    fn settle(&mut self) -> Result<()> {
        loop {
            let Some(i) = self.min_src() else {
                self.valid = false;
                return Ok(());
            };
            #[cfg(feature = "test-iterator-work")]
            crate::iterator_work::visit();
            self.key.clear();
            self.key.extend_from_slice(self.srcs[i].cur().unwrap().0);
            let mut found: Option<bool> = None; // Some(true) live, Some(false) tombstone
            // Consume every version of this key from every source, newest first.
            loop {
                let mut progressed = false;
                let mut a = 0;
                while a < self.active.len() {
                    let s = self.active[a];
                    while let Some((k, t, v)) = self.srcs[s].cur() {
                        if k != self.key.as_slice() {
                            break;
                        }
                        if found.is_none() && t <= self.ts {
                            match v {
                                Some(v) => {
                                    self.val.clear();
                                    self.val.extend_from_slice(v);
                                    self.vts = t;
                                    found = Some(true);
                                }
                                None => found = Some(false),
                            }
                        }
                        self.srcs[s].next()?;
                        progressed = true;
                    }
                    if self.below_upper(s) {
                        a += 1;
                    } else {
                        // Exhausted or past the bound: out of the merge.
                        self.active.remove(a);
                    }
                }
                if !progressed {
                    break;
                }
            }
            if found == Some(true) {
                self.valid = true;
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
mod probe_tests {
    use super::*;
    use crate::clock::ManualClock;
    use crate::sim::SimVfs;

    #[test]
    fn replication_hooks() {
        let vfs: Arc<dyn Vfs> = SimVfs::new(1);
        let clock = Arc::new(ManualClock::new(1000));
        let mut p = Db::open(vfs.clone(), "p", Options::tiny(), clock.clone()).unwrap();
        let mut s = Db::open(vfs.clone(), "s", Options::tiny(), Arc::new(ManualClock::new(10))).unwrap();
        let seen: Arc<std::sync::Mutex<Vec<(u64, usize)>>> = Arc::default();
        let s2 = seen.clone();
        p.set_commit_tap(Some(Arc::new(move |ts, ops| s2.lock().unwrap().push((ts, ops.len())))));
        let t1 = p.commit(&[(b"a".to_vec(), Some(b"1".to_vec()))]).unwrap();
        let t2 = p.commit(&[(b"b".to_vec(), Some(b"2".to_vec())), (b"a".to_vec(), None)]).unwrap();
        assert_eq!(*seen.lock().unwrap(), [(t1, 1), (t2, 2)]);
        // The follower applies at the same versions, though its clock is far behind.
        s.apply_replicated(t1, &[(b"a".to_vec(), Some(b"1".to_vec()))]).unwrap();
        s.apply_replicated(t2, &[(b"b".to_vec(), Some(b"2".to_vec())), (b"a".to_vec(), None)]).unwrap();
        assert!(s.apply_replicated(t2, &[]).is_err());
        assert_eq!(s.get(b"a", t1).unwrap(), Some(b"1".to_vec()));
        assert_eq!(s.get(b"a", t2).unwrap(), None);
        // Its own next version is above every replicated one.
        assert!(s.commit(&[(b"c".to_vec(), Some(b"3".to_vec()))]).unwrap() > t2);
        // The visible limit.
        assert_eq!(p.visible_ts(), u64::MAX);
        p.set_visible_limit(Some(t1));
        assert_eq!(p.get(b"b", p.visible_ts()).unwrap(), None);
        assert_eq!(p.get(b"a", p.visible_ts()).unwrap(), Some(b"1".to_vec()));
    }

    /// An upper bound changes nothing but where the iteration ends: over memtables, level-0
    /// tables and levels, with versions, tombstones and a transaction's own writes, the
    /// bounded iteration is the unbounded one cut at the bound (the reference: the same
    /// iterator without a bound, whose merge the earlier tests fixed).
    #[test]
    fn an_upper_bound_only_cuts_the_iteration() {
        for seed in 1..=40u64 {
            let vfs: Arc<dyn Vfs> = SimVfs::new(seed);
            let clock = Arc::new(ManualClock::new(1000));
            let mut db = Db::open(vfs, "b", Options::tiny(), clock.clone()).unwrap();
            let mut r = crate::rng::Rng::new(seed);
            let key = |r: &mut crate::rng::Rng| -> Vec<u8> { (0..1 + r.below(3)).map(|_| b"abc\xff"[r.below(4) as usize]).collect() };
            let mut versions = vec![];
            for round in 0..30 {
                let ops: Vec<(Vec<u8>, Option<Vec<u8>>)> =
                    (0..1 + r.below(6)).map(|i| (key(&mut r), (r.below(4) != 0).then(|| format!("{round}.{i}").into_bytes()))).collect();
                clock.advance(1);
                versions.push(db.commit(&ops).unwrap());
                match r.below(8) {
                    0 => db.flush().unwrap(),
                    1 => db.compact_all().unwrap(),
                    _ => {}
                }
            }
            let collect = |it: &mut crate::txn::TxnIter, start: &[u8]| {
                it.seek(start).unwrap();
                let mut v = vec![];
                while it.valid() {
                    v.push((it.key().to_vec(), it.value().to_vec()));
                    it.next().unwrap();
                }
                v
            };
            for _ in 0..60 {
                let ts = versions[r.below(versions.len() as u64) as usize];
                let mut txn = crate::txn::Txn::new(ts);
                if r.below(2) == 0 {
                    for _ in 0..r.below(4) {
                        let (k, v) = (key(&mut r), (r.below(3) != 0).then(|| b"own".to_vec()));
                        txn.restore({
                            let mut w = std::collections::BTreeMap::new();
                            w.insert(k, v);
                            w
                        });
                    }
                }
                let (start, upper) = (key(&mut r), key(&mut r));
                let all = collect(&mut txn.iter(&db), &start);
                let mut it = txn.iter(&db);
                it.set_upper_bound(Some(upper.clone()));
                let cut: Vec<_> = all.iter().filter(|(k, _)| *k < upper).cloned().collect();
                assert_eq!(collect(&mut it, &start), cut, "seed {seed} start {start:?} upper {upper:?} ts {ts}");
            }
        }
    }

    /// Seeks on an iterator already in use (forward ones keep the sources at or past the
    /// target, and a level keeps its table iterator) land where a fresh
    /// iterator's seek lands: random histories over memtables, level-0 tables and levels,
    /// random sequences of forward and backward seeks and steps, each compared with a model
    /// of the history (an ordered map of every committed version: the visible value of a key
    /// at a version is its newest version at or below it).
    #[test]
    fn seeks_from_a_position_land_where_fresh_seeks_land() {
        for seed in 1..=40u64 {
            let vfs: Arc<dyn Vfs> = SimVfs::new(seed);
            let clock = Arc::new(ManualClock::new(1000));
            let mut opts = Options::tiny();
            opts.block_size = 128;
            // Several tables per level: a seek may stay in a level's table or leave it.
            opts.table_target_bytes = 256;
            let mut db = Db::open(vfs, "s", opts, clock.clone()).unwrap();
            let mut r = crate::rng::Rng::new(seed);
            let key = |r: &mut crate::rng::Rng| -> Vec<u8> { (0..1 + r.below(4)).map(|_| b"abcd\xff"[r.below(5) as usize]).collect() };
            let mut versions = vec![];
            type History = std::collections::BTreeMap<Vec<u8>, Vec<(u64, Option<Vec<u8>>)>>;
            let mut model: History = Default::default();
            for round in 0..40 {
                let ops: Vec<(Vec<u8>, Option<Vec<u8>>)> =
                    (0..1 + r.below(8)).map(|i| (key(&mut r), (r.below(4) != 0).then(|| format!("{round}.{i}").into_bytes()))).collect();
                clock.advance(1);
                let v = db.commit(&ops).unwrap();
                for (k, val) in &ops {
                    model.entry(k.clone()).or_default().push((v, val.clone()));
                }
                versions.push(v);
                match r.below(6) {
                    0 => db.flush().unwrap(),
                    1 => db.compact_all().unwrap(),
                    _ => {}
                }
            }
            let at = |it: &DbIter| it.valid().then(|| (it.key().to_vec(), it.value().to_vec()));
            for _ in 0..40 {
                let ts = versions[r.below(versions.len() as u64) as usize];
                let mut it = db.iter(ts);
                for _ in 0..30 {
                    if r.below(3) == 0 {
                        it.next().unwrap();
                        continue;
                    }
                    let k = key(&mut r);
                    it.seek(&k).unwrap();
                    // The model: the first key at or past k with a live value at ts (the last
                    // write of a version wins, as in a commit's batch).
                    let want =
                        model.range(k.clone()..).find_map(|(mk, vs)| vs.iter().rfind(|(v, _)| *v <= ts).and_then(|(_, x)| x.clone()).map(|x| (mk.clone(), x)));
                    assert_eq!(at(&it), want, "seed {seed} seek {k:?} at {ts}");
                }
            }
        }
    }

    #[test]
    fn point_reads_through_shared_node() {
        let node = Node::new(1 << 20, 4, usize::MAX);
        let vfs: Arc<dyn Vfs> = SimVfs::new(3);
        let mut dbs = vec![];
        for r in 0..8 {
            let opts = Options { node: Some(node.clone()), ..Options::tiny() };
            let mut db = Db::open(vfs.clone(), &format!("r{r}"), opts, Arc::new(ManualClock::new(1))).unwrap();
            for b in 0..20 {
                let ops: Vec<(Vec<u8>, Option<Vec<u8>>)> =
                    (0..50).map(|k| (format!("k{:05}", b * 50 + k).into_bytes(), Some(vec![(b + 20 * r) as u8; 40]))).collect();
                db.commit(&ops).unwrap();
            }
            db.flush().unwrap();
            dbs.push(db);
        }
        for (r, db) in dbs.iter().enumerate() {
            assert_eq!(db.get(b"k00123", u64::MAX).unwrap(), Some(vec![(2 + 20 * r) as u8; 40]), "range {r}");
            let mut it = db.iter(u64::MAX);
            it.seek(b"k00500").unwrap();
            assert_eq!(it.value(), &[(10 + 20 * r) as u8; 40][..], "range {r}");
            assert_eq!(db.get(b"k99999", u64::MAX).unwrap(), None);
        }
        assert!(node.open_files() <= 4, "{}", node.open_files());
        assert!(node.file_opens() >= 8);
        let (h, m) = dbs[0].cache_stats();
        assert!(m > 0 && h + m > 0);
    }
}
