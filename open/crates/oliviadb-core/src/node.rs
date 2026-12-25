// SPDX-License-Identifier: Apache-2.0
//! Resources shared by every LSM tree on a node: one block cache (data blocks and Bloom
//! filter partitions), one cache of open table files, and one memtable budget. With
//! thousands of trees (one per key range) per node, none of these can be per tree.

use crate::error::Result;
use crate::fxhash::FxHashMap;
use crate::table::ShardedCache;
use crate::vfs::{VFile, Vfs};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// How a table read is run (see [`set_blocking_read`]).
pub type BlockingRead = fn(&mut dyn FnMut());

static BLOCKING_READ: std::sync::OnceLock<BlockingRead> = std::sync::OnceLock::new();

/// Install, once per process, the function every read from a table file goes through. A host
/// that answers requests on the threads of an asynchronous runtime uses it to tell the runtime
/// the thread is about to block on the disk (tokio's `block_in_place`), so that the runtime's
/// other tasks go on elsewhere: without it a cold retrieval answered on a worker holds the
/// worker for the length of the read, and as many cold reads as there are workers are all that
/// is in flight (the bank-scale matrix, GU at 16 programs on 100 M segments). The function
/// must run its argument exactly once. Returns false when one is installed already.
pub fn set_blocking_read(f: BlockingRead) -> bool {
    BLOCKING_READ.set(f).is_ok()
}

pub struct Node {
    /// Data blocks and Bloom filter partitions (filters with a higher priority, so that a
    /// stream of random reads does not evict them).
    pub cache: ShardedCache,
    files: FileCache,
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

/// Sentinel index for the intrusive LRU list inside [`FileShard`].
const NONE: u32 = u32::MAX;

/// Cache-line-padded shard lock so adjacent shards do not false-share under concurrent hits.
#[repr(align(128))]
struct CacheShard(Mutex<FileShard>);

/// The open table files: sharded by path (power-of-two shards, up to 64), each with its own
/// lock and an O(1) intrusive doubly-linked LRU list so hits and evictions both run in
/// constant time without scanning descriptors. `Vfs::open` and evicted/forgotten `VFile` drops
/// run outside the shard lock; concurrent misses for the same path coalesce onto one open,
/// and per-path invalidation ensures a file forgotten while being opened is neither cached
/// nor allowed to block a newer generation's open.
struct FileCache {
    shards: Vec<CacheShard>,
    shard_mask: usize,
}

struct FileShard {
    cap: usize,
    map: FxHashMap<Arc<str>, u32>,
    slots: Vec<LruSlot>,
    free: Vec<u32>,
    /// Most recently used slot (`NONE` when empty).
    head: u32,
    /// Least recently used slot (`NONE` when empty).
    tail: u32,
    opens: u64,
    /// Opens in flight, keyed by path.
    opening: FxHashMap<Arc<str>, Arc<Opening>>,
    #[cfg(test)]
    evict_scans: u64,
}

struct LruSlot {
    path: Option<Arc<str>>,
    file: Option<Arc<dyn VFile>>,
    prev: u32,
    next: u32,
}

enum OpenOutcome {
    /// The open succeeded and was not forgotten; followers share the opened handle directly.
    Opened(Arc<dyn VFile>),
    /// The open failed, panicked, or was forgotten in flight; followers retry.
    Retry,
}

/// One open of a path in flight: followers wait on it and receive either the opened handle
/// directly (so an immediate eviction cannot cause a duplicate open) or a retry signal.
struct Opening {
    /// Set by [`FileCache::forget`] under the shard lock when this path is forgotten while
    /// open is in flight, preventing stale caching and signaling followers to retry.
    forgotten: AtomicBool,
    state: Mutex<Option<OpenOutcome>>,
    cv: std::sync::Condvar,
}

impl Opening {
    fn new() -> Arc<Opening> {
        Arc::new(Opening { forgotten: AtomicBool::new(false), state: Mutex::new(None), cv: std::sync::Condvar::new() })
    }

    fn finish(&self, outcome: OpenOutcome) {
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = Some(outcome);
        self.cv.notify_all();
    }

    fn wait(&self) -> OpenOutcome {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(ref out) = *st {
                return match out {
                    OpenOutcome::Opened(f) => OpenOutcome::Opened(f.clone()),
                    OpenOutcome::Retry => OpenOutcome::Retry,
                };
            }
            st = self.cv.wait(st).unwrap_or_else(|e| e.into_inner());
        }
    }
}

/// Unwinds an in-flight open if `Vfs::open` panics, removing the stale entry from `opening`
/// (if still current) and waking waiting followers so they can retry instead of deadlocking.
struct OpenGuard<'a> {
    shard: &'a Mutex<FileShard>,
    key: Arc<str>,
    opening: Arc<Opening>,
    armed: bool,
}

impl Drop for OpenGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            {
                let mut sh = self.shard.lock().unwrap_or_else(|e| e.into_inner());
                if sh.opening.get(&self.key).is_some_and(|cur| Arc::ptr_eq(cur, &self.opening)) {
                    sh.opening.remove(&self.key);
                }
            }
            self.opening.finish(OpenOutcome::Retry);
        }
    }
}

impl FileCache {
    fn new(cap: usize) -> FileCache {
        let raw = if cap >= 128 {
            (cap / 64).clamp(2, 64)
        } else if cap >= 64 {
            2
        } else {
            1
        };
        // Round down to a power of two so shard lookup uses a bitmask instead of division
        // while keeping shards large enough (>= 64 slots for cap >= 128) to avoid premature
        // per-shard evictions.
        let n = 1usize << raw.ilog2();
        let shards = (0..n)
            .map(|i| {
                // The caps add up to `cap`.
                let c = cap / n + usize::from(i < cap % n);
                CacheShard(Mutex::new(FileShard {
                    cap: c.max(1),
                    map: FxHashMap::default(),
                    slots: vec![],
                    free: vec![],
                    head: NONE,
                    tail: NONE,
                    opens: 0,
                    opening: FxHashMap::default(),
                    #[cfg(test)]
                    evict_scans: 0,
                }))
            })
            .collect();
        FileCache { shards, shard_mask: n - 1 }
    }

    #[inline]
    fn shard_index(&self, path: &str) -> usize {
        if self.shard_mask == 0 {
            return 0;
        }
        use std::hash::BuildHasher;
        let h = crate::fxhash::FxBuild::default().hash_one(path);
        // Avalanche high/low bits so sequential file names distribute uniformly across shards
        // independently of the shard map's own FxHash bucket bits.
        let mixed = (h ^ (h >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        ((mixed >> 32) as usize) & self.shard_mask
    }

    #[inline]
    fn shard(&self, path: &str) -> &Mutex<FileShard> {
        &self.shards[self.shard_index(path)].0
    }

    fn get(&self, vfs: &dyn Vfs, path: &str) -> Result<Arc<dyn VFile>> {
        let shard = self.shard(path);
        loop {
            let cell = {
                let mut sh = shard.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(&i) = sh.map.get(path) {
                    sh.touch(i);
                    return Ok(sh.slots[i as usize].file.as_ref().expect("a mapped slot is full").clone());
                }
                if let Some(o) = sh.opening.get(path) {
                    Err(o.clone())
                } else {
                    let key: Arc<str> = Arc::from(path);
                    let o = Opening::new();
                    sh.opening.insert(key.clone(), o.clone());
                    Ok((key, o))
                }
            };
            match cell {
                Err(o) => {
                    if let OpenOutcome::Opened(f) = o.wait() {
                        return Ok(f);
                    }
                    // Opener failed, panicked, or was forgotten; retry to get our own error
                    // or open the replacement generation.
                }
                Ok((key, o)) => {
                    let mut guard = OpenGuard { shard, key: key.clone(), opening: o.clone(), armed: true };
                    let opened = vfs.open(path).map(Arc::<dyn VFile>::from);
                    let (evicted, outcome) = {
                        let mut sh = shard.lock().unwrap_or_else(|e| e.into_inner());
                        if sh.opening.get(&key).is_some_and(|cur| Arc::ptr_eq(cur, &o)) {
                            sh.opening.remove(&key);
                        }
                        match &opened {
                            Ok(f) => {
                                sh.opens += 1;
                                if !o.forgotten.load(Ordering::Acquire) {
                                    let ev = sh.insert(key, f.clone());
                                    (ev, OpenOutcome::Opened(f.clone()))
                                } else {
                                    (None, OpenOutcome::Retry)
                                }
                            }
                            Err(_) => (None, OpenOutcome::Retry),
                        }
                    };
                    guard.armed = false;
                    o.finish(outcome);
                    drop(evicted);
                    return opened;
                }
            }
        }
    }

    fn forget(&self, path: &str) {
        let evicted = {
            let mut sh = self.shard(path).lock().unwrap_or_else(|e| e.into_inner());
            if let Some(o) = sh.opening.remove(path) {
                o.forgotten.store(true, Ordering::Release);
            }
            sh.map.remove(path).and_then(|i| sh.remove_slot(i))
        };
        drop(evicted);
    }

    fn len(&self) -> usize {
        self.shards.iter().map(|s| s.0.lock().unwrap_or_else(|e| e.into_inner()).map.len()).sum()
    }

    fn opens(&self) -> u64 {
        self.shards.iter().map(|s| s.0.lock().unwrap_or_else(|e| e.into_inner()).opens).sum()
    }

    #[cfg(test)]
    fn evict_scans(&self) -> u64 {
        self.shards.iter().map(|s| s.0.lock().unwrap_or_else(|e| e.into_inner()).evict_scans).sum()
    }

    #[cfg(test)]
    fn cached_paths(&self) -> Vec<String> {
        self.shards.iter().flat_map(|s| s.0.lock().unwrap_or_else(|e| e.into_inner()).map.keys().map(|k| k.to_string()).collect::<Vec<_>>()).collect()
    }
}

impl FileShard {
    #[inline]
    fn unlink(&mut self, i: u32) {
        let prev = self.slots[i as usize].prev;
        let next = self.slots[i as usize].next;
        if prev != NONE {
            self.slots[prev as usize].next = next;
        } else {
            self.head = next;
        }
        if next != NONE {
            self.slots[next as usize].prev = prev;
        } else {
            self.tail = prev;
        }
        self.slots[i as usize].prev = NONE;
        self.slots[i as usize].next = NONE;
    }

    #[inline]
    fn push_front(&mut self, i: u32) {
        let old_head = self.head;
        self.slots[i as usize].prev = NONE;
        self.slots[i as usize].next = old_head;
        if old_head != NONE {
            self.slots[old_head as usize].prev = i;
        } else {
            self.tail = i;
        }
        self.head = i;
    }

    #[inline]
    fn touch(&mut self, i: u32) {
        if i == self.head {
            return;
        }
        let prev = self.slots[i as usize].prev;
        let next = self.slots[i as usize].next;
        // Since i != head, prev is always a valid slot.
        self.slots[prev as usize].next = next;
        if next != NONE {
            self.slots[next as usize].prev = prev;
        } else {
            self.tail = prev;
        }
        let old_head = self.head;
        self.slots[old_head as usize].prev = i;
        let slot = &mut self.slots[i as usize];
        slot.prev = NONE;
        slot.next = old_head;
        self.head = i;
    }

    #[inline]
    fn remove_slot(&mut self, i: u32) -> Option<Arc<dyn VFile>> {
        self.unlink(i);
        let slot = &mut self.slots[i as usize];
        slot.path = None;
        let f = slot.file.take();
        self.free.push(i);
        f
    }

    fn insert(&mut self, key: Arc<str>, file: Arc<dyn VFile>) -> Option<Arc<dyn VFile>> {
        if let Some(&i) = self.map.get(&key) {
            let old = self.slots[i as usize].file.replace(file);
            self.touch(i);
            return old;
        }
        let (i, evicted) = if self.map.len() >= self.cap {
            let tail = self.tail;
            debug_assert_ne!(tail, NONE, "full shard must have a tail");
            #[cfg(test)]
            {
                self.evict_scans += 1;
            }
            self.unlink(tail);
            let slot = &mut self.slots[tail as usize];
            if let Some(old_path) = slot.path.replace(key.clone()) {
                self.map.remove(&old_path);
            }
            let evicted = slot.file.replace(file);
            (tail, evicted)
        } else if let Some(i) = self.free.pop() {
            let slot = &mut self.slots[i as usize];
            slot.path = Some(key.clone());
            slot.file = Some(file);
            (i, None)
        } else {
            let i = u32::try_from(self.slots.len()).expect("shard capacity fits in u32");
            self.slots.push(LruSlot { path: Some(key.clone()), file: Some(file), prev: NONE, next: NONE });
            (i, None)
        };
        self.push_front(i);
        self.map.insert(key, i);
        evicted
    }
}

impl Node {
    /// `cache_bytes` of blocks, at most `max_open_files` table files open, a memtable
    /// budget of `mem_budget` bytes.
    pub fn new(cache_bytes: usize, max_open_files: usize, mem_budget: usize) -> Arc<Node> {
        Arc::new(Node {
            cache: ShardedCache::new(cache_bytes),
            files: FileCache::new(max_open_files.max(1)),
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
        let f = self.files.get(vfs, path)?;
        let t0 = std::time::Instant::now();
        let r = match BLOCKING_READ.get() {
            None => f.read_at(off, buf),
            Some(wrap) => {
                let mut out = None;
                wrap(&mut || out = Some(f.read_at(off, buf)));
                out.expect("the wrapper runs the read")
            }
        };
        crate::srvcount::since(&crate::srvcount::READ_NS, t0);
        crate::srvcount::add(&crate::srvcount::READS, 1);
        crate::srvcount::add(&crate::srvcount::READ_BYTES, buf.len() as u64);
        r
    }

    /// A cache identity unique on this node (table ids are only unique within a tree).
    pub fn cache_id(&self) -> u64 {
        self.next_cache_id.fetch_add(1, Ordering::Relaxed)
    }

    /// Close a file (it was deleted).
    pub fn forget_file(&self, path: &str) {
        self.files.forget(path);
    }

    pub fn open_files(&self) -> usize {
        self.files.len()
    }

    pub fn file_opens(&self) -> u64 {
        self.files.opens()
    }

    #[cfg(test)]
    fn file_evict_scans(&self) -> u64 {
        self.files.evict_scans()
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::SimVfs;
    use std::sync::atomic::AtomicU64;

    /// A file system whose `open` is slow and counted.
    struct SlowOpen {
        inner: Arc<SimVfs>,
        opens: AtomicU64,
    }

    impl Vfs for SlowOpen {
        fn create(&self, p: &str) -> Result<Box<dyn VFile>> {
            self.inner.create(p)
        }
        fn open(&self, p: &str) -> Result<Box<dyn VFile>> {
            self.opens.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(std::time::Duration::from_millis(30));
            self.inner.open(p)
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

    fn put(vfs: &SimVfs, name: &str, bytes: &[u8]) {
        let mut f = vfs.create(name).unwrap();
        f.append(bytes).unwrap();
        f.sync().unwrap();
    }

    /// Threads that ask for the same cold file together share one open; opening, forgetting
    /// and reopening a file shows the new file's bytes, also when the forget comes while a
    /// thread is opening it; the descriptor limit holds.
    #[test]
    fn concurrent_requests_share_one_open_and_a_forgotten_file_is_reopened() {
        let sim = SimVfs::new(1);
        put(&sim, "a", b"old-bytes");
        let v = Arc::new(SlowOpen { inner: sim.clone(), opens: AtomicU64::new(0) });
        let node = Node::new(1 << 16, 4, usize::MAX);
        let read = |node: &Node, p: &str| {
            let mut b = [0u8; 9];
            node.read(v.as_ref(), p, 0, &mut b).unwrap();
            b
        };
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| assert_eq!(&read(&node, "a"), b"old-bytes"));
            }
        });
        assert_eq!(v.opens.load(Ordering::SeqCst), 1, "eight cold readers, one open");
        assert_eq!(&read(&node, "a"), b"old-bytes");
        assert_eq!(v.opens.load(Ordering::SeqCst), 1, "a hit does not open");
        // The file is replaced while a reader opens it: the reader that started before the
        // forget may see either generation, the file is not cached from that open, and the
        // next read shows the new file.
        node.forget_file("a");
        std::thread::scope(|s| {
            let h = s.spawn(|| {
                let _ = read(&node, "a");
            });
            std::thread::sleep(std::time::Duration::from_millis(10));
            sim.remove("a").unwrap();
            put(&sim, "a", b"new-bytes");
            node.forget_file("a");
            h.join().unwrap();
        });
        assert_eq!(&read(&node, "a"), b"new-bytes");
        assert_eq!(&read(&node, "a"), b"new-bytes");
        // Many files through a small limit.
        for i in 0..20 {
            put(&sim, &format!("f{i}"), b"123456789");
        }
        for round in 0..3 {
            for i in 0..20 {
                assert_eq!(&read(&node, &format!("f{i}")), b"123456789", "round {round}");
                assert!(node.open_files() <= 4);
            }
        }
    }

    /// Verify every shard's intrusive LRU list, free list, map and in-flight table invariants.
    fn assert_lru_invariants(cache: &FileCache, max_cap: usize) {
        let mut total = 0usize;
        for (si, shard) in cache.shards.iter().enumerate() {
            let sh = shard.0.lock().unwrap();
            assert!(sh.map.len() <= sh.cap, "shard {si}: len {} > cap {}", sh.map.len(), sh.cap);
            assert!(sh.opening.is_empty(), "shard {si}: leaked {} in-flight opens", sh.opening.len());
            assert_eq!(sh.map.len() + sh.free.len(), sh.slots.len(), "shard {si}: map + free != slots");
            // Walk forward from head to tail.
            let mut fwd = Vec::with_capacity(sh.map.len());
            let mut cur = sh.head;
            let mut prev = NONE;
            while cur != NONE {
                assert!(fwd.len() < sh.slots.len(), "shard {si}: cycle in LRU list");
                let sl = &sh.slots[cur as usize];
                assert_eq!(sl.prev, prev, "shard {si}: broken prev link at {cur}");
                let path = sl.path.as_ref().expect("live slot has path");
                assert!(sl.file.is_some(), "shard {si}: live slot has file");
                assert_eq!(sh.map.get(path), Some(&cur), "shard {si}: map disagrees with slot {cur}");
                fwd.push(cur);
                prev = cur;
                cur = sl.next;
            }
            assert_eq!(prev, sh.tail, "shard {si}: tail does not match last node");
            assert_eq!(fwd.len(), sh.map.len(), "shard {si}: forward walk length != map.len()");
            if sh.map.is_empty() {
                assert_eq!(sh.head, NONE);
                assert_eq!(sh.tail, NONE);
            }
            // Free slots must have no path/file and no links.
            for &fi in &sh.free {
                let sl = &sh.slots[fi as usize];
                assert!(sl.path.is_none() && sl.file.is_none(), "shard {si}: free slot {fi} still populated");
                assert_eq!((sl.prev, sl.next), (NONE, NONE), "shard {si}: free slot {fi} still linked");
            }
            total += sh.map.len();
        }
        assert!(total <= max_cap, "total open files {total} > max_cap {max_cap}");
    }

    /// LRU keeps a file that is used again and evicts the least recently used one.
    #[test]
    fn a_used_file_outlives_unused_ones() {
        let sim = SimVfs::new(2);
        for i in 0..8 {
            put(&sim, &format!("f{i}"), b"123456789");
        }
        let v: Arc<dyn Vfs> = sim;
        let node = Node::new(1 << 16, 4, usize::MAX);
        let mut b = [0u8; 9];
        for i in 0..8 {
            node.read(v.as_ref(), "f0", 0, &mut b).unwrap();
            node.read(v.as_ref(), &format!("f{i}"), 0, &mut b).unwrap();
        }
        let opens = node.file_opens();
        node.read(v.as_ref(), "f0", 0, &mut b).unwrap();
        assert_eq!(node.file_opens(), opens, "the file read between every other read stayed open");
        assert_lru_invariants(&node.files, 4);
    }

    /// Evicting from a full, warm cache must inspect strictly O(1) descriptors (1 per eviction),
    /// never scanning every descriptor in the cache or shard.
    #[test]
    fn eviction_is_o1_without_scanning_all_descriptors() {
        for cap in [32usize, 64, 1024, 4096] {
            let sim = SimVfs::new(10 + cap as u64);
            // Create enough files to fill every shard completely, plus 16 fresh files to evict.
            let fill = cap * 3;
            for i in 0..(fill + 16) {
                put(&sim, &format!("d{i}"), b"123456789");
            }
            let v: Arc<dyn Vfs> = sim;
            let node = Node::new(1 << 16, cap, usize::MAX);
            let mut b = [0u8; 9];
            for i in 0..fill {
                node.read(v.as_ref(), &format!("d{i}"), 0, &mut b).unwrap();
            }
            assert_eq!(node.open_files(), cap, "cap={cap}: every shard should be full");
            // Warm every resident descriptor so a CLOCK hand would have to scan all of them.
            for p in node.files.cached_paths() {
                node.read(v.as_ref(), &p, 0, &mut b).unwrap();
            }
            let scans_before = node.file_evict_scans();
            let evictions = 16usize;
            for i in 0..evictions {
                node.read(v.as_ref(), &format!("d{}", fill + i), 0, &mut b).unwrap();
            }
            let scans = node.file_evict_scans() - scans_before;
            assert_eq!(scans, evictions as u64, "cap={cap}: {evictions} warm evictions scanned {scans} descriptors (expected 1 per eviction)");
            assert_eq!(node.open_files(), cap);
            assert_lru_invariants(&node.files, cap);
        }
    }

    /// Multiple threads concurrently open, forget, replace and reopen the same file across
    /// many generations: every read after a forget+replace observes the new generation (never
    /// stale cached bytes), and forgetting an unrelated file in the same shard does not break
    /// coalescing or caching of an in-flight open.
    #[test]
    fn concurrent_open_forget_reopen_same_file() {
        let sim = SimVfs::new(21);
        let encode = |g: u64| -> [u8; 16] {
            let mut out = [0u8; 16];
            out[..8].copy_from_slice(&g.to_le_bytes());
            out[8..].copy_from_slice(&(!g).to_le_bytes());
            out
        };
        let decode = |b: &[u8; 16]| -> u64 {
            let g = u64::from_le_bytes(b[..8].try_into().unwrap());
            let inv = u64::from_le_bytes(b[8..].try_into().unwrap());
            assert_eq!(g, !inv, "corrupt generation bytes");
            g
        };

        put(&sim, "hot", &encode(0));
        for i in 0..16 {
            put(&sim, &format!("sib-{i}"), &encode(1000 + i));
        }

        let node = Node::new(1 << 16, 8, usize::MAX);
        let published = Arc::new(AtomicU64::new(0));
        let done = Arc::new(AtomicBool::new(false));

        std::thread::scope(|s| {
            // 6 reader threads repeatedly read "hot" (verifying monotonicity against published
            // generations) and sibling files (forcing evictions alongside reopens).
            for tid in 0..6u64 {
                let sim = sim.clone();
                let node = node.clone();
                let published = published.clone();
                let done = done.clone();
                s.spawn(move || {
                    let mut b = [0u8; 16];
                    let mut step = 0u64;
                    while !done.load(Ordering::Acquire) {
                        let min_gen = published.load(Ordering::Acquire);
                        node.read(sim.as_ref(), "hot", 0, &mut b).unwrap();
                        let got = decode(&b);
                        assert!(got >= min_gen, "thread {tid} read stale generation {got} after forget+replace of {min_gen}");
                        let sib = format!("sib-{}", (step + tid) % 16);
                        node.read(sim.as_ref(), &sib, 0, &mut b).unwrap();
                        assert!(node.open_files() <= 8);
                        step += 1;
                    }
                });
            }
            // Writer replaces "hot" atomically via rename, forgets it, and publishes the new gen.
            for g in 1..=80u64 {
                let tmp = format!("hot.tmp.{g}");
                put(&sim, &tmp, &encode(g));
                sim.rename(&tmp, "hot").unwrap();
                node.forget_file("hot");
                published.store(g, Ordering::Release);
                // Also forget sibling files concurrently to stress same-shard invalidation.
                node.forget_file(&format!("sib-{}", g % 16));
                std::thread::yield_now();
            }
            done.store(true, Ordering::Release);
        });

        let mut b = [0u8; 16];
        node.read(sim.as_ref(), "hot", 0, &mut b).unwrap();
        assert_eq!(decode(&b), 80);
        assert_lru_invariants(&node.files, 8);

        // Unrelated forget in the same shard must NOT invalidate or break coalescing of an
        // in-flight open of another path.
        let sim2 = SimVfs::new(22);
        put(&sim2, "target", b"123456789");
        let node2 = Node::new(1 << 16, 64, usize::MAX);
        let target_shard = node2.files.shard_index("target");
        let unrelated = (0..10_000).map(|i| format!("unrelated-{i}")).find(|p| node2.files.shard_index(p) == target_shard).expect("find same-shard path");
        put(&sim2, &unrelated, b"987654321");

        let slow = Arc::new(SlowOpen { inner: sim2.clone(), opens: AtomicU64::new(0) });
        std::thread::scope(|s| {
            for _ in 0..4 {
                let slow = slow.clone();
                let node2 = node2.clone();
                s.spawn(move || {
                    let mut b = [0u8; 9];
                    node2.read(slow.as_ref(), "target", 0, &mut b).unwrap();
                    assert_eq!(&b, b"123456789");
                });
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
            node2.forget_file(&unrelated);
        });
        assert_eq!(slow.opens.load(Ordering::SeqCst), 1, "forgetting an unrelated file in the same shard must not defeat coalescing");
        let mut b9 = [0u8; 9];
        node2.read(slow.as_ref(), "target", 0, &mut b9).unwrap();
        assert_eq!(slow.opens.load(Ordering::SeqCst), 1, "target must remain cached when an unrelated file was forgotten during its open");
    }

    /// A file forgotten while an old open is still blocked does not block a newer open of the
    /// replacement generation, and a panic inside `Vfs::open` unblocks waiting followers.
    #[test]
    fn forget_during_blocked_open_and_open_panic_recovery() {
        use std::sync::mpsc;

        struct GatedVfs {
            inner: Arc<SimVfs>,
            calls: AtomicU64,
            // First open signals `entered`, then blocks until `release` receives `()`.
            entered: Mutex<Option<mpsc::Sender<()>>>,
            release: Mutex<Option<mpsc::Receiver<()>>>,
            panic_first: bool,
        }

        impl Vfs for GatedVfs {
            fn create(&self, p: &str) -> Result<Box<dyn VFile>> {
                self.inner.create(p)
            }
            fn open(&self, p: &str) -> Result<Box<dyn VFile>> {
                let n = self.calls.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    if let Some(tx) = self.entered.lock().unwrap().take() {
                        let _ = tx.send(());
                    }
                    if let Some(rx) = self.release.lock().unwrap().take() {
                        let _ = rx.recv();
                    }
                    if self.panic_first {
                        panic!("simulated open panic");
                    }
                }
                self.inner.open(p)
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

        // Case 1: forget while gen-1 open is still blocked -> post-forget reader immediately
        // opens gen-2 without waiting for gen-1 to unblock, and gen-1 never pollutes the cache.
        let sim = SimVfs::new(30);
        put(&sim, "gen", b"gen-11111");
        let (enter_tx, enter_rx) = mpsc::channel();
        let (rel_tx, rel_rx) = mpsc::channel();
        let vfs = Arc::new(GatedVfs {
            inner: sim.clone(),
            calls: AtomicU64::new(0),
            entered: Mutex::new(Some(enter_tx)),
            release: Mutex::new(Some(rel_rx)),
            panic_first: false,
        });
        let node = Node::new(1 << 16, 4, usize::MAX);

        let n1 = node.clone();
        let v1 = vfs.clone();
        let h1 = std::thread::spawn(move || {
            let mut b = [0u8; 9];
            let _ = n1.read(v1.as_ref(), "gen", 0, &mut b);
            b
        });
        enter_rx.recv_timeout(std::time::Duration::from_secs(2)).expect("gen-1 entered open");

        // Replace on disk and forget while h1 is blocked inside Vfs::open.
        put(&sim, "gen.new", b"gen-22222");
        sim.rename("gen.new", "gen").unwrap();
        node.forget_file("gen");

        // Post-forget reader must complete promptly with gen-2 BEFORE h1 is released.
        let (done_tx, done_rx) = mpsc::channel();
        let n2 = node.clone();
        let v2 = vfs.clone();
        let h2 = std::thread::spawn(move || {
            let mut b = [0u8; 9];
            n2.read(v2.as_ref(), "gen", 0, &mut b).unwrap();
            let _ = done_tx.send(b);
        });
        let got = done_rx.recv_timeout(std::time::Duration::from_millis(500));
        // Always release h1 so threads clean up even if the assertion fails.
        let _ = rel_tx.send(());
        let _ = h1.join();
        let _ = h2.join();
        assert_eq!(got.expect("post-forget reader must not block on stale open"), *b"gen-22222");

        // Cache must hold gen-2 after h1 finishes.
        let mut b = [0u8; 9];
        node.read(vfs.as_ref(), "gen", 0, &mut b).unwrap();
        assert_eq!(&b, b"gen-22222");

        // Case 2: panic inside Vfs::open unblocks a waiting follower and leaves cache usable.
        let sim2 = SimVfs::new(31);
        put(&sim2, "boom", b"recovered");
        let (enter_tx2, enter_rx2) = mpsc::channel();
        let (rel_tx2, rel_rx2) = mpsc::channel();
        let vfs2 = Arc::new(GatedVfs {
            inner: sim2,
            calls: AtomicU64::new(0),
            entered: Mutex::new(Some(enter_tx2)),
            release: Mutex::new(Some(rel_rx2)),
            panic_first: true,
        });
        let node2 = Node::new(1 << 16, 4, usize::MAX);

        let np1 = node2.clone();
        let vp1 = vfs2.clone();
        let hp1 = std::thread::spawn(move || {
            let mut b = [0u8; 9];
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _ = np1.read(vp1.as_ref(), "boom", 0, &mut b);
            }));
        });
        enter_rx2.recv_timeout(std::time::Duration::from_secs(2)).expect("opener entered");

        // Spawn follower that attaches to the in-flight open before opener panics.
        let (f_tx, f_rx) = mpsc::channel();
        let np2 = node2.clone();
        let vp2 = vfs2.clone();
        let hp2 = std::thread::spawn(move || {
            let mut b = [0u8; 9];
            np2.read(vp2.as_ref(), "boom", 0, &mut b).unwrap();
            let _ = f_tx.send(b);
        });
        std::thread::sleep(std::time::Duration::from_millis(20));
        let _ = rel_tx2.send(());
        hp1.join().unwrap();

        let follower_got = f_rx.recv_timeout(std::time::Duration::from_millis(500));
        assert_eq!(follower_got.expect("follower must unblock and recover after opener panic"), *b"recovered");
        hp2.join().unwrap();
        assert_lru_invariants(&node.files, 4);
        assert_lru_invariants(&node2.files, 4);
    }

    /// Dropping an evicted or forgotten `VFile` must happen outside the shard lock (so a
    /// `close` never blocks other operations on the shard, and re-entering `Node` on drop
    /// cannot deadlock).
    #[test]
    fn evicted_and_forgotten_files_drop_outside_shard_lock() {
        use std::sync::mpsc;

        struct ReentrantFile {
            node: Arc<Node>,
        }
        impl Drop for ReentrantFile {
            fn drop(&mut self) {
                // Acquires every shard lock; deadlocks if called while holding a shard lock.
                let _ = self.node.open_files();
            }
        }
        impl VFile for ReentrantFile {
            fn len(&self) -> Result<u64> {
                Ok(4)
            }
            fn read_at(&self, _off: u64, buf: &mut [u8]) -> Result<()> {
                buf.fill(7);
                Ok(())
            }
            fn append(&mut self, _data: &[u8]) -> Result<()> {
                Ok(())
            }
            fn sync(&mut self) -> Result<()> {
                Ok(())
            }
            fn truncate(&mut self, _len: u64) -> Result<()> {
                Ok(())
            }
        }
        struct ReentrantVfs {
            node: Arc<Node>,
        }
        impl Vfs for ReentrantVfs {
            fn create(&self, _p: &str) -> Result<Box<dyn VFile>> {
                Ok(Box::new(ReentrantFile { node: self.node.clone() }))
            }
            fn open(&self, _p: &str) -> Result<Box<dyn VFile>> {
                Ok(Box::new(ReentrantFile { node: self.node.clone() }))
            }
            fn exists(&self, _p: &str) -> bool {
                true
            }
            fn remove(&self, _p: &str) -> Result<()> {
                Ok(())
            }
            fn rename(&self, _a: &str, _b: &str) -> Result<()> {
                Ok(())
            }
            fn list(&self, _d: &str) -> Result<Vec<String>> {
                Ok(Vec::new())
            }
            fn mkdir_all(&self, _d: &str) -> Result<()> {
                Ok(())
            }
            fn sync_dir(&self, _d: &str) -> Result<()> {
                Ok(())
            }
        }

        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let node = Node::new(1 << 16, 2, usize::MAX);
            let vfs = ReentrantVfs { node: node.clone() };
            let mut b = [0u8; 4];
            node.read(&vfs, "a", 0, &mut b).unwrap();
            node.read(&vfs, "b", 0, &mut b).unwrap();
            // Triggers eviction of "a".
            node.read(&vfs, "c", 0, &mut b).unwrap();
            // Triggers forget drop of "b".
            node.forget_file("b");
            let _ = tx.send(());
        });
        rx.recv_timeout(std::time::Duration::from_millis(500)).expect("eviction and forget must drop VFile outside the shard lock");
    }

    /// Miss and hit cost of the descriptor cache at 64 / 1,024 / 4,096 files
    /// (`cargo test --release -p oliviadb-core --lib fd_cost -- --ignored --nocapture`).
    #[test]
    #[ignore]
    fn fd_cost() {
        for cap in [64usize, 1024, 4096] {
            let sim = SimVfs::new(3);
            let files = cap * 4;
            for i in 0..files {
                put(&sim, &format!("t{i}"), b"123456789");
            }
            let v: Arc<dyn Vfs> = sim;
            let node = Node::new(1 << 16, cap, usize::MAX);
            let mut b = [0u8; 9];
            let t0 = std::time::Instant::now();
            for i in 0..files * 4 {
                node.read(v.as_ref(), &format!("t{}", i % files), 0, &mut b).unwrap();
            }
            let miss = t0.elapsed().as_nanos() / (files * 4) as u128;
            let hot: Vec<String> = (0..cap / 2).map(|i| format!("t{i}")).collect();
            for p in &hot {
                node.read(v.as_ref(), p, 0, &mut b).unwrap();
            }
            let t0 = std::time::Instant::now();
            let n = 400_000;
            for i in 0..n {
                node.read(v.as_ref(), &hot[i % hot.len()], 0, &mut b).unwrap();
            }
            eprintln!("{cap} descriptors: miss {miss} ns, hit {} ns", t0.elapsed().as_nanos() / n as u128);
        }
    }
}
