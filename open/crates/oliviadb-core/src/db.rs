// SPDX-License-Identifier: Apache-2.0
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
use crate::table::{Codec, Table, TableBuilder, TableIter, TableMeta, TableRevIter, cmp_ikey};
use crate::vfs::{VFile, Vfs, join, shown};
use crate::wal;
use std::borrow::Borrow;
use std::cmp::Ordering;
use std::collections::{BTreeMap, VecDeque};
use std::ops::Bound;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering as AtOrd};
use std::thread::JoinHandle;

#[derive(Debug, Clone)]
pub struct Options {
    /// Flush the memtable when its counted size reaches this.
    pub memtable_bytes: usize,
    pub block_size: usize,
    pub bloom_bits_per_key: usize,
    /// How data blocks are stored in tables written from now on (`none` or `lz4`; default
    /// `none`, or the environment variable `OLIVIADB_TABLE_COMPRESSION`); tables
    /// already on disk are read whatever their codec, and compaction rewrites them with this one.
    pub compression: Codec,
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
    /// Most bytes of edits kept after the manifest's snapshot before it is rewritten (open
    /// replays them all): a snapshot above `manifest_rotate_bytes` is rewritten when the edits
    /// after it are as long as it, or this long if that is less.
    pub manifest_replay_bytes: u64,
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
    /// Keep this many bytes of zero-filled space ahead of the end of the write-ahead log
    /// (0: none; the log grows by its appends). A sync of a log that only overwrites space
    /// it already has persists the data alone; a sync of a log that grew must also persist
    /// the new length, which on a journalling file system is a second, much slower write
    /// (PostgreSQL keeps its WAL segments zero-filled for the same reason). Recovery reads
    /// the log up to its first record that does not check out and cuts the file there, so
    /// the zeros after the last commit are the torn tail it already knows.
    pub log_prealloc: u64,
    /// Leave a `CLOSED` file when a run that wrote closes the tree ([`crate::closed`]).
    pub close_record: bool,
    /// Open although no log from the manifest's log number on is there, starting an empty one:
    /// for a restore whose operator has accepted that the backup lacks it. Never for a store in
    /// use.
    pub accept_missing_logs: bool,
    /// A mutant for the simulator, which has to catch it: recovery keeps the logs and the
    /// manifest it read, syncing them as they are ([`crate::vfs::rewrite`] says why not).
    #[doc(hidden)]
    pub mutant_trust_recovered: bool,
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
            compression: Codec::process_default(),
            l0_compaction_trigger: 4,
            level1_bytes: 64 << 20,
            level_ratio: 10,
            table_target_bytes: 8 << 20,
            max_levels: 7,
            cache_bytes: 64 << 20,
            sync: true,
            manifest_rotate_bytes: 4 << 20,
            manifest_replay_bytes: 64 << 20,
            node: None,
            background: true,
            max_immutable_memtables: 2,
            l0_stop_trigger: 12,
            short_history: None,
            log_prealloc: 0,
            close_record: false,
            accept_missing_logs: false,
            mutant_trust_recovered: false,
        }
    }
}

/// Zero-filled space the trees whose commits are synced keep ahead of the end of their write-ahead
/// logs ([`Options::log_prealloc`]): a log sync then persists the data alone, not also a new file
/// length. Used by the DL/I stores, agent memory (durable tree) and agent state.
pub const LOG_PREALLOC: u64 = 4 << 20;

/// The block size of stores read by key: 4 KiB. A point read of a small node pulls one block
/// from the disk and keeps it in the cache; with the default 16 KiB the same cache holds a
/// quarter of the distinct blocks, and a cyclic working set a little over the cache misses on
/// every access (docs/benchmarks.md, "Every protocol, profiled").
pub const POINT_READ_BLOCK_SIZE: usize = 4 << 10;

impl Options {
    /// The defaults with [`POINT_READ_BLOCK_SIZE`] blocks.
    pub fn point_reads() -> Options {
        Options { block_size: POINT_READ_BLOCK_SIZE, ..Options::default() }
    }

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
            manifest_replay_bytes: 1 << 20,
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
    /// Log syncs made by commits and by [`Db::sync_log`] (a commit left unsynced by
    /// [`Db::commit_unsynced`] makes none).
    pub log_syncs: u64,
    /// Commits that waited for background work at a limit of [`Options`], and how long
    /// they waited in total (microseconds).
    pub stalls: u64,
    pub stall_micros: u64,
    /// Of the waited time: for the flush of a full memtable (`max_immutable_memtables`), and
    /// for a compaction while level 0 held `l0_stop_trigger` tables.
    pub stall_memtable_micros: u64,
    pub stall_level0_micros: u64,
    /// Table bytes compactions read and wrote, by the level written to (levels of
    /// [`STAT_LEVELS`] and above are counted in the last).
    pub compaction_read_bytes: [u64; STAT_LEVELS],
    pub compaction_written_bytes: [u64; STAT_LEVELS],
}

/// How many levels [`Stats`] counts apart.
pub const STAT_LEVELS: usize = 8;

/// A tree's state for monitoring ([`Db::diagnostics`]): sizes and debts as of the call, and
/// the monotone counters of [`Stats`]. The growth rate of `compaction_debt_bytes` is the
/// difference of two readings over their interval.
#[derive(Debug, Clone, Default)]
pub struct TreeDiag {
    /// Tables per level (level 0 first) and their bytes.
    pub level_tables: Vec<usize>,
    pub level_bytes: Vec<u64>,
    /// Bytes that compaction owes: all of level 0 once it holds `l0_compaction_trigger` tables,
    /// and for each deeper level what it holds above its target size.
    pub compaction_debt_bytes: u64,
    /// The active memtable's bytes and the full memtables waiting for their flush.
    pub memtable_bytes: u64,
    pub immutable_memtables: usize,
    /// The current log file's length (preallocated space included), the manifest's length.
    pub wal_bytes: u64,
    pub manifest_bytes: u64,
    /// Memory the tree holds itself ([`Db::mem_usage`]).
    pub memory_bytes: u64,
    /// Block cache hits and misses of the tree's node (shared with the other trees of the node).
    pub cache_hits: u64,
    pub cache_misses: u64,
    pub stats: Stats,
}

/// A table of a level: its metadata (shared, so that a level's catalog is two pointers per
/// table and a splice moves little) and the open table.
type Tab = (Arc<TableMeta>, Arc<Table>);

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

#[cfg(test)]
mod catalog_work {
    use std::cell::Cell;
    thread_local! {
        static VISITS: Cell<u64> = const { Cell::new(0) };
    }
    pub(super) fn reset() {
        VISITS.set(0);
    }
    pub(super) fn visit(n: u64) {
        VISITS.set(VISITS.get() + n);
    }
    pub(super) fn count() -> u64 {
        VISITS.get()
    }
}

trait KeyOrd {
    fn key_parts(&self) -> (&[u8], u64);
}

impl PartialEq for dyn KeyOrd + '_ {
    fn eq(&self, other: &Self) -> bool {
        self.key_parts() == other.key_parts()
    }
}

impl Eq for dyn KeyOrd + '_ {}

impl PartialOrd for dyn KeyOrd + '_ {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for dyn KeyOrd + '_ {
    fn cmp(&self, other: &Self) -> Ordering {
        #[cfg(test)]
        catalog_work::visit(1);
        self.key_parts().cmp(&other.key_parts())
    }
}

/// Key of a sorted level's B-tree: ordered by `(largest, id)` so that non-overlapping
/// tables are in key order, and a corrupt manifest with duplicate `largest` keys still
/// keeps every table for [`Db::check`].
#[derive(Clone)]
struct LevelKey(Arc<TableMeta>);

impl KeyOrd for LevelKey {
    fn key_parts(&self) -> (&[u8], u64) {
        (self.0.largest.as_slice(), self.0.id)
    }
}

impl PartialEq for LevelKey {
    fn eq(&self, other: &Self) -> bool {
        self.key_parts() == other.key_parts()
    }
}

impl Eq for LevelKey {}

impl PartialOrd for LevelKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for LevelKey {
    fn cmp(&self, other: &Self) -> Ordering {
        #[cfg(test)]
        catalog_work::visit(1);
        self.key_parts().cmp(&other.key_parts())
    }
}

impl<'a> Borrow<dyn KeyOrd + 'a> for LevelKey {
    fn borrow(&self) -> &(dyn KeyOrd + 'a) {
        self
    }
}

struct KeyProbe<'a>(&'a [u8], u64);

impl KeyOrd for KeyProbe<'_> {
    fn key_parts(&self) -> (&[u8], u64) {
        (self.0, self.1)
    }
}

enum LevelKind {
    /// Level 0: tables may overlap and are kept newest-first (bounded by `l0_stop_trigger`).
    Zero(Vec<Tab>),
    /// Levels 1 and above: non-overlapping tables ordered by `(largest, id)` in a B-tree
    /// so picking, overlap search, point lookups and installs (contiguous or gapped) are
    /// all O(log N) without shifting the rest of the level or re-sorting.
    Sorted(BTreeMap<LevelKey, Arc<Table>>),
}

/// One level of the LSM catalog together with its maintained total byte counter.
struct Level {
    kind: LevelKind,
    bytes: u64,
}

enum LevelEntries<'a> {
    Zero(std::slice::Iter<'a, Tab>),
    Sorted(std::collections::btree_map::Iter<'a, LevelKey, Arc<Table>>),
}

impl<'a> Iterator for LevelEntries<'a> {
    type Item = (&'a Arc<TableMeta>, &'a Arc<Table>);

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            LevelEntries::Zero(it) => it.next().map(|(m, t)| (m, t)),
            LevelEntries::Sorted(it) => it.next().map(|(k, t)| (&k.0, t)),
        }
    }
}

impl Level {
    fn new(level: usize) -> Self {
        let kind = if level == 0 { LevelKind::Zero(vec![]) } else { LevelKind::Sorted(BTreeMap::new()) };
        Self { kind, bytes: 0 }
    }

    fn from_tabs(level: usize, mut tabs: Vec<Tab>) -> Self {
        let mut bytes = 0u64;
        if level == 0 {
            tabs.sort_by_key(|t| std::cmp::Reverse(t.0.id)); // newest first
            for (m, _) in &tabs {
                bytes += m.size;
            }
            Self { kind: LevelKind::Zero(tabs), bytes }
        } else {
            let mut map = BTreeMap::new();
            for (m, t) in tabs {
                bytes += m.size;
                map.insert(LevelKey(m), t);
            }
            Self { kind: LevelKind::Sorted(map), bytes }
        }
    }

    fn len(&self) -> usize {
        match &self.kind {
            LevelKind::Zero(v) => v.len(),
            LevelKind::Sorted(m) => m.len(),
        }
    }

    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn bytes(&self) -> u64 {
        self.bytes
    }

    fn iter(&self) -> LevelEntries<'_> {
        match &self.kind {
            LevelKind::Zero(v) => LevelEntries::Zero(v.iter()),
            LevelKind::Sorted(m) => LevelEntries::Sorted(m.iter()),
        }
    }

    fn to_vec(&self) -> Vec<Tab> {
        self.iter().map(|(m, t)| (m.clone(), t.clone())).collect()
    }

    fn as_zero(&self) -> &[Tab] {
        match &self.kind {
            LevelKind::Zero(v) => v.as_slice(),
            LevelKind::Sorted(_) => unreachable!("expected level 0"),
        }
    }

    fn as_sorted(&self) -> &BTreeMap<LevelKey, Arc<Table>> {
        match &self.kind {
            LevelKind::Sorted(m) => m,
            LevelKind::Zero(_) => unreachable!("expected sorted level"),
        }
    }

    /// Push a newly flushed table to the front of level 0 (newest first).
    fn push_front_l0(&mut self, tab: Tab) {
        self.bytes += tab.0.size;
        match &mut self.kind {
            LevelKind::Zero(v) => v.insert(0, tab),
            LevelKind::Sorted(_) => unreachable!("expected level 0"),
        }
    }

    /// First table whose `largest >= key` (levels 1 and above).
    fn first_ge(&self, key: &[u8]) -> Option<(&Arc<TableMeta>, &Arc<Table>)> {
        self.range_from(key).next().map(|(k, t)| (&k.0, t))
    }

    /// All tables with `largest >= key`, in key order (levels 1 and above).
    fn range_from(&self, key: &[u8]) -> std::collections::btree_map::Range<'_, LevelKey, Arc<Table>> {
        let probe = KeyProbe(key, 0);
        let lo: &dyn KeyOrd = &probe;
        self.as_sorted().range::<dyn KeyOrd + '_, _>((Bound::Included(lo), Bound::Unbounded))
    }

    /// All tables with `largest < key`, in key order (levels 1 and above).
    fn range_lt(&self, key: &[u8]) -> std::collections::btree_map::Range<'_, LevelKey, Arc<Table>> {
        let probe = KeyProbe(key, 0);
        let hi: &dyn KeyOrd = &probe;
        self.as_sorted().range::<dyn KeyOrd + '_, _>((Bound::Unbounded, Bound::Excluded(hi)))
    }

    /// All tables in key order (levels 1 and above).
    fn range_all(&self) -> std::collections::btree_map::Range<'_, LevelKey, Arc<Table>> {
        self.as_sorted().range::<LevelKey, _>(..)
    }

    /// First table whose `smallest > ptr`, wrapping around to the first table in the level.
    ///
    /// On a non-overlapping level every table before the first `largest > ptr` has
    /// `smallest <= largest <= ptr`, and at most that table itself can straddle `ptr`, so
    /// this inspects at most two entries after the O(log N) tree search.
    fn first_after_ptr(&self, ptr: &[u8]) -> Option<Tab> {
        let map = self.as_sorted();
        let probe = KeyProbe(ptr, u64::MAX);
        let lo: &dyn KeyOrd = &probe;
        let found = map.range::<dyn KeyOrd + '_, _>((Bound::Excluded(lo), Bound::Unbounded)).find(|(k, _)| k.0.smallest.as_slice() > ptr);
        found.or_else(|| map.first_key_value()).map(|(k, t)| (k.0.clone(), t.clone()))
    }

    /// Tables whose `[smallest, largest]` meets `[lo, hi]`.
    fn overlapping(&self, lo: &[u8], hi: &[u8]) -> Vec<Tab> {
        match &self.kind {
            LevelKind::Zero(v) => v.iter().filter(|(m, _)| m.largest.as_slice() >= lo && m.smallest.as_slice() <= hi).cloned().collect(),
            LevelKind::Sorted(_) => self
                .range_from(lo)
                .take_while(|(k, _)| {
                    #[cfg(test)]
                    catalog_work::visit(1);
                    k.0.smallest.as_slice() <= hi
                })
                .map(|(k, t)| (k.0.clone(), t.clone()))
                .collect(),
        }
    }

    /// Whether any table's `[smallest, largest]` meets `[lo, hi]`, without allocating.
    fn has_overlap(&self, lo: &[u8], hi: &[u8]) -> bool {
        match &self.kind {
            LevelKind::Zero(v) => v.iter().any(|(m, _)| m.largest.as_slice() >= lo && m.smallest.as_slice() <= hi),
            LevelKind::Sorted(_) => self.first_ge(lo).is_some_and(|(m, _)| m.smallest.as_slice() <= hi),
        }
    }

    /// Replace `old` with `new` in this level, updating the maintained byte counter.
    /// On levels 1 and above each removal and insertion is O(log N), whether `old` is a
    /// contiguous run or has gaps left by kept cold tables.
    fn replace(&mut self, old: &[Tab], new: Vec<Tab>) {
        match &mut self.kind {
            LevelKind::Zero(v) => {
                if !old.is_empty() {
                    let dead: std::collections::HashSet<u64> = old.iter().map(|t| t.0.id).collect();
                    v.retain(|t| {
                        let keep = !dead.contains(&t.0.id);
                        if !keep {
                            self.bytes -= t.0.size;
                        }
                        keep
                    });
                }
                for t in new {
                    self.bytes += t.0.size;
                    v.push(t);
                }
                v.sort_by_key(|t| std::cmp::Reverse(t.0.id));
            }
            LevelKind::Sorted(map) => {
                for (m, _) in old {
                    let probe = KeyProbe(m.largest.as_slice(), m.id);
                    if map.remove(&probe as &dyn KeyOrd).is_some() {
                        self.bytes -= m.size;
                    }
                }
                for (m, t) in new {
                    let sz = m.size;
                    let prev = map.insert(LevelKey(m), t);
                    debug_assert!(prev.is_none(), "duplicate table id in sorted level");
                    self.bytes += sz;
                }
            }
        }
    }

    /// Remove every table whose id is in `dead` (level 0 compaction or full reorg).
    fn retain_not_in(&mut self, dead: &std::collections::HashSet<u64>) {
        match &mut self.kind {
            LevelKind::Zero(v) => {
                v.retain(|t| {
                    let keep = !dead.contains(&t.0.id);
                    if !keep {
                        self.bytes -= t.0.size;
                    }
                    keep
                });
            }
            LevelKind::Sorted(map) => {
                map.retain(|k, _| {
                    let keep = !dead.contains(&k.0.id);
                    if !keep {
                        self.bytes -= k.0.size;
                    }
                    keep
                });
            }
        }
    }

    fn debug_assert_bytes(&self) {
        debug_assert_eq!(self.bytes, self.iter().map(|(m, _)| m.size).sum::<u64>());
    }
}

/// Whether the manifest is to be rewritten before the next edit: it is longer than
/// `threshold` and the edits after its snapshot (`len - base`) have grown to the snapshot's
/// size, or to `replay` bytes if that is less (the replay at open reads them all: the
/// budget of replay work does not grow with the database). A snapshot above `threshold` is
/// thus rewritten once per budget of edits, not by every edit.
fn manifest_rotation_due(len: u64, base: u64, threshold: u64, replay: u64) -> bool {
    len >= threshold && len.saturating_sub(base) >= base.min(replay)
}

/// What a flush job wrote.
struct FlushOut {
    meta: TableMeta,
    table: Arc<Table>,
    bytes: u64,
}

/// A compaction chosen by the foreground: inputs, the tables of the next level they
/// overlap, whether nothing below overlaps (tombstones may go), the watermark.
struct CompactPlan {
    /// A reorg owns all the installed inputs at the cut, across all levels. Flushes
    /// can still put new tables in level 0 while it writes the replacement.
    /// Input run lengths for a reorg (empty for ordinary compaction).
    runs: Vec<usize>,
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

/// Installed SST bytes when an online rewrite started and when it was published.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReorgSpace {
    pub before_bytes: u64,
    pub after_bytes: u64,
}

pub type ReorgReceiver = std::sync::mpsc::Receiver<std::result::Result<ReorgSpace, String>>;

struct ReorgJob {
    done: std::sync::mpsc::Sender<std::result::Result<ReorgSpace, String>>,
    // Absent until the input set is fixed, after any preceding compaction.
    before_bytes: Option<u64>,
}

/// What background jobs need of the tree (cloned into the thread).
#[derive(Clone)]
struct Env {
    vfs: Arc<dyn Vfs>,
    dir: String,
    node: Arc<Node>,
    block_size: usize,
    bloom_bits_per_key: usize,
    compression: Codec,
    table_target_bytes: usize,
    ids: Arc<AtomicU64>,
    cancel: Arc<AtomicBool>,
}

pub struct Db {
    /// What the open replayed from the logs ([`Db::recovery`]).
    recovery: Recovery,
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
    reorg: Option<ReorgJob>,
    /// A compaction failed (corruption): none starts again before the next flush.
    compaction_held: bool,
    /// Set when the tree is dropped or reopened: running jobs stop early.
    cancel: Arc<AtomicBool>,
    /// Logs of waiting memtables holding commits no sync has covered yet (trees without
    /// per-commit sync), by sequence: a log syncer syncs them too, so the switch to a new
    /// log needs no sync under the lock. `old_synced`: the newest of them a syncer synced.
    // (Nothing is added since a log is synced before every switch, so this and `old_synced`
    // stay empty; to be removed with them.)
    unsynced: Vec<(u64, Arc<crate::vfs::Syncer>)>,
    old_synced: Arc<AtomicU64>,
    /// Version and sync handles for group-commit waiters, outside this tree's lock.
    publ: Arc<crate::syncpub::SyncPub>,
    wal: Box<dyn VFile>,
    wal_seq: u64,
    retain_wal: bool,
    /// Catalog of each level, with its maintained byte counter (#471).
    levels: Vec<Level>,
    manifest: Box<dyn VFile>,
    manifest_seq: u64,
    manifest_len: u64,
    /// The note of [`Db::mark_ebcdic_key_order`].
    ebcdic_key_order: bool,
    /// The size of the snapshot at the start of the manifest (written by a creation or a
    /// rotation, read back at open): the edits after it are counted against it, so that a
    /// snapshot larger than `manifest_rotate_bytes` is not rewritten by every edit
    /// ([`manifest_rotation_due`]).
    manifest_base: u64,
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
    /// Key groups ([`crate::route`]).
    routes: Arc<crate::route::Routes>,
    /// Newest version other readers may see (replicated watermark); `None`: all.
    visible_limit: Option<u64>,
    /// See [`Db::set_read_ceiling`].
    read_ceiling: Option<u64>,
    pub stats: Stats,
    /// The exclusive hold on the store's directory ([`Vfs::lock_store`]), for as long as
    /// the tree is open.
    store_lock: crate::vfs::StoreLock,
    /// Earlier logs whose commits are in no table yet, with the length of their records.
    closed_logs: Vec<(u64, u64)>,
    /// (manifest, its length, log, its length) as the open left them: a run that wrote nothing
    /// leaves them so.
    as_opened: (u64, u64, u64, u64),
}

/// A commit observer: the version and the batch of every local commit, called after the
/// batch is in the log (before it is synced when the tree syncs separately).
pub type CommitTap = Arc<dyn Fn(u64, &[(Vec<u8>, Option<Vec<u8>>)]) + Send + Sync>;

/// Refuse to make a new store over the files of one. Only what a creation that was stopped on
/// its way leaves may be there: the first log, still empty (zeros of a preallocation included),
/// and a first manifest no longer than its one record.
pub(crate) fn holds_no_store(vfs: &dyn Vfs, dir: &str) -> Result<()> {
    let mut first = vec![];
    manifest::encode_batch(&[Edit::LogNumber(1), Edit::NextId(1)], &mut first)?;
    let mut found = vec![];
    for n in vfs.list(dir)? {
        let of_a_store = n.starts_with("wal-") || n.starts_with("MANIFEST-") || n.starts_with("t-") || n == WAL_RETENTION_MARKER;
        if !of_a_store {
            continue;
        }
        let unfinished = if n == wal_name(1) {
            let f = vfs.open(&join(dir, &n))?;
            wal_tail_cut(f.as_ref(), 0)? == 0
        } else if n == manifest_name(1) {
            vfs.open(&join(dir, &n))?.len()? <= first.len() as u64
        } else {
            false
        };
        if !unfinished {
            found.push(n);
        }
    }
    if found.is_empty() {
        return Ok(());
    }
    found.sort();
    found.truncate(5);
    Err(Error::Corruption(format!(
        "{dir}: CURRENT is missing, but the directory holds a store's files ({}): no new store is made over them, and nothing was changed. Keep the directory and restore from a backup",
        found.join(", ")
    )))
}

/// The offline recovery utility places this marker under the store lock. While it
/// exists, the engine keeps log generations even after flushing their contents.
pub const WAL_RETENTION_MARKER: &str = "RETAIN-WAL";

/// Target payload size of one WAL record written when logging a sorted bulk load under
/// WAL retention: keeps each record well within [`wal::MAX_PAYLOAD`] and bounds memory
/// during logging, archive verification and PITR replay.
const BULK_WAL_RECORD_BYTES: usize = 4 << 20;

/// Advice appended to missing/unreadable manifest-referenced file diagnostics (OliviaDB/oliviadb#881).
pub const MISSING_FILE_ADVICE: &str = "a power loss on a version before 0.6.6 (or external deletion) can leave a manifest naming a file that is not on disk; restore from a backup (`oliviadb restore`)";

/// Format one or more missing or unreadable files named by a store's manifest, naming the store,
/// every file and its role (level N table, manifest, or WAL log), and what the operator can do.
pub fn format_missing_files(dir: &str, problems: &[(String, String, String)]) -> String {
    let mut s = format!("store {dir}: missing or unreadable file(s) named by the manifest:\n");
    for (file, role, detail) in problems {
        s.push_str(&format!("  - {file} ({role}): {detail}\n"));
    }
    s.push_str(MISSING_FILE_ADVICE);
    s
}

/// Set by the command line option `--show-keys`, and by nothing else. Keys can be names or
/// account and card numbers, so no message carries them unasked: it says where the record is
/// (table, block, or the record's number in the input) and names the option.
pub static SHOW_KEYS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether [`SHOW_KEYS`] is set.
pub fn show_keys() -> bool {
    SHOW_KEYS.load(AtOrd::Relaxed)
}

/// `text` (a key, or words holding one) when [`SHOW_KEYS`] is set, else that it is hidden.
pub fn key_text(text: impl FnOnce() -> String) -> String {
    if show_keys() { text() } else { "(hidden; --show-keys shows it)".to_string() }
}

/// What a table held, by the manifest: for the message about one that cannot be read
/// (OliviaDB/oliviadb#881).
fn table_held(level: usize, t: &TableMeta) -> String {
    let mut s = format!("level {level} table; it held {} entries up to version {}", t.entries, t.max_ts);
    if show_keys() {
        let key = |k: &[u8]| {
            let cut = if k.len() > 32 { "..." } else { "" };
            format!("\"{}{cut}\"", k[..k.len().min(32)].escape_ascii())
        };
        s.push_str(&format!(", keys {} to {}", key(&t.smallest), key(&t.largest)));
    }
    s
}

fn table_name(id: u64) -> String {
    format!("t-{id:08}.sst")
}
fn wal_name(seq: u64) -> String {
    format!("wal-{seq:08}.log")
}
fn manifest_name(seq: u64) -> String {
    format!("MANIFEST-{seq:08}")
}

/// The bytes of a log's tail after the valid records that are an incomplete record: excluding
/// preallocated zero-filled space (`VFile::preallocate`) both after the damaged bytes and before
/// them (when damaged bytes sit past a run of at least 4 zero bytes at `valid`, since no valid WAL
/// frame begins with a zero 4-byte length; OliviaDB/oliviadb-enterprise#46 item 8).
fn wal_tail_cut(f: &dyn VFile, valid: u64) -> Result<u64> {
    let len = f.len()?;
    let mut buf = vec![0u8; 1 << 16];
    // Scan forward from `valid` for the first non-zero byte.
    let mut pos = valid;
    let mut first = None;
    while pos < len {
        let n = ((len - pos) as usize).min(buf.len());
        f.read_at(pos, &mut buf[..n])?;
        if let Some(i) = buf[..n].iter().position(|b| *b != 0) {
            first = Some(pos + i as u64);
            break;
        }
        pos += n as u64;
    }
    let Some(first) = first else {
        return Ok(0);
    };
    // Scan backward from `len` for the last non-zero byte.
    let mut end = len;
    while end > first {
        let start = end.saturating_sub(buf.len() as u64).max(first);
        let n = (end - start) as usize;
        f.read_at(start, &mut buf[..n])?;
        if let Some(i) = buf[..n].iter().rposition(|b| *b != 0) {
            let last_end = start + i as u64 + 1;
            // 1..3 leading zeros at `valid` can belong to a 4-byte record length header;
            // 4 or more leading zeros cannot (minimum frame payload is 9 bytes) and are
            // preallocated space.
            let base = if first - valid >= 4 { first } else { valid };
            return Ok(last_end - base);
        }
        end = start;
    }
    Ok(1)
}

/// What opening a tree replayed from its logs ([`Db::recovery`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Recovery {
    /// Commits read back from logs a flush had not retired.
    pub commits: u64,
    /// Bytes of an incomplete last record cut off a log.
    pub bytes_cut: u64,
    /// The number of that log (the last one cut); 0 when none was.
    pub cut_log: u64,
    /// Logs a flush had retired that are still there without WAL retention: left by a stop
    /// before their removal reached the disk, or the retained history of a `RETAIN-WAL` marker
    /// that is gone. They are not removed.
    pub retired_logs: u64,
}

impl Db {
    /// What opening the tree replayed from its logs: the commits of logs a flush had not
    /// retired (a stop that did not end cleanly leaves them) and the bytes of an incomplete
    /// last record cut off. Zero for a tree that was closed after a flush.
    pub fn recovery(&self) -> Recovery {
        self.recovery
    }

    /// Whether the tree of `dir` opens, found out without writing anything: an open for
    /// writing rewrites files, so a caller with several trees asks this of each before the
    /// first one (OliviaDB/oliviadb#1044). A directory without `CURRENT` passes.
    pub fn check_opens(dir: &str, opts: Options, clock: Arc<dyn Clock>) -> Result<()> {
        let vfs = crate::view::ReadView::arc(crate::vfs::OsVfs::arc());
        if !vfs.try_exists(&join(dir, "CURRENT"))? {
            return Ok(());
        }
        Db::open(vfs, dir, opts, clock).map(drop)
    }

    /// The refusals [`Db::open`] makes of a directory without `CURRENT`, found out without
    /// writing anything, for a caller that opens its tree later. A directory that does not
    /// exist, or holds no store, passes.
    pub fn check_current(vfs: &dyn Vfs, dir: &str) -> Result<()> {
        if vfs.try_exists(&join(dir, "CURRENT"))? {
            return Ok(());
        }
        if vfs.try_exists(&join(dir, crate::closed::FILE))? {
            return Err(Error::Corruption(format!("{dir}: CURRENT is gone, and {} says a store was closed here; restore from a backup", crate::closed::FILE)));
        }
        if vfs.try_exists(dir)? { holds_no_store(vfs, dir) } else { Ok(()) }
    }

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
        // Before anything is read, let alone written: an open cuts a damaged tail.
        if vfs.try_exists(&current)? {
            crate::closed::verify(vfs.as_ref(), dir)?;
        } else if vfs.try_exists(&join(dir, crate::closed::FILE))? {
            Db::check_current(vfs.as_ref(), dir)?;
        }
        if !vfs.try_exists(&current)? {
            if vfs.only_reads() {
                return Err(Error::Corruption(format!("{dir}: not a store (no CURRENT)")));
            }
            holds_no_store(vfs.as_ref(), dir)?;
            return Db::create(vfs, dir, opts, clock);
        }
        let current_len = vfs.open(&current)?.len()?;
        let cur = crate::current::Current::read(vfs.as_ref(), dir)?;
        let ebcdic_key_order = cur.ebcdic_key_order;
        let mname = cur.manifest.as_str();
        let manifest_seq: u64 =
            mname.strip_prefix("MANIFEST-").and_then(|s| s.parse().ok()).ok_or_else(|| Error::Corruption(format!("{current} names {mname:?}")))?;
        let mut mf = vfs.open(&join(dir, mname)).map_err(|e| {
            let named = format!("{}, which CURRENT names: {e}", join(dir, mname));
            match e {
                Error::Io(e) if e.kind() != std::io::ErrorKind::NotFound => Error::Io(std::io::Error::new(e.kind(), named)),
                e => Error::Corruption(format!("{named}\n{}", format_missing_files(dir, &[(mname.to_string(), "manifest".to_string(), e.to_string())]))),
            }
        })?;
        let (batches, valid) = manifest::read_all(mf.as_ref()).map_err(|e| match e {
            Error::Corruption(why) => {
                Error::Corruption(format!("{}: {why}; nothing was changed. Keep the directory and restore from a backup", shown(dir, mname)))
            }
            e => e,
        })?;
        // A manifest is synced with its first record before CURRENT names it: none is damage, and
        // going on would take every table and log for an orphan.
        if batches.is_empty() {
            return Err(Error::Corruption(format!(
                "{dir}: {mname} holds no complete record though CURRENT names it (cut or overwritten); restore from a backup"
            )));
        }
        // The first record of a manifest is its snapshot (a creation or a rotation writes it as
        // one batch): its length is the base the edits after it are counted against.
        let manifest_base = match batches.first() {
            Some(first) => {
                let mut b = vec![];
                manifest::encode_batch(first, &mut b)?;
                b.len() as u64
            }
            None => 0,
        };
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
        // What the manifest names must be there, or its last record is not the last one that was
        // written: nothing is changed before that is known. A log is created, and its name
        // synced, before the manifest names it, and it is removed only after the manifest that
        // retires it is synced; a table likewise. Every file at fault is named.
        let mut file_problems: Vec<(String, String, String)> = Vec::new();
        let absent_file = "missing (not found in store directory)";
        let mut missing_table = None;
        let mut levels: Vec<Level> = Vec::with_capacity(opts.max_levels);
        for (l, m) in metas.into_iter().enumerate() {
            let mut tabs = Vec::with_capacity(m.len());
            for (_, meta) in m {
                let fname = table_name(meta.id);
                let path = join(dir, &fname);
                if !vfs.try_exists(&path)? {
                    missing_table.get_or_insert_with(|| fname.clone());
                    file_problems.push((fname, table_held(l, &meta), absent_file.to_string()));
                    continue;
                }
                match Table::open(meta.id, vfs.clone(), &path, node.clone()) {
                    Ok(t) => tabs.push((Arc::new(meta), Arc::new(t))),
                    Err(e) => file_problems.push((fname, table_held(l, &meta), e.to_string())),
                }
            }
            levels.push(Level::from_tabs(l, tabs));
        }
        let names = vfs.list(dir)?;
        let retain_wal = names.iter().any(|n| n == WAL_RETENTION_MARKER);
        let mut wals: Vec<u64> = names
            .iter()
            .filter_map(|n| n.strip_prefix("wal-").and_then(|s| s.strip_suffix(".log")).and_then(|s| s.parse().ok()))
            .filter(|&s| s >= log_number)
            .collect();
        wals.sort();
        // Logs are numbered one after another from the one the manifest names.
        let first = log_number.max(1);
        let mut missing_logs = Vec::new();
        let mut next = first;
        for &s in &wals {
            missing_logs.extend((next..s).map(wal_name));
            next = s.saturating_add(1);
        }
        if wals.is_empty() && !opts.accept_missing_logs {
            missing_logs.push(wal_name(first));
        }
        file_problems.extend(missing_logs.iter().map(|n| (n.clone(), "WAL log".to_string(), absent_file.to_string())));
        let mut opened_wals: Vec<(u64, Box<dyn VFile>)> = Vec::with_capacity(wals.len());
        for seq in &wals {
            let wname = wal_name(*seq);
            match vfs.open(&join(dir, &wname)) {
                Ok(f) => opened_wals.push((*seq, f)),
                Err(e) => file_problems.push((wname, "WAL log".to_string(), e.to_string())),
            }
        }
        if !file_problems.is_empty() {
            // With WAL retention the logs are also the recovery chain: a hole in them is its own
            // fault, with its own way out.
            let head = if let Some(n) = missing_logs.first() {
                let mut t = format!(
                    "{dir}: gap in active WAL generations: {mname} has the logs from {}, and {n} is not there: the manifest has lost its last record, or the log was removed; nothing was changed. Keep the directory and restore from a backup",
                    wal_name(first)
                );
                if retain_wal {
                    t = format!(
                        "{t}. Point-in-time recovery cannot continue past the gap, so after the restore take a new baseline (`pitr end`, then `pitr begin`)"
                    );
                }
                Some(t)
            } else {
                missing_table.map(|t| {
                    format!("{dir}: {mname} names {t}, which is not there: the manifest has lost its last record, or the file was removed; nothing was changed. Keep the directory and restore from a backup")
                })
            };
            let list = format_missing_files(dir, &file_problems);
            return Err(Error::Corruption(match head {
                Some(h) => format!("{h}\n{list}"),
                None => list,
            }));
        }
        // What is read here is acted on (files it replaces are removed), and it may not be on
        // the disk: a killed process leaves writes unsynced, and a failed sync leaves bytes
        // that no sync will write. So the valid part is written anew first.
        // (the tail goes first: it gives back space the copy may need)
        // CURRENT was renamed into place by a creation or a manifest rotation, whose directory
        // sync may have failed.
        if !opts.mutant_trust_recovered {
            crate::vfs::rewrite(vfs.as_ref(), &current, current_len)?;
        }
        mf.truncate(valid)?;
        if opts.mutant_trust_recovered {
            mf.sync()?;
        } else {
            drop(mf);
            mf = crate::vfs::rewrite(vfs.as_ref(), &join(dir, mname), valid)?;
        }
        let mut hlc = Hlc::new(last_ts);
        // Replay logs not yet in tables, oldest first.
        let mut mem = Memtable::default();
        let mut recovery = Recovery::default();
        if !retain_wal {
            recovery.retired_logs =
                names.iter().filter_map(|n| n.strip_prefix("wal-")?.strip_suffix(".log")?.parse::<u64>().ok()).filter(|&s| s < log_number).count() as u64;
        }
        let mut wal_file: Option<(u64, Box<dyn VFile>)> = None;
        let mut closed_logs: Vec<(u64, u64)> = vec![];
        for (seq, mut f) in opened_wals {
            let (recs, valid) = wal::read_all(f.as_ref()).map_err(|e| match e {
                Error::Corruption(why) => Error::Corruption(format!(
                    "{}: {why}; nothing was changed. See \"A store left with a hole in a log\" in docs/operations.md",
                    join(dir, &wal_name(seq))
                )),
                e => e,
            })?;
            recovery.commits += recs.len() as u64;
            for r in recs {
                hlc.observe(r.ts);
                mem.max_ts = mem.max_ts.max(r.ts);
                for (k, v) in &r.ops {
                    mem.insert(k, r.ts, v.as_deref());
                }
            }
            if valid < f.len()? {
                // Zero-filled space a preallocated log keeps ahead of its records ([`VFile::preallocate`])
                // is not a cut record: only what follows the last non-zero byte counts.
                let cut = wal_tail_cut(f.as_ref(), valid)?;
                recovery.bytes_cut += cut;
                if cut > 0 {
                    recovery.cut_log = seq;
                }
            }
            // The same for commits replayed from a log: they are served from now on, and new
            // commits are appended after them.
            // (what follows the records, a preallocated tail included, goes first: it gives back
            // space the copy may need)
            f.truncate(valid)?;
            if opts.mutant_trust_recovered {
                f.sync()?;
            } else {
                drop(f);
                f = crate::vfs::rewrite(vfs.as_ref(), &join(dir, &wal_name(seq)), valid)?;
            }
            closed_logs.push((seq, valid));
            wal_file = Some((seq, f));
        }
        if let Some((_, f)) = wal_file.as_mut() {
            f.preallocate(opts.log_prealloc);
        }
        let wal_file = wal_file.map(|(q, f)| (q, wal::buffered(f)));
        let (wal_seq, wal) = match wal_file {
            Some(w) => w,
            None => {
                let seq = log_number.max(1);
                let mut f = vfs.create(&join(dir, &wal_name(seq)))?;
                f.sync()?;
                vfs.sync_dir(dir)?;
                f.preallocate(opts.log_prealloc);
                (seq, wal::buffered(f))
            }
        };
        let manifest_len = mf.len()?;
        node.mem_add(mem.bytes());
        let old_synced: Arc<AtomicU64> = Arc::default();
        let publ = crate::syncpub::SyncPub::new(node.clone(), old_synced.clone());
        let mut db = Db {
            recovery,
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
            reorg: None,
            compaction_held: false,
            cancel: Arc::default(),
            unsynced: vec![],
            old_synced,
            publ,
            wal,
            wal_seq,
            retain_wal,
            levels,
            manifest: mf,
            manifest_seq,
            ebcdic_key_order,
            manifest_len,
            manifest_base,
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
            routes: Default::default(),
            visible_limit: None,
            read_ceiling: None,
            stats: Stats::default(),
            store_lock: crate::vfs::StoreLock::none(),
            closed_logs,
            as_opened: (0, 0, 0, 0),
        };
        db.as_opened = db.close_state()?;
        // A program that opens a DL/I store has no server log: what was cut is said here
        // (OliviaDB/oliviadb#960).
        if db.opts.close_record && db.recovery.bytes_cut > 0 && !db.vfs.only_reads() {
            eprintln!(
                "oliviadb: {dir}: {} bytes at the end of {} were not a complete record and were cut. After a crash or power cut this is normally an unfinished write; if the medium or a copy damaged the file, acknowledged writes may be among them",
                db.recovery.bytes_cut,
                wal_name(db.recovery.cut_log)
            );
        }
        // What is removed next must not outlive what replaced it: the names just read may
        // not be on the disk yet (a process that stopped between a write and its directory
        // sync, or an earlier version, which left some to chance).
        db.vfs.sync_dir(dir)?;
        db.remove_orphans()?;
        db.refresh_pub(db.hlc.last());
        Ok(db)
    }

    fn create(vfs: Arc<dyn Vfs>, dir: &str, opts: Options, clock: Arc<dyn Clock>) -> Result<Db> {
        let mut wal = vfs.create(&join(dir, &wal_name(1)))?;
        wal.sync()?;
        wal.preallocate(opts.log_prealloc);
        let wal = wal::buffered(wal);
        let mut mf = vfs.create(&join(dir, &manifest_name(1)))?;
        let mut buf = vec![];
        manifest::encode_batch(&[Edit::LogNumber(1), Edit::NextId(1)], &mut buf)?;
        mf.append(&buf)?;
        mf.sync()?;
        // The log and the manifest are in the directory on disk before CURRENT names them,
        // and the directory is in its parents'.
        vfs.sync_dir(dir)?;
        crate::vfs::sync_ancestors(vfs.as_ref(), dir)?;
        crate::current::Current { manifest: manifest_name(1), ebcdic_key_order: false }.write(vfs.as_ref(), dir)?;
        let max_levels = opts.max_levels;
        let node = opts.node.clone().unwrap_or_else(|| Node::new(opts.cache_bytes, 1024, usize::MAX));
        let old_synced: Arc<AtomicU64> = Arc::default();
        let publ = crate::syncpub::SyncPub::new(node.clone(), old_synced.clone());
        let db = Db {
            recovery: Recovery::default(),
            node,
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
            reorg: None,
            compaction_held: false,
            cancel: Arc::default(),
            unsynced: vec![],
            old_synced,
            publ,
            wal,
            wal_seq: 1,
            retain_wal: false,
            levels: (0..max_levels).map(Level::new).collect(),
            manifest: mf,
            manifest_seq: 1,
            ebcdic_key_order: false,
            manifest_len: buf.len() as u64,
            manifest_base: buf.len() as u64,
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
            routes: Default::default(),
            visible_limit: None,
            read_ceiling: None,
            stats: Stats::default(),
            store_lock: crate::vfs::StoreLock::none(),
            closed_logs: vec![],
            as_opened: (0, 0, 0, 0),
        };
        db.refresh_pub(db.hlc.last());
        Ok(db)
    }

    fn remove_orphans(&mut self) -> Result<()> {
        let live: std::collections::HashSet<u64> = self.levels.iter().flat_map(Level::iter).map(|(m, _)| m.id).collect();
        for n in self.vfs.list(&self.dir)? {
            let dead = if let Some(id) = n.strip_prefix("t-").and_then(|s| s.strip_suffix(".sst")).and_then(|s| s.parse::<u64>().ok()) {
                !live.contains(&id)
            } else if n.starts_with("wal-") && n.ends_with(".log") {
                // A retired log stays (see Recovery::retired_logs): an open cannot tell one a
                // stop left behind from history whose RETAIN-WAL marker is gone.
                false
            } else if let Some(s) = n.strip_prefix("MANIFEST-").and_then(|s| s.parse::<u64>().ok()) {
                s != self.manifest_seq
            } else {
                n == "CURRENT.tmp" || ((n.starts_with("wal-") || n.starts_with("MANIFEST-")) && n.ends_with(".tmp"))
            };
            if dead {
                let _ = self.vfs.remove(&join(&self.dir, &n));
            }
        }
        Ok(())
    }

    /// The directory of the store.
    pub fn dir(&self) -> &str {
        &self.dir
    }

    pub fn options(&self) -> &Options {
        &self.opts
    }

    /// Highest committed version.
    pub fn last_ts(&self) -> u64 {
        self.hlc.last()
    }

    /// Sequence of the active log, for an offline archive holding the store lock.
    pub fn wal_sequence(&self) -> u64 {
        self.wal_seq
    }

    /// Whether WAL retention for point-in-time recovery (`RETAIN-WAL`) is active on this tree.
    pub fn retains_wal(&self) -> bool {
        self.retain_wal
    }

    /// Next HLC version strictly after [`Db::last_ts`], advancing to the clock's current
    /// millisecond when it is ahead (without advancing the tree's clock yet).
    pub fn next_version(&self) -> u64 {
        let phys = self.clock.now_millis() << crate::clock::LOGICAL_BITS;
        if phys > self.hlc.last() { phys } else { self.hlc.last().saturating_add(1) }
    }

    /// Advance the clock before taking a causal dependency on another store's commit.
    /// Call while holding the store, immediately before committing.
    pub fn observe_version(&mut self, ts: u64) {
        self.hlc.observe(ts);
    }

    /// Seal an offline recovery cut. Use a synced empty WAL batch so the next commit
    /// is strictly after this cut even across a restart or a wall-clock regression.
    pub fn seal_version(&mut self, ts: u64) -> Result<()> {
        if self.last_ts() < ts {
            self.apply_replicated(ts, &[])?;
        }
        self.sync_log()?;
        Ok(())
    }

    /// A checkpoint of this tree taken while it runs, for the baseline of point-in-time
    /// recovery (issue 293): `dest` (a new directory) receives a store that opens at the
    /// returned version, the tree's newest at that moment. Under the caller's hold of the tree:
    /// the memtable is flushed, WAL retention is switched on when `retain_marker` is given (its
    /// text is the marker file; the tree must not retain already), the log is synced, and then
    /// the live tables are hard-linked (they never
    /// change), the manifest, the live logs and `CURRENT` copied (the manifest and the logs are
    /// appended to, so they are never linked). Compaction that runs afterwards removes names in
    /// the live directory only: the checkpoint keeps its own. Returns the sequence of the active
    /// log, which is where an archive of the retained logs starts, and the version.
    pub fn checkpoint(&mut self, dest: &str, retain_marker: Option<&str>) -> Result<(u64, u64)> {
        if self.is_poisoned() {
            return Err(Error::Poisoned);
        }
        if self.vfs.exists(dest) {
            return Err(Error::Io(std::io::Error::other(format!("{dest}: the checkpoint directory exists"))));
        }
        self.flush()?;
        if let Some(text) = retain_marker {
            if self.retain_wal {
                return Err(Error::Io(std::io::Error::other(format!("{}: WAL retention is already enabled", self.dir))));
            }
            let marker = join(&self.dir, WAL_RETENTION_MARKER);
            let mut f = self.vfs.create(&marker)?;
            f.append(text.as_bytes())?;
            f.sync()?;
            self.vfs.sync_dir(&self.dir)?;
            self.retain_wal = true;
        }
        self.sync_log()?;
        self.vfs.mkdir_all(dest)?;
        for lv in &self.levels {
            for (m, _) in lv.iter() {
                let n = table_name(m.id);
                self.vfs.link_or_copy(&join(&self.dir, &n), &join(dest, &n))?;
            }
        }
        for seq in self.log_number.max(1)..=self.wal_seq {
            let n = wal_name(seq);
            crate::vfs::copy_file(self.vfs.as_ref(), &join(&self.dir, &n), &join(dest, &n))?;
        }
        let m = manifest_name(self.manifest_seq);
        crate::vfs::copy_file(self.vfs.as_ref(), &join(&self.dir, &m), &join(dest, &m))?;
        crate::vfs::copy_file(self.vfs.as_ref(), &join(&self.dir, "CURRENT"), &join(dest, "CURRENT"))?;
        self.vfs.sync_dir(dest)?;
        crate::vfs::sync_ancestors(self.vfs.as_ref(), dest)?;
        Ok((self.wal_seq, self.last_ts()))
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
        self.publ.fail();
        self.node.freeze(kind, format!("{}: {what}: {e}", self.dir));
    }

    /// Record a failed log sync performed outside the tree's lock (group commit via a
    /// published sync handle), poisoning the tree and freezing writes just as [`Db::sync_log`]
    /// does on failure.
    pub fn mark_sync_failed(&mut self, e: &Error) {
        self.poison(FreezeKind::Sync, "log sync", e);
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
        let (vl, rc, stats) = (self.visible_limit, self.read_ceiling, self.stats);
        fresh.epoch = self.epoch + 1;
        // The close of the replaced tree records nothing; the fresh one records at its close,
        // as this run may have written before.
        self.opts.close_record = false;
        fresh.as_opened = (0, 0, 0, 0);
        // Where the keys of a grouped namespace are stored is the caller's, not the files'.
        fresh.routes = std::mem::take(&mut self.routes);
        // The waiters' handle object stays: it follows the fresh tree's logs.
        fresh.publ = self.publ.clone();
        fresh.publ.reset(fresh.hlc.last(), fresh.old_synced.clone(), fresh.wal.syncer());
        *self = fresh;
        self.tap = tap;
        self.visible_limit = vl;
        self.read_ceiling = rc;
        self.stats = stats;
        Ok(())
    }

    /// The last error of a flush or compaction that ran after a successful commit (in
    /// background mode: whose result a later commit installed).
    pub fn background_error(&self) -> Option<&str> {
        self.background_error.as_deref()
    }

    /// A write of the recovery that runs before a write freeze is lifted
    /// ([`Node::clear_freeze`]): as [`Db::commit`], but the node's freeze does not refuse
    /// it. A tree whose own write failed still refuses it until [`Db::reopen`].
    pub fn commit_repair(&mut self, ops: &[(Vec<u8>, Option<Vec<u8>>)]) -> Result<u64> {
        if self.poisoned {
            return Err(Error::Poisoned);
        }
        if ops.is_empty() {
            return Ok(self.hlc.last());
        }
        self.commit_unchecked(|_| ops.to_vec())
    }

    /// Make every read see the tree as of version `ts` at the latest (`None`: no limit).
    /// For a unit of work over several trees that could be neither completed nor undone:
    /// what it left in this tree stays unread until recovery has run.
    pub fn set_read_ceiling(&mut self, ts: Option<u64>) {
        self.read_ceiling = ts;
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

    /// Logical keys of a batch to physical ones, in key order again.
    fn route_ops(&self, ops: &mut [(Vec<u8>, Option<Vec<u8>>)]) {
        if !self.routes.any() {
            return;
        }
        let mut changed = false;
        for (k, _) in ops.iter_mut() {
            if let Some(pk) = self.routes.of_key(k).and_then(|r| r.phys(k)) {
                *k = pk;
                changed = true;
            }
        }
        if changed {
            ops.sort_by(|a, b| a.0.cmp(&b.0));
        }
    }

    /// Store the keys under logical namespace `ns` in groups ([`crate::route`]). Whoever opens the
    /// tree sets it each time, before any read or write of those keys.
    pub fn set_group_route(&self, ns: u16, route: Arc<crate::route::GroupRoute>) {
        self.routes.set(ns, route);
    }

    /// The stored key of a logical key under a group route (`None`: stored as it is), for a
    /// bulk load that writes tables itself.
    pub fn stored_key(&self, key: &[u8]) -> Option<Vec<u8>> {
        if self.routes.any() { self.routes.of_key(key).and_then(|r| r.phys(key)) } else { None }
    }

    /// The group route of namespace `ns`.
    pub fn group_route(&self, ns: u16) -> Option<Arc<crate::route::GroupRoute>> {
        self.routes.get(ns)
    }

    /// Commit a batch built knowing its version (records that carry their own
    /// transaction time without a second write). `build` must not be empty-handed: an
    /// empty batch still takes a version.
    pub fn commit_with(&mut self, build: impl FnOnce(u64) -> Vec<(Vec<u8>, Option<Vec<u8>>)>) -> Result<u64> {
        if self.is_poisoned() {
            return Err(Error::Poisoned);
        }
        self.commit_unchecked(build)
    }

    fn commit_unchecked(&mut self, build: impl FnOnce(u64) -> Vec<(Vec<u8>, Option<Vec<u8>>)>) -> Result<u64> {
        let _phase = oliviadb_observe::phase(oliviadb_observe::Phase::Commit);
        let ts = self.hlc.next(self.clock.as_ref());
        let mut ops = build(ts);
        self.route_ops(&mut ops);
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
        let _replication = oliviadb_observe::phase(oliviadb_observe::Phase::Replication);
        let _commit = oliviadb_observe::phase(oliviadb_observe::Phase::Commit);
        if self.is_poisoned() {
            return Err(Error::Poisoned);
        }
        if ts <= self.hlc.last() {
            return Err(Error::Invalid(format!("replicated version {ts} is not newer than {}", self.hlc.last())));
        }
        self.hlc.observe(ts);
        self.commit_at(ts, ops)
    }

    /// Apply another batch of the group that began at the tree's newest version `ts` (point-in-time
    /// replay of a sorted bulk load, whose log chunks all carry the load's one version): like
    /// [`Db::apply_replicated`] but `ts` must equal the newest version, not exceed it. The
    /// caller guarantees the batches of one group touch distinct keys.
    pub fn apply_replicated_group(&mut self, ts: u64, ops: &[(Vec<u8>, Option<Vec<u8>>)]) -> Result<()> {
        if self.is_poisoned() {
            return Err(Error::Poisoned);
        }
        if ts != self.hlc.last() {
            return Err(Error::Invalid(format!("replicated group version {ts} is not the newest version {}", self.hlc.last())));
        }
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

    fn read_version(&self, ts: u64) -> u64 {
        self.read_ceiling.map_or(ts, |c| ts.min(c))
    }

    fn commit_at(&mut self, ts: u64, ops: &[(Vec<u8>, Option<Vec<u8>>)]) -> Result<()> {
        let _phase = oliviadb_observe::phase(oliviadb_observe::Phase::Write);
        let mut buf = Vec::with_capacity(64 + ops.iter().map(|(k, v)| k.len() + v.as_ref().map_or(0, |v| v.len()) + 4).sum::<usize>());
        // A batch too large for one log record is refused here, before anything is
        // written or changed (the version taken for it is simply skipped).
        wal::encode(ts, ops, &mut buf)?;
        let t_append = std::time::Instant::now();
        if let Err(e) = self.wal.append(&buf) {
            self.poison(FreezeKind::Write, "log append", &e);
            return Err(e);
        }
        crate::srvcount::since(&crate::srvcount::WAL_APPEND_NS, t_append);
        self.publ.appended_to(ts);
        crate::srvcount::add(&crate::srvcount::WAL_COMMITS, 1);
        // A synced commit after unsynced ones that a log switch left in older logs syncs
        // those logs first: no synced commit may survive a crash that loses an older one.
        let t_sync = std::time::Instant::now();
        if self.opts.sync
            && !self.defer_sync
            && let Err(e) = if self.left_unsynced && !self.unsynced.is_empty() { self.sync_log().map(|_| ()) } else { self.timed_wal_sync() }
        {
            self.poison(FreezeKind::Sync, "log sync", &e);
            return Err(e);
        }
        if self.opts.sync && !self.defer_sync {
            crate::srvcount::since(&crate::srvcount::WAL_SYNC_NS, t_sync);
            self.stats.log_syncs += 1;
        }
        self.stats.commits += 1;
        self.stats.bytes_logged += buf.len() as u64;
        let before = self.mem.bytes();
        self.mem.max_ts = self.mem.max_ts.max(ts);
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

    /// Stop keeping retired logs: remove the `RETAIN-WAL` marker, if it is still there, and the
    /// logs flushes have retired. The one way they go: an open that finds them without the
    /// marker keeps them.
    pub fn end_wal_retention(&mut self) -> Result<()> {
        let marker = join(&self.dir, WAL_RETENTION_MARKER);
        if self.vfs.try_exists(&marker)? {
            self.vfs.remove(&marker)?;
        }
        self.vfs.sync_dir(&self.dir)?;
        self.retain_wal = false;
        for n in self.vfs.list(&self.dir)? {
            if n.strip_prefix("wal-").and_then(|s| s.strip_suffix(".log")?.parse::<u64>().ok()).is_some_and(|s| s < self.log_number) {
                self.vfs.remove(&join(&self.dir, &n))?;
            }
        }
        self.vfs.sync_dir(&self.dir)
    }

    /// Remove logs the manifest has just retired, for good: an open keeps what it finds.
    fn remove_retired(&self, seqs: std::ops::Range<u64>) {
        for seq in seqs {
            let _ = self.vfs.remove(&join(&self.dir, &wal_name(seq)));
        }
        // (a failure leaves a file that an open reports and keeps)
        let _ = self.vfs.sync_dir(&self.dir);
    }

    /// An empty log `seq`, on the disk under its name.
    fn next_log(&mut self, seq: u64) -> Result<Box<dyn VFile>> {
        let r: Result<Box<dyn VFile>> = (|| {
            let mut f = self.vfs.create(&join(&self.dir, &wal_name(seq)))?;
            f.sync()?;
            self.vfs.sync_dir(&self.dir)?;
            f.preallocate(self.opts.log_prealloc);
            Ok(wal::buffered(f))
        })();
        r.inspect_err(|e| self.poison(FreezeKind::Write, "new log", e))
    }

    fn write_manifest(&mut self, edits: &[Edit]) -> Result<()> {
        if self.is_poisoned() {
            return Err(Error::Poisoned);
        }
        if manifest_rotation_due(self.manifest_len, self.manifest_base, self.opts.manifest_rotate_bytes, self.opts.manifest_replay_bytes) {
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

    fn current(&self, seq: u64) -> crate::current::Current {
        crate::current::Current { manifest: manifest_name(seq), ebcdic_key_order: self.ebcdic_key_order }
    }

    /// Whether `CURRENT` says that the tree holds a database with EBCDIC key order.
    pub fn ebcdic_key_order(&self) -> bool {
        self.ebcdic_key_order
    }

    /// Note in `CURRENT` that the tree holds a database with EBCDIC key order, so that a
    /// version that does not know it refuses the store (spec/storage-format.md, "CURRENT"). The
    /// note stays for the life of the tree. Call before the first key of such a database.
    pub fn mark_ebcdic_key_order(&mut self) -> Result<()> {
        if self.ebcdic_key_order {
            return Ok(());
        }
        let mut c = self.current(self.manifest_seq);
        c.ebcdic_key_order = true;
        if let Err(e) = c.write(self.vfs.as_ref(), &self.dir) {
            self.poison(FreezeKind::Write, "key order note", &e);
            return Err(e);
        }
        self.ebcdic_key_order = true;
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
            for (m, _) in lv.iter() {
                snapshot.push(Edit::AddTable { level: l as u8, meta: (**m).clone() });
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
            // The new manifest is in the directory on disk before CURRENT names it.
            self.current(seq).write(self.vfs.as_ref(), &self.dir)?;
            Ok(f)
        })();
        match r {
            Ok(f) => {
                let old = manifest_name(self.manifest_seq);
                self.manifest = f;
                self.manifest_seq = seq;
                self.manifest_len = buf.len() as u64;
                self.manifest_base = buf.len() as u64;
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
            compression: self.opts.compression,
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

    /// The version and sync handles of this tree for group-commit waiters, readable without
    /// the tree's lock ([`crate::syncpub`]). It stays the same object across [`Db::reopen`].
    pub fn sync_pub(&self) -> Arc<crate::syncpub::SyncPub> {
        self.publ.clone()
    }

    /// Publish the current log handles (call after the log or `unsynced` changed, before the
    /// next commit) and, with `appended`, the newest version they cover.
    fn refresh_pub(&self, appended: u64) {
        let done = self.old_synced.load(AtOrd::SeqCst);
        let old = self.unsynced.iter().filter(|(q, _)| *q > done).cloned().collect();
        self.publ.set_logs(self.wal.syncer(), old, appended);
    }

    /// A handle that syncs the current log without the tree's lock, and the last version
    /// it covers once it returns: group commit for trees opened without `sync` (commit
    /// under the lock, sync outside it, acknowledge after). `None` where the file system
    /// cannot hand out such a handle: use `sync_log`.
    pub fn log_syncer(&self) -> Option<(crate::vfs::Syncer, u64)> {
        if self.is_poisoned() {
            return None;
        }
        // Use the very same publication as local group commit. If the HLC
        // advanced without a log append (e.g. a bulk load), fall back to
        // sync_log instead of re-labelling an older handle.
        self.publ.syncer().filter(|(_, upto)| *upto == self.hlc.last())
    }

    /// The log's sync, timed for the request that waits for it ([`oliviadb_observe::Phase::Sync`]).
    fn timed_wal_sync(&mut self) -> Result<()> {
        let _sync = oliviadb_observe::timed(oliviadb_observe::Phase::Sync);
        self.wal.sync()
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
        let _sync = oliviadb_observe::timed(oliviadb_observe::Phase::Sync);
        let r = self.unsynced.iter().filter(|(q, _)| *q > done).try_for_each(|(_, s)| s()).and_then(|_| self.wal.sync());
        if let Err(e) = r {
            self.poison(FreezeKind::Sync, "log sync", &e);
            return Err(e);
        }
        self.unsynced.clear();
        self.stats.log_syncs += 1;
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
        let (bytes, meta) = build_table(&self.mem, id, self.opts.block_size, self.opts.bloom_bits_per_key, self.opts.compression);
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
            f.preallocate(self.opts.log_prealloc);
            Ok(wal::buffered(f))
        })();
        let new_wal = match new_wal {
            Ok(f) => f,
            Err(e) => {
                self.poison(FreezeKind::Write, "new log", &e);
                return Err(e);
            }
        };
        if self.retain_wal {
            self.sync_log()?;
        }
        let max_ts = self.mem.max_ts;
        self.write_manifest(&[Edit::AddTable { level: 0, meta: meta.clone() }, Edit::LogNumber(new_seq), Edit::NextId(id + 1), Edit::LastTs(max_ts)])?;
        let old = self.wal_seq;
        self.log_number = new_seq;
        self.wal.seal();
        self.wal = new_wal;
        self.wal_seq = new_seq;
        self.refresh_pub(self.publ.appended());
        if !self.retain_wal {
            self.remove_retired(old..old + 1);
        }
        self.stats.flushes += 1;
        self.stats.bytes_flushed += bytes.len() as u64;
        self.levels[0].push_front_l0((Arc::new(meta), table));
        self.levels[0].debug_assert_bytes();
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
            return Some((0, self.levels[0].to_vec()));
        }
        for l in 1..self.opts.max_levels - 1 {
            if self.levels[l].bytes() > self.level_target(l)
                && let Some(tab) = self.levels[l].first_after_ptr(&self.compact_ptr[l])
            {
                return Some((l, vec![tab]));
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
        self.levels[level].overlapping(lo, hi)
    }

    fn has_overlap(&self, level: usize, lo: &[u8], hi: &[u8]) -> bool {
        self.levels[level].has_overlap(lo, hi)
    }

    fn plan_compaction(&self, level: usize, inputs: Vec<Tab>) -> CompactPlan {
        // The last level is rewritten in place (`compact_full`).
        let out_level = (level + 1).min(self.opts.max_levels - 1);
        let lo = inputs.iter().map(|t| t.0.smallest.clone()).min().unwrap();
        let hi = inputs.iter().map(|t| t.0.largest.clone()).max().unwrap();
        let overlaps = if out_level == level { vec![] } else { self.overlapping(out_level, &lo, &hi) };
        let lo2 = overlaps.iter().map(|t| t.0.smallest.clone()).chain([lo.clone()]).min().unwrap();
        let hi2 = overlaps.iter().map(|t| t.0.largest.clone()).chain([hi.clone()]).max().unwrap();
        let bottommost = (out_level + 1..self.opts.max_levels).all(|l| !self.has_overlap(l, &lo2, &hi2));
        let short = self.opts.short_history.clone().map(|p| (self.short_watermark.max(self.gc_watermark), p));
        CompactPlan { runs: vec![], level, inputs, overlaps, bottommost, wm: self.gc_watermark, short, hi }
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
        let CompactPlan { runs, level, inputs, overlaps, hi, .. } = plan;
        let full = !runs.is_empty();
        let out_level = (level + 1).min(self.opts.max_levels - 1);
        let dead: std::collections::HashSet<u64> = inputs.iter().chain(overlaps.iter()).map(|t| t.0.id).collect();
        let read: u64 = inputs.iter().chain(overlaps.iter()).map(|t| t.0.size).sum();
        let mut edits = vec![];
        if full {
            for (l, tables) in self.levels.iter().enumerate() {
                edits.extend(tables.iter().filter(|(m, _)| dead.contains(&m.id)).map(|(m, _)| Edit::RemoveTable { level: l as u8, id: m.id }));
            }
        } else {
            edits.extend(inputs.iter().map(|t| Edit::RemoveTable { level: level as u8, id: t.0.id }));
            edits.extend(overlaps.iter().map(|t| Edit::RemoveTable { level: out_level as u8, id: t.0.id }));
        }
        for (m, _) in &new_tabs {
            edits.push(Edit::AddTable { level: out_level as u8, meta: (**m).clone() });
        }
        edits.push(Edit::NextId(self.ids.load(AtOrd::SeqCst)));
        if !full && level > 0 {
            edits.push(Edit::CompactPointer { level: level as u8, key: hi.clone() });
        }
        self.write_manifest(&edits)?;
        if full {
            for lv in &mut self.levels {
                lv.retain_not_in(&dead);
            }
            self.levels[out_level].replace(&[], new_tabs);
            for lv in &self.levels {
                lv.debug_assert_bytes();
            }
        } else {
            if level > 0 {
                self.compact_ptr[level] = hi;
            }
            if level == 0 {
                // Level 0 is short (bounded by the stop trigger) and may overlap itself.
                self.levels[0].retain_not_in(&dead);
            } else {
                self.levels[level].replace(&inputs, vec![]);
            }
            self.levels[out_level].replace(&overlaps, new_tabs);
            self.levels[level].debug_assert_bytes();
            self.levels[out_level].debug_assert_bytes();
        }
        for t in inputs.iter().chain(overlaps.iter()) {
            t.1.forget();
        }
        for id in dead {
            let _ = self.vfs.remove(&join(&self.dir, &table_name(id)));
        }
        self.stats.bytes_compacted += bytes;
        let l = out_level.min(STAT_LEVELS - 1);
        self.stats.compaction_read_bytes[l] += read;
        self.stats.compaction_written_bytes[l] += bytes;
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
        // The old log is made durable before the next one exists, always and without asking
        // whether something in it is unsynced: the commit that is crossing the limit right now
        // may be one (`commit_unsynced`), and a later log must not survive a power cut that
        // loses the end of an earlier one. A log with nothing unsynced costs one empty sync.
        if let Err(e) = self.wal.sync() {
            self.poison(FreezeKind::Sync, "log sync", &e);
            return Err(e);
        }
        if self.retain_wal {
            self.sync_log()?;
        }
        let new_seq = self.wal_seq + 1;
        // Not created ahead: a log file that exists before its turn would be copied
        // empty by a backup that lists the directory before the switch and read full
        // after it (`oliviadb-ops` backup).
        let new_wal = (|| {
            let mut f = self.vfs.create(&join(&self.dir, &wal_name(new_seq)))?;
            f.sync()?;
            self.vfs.sync_dir(&self.dir)?;
            f.preallocate(self.opts.log_prealloc);
            Ok(wal::buffered(f))
        })();
        let new_wal = match new_wal {
            Ok(f) => f,
            Err(e) => {
                self.poison(FreezeKind::Write, "new log", &e);
                return Err(e);
            }
        };
        self.closed_logs.push((self.wal_seq, self.wal.len()?));
        let mem = std::mem::take(&mut self.mem);
        self.imm.push_back(Imm { mem: Arc::new(mem), wal_seq: self.wal_seq });
        self.wal.seal();
        self.wal = new_wal;
        self.wal_seq = new_seq;
        self.refresh_pub(self.publ.appended());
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
            let t = std::time::Instant::now();
            if self.flushing.is_none() {
                self.start_flush()?;
            }
            let r = self.finish_flush();
            self.stats.stall_memtable_micros += t.elapsed().as_micros() as u64;
            r?;
            self.schedule()?;
        }
        while self.levels[0].len() >= self.opts.l0_stop_trigger.max(1) {
            self.schedule()?;
            if self.compacting.is_none() {
                break; // nothing can make room now (a failed compaction): go on
            }
            stall(self);
            let t = std::time::Instant::now();
            let r = self.finish_compaction();
            self.stats.stall_level0_micros += t.elapsed().as_micros() as u64;
            r?;
        }
        Ok(())
    }

    /// Start the flush of the oldest waiting memtable and a compaction that is due, when
    /// none of that kind runs.
    fn schedule(&mut self) -> Result<()> {
        if self.is_poisoned() {
            if self.compacting.is_none()
                && let Some(job) = self.reorg.take()
            {
                let _ = job.done.send(Err(Error::Poisoned.to_string()));
            }
            return Ok(());
        }
        if self.opts.background && self.flushing.is_none() && !self.imm.is_empty() {
            self.start_flush()?;
        }
        if self.compacting.is_none() {
            if self.reorg.is_some() {
                self.start_reorg()?;
            } else if self.opts.background
                && !self.compaction_held
                && let Some((level, inputs)) = self.pick_compaction()
            {
                self.start_compaction(self.plan_compaction(level, inputs))?;
            }
        }
        Ok(())
    }

    fn start_compaction(&mut self, plan: CompactPlan) -> Result<()> {
        let env = self.env();
        self.compacting = Some(std::thread::Builder::new().name("oliviadb-compact".into()).spawn(move || run_compaction(plan, &env))?);
        Ok(())
    }

    /// Queue a rewrite of the installed tables using the existing history watermarks.
    /// The caller must drive `maintain` until the receiver is ready, without holding
    /// the tree lock in between. Commits can drive it too. One compaction owns the
    /// inputs at a time; subsequent flushes add separate level-0 tables.
    pub fn request_reorg(&mut self) -> Result<ReorgReceiver> {
        if self.is_poisoned() {
            return Err(Error::Poisoned);
        }
        if self.levels.len() < 2 {
            return Err(Error::Invalid("online reorg needs at least two levels".into()));
        }
        if self.reorg.is_some() {
            return Err(Error::Invalid("a reorg is already queued or running".into()));
        }
        let (done, receiver) = std::sync::mpsc::channel();
        self.reorg = Some(ReorgJob { done, before_bytes: None });
        Ok(receiver)
    }

    /// Logical file sizes of the installed tables; excludes logs and auxiliary files.
    pub fn table_bytes(&self) -> u64 {
        self.levels.iter().map(Level::bytes).sum()
    }

    fn start_reorg(&mut self) -> Result<()> {
        let before_bytes = self.table_bytes();
        let inputs: Vec<_> = self.levels.iter().flat_map(Level::iter).map(|(m, t)| (m.clone(), t.clone())).collect();
        if inputs.is_empty() {
            let _ = self.reorg.take().unwrap().done.send(Ok(ReorgSpace { before_bytes, after_bytes: before_bytes }));
            return Ok(());
        }
        // Each level above zero is already sorted and nonoverlapping. The worker
        // only needs one live table cursor per such level, even for large trees.
        let mut runs = vec![1; self.levels[0].len()];
        runs.extend(self.levels[1..].iter().map(Level::len).filter(|n| *n > 0));
        let wm = self.gc_watermark;
        let short = self.opts.short_history.clone().map(|p| (self.short_watermark.max(wm), p));
        let plan = CompactPlan { runs, level: self.levels.len() - 1, inputs, overlaps: vec![], bottommost: true, wm, short, hi: vec![] };
        match self.start_compaction(plan) {
            Ok(()) => self.reorg.as_mut().unwrap().before_bytes = Some(before_bytes),
            Err(e) => {
                let _ = self.reorg.take().unwrap().done.send(Err(e.to_string()));
                return Err(e);
            }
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
            let (bytes, meta) = build_table(&mem, id, env.block_size, env.bloom_bits_per_key, env.compression);
            let table = write_table(&env, &bytes, id)?;
            sync_table_names(&env)?;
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
        self.refresh_pub(self.publ.appended());
        self.log_number = next_log;
        if !self.retain_wal {
            self.remove_retired(done.wal_seq..done.wal_seq + 1);
        }
        self.stats.flushes += 1;
        self.stats.bytes_flushed += out.bytes;
        self.levels[0].push_front_l0((Arc::new(out.meta), out.table));
        self.levels[0].debug_assert_bytes();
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
        let result = match out {
            Ok(out) => self.install_compaction(out),
            Err(je) => {
                self.compaction_held = true;
                Err(self.job_failed(je))
            }
        };
        if let Some(before_bytes) = self.reorg.as_ref().and_then(|job| job.before_bytes) {
            let report = result.as_ref().map(|()| ReorgSpace { before_bytes, after_bytes: self.table_bytes() }).map_err(ToString::to_string);
            let _ = self.reorg.take().unwrap().done.send(report);
        }
        result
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
            let inputs = self.levels[l].to_vec();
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
        let inputs = self.levels[last].to_vec();
        if !inputs.is_empty() {
            self.compact(last, inputs)?;
        }
        Ok(())
    }

    /// Newest value of `key` at or below `ts` (`u64::MAX`: latest).
    pub fn get(&self, key: &[u8], ts: u64) -> Result<Option<Vec<u8>>> {
        let phase = oliviadb_observe::phase(oliviadb_observe::Phase::Read);
        let ts = self.read_version(ts);
        let value = match self.routes.of_key(key).and_then(|r| r.phys(key)) {
            Some(pk) => self.get_inner(&pk, ts),
            None => self.get_inner(key, ts),
        };
        phase.read(value.as_ref().ok().and_then(Option::as_ref).map_or(0, Vec::len));
        value
    }

    fn get_inner(&self, key: &[u8], ts: u64) -> Result<Option<Vec<u8>>> {
        if let Some(v) = self.mem.get(key, ts) {
            return Ok(v.map(|v| v.to_vec()));
        }
        for i in self.imm.iter().rev() {
            if let Some(v) = i.mem.get(key, ts) {
                return Ok(v.map(|v| v.to_vec()));
            }
        }
        for (m, t) in self.levels[0].as_zero() {
            if key < m.smallest.as_slice() || key > m.largest.as_slice() {
                continue;
            }
            if let Some(v) = t.get(key, ts)? {
                return Ok(v);
            }
        }
        for lv in &self.levels[1..] {
            if let Some((m, t)) = lv.first_ge(key)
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
        let ts = self.read_version(ts);
        DbIter { c: self.iter_core(ts), db: self, ts, g: None, mask: None, upper: None }
    }

    fn iter_core(&self, ts: u64) -> DbIterCore<'_> {
        let mut srcs = vec![Src::Mem(MemSrc { mem: &self.mem, it: None, cur: None })];
        for i in self.imm.iter().rev() {
            srcs.push(Src::Mem(MemSrc { mem: &i.mem, it: None, cur: None }));
        }
        for (_, t) in self.levels[0].as_zero() {
            srcs.push(Src::Tab(TableIter::new(t)));
        }
        for lv in &self.levels[1..] {
            if !lv.is_empty() {
                srcs.push(Src::Lvl(LevelIter::new(lv)));
            }
        }
        DbIterCore { srcs, ts, key: vec![], val: vec![], vts: 0, valid: false, upper: None, active: vec![] }
    }

    /// A cursor over the keys visible at `ts` that walks backwards, from the last key.
    pub fn iter_rev(&self, ts: u64) -> DbRevIter<'_> {
        let ts = self.read_version(ts);
        let mut srcs = vec![RevSrc::Mem(RevMem { mem: &self.mem, it: None, cur: None })];
        for i in self.imm.iter().rev() {
            srcs.push(RevSrc::Mem(RevMem { mem: &i.mem, it: None, cur: None }));
        }
        for (_, t) in self.levels[0].as_zero() {
            srcs.push(RevSrc::Tab(TableRevIter::new(t)));
        }
        for lv in &self.levels[1..] {
            if !lv.is_empty() {
                srcs.push(RevSrc::Lvl(RevLevel::new(lv)));
            }
        }
        DbRevIter { srcs, ts, key: vec![], val: vec![], vts: 0, valid: false, lower: None }
    }

    /// The next page of a reading of the stored versions (about `max_bytes`, at least one
    /// version unless none is left; empty once [`VersionCursor::done`]).
    pub fn next_versions(&self, cur: &mut VersionCursor, max_bytes: usize) -> Result<Vec<Version>> {
        self.iter_core(u64::MAX).versions_page(cur, max_bytes)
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
        Ok(self.bulk_load_unchecked())
    }

    /// Start a [`BulkLoad`] into a tree that already holds other keys (a DL/I database's
    /// layout registry sits in the tree before its segments are loaded): the load must lie
    /// in a key range no stored key, no table of the last level and no table's key range
    /// touches; [`Db::finish_bulk_load`] checks that and refuses the install otherwise.
    pub fn bulk_load_disjoint(&self) -> Result<BulkLoad> {
        if self.is_poisoned() {
            return Err(Error::Poisoned);
        }
        let mut l = self.bulk_load_unchecked();
        l.disjoint = true;
        Ok(l)
    }

    fn bulk_load_unchecked(&self) -> BulkLoad {
        BulkLoad {
            env: self.env(),
            b: TableBuilder::new(self.opts.block_size, self.opts.bloom_bits_per_key).with_codec(self.opts.compression),
            tables: vec![],
            last: None,
            min_ts: u64::MAX,
            max_ts: 0,
            base_ts: self.hlc.last(),
            entries: 0,
            bytes: 0,
            peak: 0,
            disjoint: false,
            first: None,
        }
    }

    /// Install a [`BulkLoad`]'s tables in the last level, in one manifest edit that also
    /// records `last_ts` as the tree's newest version (it must not be below a loaded
    /// version) and raises the garbage collection watermark to `gc_watermark` (the source's,
    /// so that reads below it are refused here as there). The tree must still be empty
    /// (unless started with [`Db::bulk_load_disjoint`]).
    ///
    /// When WAL retention for point-in-time recovery (`RETAIN-WAL`) is active, single-version
    /// forward bulk loads are also streamed in bounded-memory WAL chunks to a dedicated
    /// retained log generation before the manifest edit installs the tables and advances
    /// `log_number` past it, so PITR replays the load exactly while subsequent opens do not
    /// replay it into the memtable. Multi-version or historical bulk loads are refused while
    /// WAL retention is active.
    ///
    /// Crash semantics under WAL retention: the log generation is written whole under a
    /// temporary name and renamed only after it is synced, so it is never partial. A crash
    /// before the rename leaves the tree as it was; a crash after the rename and before the
    /// manifest edit makes the next open replay the whole load from that log into the
    /// memtable (the load happens, atomically, though the tables are not installed). Without
    /// WAL retention a crash before the manifest edit leaves the tree as it was.
    pub fn finish_bulk_load(&mut self, mut load: BulkLoad, last_ts: u64, gc_watermark: u64) -> Result<()> {
        if self.is_poisoned() {
            return Err(Error::Poisoned);
        }
        if load.max_ts > last_ts {
            return Err(Error::Invalid(format!("bulk load holds version {} above the newest version {last_ts}", load.max_ts)));
        }
        if self.retain_wal && load.entries > 0 {
            if load.min_ts != load.max_ts {
                return Err(Error::Invalid(
                    "multi-version bulk load cannot be logged while WAL retention (PITR) is active; end WAL retention before rebuilding history".into(),
                ));
            }
            let floor = if load.disjoint { load.base_ts } else { self.hlc.last() };
            if load.min_ts <= floor {
                return Err(Error::Invalid(format!(
                    "bulk load version {} is not newer than the tree's version {floor} while WAL retention (PITR) is active",
                    load.min_ts
                )));
            }
        }
        if !load.disjoint && !self.is_empty_tree() {
            return Err(Error::Invalid("a bulk load needs an empty tree".into()));
        }
        if load.disjoint {
            self.check_disjoint(&load)?;
        }
        if load.entries > 0 {
            // Flush any buffered memtable writes (e.g. layout registry entries committed before
            // or during a disjoint load) before advancing log_number past their log.
            self.flush()?;
            if load.disjoint {
                self.check_disjoint(&load)?;
            }
        }
        if load.b.entries() > 0 {
            load.write_table()?;
        }
        if !load.tables.is_empty()
            && let Err(je) = sync_table_names(&load.env)
        {
            return Err(self.job_failed(je));
        }
        let last = self.opts.max_levels - 1;
        let mut edits: Vec<Edit> = load.tables.iter().map(|(m, _)| Edit::AddTable { level: last as u8, meta: (**m).clone() }).collect();
        let mut final_ts = last_ts.max(self.hlc.last());
        let mut rotated_wal: Option<(u64, Box<dyn VFile>)> = None;
        if !self.retain_wal {
            // The edit that adds the tables moves on to a new log, so that an open of a manifest
            // that has lost this edit finds the log it names gone and refuses.
            if load.entries > 0 {
                let new_seq = self.wal_seq + 1;
                let new_wal = self.next_log(new_seq)?;
                edits.push(Edit::LogNumber(new_seq));
                rotated_wal = Some((new_seq, new_wal));
            }
        } else {
            if load.entries == 0 {
                if last_ts > self.hlc.last() {
                    self.seal_version(last_ts)?;
                }
            } else {
                let (logged_ts, new_seq, new_wal) = self.log_bulk_tables(&load.tables, load.min_ts, last_ts)?;
                final_ts = final_ts.max(logged_ts);
                edits.push(Edit::LogNumber(new_seq));
                rotated_wal = Some((new_seq, new_wal));
            }
        }
        edits.push(Edit::NextId(self.ids.load(AtOrd::SeqCst)));
        edits.push(Edit::LastTs(final_ts));
        let wm = gc_watermark.max(self.gc_watermark);
        if wm > self.gc_watermark {
            edits.push(Edit::GcWatermark(wm));
        }
        self.write_manifest(&edits)?;
        if let Some((new_seq, new_wal)) = rotated_wal {
            if !self.retain_wal {
                self.remove_retired(self.log_number..new_seq);
            }
            self.log_number = new_seq;
            self.wal = new_wal;
            self.wal_seq = new_seq;
        }
        self.hlc.observe(final_ts);
        // Waiters see the load's version (its tables and manifest are durable), and a sync
        // through the publication covers the new log, where the load started one.
        self.refresh_pub(final_ts);
        self.gc_watermark = wm;
        let added = std::mem::take(&mut load.tables);
        self.levels[last].replace(&[], added);
        self.levels[last].debug_assert_bytes();
        self.stats.bytes_compacted += load.bytes;
        self.epoch += 1;
        Ok(())
    }

    /// Stream `tables`' entries into a dedicated WAL generation (`wal-<bulk_seq>.log`) in
    /// bounded-memory chunks that all carry the load's single version (the keys of a sorted
    /// load are distinct, so the chunks never touch one key twice), then a record that seals
    /// `last_ts`, then create the next active log (`wal-<next_seq>.log`). Staged via `.tmp`
    /// so a crash before completion leaves no half-written log generation.
    fn log_bulk_tables(&mut self, tables: &[Tab], entry_ts: u64, last_ts: u64) -> Result<(u64, u64, Box<dyn VFile>)> {
        self.sync_log()?;
        let bulk_seq = self.wal_seq + 1;
        let next_seq = bulk_seq + 1;
        let bulk_tmp = join(&self.dir, &format!("wal-{bulk_seq:08}.tmp"));
        let bulk_path = join(&self.dir, &wal_name(bulk_seq));
        let next_path = join(&self.dir, &wal_name(next_seq));

        let start_ts = entry_ts.max(self.hlc.last().checked_add(1).ok_or_else(|| Error::Invalid("HLC version space exhausted".into()))?);
        let mut last_logged = 0u64;
        let mut logged_bytes = 0u64;

        let r: Result<Box<dyn VFile>> = (|| {
            let mut f = self.vfs.create(&bulk_tmp)?;
            let mut ops: Vec<(Vec<u8>, Option<Vec<u8>>)> = Vec::new();
            let mut approx = 0usize;
            let mut buf = Vec::new();
            let mut flush_chunk = |f: &mut Box<dyn VFile>, ops: &mut Vec<(Vec<u8>, Option<Vec<u8>>)>, approx: &mut usize| -> Result<()> {
                if ops.is_empty() {
                    return Ok(());
                }
                // Every chunk carries the load's one version (the tables' own): a point-in-time
                // target is a version, so it sees the whole load or none of it, never a prefix.
                buf.clear();
                wal::encode(start_ts, ops, &mut buf)?;
                f.append(&buf)?;
                logged_bytes += buf.len() as u64;
                last_logged = start_ts;
                ops.clear();
                *approx = 0;
                Ok(())
            };
            for (_, t) in tables {
                let mut it = TableIter::new(t);
                it.seek_first()?;
                while it.valid() {
                    let k = it.key();
                    let v = it.value();
                    let op_bytes = 1 + 10 + k.len() + v.map_or(0, |b| 10 + b.len());
                    if !ops.is_empty() && approx + op_bytes > BULK_WAL_RECORD_BYTES {
                        flush_chunk(&mut f, &mut ops, &mut approx)?;
                    }
                    ops.push((k.to_vec(), v.map(|b| b.to_vec())));
                    approx += op_bytes;
                    it.next()?;
                }
            }
            flush_chunk(&mut f, &mut ops, &mut approx)?;
            if last_ts > last_logged {
                buf.clear();
                wal::encode(last_ts, &[], &mut buf)?;
                f.append(&buf)?;
                logged_bytes += buf.len() as u64;
                last_logged = last_ts;
            }
            f.sync()?;
            // Close the temporary file before renaming (required on Windows).
            drop(f);
            // Cut any preallocated zero tail from the old active log before retiring it.
            self.wal.seal();
            self.wal.sync()?;
            self.vfs.rename(&bulk_tmp, &bulk_path)?;
            // The load's log is in the directory on disk before the next one is made.
            self.vfs.sync_dir(&self.dir)?;
            let mut new_wal = self.vfs.create(&next_path)?;
            new_wal.sync()?;
            self.vfs.sync_dir(&self.dir)?;
            new_wal.preallocate(self.opts.log_prealloc);
            // Like every log: a failed sync of it stays failed.
            Ok(wal::buffered(new_wal))
        })();
        match r {
            Ok(new_wal) => {
                self.stats.bytes_logged += logged_bytes;
                self.stats.log_syncs += 1;
                Ok((last_logged, next_seq, new_wal))
            }
            Err(e) => {
                let _ = self.vfs.remove(&bulk_tmp);
                if !matches!(e, Error::Invalid(_)) {
                    self.poison(FreezeKind::Write, "bulk load log", &e);
                }
                Err(e)
            }
        }
    }

    /// A disjoint load may be installed only where nothing stored lies in its key range.
    fn check_disjoint(&self, load: &BulkLoad) -> Result<()> {
        let (Some(first), Some((last, _))) = (&load.first, &load.last) else { return Ok(()) };
        let (first, last) = (first.as_slice(), last.as_slice());
        let mut it = self.iter(u64::MAX);
        it.seek(first)?;
        if it.valid() && it.key() <= last {
            // The first stored key in the range is named (hex, the end of the message), so that a layer that knows
            // the key's layout can say which record is already there (issue 613).
            let hex: String = it.key().iter().map(|b| format!("{b:02x}")).collect();
            return Err(Error::Invalid(format!("a disjoint bulk load: the tree already holds keys in its range (first key found: 0x{hex})")));
        }
        // A deleted key is invisible to the cursor above but is stored as a tombstone; a bulk load
        // under it would be hidden by it (the load answers its count and reads show nothing).
        for mem in std::iter::once(&self.mem).chain(self.imm.iter().map(|i| &*i.mem)) {
            if let Some((k, _)) = mem.range_from(first).next()
                && k.key.as_slice() <= last
            {
                return Err(Error::Invalid(
                    "a disjoint bulk load: the tree holds deleted keys (tombstones) in its range; load without the sorted bulk load".into(),
                ));
            }
        }
        for lv in &self.levels {
            if lv.has_overlap(first, last) {
                return Err(Error::Invalid("a disjoint bulk load: a table of the tree spans its key range".into()));
            }
        }
        Ok(())
    }

    /// Tables per level (for tests and monitoring).
    pub fn level_counts(&self) -> Vec<usize> {
        self.levels.iter().map(Level::len).collect()
    }

    /// Memory this tree holds itself: memtable and its tables' indexes (cached blocks
    /// and filters are the node's, see [`Node::cache_used`]).
    pub fn mem_usage(&self) -> usize {
        self.mem.bytes()
            + self.imm.iter().map(|i| i.mem.bytes()).sum::<usize>()
            + self.levels.iter().flat_map(Level::iter).map(|(_, t)| t.mem_size()).sum::<usize>()
    }

    /// The tree's state for monitoring, read under the caller's hold of the tree.
    pub fn diagnostics(&self) -> TreeDiag {
        let level_bytes: Vec<u64> = self.levels.iter().map(Level::bytes).collect();
        let mut debt = 0u64;
        if self.levels[0].len() >= self.opts.l0_compaction_trigger {
            debt = level_bytes[0];
        }
        for (l, b) in level_bytes.iter().enumerate().skip(1) {
            debt = debt.saturating_add(b.saturating_sub(self.level_target(l)));
        }
        let (cache_hits, cache_misses) = self.cache_stats();
        TreeDiag {
            level_tables: self.level_counts(),
            level_bytes,
            compaction_debt_bytes: debt,
            memtable_bytes: self.mem.bytes() as u64,
            immutable_memtables: self.imm.len(),
            wal_bytes: self.wal.len().unwrap_or(0),
            manifest_bytes: self.manifest_len,
            memory_bytes: self.mem_usage() as u64,
            cache_hits,
            cache_misses,
            stats: self.stats,
        }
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
            for (m, t) in lv.iter() {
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
            for (m, t) in lv.iter() {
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
fn build_table(mem: &Memtable, id: u64, block_size: usize, bloom_bits_per_key: usize, codec: Codec) -> (Vec<u8>, TableMeta) {
    let mut b = TableBuilder::new(block_size, bloom_bits_per_key).with_codec(codec);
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

/// Make the names of written tables durable, before the manifest names them: syncing a file
/// does not sync its directory entry (fsync(2)).
fn sync_table_names(env: &Env) -> JobResult<()> {
    env.vfs.sync_dir(&env.dir).map_err(|e| JobError { write: Some("sync table directory".into()), e })
}

/// A merge source of one or more disjoint, ordered tables.
struct MergeRun<'a> {
    rest: std::slice::Iter<'a, Tab>,
    current: Option<TableIter<'a>>,
}

impl<'a> MergeRun<'a> {
    fn open(tables: &'a [Tab]) -> Result<Self> {
        let mut run = Self { rest: tables.iter(), current: None };
        run.next_table()?;
        Ok(run)
    }

    fn next_table(&mut self) -> Result<()> {
        self.current = None;
        for (_, table) in self.rest.by_ref() {
            let mut cursor = TableIter::new(table);
            cursor.seek_first()?;
            if cursor.valid() {
                self.current = Some(cursor);
                break;
            }
        }
        Ok(())
    }

    fn next(&mut self) -> Result<()> {
        let current = self.current.as_mut().expect("a selected merge cursor");
        current.next()?;
        if !current.valid() {
            self.next_table()?;
        }
        Ok(())
    }
}

/// Merge a compaction's tables and write its output (any thread). Table ids come from
/// the tree's counter.
fn run_compaction(mut plan: CompactPlan, env: &Env) -> JobResult<CompactOut> {
    let je = |e: Error| JobError { write: None, e };
    let wm = plan.wm;
    // Of the tables of the output level whose key range meets the inputs' range, only those
    // that hold a key of an input are merged. The others stay where they are: an input
    // table spans the range from its first to its last key (level 0 here: hot keys at both
    // ends of the key space), and rewriting every table in between rewrote the whole
    // level for a handful of keys. The output is cut where a kept table lies between two
    // keys, so the level's tables stay in key order without overlap.
    let mut kept: Vec<Vec<u8>> = vec![];
    if plan.runs.is_empty() && !plan.overlaps.is_empty() {
        let mut needed = vec![];
        for t in std::mem::take(&mut plan.overlaps) {
            let mut hit = false;
            for input in &plan.inputs {
                let mut it = TableIter::new(&input.1);
                it.seek(&t.0.smallest, u64::MAX).map_err(je)?;
                if it.valid() && it.key() <= t.0.largest.as_slice() {
                    hit = true;
                    break;
                }
            }
            if hit {
                needed.push(t);
            } else {
                kept.push(t.0.smallest.clone());
            }
        }
        plan.overlaps = needed;
        kept.sort();
    }
    // Merge every entry of the inputs in internal-key order.
    let mut its = vec![];
    if plan.runs.is_empty() {
        for table in plan.inputs.iter().chain(plan.overlaps.iter()) {
            its.push(MergeRun::open(std::slice::from_ref(table)).map_err(je)?);
        }
    } else {
        let mut inputs = plan.inputs.as_slice();
        for len in &plan.runs {
            let (run, rest) = inputs.split_at(*len);
            its.push(MergeRun::open(run).map_err(je)?);
            inputs = rest;
        }
    }
    // Each output table is written as soon as it is full: holding them all until the end
    // made a compaction's whole output resident at once (hundreds of MiB for a compaction
    // into a large level).
    let mut tables = vec![];
    let mut bytes_out = 0;
    let mut write_out = |bytes: Vec<u8>, meta: TableMeta| -> JobResult<()> {
        let t = write_table(env, &bytes, meta.id)?;
        bytes_out += bytes.len() as u64;
        tables.push((Arc::new(meta), t));
        Ok(())
    };
    let mut b = TableBuilder::new(env.block_size, env.bloom_bits_per_key).with_codec(env.compression);
    let mut cur_key: Option<Vec<u8>> = None;
    let mut kept_old = false;
    let mut key_wm = wm;
    let mut n: u64 = 0;
    loop {
        n += 1;
        if n.is_multiple_of(4096) && env.cancel.load(AtOrd::Relaxed) {
            return Err(je(Error::Invalid("compaction cancelled".into())));
        }
        let mut best: Option<(usize, &TableIter<'_>)> = None;
        for (i, run) in its.iter().enumerate() {
            let Some(it) = &run.current else { continue };
            if best.is_none_or(|(_, prior)| cmp_ikey(it.key(), it.ts(), prior.key(), prior.ts()) == Ordering::Less) {
                best = Some((i, it));
            }
        }
        let Some((i, it)) = best else { break };
        let (key, ts) = (it.key().to_vec(), it.ts());
        let val = it.value().map(|v| v.to_vec());
        its[i].next().map_err(je)?;
        let new_key = cur_key.as_deref() != Some(key.as_slice());
        if new_key {
            key_wm = match &plan.short {
                Some((swm, p)) if (p.0)(&key) => *swm,
                _ => wm,
            };
            // Split outputs only between keys, so a key's versions share one table.
            let gap = cur_key.as_deref().is_some_and(|prev| {
                let i = kept.partition_point(|k| k.as_slice() <= prev);
                kept.get(i).is_some_and(|k| k.as_slice() < key.as_slice())
            });
            if (gap || b.approx_size() >= env.table_target_bytes) && b.entries() > 0 {
                let full = std::mem::replace(&mut b, TableBuilder::new(env.block_size, env.bloom_bits_per_key).with_codec(env.compression));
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
    // Persist the new names before publishing the manifest that names them and retires
    // the inputs.
    if !tables.is_empty() {
        sync_table_names(env)?;
    }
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

impl Db {
    fn close_state(&self) -> Result<(u64, u64, u64, u64)> {
        Ok((self.manifest_seq, self.manifest_len, self.wal_seq, self.wal.len()?))
    }

    /// Leave `CLOSED` behind a run that wrote ([`crate::closed`]), and behind any run that holds
    /// the tree for writing when it has no record yet (one of an earlier version); a drop of the
    /// tree does this, a process that ends without dropping it calls it. Not after a failed write or sync: what
    /// the logs hold past what was acknowledged is not known, and the record of the last good
    /// close is still true.
    pub fn record_close(&mut self) -> Result<()> {
        if !self.opts.close_record || self.is_poisoned() || self.vfs.only_reads() {
            return Ok(());
        }
        if self.close_state()? == self.as_opened && self.vfs.try_exists(&join(&self.dir, crate::closed::FILE))? {
            return Ok(());
        }
        if self.wal.unsynced() {
            self.wal.sync()?;
        }
        let mut record = vec![(manifest_name(self.manifest_seq), self.manifest_len)];
        record.extend(self.closed_logs.iter().filter(|(seq, _)| *seq >= self.log_number && *seq != self.wal_seq).map(|(seq, len)| (wal_name(*seq), *len)));
        record.push((wal_name(self.wal_seq), self.wal.len()?));
        crate::closed::write(self.vfs.as_ref(), &self.dir, &record)
    }
}

impl Drop for Db {
    fn drop(&mut self) {
        self.abandon_jobs();
        if let Err(e) = self.record_close() {
            eprintln!("oliviadb: {}: the CLOSED record of this close was not written: {e}", self.dir);
        }
        self.node.mem_sub(self.mem.bytes() + self.imm.iter().map(|i| i.mem.bytes()).sum::<usize>());
    }
}

struct MemSrc<'a> {
    mem: &'a Memtable,
    it: Option<std::collections::btree_map::Range<'a, IKey, Option<Vec<u8>>>>,
    cur: Option<(&'a IKey, &'a Option<Vec<u8>>)>,
}

struct LevelIter<'a> {
    tables: &'a Level,
    cur_id: Option<u64>,
    cur_range: Option<(&'a [u8], &'a [u8])>,
    rest: Option<std::collections::btree_map::Range<'a, LevelKey, Arc<Table>>>,
    it: Option<TableIter<'a>>,
}

impl<'a> LevelIter<'a> {
    fn new(tables: &'a Level) -> Self {
        Self { tables, cur_id: None, cur_range: None, rest: None, it: None }
    }

    /// Position at the first entry at or after (`key`, version `ts`) in internal-key order.
    fn seek_at(&mut self, key: &[u8], ts: u64) -> Result<()> {
        // Still in the table the iterator is in: seek with it (no new table iterator or
        // B-tree lookup). A search of the current block first (before the table's index)
        // was tried and dropped: a listing's skip over a child's subtree leaves the block
        // nearly always (a customer's subtree is several blocks), and the failed search
        // cost the probe's page about 20%.
        if let Some((sm, lg)) = self.cur_range
            && key >= sm
            && key <= lg
            && let Some(it) = self.it.as_mut()
        {
            it.seek(key, ts)?;
            if it.valid() {
                return Ok(());
            }
            self.it = None;
            self.cur_id = None;
            self.cur_range = None;
            return self.advance_rest(key, ts);
        }
        let mut range = self.tables.range_from(key);
        let Some((first_k, first_t)) = range.next() else {
            self.it = None;
            self.cur_id = None;
            self.cur_range = None;
            self.rest = None;
            return Ok(());
        };
        if self.cur_id == Some(first_k.0.id)
            && let Some(it) = self.it.as_mut()
        {
            self.rest = Some(range);
            it.seek(key, ts)?;
            if it.valid() {
                return Ok(());
            }
            self.it = None;
            self.cur_id = None;
            self.cur_range = None;
            return self.advance_rest(key, ts);
        }
        self.rest = Some(range);
        self.it = None;
        self.cur_id = None;
        self.cur_range = None;
        let mut it = TableIter::new(first_t);
        it.seek(key, ts)?;
        if it.valid() {
            self.cur_id = Some(first_k.0.id);
            self.cur_range = Some((first_k.0.smallest.as_slice(), first_k.0.largest.as_slice()));
            self.it = Some(it);
            return Ok(());
        }
        self.advance_rest(key, ts)
    }

    fn advance_rest(&mut self, key: &[u8], ts: u64) -> Result<()> {
        while let Some((k, t)) = self.rest.as_mut().and_then(|r| r.next()) {
            let mut it = TableIter::new(t);
            it.seek(key, ts)?;
            if it.valid() {
                self.cur_id = Some(k.0.id);
                self.cur_range = Some((k.0.smallest.as_slice(), k.0.largest.as_slice()));
                self.it = Some(it);
                return Ok(());
            }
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
        self.cur_id = None;
        self.cur_range = None;
        while let Some((k, t)) = self.rest.as_mut().and_then(|r| r.next()) {
            let mut it = TableIter::new(t);
            it.seek_first()?;
            if it.valid() {
                self.cur_id = Some(k.0.id);
                self.cur_range = Some((k.0.smallest.as_slice(), k.0.largest.as_slice()));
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
    min_ts: u64,
    max_ts: u64,
    base_ts: u64,
    entries: u64,
    bytes: u64,
    /// The largest buffered table seen (bytes).
    peak: usize,
    disjoint: bool,
    first: Option<Vec<u8>>,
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
        if self.first.is_none() {
            self.first = Some(key.to_vec());
        }
        self.b.add(key, ts, val);
        self.peak = self.peak.max(self.b.approx_size());
        self.min_ts = self.min_ts.min(ts);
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
        let full = std::mem::replace(&mut self.b, TableBuilder::new(self.env.block_size, self.env.bloom_bits_per_key).with_codec(self.env.compression));
        let (bytes, meta) = full.finish(self.env.ids.fetch_add(1, AtOrd::SeqCst));
        let t = write_table(&self.env, &bytes, meta.id).map_err(|je| je.e)?;
        self.bytes += bytes.len() as u64;
        self.tables.push((Arc::new(meta), t));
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

struct RevMem<'a> {
    mem: &'a Memtable,
    it: Option<std::iter::Rev<std::collections::btree_map::Range<'a, IKey, Option<Vec<u8>>>>>,
    cur: Option<(&'a IKey, &'a Option<Vec<u8>>)>,
}

struct RevLevel<'a> {
    tables: &'a Level,
    rest: Option<std::iter::Rev<std::collections::btree_map::Range<'a, LevelKey, Arc<Table>>>>,
    it: Option<TableRevIter<'a>>,
}

impl<'a> RevLevel<'a> {
    fn new(tables: &'a Level) -> Self {
        Self { tables, rest: None, it: None }
    }

    /// Position at the last entry below `bound` (`None`: the last entry of the level).
    fn seek_before(&mut self, bound: Option<&[u8]>) -> Result<()> {
        self.it = None;
        self.rest = None;
        match bound {
            None => {
                let mut rev = self.tables.range_all().rev();
                while let Some((_, t)) = rev.next() {
                    let mut it = TableRevIter::new(t);
                    it.seek_last()?;
                    if it.valid() {
                        self.it = Some(it);
                        self.rest = Some(rev);
                        return Ok(());
                    }
                }
            }
            Some(b) => {
                if let Some((m, t)) = self.tables.first_ge(b)
                    && m.smallest.as_slice() < b
                {
                    let mut it = TableRevIter::new(t);
                    it.seek_before(b)?;
                    if it.valid() {
                        self.it = Some(it);
                        self.rest = Some(self.tables.range_lt(b).rev());
                        return Ok(());
                    }
                }
                let mut rev = self.tables.range_lt(b).rev();
                while let Some((_, t)) = rev.next() {
                    let mut it = TableRevIter::new(t);
                    it.seek_before(b)?;
                    if it.valid() {
                        self.it = Some(it);
                        self.rest = Some(rev);
                        return Ok(());
                    }
                }
            }
        }
        Ok(())
    }
    fn prev(&mut self) -> Result<()> {
        let Some(it) = self.it.as_mut() else { return Ok(()) };
        it.prev()?;
        if it.valid() {
            return Ok(());
        }
        self.it = None;
        while let Some((_, t)) = self.rest.as_mut().and_then(|r| r.next()) {
            let mut it = TableRevIter::new(t);
            it.seek_last()?;
            if it.valid() {
                self.it = Some(it);
                return Ok(());
            }
        }
        Ok(())
    }
}

enum RevSrc<'a> {
    Mem(RevMem<'a>),
    Tab(TableRevIter<'a>),
    Lvl(RevLevel<'a>),
}

impl<'a> RevSrc<'a> {
    fn seek_before(&mut self, bound: Option<&[u8]>) -> Result<()> {
        match self {
            RevSrc::Mem(m) => {
                let mut it = m.mem.range_before(bound).rev();
                m.cur = it.next();
                m.it = Some(it);
                Ok(())
            }
            RevSrc::Tab(t) => match bound {
                Some(b) => t.seek_before(b),
                None => t.seek_last(),
            },
            RevSrc::Lvl(l) => l.seek_before(bound),
        }
    }
    fn prev(&mut self) -> Result<()> {
        match self {
            RevSrc::Mem(m) => {
                m.cur = m.it.as_mut().and_then(|i| i.next());
                Ok(())
            }
            RevSrc::Tab(t) => t.prev(),
            RevSrc::Lvl(l) => l.prev(),
        }
    }
    fn cur(&self) -> Option<Entry<'_>> {
        match self {
            RevSrc::Mem(m) => m.cur.map(|(k, v)| (k.key.as_slice(), k.ver.0, v.as_deref())),
            RevSrc::Tab(t) => t.valid().then(|| (t.key(), t.ts(), t.value())),
            RevSrc::Lvl(l) => l.it.as_ref().filter(|i| i.valid()).map(|t| (t.key(), t.ts(), t.value())),
        }
    }
}

/// Cursor over the user keys visible at a timestamp, in descending key order
/// ([`Db::iter_rev`]). The mirror of [`DbIter`]: the sources walk backwards, and each user
/// key's versions then come oldest first, so the newest one at or below the read timestamp
/// is the last one seen.
pub struct DbRevIter<'a> {
    srcs: Vec<RevSrc<'a>>,
    ts: u64,
    key: Vec<u8>,
    val: Vec<u8>,
    vts: u64,
    valid: bool,
    /// Keys below this are not returned: the walk ends before stepping over them.
    lower: Option<Vec<u8>>,
}

impl<'a> DbRevIter<'a> {
    /// The iteration ends at `lower` (inclusive): lower keys, deleted ones among them, are not
    /// stepped over. Takes effect at the next seek.
    pub fn set_lower_bound(&mut self, lower: Option<Vec<u8>>) {
        self.lower = lower;
    }

    /// Position at the last visible key below `bound` (`None`: the last visible key).
    pub fn seek_before(&mut self, bound: Option<&[u8]>) -> Result<()> {
        for s in self.srcs.iter_mut() {
            s.seek_before(bound)?;
        }
        self.settle()
    }

    /// Step to the previous visible key.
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

    fn settle(&mut self) -> Result<()> {
        loop {
            let mut max: Option<&[u8]> = None;
            for s in &self.srcs {
                if let Some((k, _, _)) = s.cur()
                    && max.is_none_or(|m| k > m)
                {
                    max = Some(k);
                }
            }
            let Some(m) = max else {
                self.valid = false;
                return Ok(());
            };
            if self.lower.as_deref().is_some_and(|l| m < l) {
                self.valid = false;
                return Ok(());
            }
            #[cfg(feature = "test-iterator-work")]
            crate::iterator_work::visit();
            self.key.clear();
            self.key.extend_from_slice(m);
            // Every version of the key from every source; the newest at or below the read
            // timestamp wins.
            let mut found: Option<(u64, Option<Vec<u8>>)> = None;
            for s in self.srcs.iter_mut() {
                while let Some((k, t, v)) = s.cur() {
                    if k != self.key.as_slice() {
                        break;
                    }
                    if t <= self.ts && found.as_ref().is_none_or(|(ft, _)| t > *ft) {
                        found = Some((t, v.map(<[u8]>::to_vec)));
                    }
                    s.prev()?;
                }
            }
            if let Some((t, Some(v))) = found {
                self.val = v;
                self.vts = t;
                self.valid = true;
                return Ok(());
            }
        }
    }
}

/// Cursor over the user keys visible at a timestamp, in key order. Keys under a namespace
/// that has a group route ([`crate::route`]) are read from every group of it and merged
/// back into logical key order.
pub struct DbIter<'a> {
    c: DbIterCore<'a>,
    db: &'a Db,
    ts: u64,
    g: Option<Box<Grouped<'a>>>,
    mask: Option<u64>,
    upper: Option<Vec<u8>>,
}

/// The cursors of the groups of one logical namespace.
struct Grouped<'a> {
    ns: [u8; 2],
    /// Cursors of groups 1.. (index g-1), and whether each takes part in the merge.
    /// A group's cursor is made when a seek first takes the group in (most seeks of a grouped
    /// database read one group).
    kids: Vec<(Option<DbIterCore<'a>>, bool)>,
    /// The clustered group's cursor (the parent's `c`) takes part.
    cl_on: bool,
    /// The group of the current entry (0: clustered); `usize::MAX`: none.
    cur: usize,
    /// The current entry's logical key when it comes from a group.
    buf: Vec<u8>,
}

impl<'a> DbIter<'a> {
    /// The iteration ends before `upper` (exclusive); see `DbIterCore::set_upper_bound`.
    pub fn set_upper_bound(&mut self, upper: Option<Vec<u8>>) {
        self.upper = upper.clone();
        self.c.set_upper_bound(upper);
    }

    /// Read only the groups in `mask` (bit g: group g, bit 0 the clustered one) under a
    /// grouped namespace; `None`: all. Takes effect at the next seek. The entries of the
    /// other groups are neither read nor returned.
    pub fn restrict_groups(&mut self, mask: Option<u64>) {
        self.mask = mask;
    }

    pub fn seek(&mut self, key: &[u8]) -> Result<()> {
        let route = if self.db.routes.any() { self.db.routes.of_key(key) } else { None };
        match route {
            None => {
                self.g = None;
                self.c.seek(key)
            }
            Some(r) => self.seek_grouped(key, r),
        }
    }

    fn seek_grouped(&mut self, key: &[u8], route: Arc<crate::route::GroupRoute>) -> Result<()> {
        let ns = [key[0], key[1]];
        let mask = self.mask.unwrap_or(u64::MAX);
        if self.g.as_ref().is_none_or(|g| g.ns != ns) {
            let kids = (1..route.groups()).map(|_| (None, false)).collect();
            self.g = Some(Box::new(Grouped { ns, kids, cl_on: false, cur: usize::MAX, buf: vec![] }));
        }
        let g = self.g.as_mut().unwrap();
        g.cl_on = mask & 1 != 0;
        if g.cl_on {
            self.c.seek(key)?;
        }
        for (i, (kid, on)) in g.kids.iter_mut().enumerate() {
            *on = (mask >> (i + 1)) & 1 != 0;
            if *on {
                let kid = kid.get_or_insert_with(|| self.db.iter_core(self.ts));
                let gns = route.group_ns(i + 1).unwrap_or(0);
                // The group's end, or the caller's bound in the group's key space: a cursor
                // that must stop at the end of one parent's keys must not walk the dead
                // keys of the parents after it.
                let mut end = (gns + 1).to_be_bytes().to_vec();
                if let Some(u) = self.upper.as_deref()
                    && u.len() >= 2
                    && u[..2] == ns
                {
                    let mut p = gns.to_be_bytes().to_vec();
                    p.extend_from_slice(&u[2..]);
                    end = p;
                }
                kid.set_upper_bound(Some(end));
                let mut pk = gns.to_be_bytes().to_vec();
                pk.extend_from_slice(&key[2..]);
                kid.seek(&pk)?;
            }
        }
        self.settle_grouped()
    }

    fn settle_grouped(&mut self) -> Result<()> {
        let g = self.g.as_mut().unwrap();
        let mut best: Option<usize> = None;
        let mut beyond = false;
        if g.cl_on && self.c.valid() {
            if self.c.key().starts_with(&g.ns) {
                best = Some(0);
            } else {
                beyond = true;
            }
        }
        // Groups whose next entry is at or past the upper bound are done.
        if let Some(u) = self.upper.as_deref() {
            for (kid, on) in g.kids.iter_mut() {
                let Some(kid) = kid.as_mut() else { continue };
                if *on && kid.valid() {
                    let mut lk = g.ns.to_vec();
                    lk.extend_from_slice(&kid.key()[2..]);
                    if lk.as_slice() >= u {
                        *on = false;
                    }
                }
            }
        }
        for i in 0..g.kids.len() {
            let (Some(kid), true) = (&g.kids[i].0, g.kids[i].1) else { continue };
            if !kid.valid() {
                continue;
            }
            let better = match best {
                None => true,
                Some(0) => kid.key()[2..] < self.c.key()[2..],
                Some(b) => kid.key()[2..] < g.kids[b - 1].0.as_ref().unwrap().key()[2..],
            };
            if better {
                best = Some(i + 1);
            }
        }
        match best {
            Some(b) => {
                g.cur = b;
                if b > 0 {
                    g.buf.clear();
                    g.buf.extend_from_slice(&g.ns);
                    g.buf.extend_from_slice(&g.kids[b - 1].0.as_ref().unwrap().key()[2..]);
                }
                Ok(())
            }
            None if beyond => {
                // The clustered cursor left the namespace: the rest is another namespace's.
                let k = self.c.key().to_vec();
                self.g = None;
                self.seek(&k)
            }
            None => {
                g.cur = usize::MAX;
                Ok(())
            }
        }
    }

    // A fallible cursor step, not an Iterator.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Result<()> {
        match self.g.as_mut() {
            None => self.c.next(),
            Some(g) => {
                match g.cur {
                    usize::MAX => return Ok(()),
                    0 => self.c.next()?,
                    b => g.kids[b - 1].0.as_mut().unwrap().next()?,
                }
                self.settle_grouped()
            }
        }
    }

    pub fn valid(&self) -> bool {
        match &self.g {
            None => self.c.valid(),
            Some(g) => g.cur != usize::MAX,
        }
    }

    pub fn key(&self) -> &[u8] {
        match &self.g {
            Some(g) if g.cur > 0 => &g.buf,
            _ => self.c.key(),
        }
    }

    pub fn value(&self) -> &[u8] {
        match &self.g {
            Some(g) if g.cur > 0 => g.kids[g.cur - 1].0.as_ref().unwrap().value(),
            _ => self.c.value(),
        }
    }

    /// The version (commit timestamp) of the current value.
    pub fn version(&self) -> u64 {
        match &self.g {
            Some(g) if g.cur > 0 => g.kids[g.cur - 1].0.as_ref().unwrap().version(),
            _ => self.c.version(),
        }
    }

    /// Every stored version of every key, under the stored (physical) keys.
    pub fn all_versions(&mut self) -> Result<Vec<Version>> {
        self.c.all_versions()
    }
}

/// Cursor over the user keys visible at a timestamp, in key order.
struct DbIterCore<'a> {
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

impl<'a> DbIterCore<'a> {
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
        let phase = oliviadb_observe::phase(oliviadb_observe::Phase::Read);
        let result = self.seek_inner(key);
        phase.read(if result.is_ok() && self.valid { self.val.len() } else { 0 });
        result
    }

    fn seek_inner(&mut self, key: &[u8]) -> Result<()> {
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
        let phase = oliviadb_observe::phase(oliviadb_observe::Phase::Read);
        let result = self.settle();
        phase.read(if result.is_ok() && self.valid { self.val.len() } else { 0 });
        result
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

    /// A level of `n` synthetic tables (all sharing one real table object): table `i` spans the keys
    /// `k{10 i:09}` to `k{10 i + 5:09}`.
    fn synthetic_tabs(db: &Db, vfs: &Arc<dyn Vfs>, n: u64) -> Vec<Tab> {
        let mut b = crate::table::TableBuilder::new(4096, 10);
        b.add(b"x", 1, Some(b"v"));
        let (bytes, _) = b.finish(1);
        let mut f = vfs.create("dummy").unwrap();
        f.append(&bytes).unwrap();
        let t = Arc::new(Table::open(1, vfs.clone(), "dummy", db.node.clone()).unwrap());
        (0..n).map(|i| (Arc::new(synth_meta(i, 1 + i % 7)), t.clone())).collect()
    }

    fn synth_meta(i: u64, size: u64) -> TableMeta {
        TableMeta {
            id: 1000 + i,
            size,
            entries: 1,
            smallest: format!("k{:09}", 10 * i).into_bytes(),
            smallest_ts: 1,
            largest: format!("k{:09}", 10 * i + 5).into_bytes(),
            largest_ts: 1,
            max_ts: 1,
        }
    }

    /// `overlapping`, `has_overlap`, `first_after_ptr` and `replace` give what a scan, a
    /// `retain` and a sort give, on random ranges of a level of 2,000 tables, and the level
    /// stays sorted with accurate byte counters.
    #[test]
    fn catalog_search_and_splice_agree_with_scans() {
        let vfs: Arc<dyn Vfs> = SimVfs::new(1);
        let mut db = Db::open(vfs.clone(), "cat", Options::tiny(), Arc::new(ManualClock::new(1000))).unwrap();
        db.levels[2] = Level::from_tabs(2, synthetic_tabs(&db, &vfs, 2000));
        let mut r = crate::rng::Rng::new(5);
        for _ in 0..500 {
            let a = r.below(21000);
            let b = a + r.below(300);
            let (lo, hi) = (format!("k{a:09}").into_bytes(), format!("k{b:09}").into_bytes());
            let want: Vec<u64> = db.levels[2].iter().filter(|(m, _)| m.largest >= lo && m.smallest <= hi).map(|(m, _)| m.id).collect();
            let got: Vec<u64> = db.overlapping(2, &lo, &hi).iter().map(|t| t.0.id).collect();
            assert_eq!(got, want, "{a}..{b}");
            assert_eq!(db.has_overlap(2, &lo, &hi), !want.is_empty(), "has_overlap {a}..{b}");
            // Round-robin pointer agrees with linear scan.
            let snap = db.levels[2].to_vec();
            let want_ptr = snap.iter().find(|t| t.0.smallest > lo).or_else(|| snap.first()).map(|t| t.0.id);
            let got_ptr = db.levels[2].first_after_ptr(&lo).map(|t| t.0.id);
            assert_eq!(got_ptr, want_ptr, "first_after_ptr {a}");
        }
        for _ in 0..200 {
            // Replace a run of up to three tables by two new ones covering the same keys.
            let snap = db.levels[2].to_vec();
            let i = r.below(snap.len() as u64 - 5) as usize;
            let k = 2 + r.below(2) as usize;
            let old: Vec<Tab> = snap[i..i + k].to_vec();
            let (lo, hi) = (old[0].0.smallest.clone(), old[k - 1].0.largest.clone());
            let mid = old[0].0.largest.clone();
            let mut m1 = synth_meta(100_000 + r.below(1 << 30), 9);
            m1.smallest = lo;
            m1.largest = mid.clone();
            let mut m2 = synth_meta(200_000 + r.below(1 << 30), 11);
            m2.smallest = [mid.clone(), vec![b'0']].concat();
            m2.largest = hi;
            let t = old[0].1.clone();
            let before = db.levels[2].len();
            db.levels[2].replace(&old, vec![(Arc::new(m2), t.clone()), (Arc::new(m1), t)]);
            assert_eq!(db.levels[2].len(), before - k + 2);
            let after = db.levels[2].to_vec();
            assert!(after.windows(2).all(|w| w[0].0.smallest < w[1].0.smallest && w[0].0.largest < w[1].0.smallest));
            assert_eq!(db.levels[2].bytes(), after.iter().map(|t| t.0.size).sum::<u64>());
            // Also test a gapped replacement (a kept table in the middle stays untouched).
            let g = r.below(after.len() as u64 - 4) as usize;
            let old_gap = vec![after[g].clone(), after[g + 2].clone()];
            let kept_id = after[g + 1].0.id;
            let mut g1 = (*old_gap[0].0).clone();
            g1.id = 500_000 + r.below(1 << 30);
            g1.size = 13;
            let mut g2 = (*old_gap[1].0).clone();
            g2.id = 700_000 + r.below(1 << 30);
            g2.size = 15;
            let t2 = old_gap[0].1.clone();
            db.levels[2].replace(&old_gap, vec![(Arc::new(g2), t2.clone()), (Arc::new(g1), t2)]);
            let after_gap = db.levels[2].to_vec();
            assert!(after_gap.iter().any(|t| t.0.id == kept_id));
            assert!(after_gap.windows(2).all(|w| w[0].0.smallest < w[1].0.smallest && w[0].0.largest < w[1].0.smallest));
            assert_eq!(db.levels[2].bytes(), after_gap.iter().map(|t| t.0.size).sum::<u64>());
            // And take one table out by meta.
            let j = r.below(after_gap.len() as u64) as usize;
            let victim = after_gap[j].clone();
            db.levels[2].replace(std::slice::from_ref(&victim), vec![]);
            assert!(db.levels[2].iter().all(|(m, _)| m.id != victim.0.id));
            assert_eq!(db.levels[2].bytes(), db.levels[2].iter().map(|(m, _)| m.size).sum::<u64>());
        }
    }

    /// Work done by picking, planning and installing a compaction (contiguous or with a kept
    /// cold table in the middle of the overlap), plus `table_bytes` and `diagnostics`, stays
    /// O(log N) / O(1) as the number of files in a level grows.
    #[test]
    fn compaction_pick_and_install_work_is_logarithmic() {
        let mut counts = Vec::new();
        for n in [1_000u64, 10_000, 100_000] {
            let vfs: Arc<dyn Vfs> = SimVfs::with_faults(1, crate::sim::Faults::NONE);
            let mut opts = Options::tiny();
            opts.max_levels = 4;
            opts.level1_bytes = 1000;
            opts.sync = false;
            opts.manifest_rotate_bytes = u64::MAX;
            let mut db = Db::open(vfs.clone(), "work", opts, Arc::new(ManualClock::new(1000))).unwrap();
            let l1_tabs = synthetic_tabs(&db, &vfs, n);
            let l2_tabs = synthetic_tabs(&db, &vfs, n);
            let mid = (n / 2) as usize;
            let old_contig: Vec<Tab> = l2_tabs[mid..mid + 2].to_vec();
            let old_gap: Vec<Tab> = vec![l2_tabs[mid + 5].clone(), l2_tabs[mid + 7].clone()];
            let inp2 = vec![l1_tabs[mid + 5].clone()];
            db.levels[1] = Level::from_tabs(1, l1_tabs);
            db.levels[2] = Level::from_tabs(2, l2_tabs);
            db.compact_ptr[1] = format!("k{:09}", 10 * (n / 2)).into_bytes();

            catalog_work::reset();
            let (lvl, inputs) = db.pick_compaction().expect("level 1 above target");
            let pick_visits = catalog_work::count();
            assert_eq!(lvl, 1);
            assert!(pick_visits <= 256, "n={n}: pick visited {pick_visits} files");

            catalog_work::reset();
            let plan = db.plan_compaction(lvl, inputs);
            let plan_visits = catalog_work::count();
            assert!(plan_visits <= 256, "n={n}: plan visited {plan_visits} files");

            // Contiguous install: remove 1 input from L1, replace 2 overlapped tables in L2 with 1.
            let t = old_contig[0].1.clone();
            let mut m = synth_meta(10 * (n / 2) + 1, 13);
            m.id = 5_000_000;
            m.smallest = old_contig[0].0.smallest.clone();
            m.largest = old_contig[1].0.largest.clone();
            let mut plan_contig = plan;
            plan_contig.overlaps = old_contig;
            let out_contig = CompactOut { plan: plan_contig, tables: vec![(Arc::new(m), t.clone())], bytes: 13 };
            catalog_work::reset();
            db.install_compaction(out_contig).unwrap();
            let install_contig_visits = catalog_work::count();
            assert!(install_contig_visits <= 512, "n={n}: contiguous install visited/shifted {install_contig_visits} files");

            // Gapped install: `run_compaction` kept the middle table untouched, so `overlaps`
            // has a gap and two outputs sit on either side of the kept table.
            let mut g1 = synth_meta(10 * (n / 2) + 50, 17);
            g1.id = 5_000_001;
            g1.smallest = old_gap[0].0.smallest.clone();
            g1.largest = old_gap[0].0.largest.clone();
            let mut g2 = synth_meta(10 * (n / 2) + 70, 19);
            g2.id = 5_000_002;
            g2.smallest = old_gap[1].0.smallest.clone();
            g2.largest = old_gap[1].0.largest.clone();
            let hi2 = inp2[0].0.largest.clone();
            let plan_gap = CompactPlan { runs: vec![], level: 1, inputs: inp2, overlaps: old_gap, bottommost: false, wm: 0, short: None, hi: hi2 };
            let out_gap = CompactOut { plan: plan_gap, tables: vec![(Arc::new(g1), t.clone()), (Arc::new(g2), t)], bytes: 36 };
            catalog_work::reset();
            db.install_compaction(out_gap).unwrap();
            let install_gap_visits = catalog_work::count();
            assert!(install_gap_visits <= 512, "n={n}: gapped install visited/shifted {install_gap_visits} files");

            catalog_work::reset();
            let _ = db.table_bytes();
            let _ = db.diagnostics();
            let stat_visits = catalog_work::count();
            assert_eq!(stat_visits, 0, "n={n}: table_bytes/diagnostics scanned {stat_visits} files");
            counts.push((n, pick_visits, plan_visits, install_contig_visits, install_gap_visits));
        }
        // 100x more files (1,000 -> 100,000) must increase work by at most a small logarithmic factor.
        let (_, p1, pl1, ic1, ig1) = counts[0];
        let (_, p3, pl3, ic3, ig3) = counts[2];
        assert!(p3 <= p1 * 3, "pick grew super-logarithmically: 1k={p1}, 100k={p3}");
        assert!(pl3 <= pl1 * 3, "plan grew super-logarithmically: 1k={pl1}, 100k={pl3}");
        assert!(ic3 <= ic1 * 3, "contiguous install grew super-logarithmically: 1k={ic1}, 100k={ic3}");
        assert!(ig3 <= ig1 * 3, "gapped install grew super-logarithmically: 1k={ig1}, 100k={ig3}");
    }

    /// Per-level byte counters stay equal to the summed table sizes on every level (including
    /// level 0) across flushes, background flushes, compactions, random installs, bulk load
    /// and reopen.
    #[test]
    fn level_bytes_match_summed_sizes_after_random_installs() {
        let vfs: Arc<dyn Vfs> = SimVfs::with_faults(7, crate::sim::Faults::NONE);
        let mut opts = Options::tiny();
        opts.sync = false;
        let mut db = Db::open(vfs.clone(), "bytes", opts.clone(), Arc::new(ManualClock::new(1000))).unwrap();
        let assert_counters = |db: &Db, ctx: &str| {
            let mut total = 0u64;
            let mut expected = Vec::with_capacity(db.levels.len());
            for (l, lv) in db.levels.iter().enumerate() {
                let summed: u64 = lv.iter().map(|(m, _)| m.size).sum();
                assert_eq!(lv.bytes(), summed, "{ctx}: level {l} counter mismatch");
                expected.push(summed);
                total += summed;
            }
            assert_eq!(db.table_bytes(), total, "{ctx}: table_bytes mismatch");
            let diag = db.diagnostics();
            assert_eq!(diag.level_bytes, expected, "{ctx}: diagnostics level_bytes mismatch");
        };

        // Flushes into level 0 and L0->L1 / L1->L2 compactions.
        let mut r = crate::rng::Rng::new(42);
        for step in 0..25 {
            let mut ops = Vec::new();
            for _ in 0..40 {
                let k = format!("k{:05}", r.below(500)).into_bytes();
                let v = vec![b'a' + (step as u8 % 26); 60];
                ops.push((k, Some(v)));
            }
            db.commit(&ops).unwrap();
            db.flush().unwrap();
            assert_counters(&db, &format!("after flush {step}"));
        }
        db.compact_all().unwrap();
        assert_counters(&db, "after compact_all");
        db.compact_full().unwrap();
        assert_counters(&db, "after compact_full");

        // Reopen and verify counters are restored from the manifest.
        drop(db);
        let db = Db::open(vfs.clone(), "bytes", opts.clone(), Arc::new(ManualClock::new(2000))).unwrap();
        assert_counters(&db, "after reopen");

        // Also test background mode (finish_flush + finish_compaction).
        let mut bg_opts = opts.clone();
        bg_opts.background = true;
        let mut bg_db = Db::open(vfs.clone(), "bytes_bg", bg_opts, Arc::new(ManualClock::new(1000))).unwrap();
        for step in 0..12 {
            let ops: Vec<_> = (0..120).map(|i| (format!("b{:05}", step * 30 + i).into_bytes(), Some(vec![b'z'; 160]))).collect();
            bg_db.commit(&ops).unwrap();
            bg_db.maintain().unwrap();
            assert_counters(&bg_db, &format!("bg step {step}"));
        }
        bg_db.wait_background().unwrap();
        assert_counters(&bg_db, "after wait_background");

        // And disjoint bulk load.
        let mut bulk_db = Db::open(vfs, "bytes_bulk", opts, Arc::new(ManualClock::new(1000))).unwrap();
        let mut load = bulk_db.bulk_load().unwrap();
        for i in 0..200u32 {
            load.add(format!("z{i:06}").as_bytes(), 10, Some(&[b'q'; 80])).unwrap();
        }
        bulk_db.finish_bulk_load(load, 10, 0).unwrap();
        assert_counters(&bulk_db, "after bulk_load");
    }

    /// Cost of picking, finding the overlap and installing at 10,000 / 100,000 / 1,000,000
    /// tables in one level (`cargo test --release -p oliviadb-core --lib catalog_cost -- --ignored --nocapture`).
    #[test]
    #[ignore]
    fn catalog_cost() {
        for n in [10_000u64, 100_000, 1_000_000] {
            let vfs: Arc<dyn Vfs> = SimVfs::new(1);
            let mut opts = Options::tiny();
            opts.max_levels = 4;
            opts.level1_bytes = 1000;
            let mut db = Db::open(vfs.clone(), "cat", opts, Arc::new(ManualClock::new(1000))).unwrap();
            let l1_vec = synthetic_tabs(&db, &vfs, n);
            let l2_vec = synthetic_tabs(&db, &vfs, n);
            let mid = (n / 2) as usize;
            let inputs = vec![l1_vec[mid].clone()];
            let old: Vec<Tab> = l2_vec[mid..mid + 2].to_vec();
            let t = old[0].1.clone();
            db.levels[1] = Level::from_tabs(1, l1_vec.clone());
            db.levels[2] = Level::from_tabs(2, l2_vec.clone());
            db.compact_ptr[1] = format!("k{:09}", 10 * (n / 2)).into_bytes();
            let reps = 200u32;
            let t0 = std::time::Instant::now();
            for _ in 0..reps {
                std::hint::black_box(db.pick_compaction());
            }
            let pick = t0.elapsed() / reps;
            let t0 = std::time::Instant::now();
            for _ in 0..reps {
                std::hint::black_box(db.plan_compaction(1, inputs.clone()));
            }
            let plan = t0.elapsed() / reps;
            let t0 = std::time::Instant::now();
            for i in 0..reps {
                let mut m = synth_meta(10 * (n / 2) + 1, 3);
                m.id = 5_000_000 + u64::from(i);
                m.smallest = old[0].0.smallest.clone();
                m.largest = old[1].0.largest.clone();
                let new_tab = (Arc::new(m), t.clone());
                db.levels[1].replace(&inputs, vec![]);
                db.levels[1].replace(&[], inputs.clone());
                db.levels[2].replace(&old, vec![new_tab.clone()]);
                db.levels[2].replace(&[new_tab], old.clone());
            }
            let install = t0.elapsed() / reps;
            // The earlier code, for comparison: sum the level, scan it for overlap, retain and sort.
            let t0 = std::time::Instant::now();
            for _ in 0..reps {
                std::hint::black_box(l1_vec.iter().map(|t| t.0.size).sum::<u64>());
            }
            let old_pick = t0.elapsed() / reps;
            let (lo, hi) = (inputs[0].0.smallest.clone(), inputs[0].0.largest.clone());
            let t0 = std::time::Instant::now();
            for _ in 0..reps {
                std::hint::black_box(l2_vec.iter().filter(|t| t.0.largest >= lo && t.0.smallest <= hi).cloned().collect::<Vec<_>>());
            }
            let old_plan = t0.elapsed() / reps;
            let mut copy = l2_vec.clone();
            let dead: std::collections::HashSet<u64> = old.iter().map(|t| t.0.id).collect();
            let t0 = std::time::Instant::now();
            for _ in 0..20 {
                copy.retain(|t| !dead.contains(&t.0.id));
                copy.push(old[0].clone());
                copy.sort_by(|a, b| a.0.smallest.cmp(&b.0.smallest));
            }
            let old_install = t0.elapsed() / 20;
            eprintln!("{n} tables per level, earlier code: pick {old_pick:?}, plan (overlap) {old_plan:?}, install (retain + sort) {old_install:?}");
            eprintln!("{n} tables per level: pick {pick:?}, plan (overlap) {plan:?}, install (4 catalog updates) {install:?}");
        }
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

    /// What an open replays from the logs is reported (issue 160: the start-up log tells an
    /// operator that a kill -9 left commits to recover): the commits of the unretired logs, and
    /// zero after a flush.
    #[test]
    fn open_reports_the_commits_it_replayed() {
        let vfs: Arc<dyn Vfs> = SimVfs::new(7);
        let clock = Arc::new(ManualClock::new(1000));
        let mut db = Db::open(vfs.clone(), "rec", Options::tiny(), clock.clone()).unwrap();
        assert_eq!(db.recovery(), Recovery::default());
        for i in 0..3u8 {
            clock.advance(1);
            db.commit(&[(vec![i], Some(vec![i]))]).unwrap();
        }
        drop(db);
        let mut db = Db::open(vfs.clone(), "rec", Options::tiny(), clock.clone()).unwrap();
        assert_eq!(db.recovery(), Recovery { commits: 3, ..Recovery::default() });
        db.flush().unwrap();
        drop(db);
        let db = Db::open(vfs, "rec", Options::tiny(), clock).unwrap();
        assert_eq!(db.recovery().commits, 0);
    }

    /// A walk backwards (`Db::iter_rev`) gives the keys a forward walk gives, in the opposite
    /// order, with the same values: random histories over memtables, level-0 tables and
    /// levels (several tables each, blocks of a few entries), every read version, from the
    /// end or from a bound, compared with the forward cursor and with a model of the history.
    #[test]
    fn a_walk_backwards_is_the_forward_walk_reversed() {
        for seed in 1..=40u64 {
            let vfs: Arc<dyn Vfs> = SimVfs::new(seed);
            let clock = Arc::new(ManualClock::new(1000));
            let mut opts = Options::tiny();
            opts.block_size = 96;
            opts.table_target_bytes = 256;
            let mut db = Db::open(vfs, "r", opts, clock.clone()).unwrap();
            let mut r = crate::rng::Rng::new(seed);
            let key = |r: &mut crate::rng::Rng| -> Vec<u8> { (0..1 + r.below(4)).map(|_| b"abcd\xff"[r.below(5) as usize]).collect() };
            let mut versions = vec![];
            for round in 0..40 {
                let ops: Vec<(Vec<u8>, Option<Vec<u8>>)> =
                    (0..1 + r.below(8)).map(|i| (key(&mut r), (r.below(4) != 0).then(|| format!("{round}.{i}").into_bytes()))).collect();
                clock.advance(1);
                versions.push(db.commit(&ops).unwrap());
                match r.below(6) {
                    0 => db.flush().unwrap(),
                    1 => db.compact_all().unwrap(),
                    _ => {}
                }
            }
            for _ in 0..30 {
                let ts = versions[r.below(versions.len() as u64) as usize];
                let mut fwd = vec![];
                let mut it = db.iter(ts);
                it.seek(&[]).unwrap();
                while it.valid() {
                    fwd.push((it.key().to_vec(), it.value().to_vec(), it.version()));
                    it.next().unwrap();
                }
                let bound = (r.below(3) != 0).then(|| key(&mut r));
                let mut want: Vec<_> = fwd.iter().filter(|(k, _, _)| bound.as_ref().is_none_or(|b| k < b)).cloned().collect();
                want.reverse();
                let mut got = vec![];
                let mut rv = db.iter_rev(ts);
                rv.seek_before(bound.as_deref()).unwrap();
                while rv.valid() {
                    got.push((rv.key().to_vec(), rv.value().to_vec(), rv.version()));
                    rv.next().unwrap();
                }
                assert_eq!(got, want, "seed {seed} ts {ts} bound {bound:?}");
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

    /// A point lookup for a key outside an L0 table's `[smallest, largest]` range skips
    /// the table without reading its index, filter or data blocks through the VFS (#473).
    #[test]
    fn cold_l0_point_miss_outside_table_range_reads_no_bytes() {
        struct CountVfs {
            inner: Arc<SimVfs>,
            bytes: Arc<std::sync::atomic::AtomicU64>,
        }
        struct CountFile {
            inner: Box<dyn crate::vfs::VFile>,
            bytes: Arc<std::sync::atomic::AtomicU64>,
        }
        impl crate::vfs::VFile for CountFile {
            fn len(&self) -> Result<u64> {
                self.inner.len()
            }
            fn read_at(&self, off: u64, buf: &mut [u8]) -> Result<()> {
                self.bytes.fetch_add(buf.len() as u64, std::sync::atomic::Ordering::Relaxed);
                self.inner.read_at(off, buf)
            }
            fn append(&mut self, data: &[u8]) -> Result<()> {
                self.inner.append(data)
            }
            fn sync(&mut self) -> Result<()> {
                self.inner.sync()
            }
            fn truncate(&mut self, len: u64) -> Result<()> {
                self.inner.truncate(len)
            }
        }
        impl Vfs for CountVfs {
            fn create(&self, p: &str) -> Result<Box<dyn crate::vfs::VFile>> {
                self.inner.create(p)
            }
            fn open(&self, p: &str) -> Result<Box<dyn crate::vfs::VFile>> {
                Ok(Box::new(CountFile { inner: self.inner.open(p)?, bytes: self.bytes.clone() }))
            }
            fn exists(&self, p: &str) -> bool {
                self.inner.exists(p)
            }
            fn remove(&self, p: &str) -> Result<()> {
                self.inner.remove(p)
            }
            fn rename(&self, a: &str, b: &str) -> Result<()> {
                self.inner.rename(a, b)
            }
            fn list(&self, d: &str) -> Result<Vec<String>> {
                self.inner.list(d)
            }
            fn mkdir_all(&self, d: &str) -> Result<()> {
                self.inner.mkdir_all(d)
            }
            fn sync_dir(&self, d: &str) -> Result<()> {
                self.inner.sync_dir(d)
            }
        }

        let sim = SimVfs::new(473);
        let opts = Options { block_size: 4096, sync: false, background: false, ..Options::tiny() };
        let mut db = Db::open(sim.clone(), "l0", opts.clone(), Arc::new(ManualClock::new(1))).unwrap();
        let val = vec![0x42u8; 512];
        let ops: Vec<(Vec<u8>, Option<Vec<u8>>)> = (5_000..6_000u32).map(|i| (format!("k{i:06}").into_bytes(), Some(val.clone()))).collect();
        db.commit(&ops).unwrap();
        db.flush().unwrap();
        assert_eq!(db.level_counts()[0], 1, "expected 1 L0 table");
        drop(db);

        let bytes = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let vfs: Arc<dyn Vfs> = Arc::new(CountVfs { inner: sim, bytes: bytes.clone() });
        let db = Db::open(vfs, "l0", Options { node: Some(Node::new(1 << 20, 8, usize::MAX)), ..opts }, Arc::new(ManualClock::new(2))).unwrap();
        bytes.store(0, std::sync::atomic::Ordering::Relaxed);

        assert_eq!(db.get(b"k000001", u64::MAX).unwrap(), None);
        assert_eq!(db.get(b"k099999", u64::MAX).unwrap(), None);
        assert_eq!(bytes.load(std::sync::atomic::Ordering::Relaxed), 0, "missing keys outside an L0 table's key range must read 0 VFS bytes");
        // Keys inside the L0 table still return exact values.
        assert_eq!(db.get(b"k005500", u64::MAX).unwrap(), Some(val));
    }
}

/// Synthetic catalog benchmark harness for `benches/compaction_catalog.rs` (issue #471).
#[doc(hidden)]
pub mod catalog_bench {
    use super::*;
    use crate::clock::ManualClock;
    use crate::sim::{Faults, SimVfs};
    use std::time::{Duration, Instant};

    pub struct CaseResult {
        pub n: u64,
        pub old_pick: Duration,
        pub old_plan: Duration,
        pub old_install: Duration,
        pub splice_install: Duration,
        pub pick: Duration,
        pub plan: Duration,
        pub install: Duration,
        pub gapped_install: Duration,
    }

    fn synth_meta(i: u64, size: u64) -> TableMeta {
        TableMeta {
            id: 1000 + i,
            size,
            entries: 1,
            smallest: format!("k{:09}", 10 * i).into_bytes(),
            smallest_ts: 1,
            largest: format!("k{:09}", 10 * i + 5).into_bytes(),
            largest_ts: 1,
            max_ts: 1,
        }
    }

    fn synthetic_tabs(db: &Db, vfs: &Arc<dyn Vfs>, n: u64) -> Vec<Tab> {
        let mut b = crate::table::TableBuilder::new(4096, 10);
        b.add(b"x", 1, Some(b"v"));
        let (bytes, _) = b.finish(1);
        let mut f = vfs.create("dummy").unwrap();
        f.append(&bytes).unwrap();
        let t = Arc::new(Table::open(1, vfs.clone(), "dummy", db.node.clone()).unwrap());
        (0..n).map(|i| (Arc::new(synth_meta(i, 1 + i % 7)), t.clone())).collect()
    }

    /// Measure picking, overlap-planning and catalog install on two synthetic levels of `n`
    /// tables each (no data I/O): earlier linear scan / `retain+sort`, intermediate
    /// `Vec::splice`, and the B-tree `Level::Sorted` catalog (contiguous and gapped install).
    pub fn measure(n: u64, reps: u32) -> CaseResult {
        let vfs: Arc<dyn Vfs> = SimVfs::with_faults(1, Faults::NONE);
        let mut opts = Options::tiny();
        opts.max_levels = 4;
        opts.level1_bytes = 1000;
        opts.sync = false;
        opts.manifest_rotate_bytes = u64::MAX;
        let mut db = Db::open(vfs.clone(), "bench", opts, Arc::new(ManualClock::new(1000))).unwrap();
        let l1_vec = synthetic_tabs(&db, &vfs, n);
        let l2_vec = synthetic_tabs(&db, &vfs, n);
        let mid = (n / 2) as usize;
        let inputs = vec![l1_vec[mid].clone()];
        let old: Vec<Tab> = l2_vec[mid..mid + 2].to_vec();
        let old_gap: Vec<Tab> = vec![l2_vec[mid + 5].clone(), l2_vec[mid + 7].clone()];
        let t = old[0].1.clone();
        db.levels[1] = Level::from_tabs(1, l1_vec.clone());
        db.levels[2] = Level::from_tabs(2, l2_vec.clone());
        db.compact_ptr[1] = format!("k{:09}", 10 * (n / 2)).into_bytes();

        let t0 = Instant::now();
        for _ in 0..reps {
            std::hint::black_box(db.pick_compaction());
        }
        let pick = t0.elapsed() / reps;

        let t0 = Instant::now();
        for _ in 0..reps {
            std::hint::black_box(db.plan_compaction(1, inputs.clone()));
        }
        let plan = t0.elapsed() / reps;

        // Contiguous install (one L1 removal + one L2 replacement, then restored; divide by 2
        // for one catalog install).
        let t0 = Instant::now();
        for i in 0..reps {
            let mut m = synth_meta(10 * (n / 2) + 1, 3);
            m.id = 5_000_000 + u64::from(i);
            m.smallest = old[0].0.smallest.clone();
            m.largest = old[1].0.largest.clone();
            let new_tab = (Arc::new(m), t.clone());
            db.levels[1].replace(&inputs, vec![]);
            db.levels[2].replace(&old, vec![new_tab.clone()]);
            db.levels[1].replace(&[], inputs.clone());
            db.levels[2].replace(&[new_tab], old.clone());
        }
        let install = t0.elapsed() / (reps * 2);

        // Gapped install (a kept cold table sits between the two replaced tables in L2).
        let t0 = Instant::now();
        for i in 0..reps {
            let mut g1 = (*old_gap[0].0).clone();
            g1.id = 6_000_000 + u64::from(i);
            let mut g2 = (*old_gap[1].0).clone();
            g2.id = 7_000_000 + u64::from(i);
            let new_tabs = vec![(Arc::new(g1), t.clone()), (Arc::new(g2), t.clone())];
            db.levels[1].replace(&inputs, vec![]);
            db.levels[2].replace(&old_gap, new_tabs.clone());
            db.levels[1].replace(&[], inputs.clone());
            db.levels[2].replace(&new_tabs, old_gap.clone());
        }
        let gapped_install = t0.elapsed() / (reps * 2);

        // Baseline 1: original linear level sum, full-level overlap scan, and retain + sort_by.
        let t0 = Instant::now();
        for _ in 0..reps {
            std::hint::black_box(l1_vec.iter().map(|x| x.0.size).sum::<u64>());
        }
        let old_pick = t0.elapsed() / reps;

        let (lo, hi) = (inputs[0].0.smallest.clone(), inputs[0].0.largest.clone());
        let t0 = Instant::now();
        for _ in 0..reps {
            std::hint::black_box(l2_vec.iter().filter(|x| x.0.largest >= lo && x.0.smallest <= hi).cloned().collect::<Vec<_>>());
        }
        let old_plan = t0.elapsed() / reps;

        let sort_reps = if n >= 1_000_000 { 10 } else { 20 };
        let mut copy = l2_vec.clone();
        let dead: std::collections::HashSet<u64> = old.iter().map(|x| x.0.id).collect();
        let t0 = Instant::now();
        for _ in 0..sort_reps {
            copy.retain(|x| !dead.contains(&x.0.id));
            copy.push(old[0].clone());
            copy.sort_by(|a, b| a.0.smallest.cmp(&b.0.smallest));
        }
        let old_install = t0.elapsed() / sort_reps;

        // Baseline 2: Vec::remove + Vec::splice on a flat sorted Vec (linear pointer shift).
        let splice_reps = if n >= 1_000_000 { 50 } else { reps };
        let mut l1_copy = l1_vec;
        let mut l2_copy = l2_vec;
        let t0 = Instant::now();
        for i in 0..splice_reps {
            let mut m = synth_meta(10 * (n / 2) + 1, 3);
            m.id = 8_000_000 + u64::from(i);
            m.smallest = old[0].0.smallest.clone();
            m.largest = old[1].0.largest.clone();
            let p1 = l1_copy.partition_point(|x| x.0.smallest < inputs[0].0.smallest);
            l1_copy.remove(p1);
            let p2 = l2_copy.partition_point(|x| x.0.smallest < old[0].0.smallest);
            l2_copy.splice(p2..p2 + 2, [(Arc::new(m), t.clone())]);
            l1_copy.insert(p1, inputs[0].clone());
            l2_copy.splice(p2..p2 + 1, old.clone());
        }
        let splice_install = t0.elapsed() / (splice_reps * 2);

        CaseResult { n, old_pick, old_plan, old_install, splice_install, pick, plan, install, gapped_install }
    }
}
