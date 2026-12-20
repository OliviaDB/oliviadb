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

/// The open table files: shards by path, each with its own lock and a CLOCK ring, so that a
/// hit sets a bit and a miss evicts in constant time (the cache once looked for the oldest
/// of all open files with the one lock held, and opened files under it). A file is opened
/// with no lock held, and concurrent requests for the same path share one open.
struct FileCache {
    shards: Vec<Mutex<FileShard>>,
}

struct FileShard {
    cap: usize,
    map: FxHashMap<String, usize>,
    slots: Vec<Option<FileSlot>>,
    free: Vec<usize>,
    hand: usize,
    opens: u64,
    /// Counts [`FileCache::forget`]s: an open that started before one is not cached (its
    /// file may have been replaced or removed since).
    forgotten: u64,
    /// Opens in flight, by path.
    opening: FxHashMap<String, Arc<Opening>>,
}

struct FileSlot {
    path: String,
    file: Arc<dyn VFile>,
    used: bool,
}

/// One open of a path in flight: followers wait on it; `Some(true)` when it succeeded
/// (the file is then in the cache, unless it was evicted or forgotten again at once).
struct Opening {
    done: Mutex<Option<bool>>,
    cv: std::sync::Condvar,
}

impl FileCache {
    fn new(cap: usize) -> FileCache {
        let n = (cap / 32).clamp(1, 16);
        let shards = (0..n)
            .map(|i| {
                // The caps add up to `cap`.
                let c = cap / n + usize::from(i < cap % n);
                Mutex::new(FileShard {
                    cap: c.max(1),
                    map: FxHashMap::default(),
                    slots: vec![],
                    free: vec![],
                    hand: 0,
                    opens: 0,
                    forgotten: 0,
                    opening: FxHashMap::default(),
                })
            })
            .collect();
        FileCache { shards }
    }

    fn shard(&self, path: &str) -> &Mutex<FileShard> {
        use std::hash::BuildHasher;
        &self.shards[(crate::fxhash::FxBuild::default().hash_one(path) % self.shards.len() as u64) as usize]
    }

    fn get(&self, vfs: &dyn Vfs, path: &str) -> Result<Arc<dyn VFile>> {
        loop {
            let (cell, epoch) = {
                let mut sh = self.shard(path).lock().unwrap();
                if let Some(&i) = sh.map.get(path) {
                    let slot = sh.slots[i].as_mut().expect("a mapped slot is full");
                    slot.used = true;
                    return Ok(slot.file.clone());
                }
                if let Some(o) = sh.opening.get(path) {
                    (Err(o.clone()), 0)
                } else {
                    let o = Arc::new(Opening { done: Mutex::new(None), cv: std::sync::Condvar::new() });
                    sh.opening.insert(path.to_string(), o.clone());
                    (Ok(o), sh.forgotten)
                }
            };
            match cell {
                Err(o) => {
                    // Another thread is opening this path: wait for it, then look again (a
                    // failed open is tried afresh here, with its own error).
                    let mut d = o.done.lock().unwrap();
                    while d.is_none() {
                        d = o.cv.wait(d).unwrap();
                    }
                }
                Ok(o) => {
                    let opened = vfs.open(path).map(Arc::<dyn VFile>::from);
                    let mut sh = self.shard(path).lock().unwrap();
                    sh.opening.remove(path);
                    let ok = opened.is_ok();
                    let r = opened.inspect(|f| {
                        sh.opens += 1;
                        if sh.forgotten == epoch && !sh.map.contains_key(path) {
                            sh.insert(path, f.clone());
                        }
                    });
                    drop(sh);
                    *o.done.lock().unwrap() = Some(ok);
                    o.cv.notify_all();
                    return r;
                }
            }
        }
    }

    fn forget(&self, path: &str) {
        let mut sh = self.shard(path).lock().unwrap();
        sh.forgotten += 1;
        if let Some(i) = sh.map.remove(path) {
            sh.slots[i] = None;
            sh.free.push(i);
        }
    }

    fn len(&self) -> usize {
        self.shards.iter().map(|s| s.lock().unwrap().map.len()).sum()
    }

    fn opens(&self) -> u64 {
        self.shards.iter().map(|s| s.lock().unwrap().opens).sum()
    }
}

impl FileShard {
    fn insert(&mut self, path: &str, file: Arc<dyn VFile>) {
        while self.map.len() >= self.cap {
            // CLOCK: a file used since the hand last passed gets one more round.
            let n = self.slots.len();
            let i = self.hand % n;
            self.hand = (i + 1) % n;
            match &mut self.slots[i] {
                Some(s) if s.used => s.used = false,
                Some(s) => {
                    self.map.remove(&s.path);
                    self.slots[i] = None;
                    self.free.push(i);
                }
                None => {}
            }
        }
        let slot = FileSlot { path: path.to_string(), file, used: false };
        let i = match self.free.pop() {
            Some(i) => {
                self.slots[i] = Some(slot);
                i
            }
            None => {
                self.slots.push(Some(slot));
                self.slots.len() - 1
            }
        };
        self.map.insert(path.to_string(), i);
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

    /// CLOCK keeps a file that is used again and evicts one that is not.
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
