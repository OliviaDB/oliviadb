// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Resources shared by every LSM tree on a node: one block cache (data blocks and Bloom
//! filter partitions), one cache of open table files, and one memtable budget. With
//! thousands of trees (one per key range) per node, none of these can be per tree.

use crate::error::Result;
use crate::fxhash::FxHashMap;
use crate::table::ShardedCache;
use crate::vfs::{VFile, Vfs};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

pub struct Node {
    /// Data blocks and Bloom filter partitions (filters with a higher priority, so that a
    /// stream of random reads does not evict them).
    pub cache: ShardedCache,
    files: Mutex<FileCache>,
    mem_used: AtomicUsize,
    next_cache_id: AtomicU64,
    /// Memtable bytes all trees together may hold before trees flush early.
    pub mem_budget: usize,
    /// The write freeze (see [`Freeze`]); `frozen` mirrors whether it is set.
    freeze: Mutex<Option<Freeze>>,
    frozen: AtomicBool,
    /// Commits waiting now at a limit of background work ([`crate::Options`]).
    stalled: AtomicUsize,
}

/// Why a node stopped writing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FreezeKind {
    /// Appending to a log, table or manifest failed.
    Write,
    /// Syncing a file or directory failed: what is on the disk is not known (a later
    /// successful sync does not prove the earlier data reached it).
    Sync,
    /// A block read back failed its checksum: the disk returned bytes it was not given.
    Checksum,
}

impl FreezeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            FreezeKind::Write => "write",
            FreezeKind::Sync => "sync",
            FreezeKind::Checksum => "checksum",
        }
    }
}

/// The write freeze of a node: after an I/O error on a log, table or manifest, or a block
/// that fails its checksum, every tree of the node refuses writes ([`crate::Error::Poisoned`],
/// retryable) until an operator clears the freeze. Reads go on. The first cause is kept;
/// later ones only count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Freeze {
    pub kind: FreezeKind,
    /// The error and the file it happened on.
    pub detail: String,
    /// Wall-clock milliseconds since 1970 when the node froze.
    pub at_millis: u64,
    /// Errors seen since the freeze (the first included).
    pub count: u64,
}

impl std::fmt::Debug for Node {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Node {{ mem_used: {}, mem_budget: {} }}", self.mem_used(), self.mem_budget)
    }
}

struct FileCache {
    cap: usize,
    tick: u64,
    map: FxHashMap<String, (Arc<dyn VFile>, u64)>,
    opens: u64,
}

impl Node {
    /// `cache_bytes` of blocks, at most `max_open_files` table files open, a memtable
    /// budget of `mem_budget` bytes.
    pub fn new(cache_bytes: usize, max_open_files: usize, mem_budget: usize) -> Arc<Node> {
        Arc::new(Node {
            cache: ShardedCache::new(cache_bytes),
            files: Mutex::new(FileCache { cap: max_open_files.max(1), tick: 0, map: FxHashMap::default(), opens: 0 }),
            mem_used: AtomicUsize::new(0),
            next_cache_id: AtomicU64::new(1),
            mem_budget,
            freeze: Mutex::new(None),
            frozen: AtomicBool::new(false),
            stalled: AtomicUsize::new(0),
        })
    }

    /// Freeze writes on this node (see [`Freeze`]); the first cause is kept.
    pub fn freeze(&self, kind: FreezeKind, detail: impl Into<String>) {
        let mut f = self.freeze.lock().unwrap();
        match f.as_mut() {
            Some(f) => f.count += 1,
            None => {
                let at_millis = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
                *f = Some(Freeze { kind, detail: detail.into(), at_millis, count: 1 });
                self.frozen.store(true, Ordering::Release);
            }
        }
    }

    /// Whether writes are frozen.
    #[inline]
    pub fn is_frozen(&self) -> bool {
        self.frozen.load(Ordering::Acquire)
    }

    /// The freeze in force, if any.
    pub fn frozen(&self) -> Option<Freeze> {
        self.freeze.lock().unwrap().clone()
    }

    /// Lift the freeze (the operator's command, after checking the storage); returns the
    /// freeze that was in force. Trees whose own writes failed stay refused until they are
    /// reopened ([`crate::Db::reopen`]): the state of their files is not known.
    pub fn clear_freeze(&self) -> Option<Freeze> {
        let mut f = self.freeze.lock().unwrap();
        self.frozen.store(false, Ordering::Release);
        f.take()
    }

    /// Read from a table file, opening it (and closing the least recently used one) as
    /// needed.
    pub fn read(&self, vfs: &dyn Vfs, path: &str, off: u64, buf: &mut [u8]) -> Result<()> {
        let f = {
            let mut fc = self.files.lock().unwrap();
            fc.tick += 1;
            let t = fc.tick;
            if let Some(e) = fc.map.get_mut(path) {
                e.1 = t;
                e.0.clone()
            } else {
                let f: Arc<dyn VFile> = Arc::from(vfs.open(path)?);
                fc.opens += 1;
                if fc.map.len() >= fc.cap
                    && let Some(old) = fc.map.iter().min_by_key(|(_, v)| v.1).map(|(k, _)| k.clone())
                {
                    fc.map.remove(&old);
                }
                fc.map.insert(path.to_string(), (f.clone(), t));
                f
            }
        };
        f.read_at(off, buf)
    }

    /// A cache identity unique on this node (table ids are only unique within a tree).
    pub fn cache_id(&self) -> u64 {
        self.next_cache_id.fetch_add(1, Ordering::Relaxed)
    }

    /// Close a file (it was deleted).
    pub fn forget_file(&self, path: &str) {
        self.files.lock().unwrap().map.remove(path);
    }

    pub fn open_files(&self) -> usize {
        self.files.lock().unwrap().map.len()
    }

    pub fn file_opens(&self) -> u64 {
        self.files.lock().unwrap().opens
    }

    pub fn mem_used(&self) -> usize {
        self.mem_used.load(Ordering::Relaxed)
    }

    pub(crate) fn mem_add(&self, n: usize) {
        self.mem_used.fetch_add(n, Ordering::Relaxed);
    }

    pub(crate) fn mem_sub(&self, n: usize) {
        self.mem_used.fetch_sub(n.min(self.mem_used()), Ordering::Relaxed);
    }

    pub fn over_budget(&self) -> bool {
        self.mem_used() > self.mem_budget
    }

    /// Commits of this node's trees that wait now for a background flush or compaction
    /// (see [`crate::Options::max_immutable_memtables`]).
    pub fn stalled_writers(&self) -> usize {
        self.stalled.load(Ordering::SeqCst)
    }

    pub(crate) fn stall_begin(&self) {
        self.stalled.fetch_add(1, Ordering::SeqCst);
    }

    pub(crate) fn stall_end(&self) {
        self.stalled.fetch_sub(1, Ordering::SeqCst);
    }

    pub fn cache_used(&self) -> usize {
        self.cache.used()
    }
}
