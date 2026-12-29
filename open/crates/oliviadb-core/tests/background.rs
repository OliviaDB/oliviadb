// SPDX-License-Identifier: Apache-2.0
//! Background flushes and compactions ([`Options::background`]): a commit does not wait
//! for a table write, writers stall only at the documented limits, and a crash at any
//! point of a background flush or compaction loses no acknowledged commit. What is
//! expected comes from the model of the committed batches (a map of every acknowledged
//! write), never from what the engine printed. Tests hold background threads at a gate
//! in the file system and wait for observable state (a thread at the gate, a table
//! synced), never for a fixed time.

use oliviadb_core::clock::ManualClock;
use oliviadb_core::error::Result;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::{Syncer, VFile, Vfs};
use oliviadb_core::{Db, Error, Node, Options};
use std::collections::BTreeMap;
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Upper bound for a wait on observable state (a hung engine fails the test instead of
/// hanging it); no test sleeps.
const BOUND: Duration = Duration::from_secs(60);

#[derive(Default)]
struct GateState {
    /// Hold table creations of threads whose name starts with `who`.
    hold: Option<&'static str>,
    /// Make held and later creations of held threads fail (the process is "dead").
    fail: bool,
    /// Threads waiting at the gate.
    waiting: usize,
    /// Table files synced.
    tables_synced: usize,
}

#[derive(Default)]
struct Gate {
    st: Mutex<GateState>,
    cv: Condvar,
}

impl Gate {
    fn hold(&self, who: &'static str) {
        self.st.lock().unwrap().hold = Some(who);
    }
    fn release(&self) {
        self.st.lock().unwrap().hold = None;
        self.cv.notify_all();
    }
    fn fail(&self) {
        self.st.lock().unwrap().fail = true;
        self.cv.notify_all();
    }
    /// Wait until `cond` holds of the gate's state.
    fn wait_for(&self, what: &str, cond: impl Fn(&GateState) -> bool) {
        let end = Instant::now() + BOUND;
        let mut st = self.st.lock().unwrap();
        while !cond(&st) {
            let left = end.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "gave up waiting for {what}");
            st = self.cv.wait_timeout(st, left).unwrap().0;
        }
    }
}

/// Wait until `cond` holds (state another thread changes without a signal to wait on).
fn wait_until(what: &str, mut cond: impl FnMut() -> bool) {
    let end = Instant::now() + BOUND;
    while !cond() {
        assert!(Instant::now() < end, "gave up waiting for {what}");
        std::thread::yield_now();
    }
}

/// The simulator's file system with a gate in front of table creation.
struct GateVfs {
    inner: Arc<SimVfs>,
    gate: Arc<Gate>,
}

struct GateFile {
    /// Shared with the syncers this file hands out (the simulator's files have none).
    inner: Arc<Mutex<Box<dyn VFile>>>,
    table: bool,
    gate: Arc<Gate>,
}

impl VFile for GateFile {
    fn len(&self) -> Result<u64> {
        self.inner.lock().unwrap().len()
    }
    fn read_at(&self, off: u64, buf: &mut [u8]) -> Result<()> {
        self.inner.lock().unwrap().read_at(off, buf)
    }
    fn append(&mut self, data: &[u8]) -> Result<()> {
        self.inner.lock().unwrap().append(data)
    }
    fn syncer(&self) -> Option<Syncer> {
        let f = self.inner.clone();
        Some(Box::new(move || f.lock().unwrap().sync()))
    }
    fn sync(&mut self) -> Result<()> {
        self.inner.lock().unwrap().sync()?;
        if self.table {
            self.gate.st.lock().unwrap().tables_synced += 1;
            self.gate.cv.notify_all();
        }
        Ok(())
    }
    fn truncate(&mut self, len: u64) -> Result<()> {
        self.inner.lock().unwrap().truncate(len)
    }
}

impl Vfs for GateVfs {
    fn create(&self, path: &str) -> Result<Box<dyn VFile>> {
        let table = path.ends_with(".sst");
        if table {
            let me = std::thread::current().name().unwrap_or("").to_string();
            let mut st = self.gate.st.lock().unwrap();
            let held = |st: &GateState| st.hold.is_some_and(|w| me.starts_with(w));
            if held(&st) {
                st.waiting += 1;
                self.gate.cv.notify_all();
                let end = Instant::now() + BOUND;
                while held(&st) && !st.fail {
                    let left = end.saturating_duration_since(Instant::now());
                    assert!(!left.is_zero(), "{me} held at the gate too long (the test deadlocked)");
                    st = self.gate.cv.wait_timeout(st, left).unwrap().0;
                }
                st.waiting -= 1;
                if st.fail {
                    return Err(Error::Io(std::io::Error::other("process gone")));
                }
            }
        }
        Ok(Box::new(GateFile { inner: Arc::new(Mutex::new(self.inner.create(path)?)), table, gate: self.gate.clone() }))
    }
    fn open(&self, path: &str) -> Result<Box<dyn VFile>> {
        Ok(Box::new(GateFile { inner: Arc::new(Mutex::new(self.inner.open(path)?)), table: false, gate: self.gate.clone() }))
    }
    fn exists(&self, path: &str) -> bool {
        self.inner.exists(path)
    }
    fn remove(&self, path: &str) -> Result<()> {
        self.inner.remove(path)
    }
    fn rename(&self, from: &str, to: &str) -> Result<()> {
        self.inner.rename(from, to)
    }
    fn list(&self, dir: &str) -> Result<Vec<String>> {
        self.inner.list(dir)
    }
    fn mkdir_all(&self, dir: &str) -> Result<()> {
        self.inner.mkdir_all(dir)
    }
    fn sync_dir(&self, dir: &str) -> Result<()> {
        self.inner.sync_dir(dir)
    }
}

fn opts() -> Options {
    Options { background: true, max_immutable_memtables: 2, l0_stop_trigger: 8, ..Options::tiny() }
}

struct Rig {
    sim: Arc<SimVfs>,
    gate: Arc<Gate>,
    vfs: Arc<dyn Vfs>,
}

fn rig(seed: u64) -> Rig {
    let sim = SimVfs::new(seed);
    let gate: Arc<Gate> = Arc::default();
    let vfs: Arc<dyn Vfs> = Arc::new(GateVfs { inner: sim.clone(), gate: gate.clone() });
    Rig { sim, gate, vfs }
}

fn node() -> Arc<Node> {
    Node::new(256 << 10, 1024, usize::MAX)
}

fn open(vfs: &Arc<dyn Vfs>, o: Options) -> Db {
    Db::open(vfs.clone(), "t", o, Arc::new(ManualClock::new(1000))).unwrap()
}

type Model = BTreeMap<Vec<u8>, Vec<u8>>;

/// Commit batch `b` (40 keys of ~45 bytes, overwriting earlier batches' keys now and
/// then) and record it in the model.
fn commit(db: &mut Db, model: &mut Model, b: usize) -> u64 {
    let ops: Vec<(Vec<u8>, Option<Vec<u8>>)> =
        (0..40).map(|k| (format!("k{:06}", (b * 40 + k) % 3000).into_bytes(), Some(format!("v{b} {k} {}", "x".repeat(30)).into_bytes()))).collect();
    let ts = db.commit(&ops).unwrap();
    for (k, v) in ops {
        model.insert(k, v.unwrap());
    }
    ts
}

/// Every key of the model with its value, and nothing else, by point reads and a scan.
fn check(db: &Db, model: &Model) {
    for (k, v) in model {
        assert_eq!(db.get(k, u64::MAX).unwrap().as_ref(), Some(v), "key {}", String::from_utf8_lossy(k));
    }
    let mut it = db.iter(u64::MAX);
    it.seek(b"").unwrap();
    let mut seen = 0;
    while it.valid() {
        assert_eq!(model.get(it.key()).map(|v| v.as_slice()), Some(it.value()), "scan key {}", String::from_utf8_lossy(it.key()));
        seen += 1;
        it.next().unwrap();
    }
    assert_eq!(seen, model.len());
    let c = db.check();
    assert!(c.problems.is_empty(), "{:?}", c.problems);
}

/// Commit `n` more batches from batch `b`; returns the next batch number.
fn more(db: &mut Db, model: &mut Model, b: usize, n: usize) -> usize {
    for i in b..b + n {
        commit(db, model, i);
    }
    b + n
}

/// Commit until a memtable waits for its flush; returns the next batch number.
fn until_waiting(db: &mut Db, model: &mut Model, mut b: usize) -> usize {
    while db.immutable_memtables() == 0 {
        commit(db, model, b);
        b += 1;
        assert!(b < 10_000, "no memtable became full");
    }
    b
}

#[test]
fn a_commit_does_not_wait_for_the_table_write() {
    let r = rig(1);
    r.gate.hold("oliviadb-flush");
    let mut db = open(&r.vfs, opts());
    let (tx, rx) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        let mut model = Model::new();
        let b = until_waiting(&mut db, &mut model, 0);
        // More commits while the flush is held, short of filling the next memtable.
        more(&mut db, &mut model, b, 5);
        tx.send(()).unwrap();
        (db, model)
    });
    // The commits return while the flush is still at the gate.
    rx.recv_timeout(BOUND).expect("commits waited for the held table write");
    r.gate.wait_for("the flush at the gate", |s| s.waiting == 1);
    let (mut db, model) = worker.join().unwrap();
    assert_eq!(db.immutable_memtables(), 1);
    assert_eq!(db.stats.flushes, 0);
    // The waiting memtable is read while its flush is held.
    check(&db, &model);
    r.gate.release();
    db.wait_background().unwrap();
    assert_eq!(db.immutable_memtables(), 0);
    assert_eq!(db.stats.flushes, 1);
    assert_eq!(db.stats.stalls, 0);
    check(&db, &model);
}

#[test]
fn writers_stall_only_at_the_waiting_memtable_limit() {
    let r = rig(2);
    r.gate.hold("oliviadb-flush");
    let node = node();
    let mut db = open(&r.vfs, Options { max_immutable_memtables: 1, node: Some(node.clone()), ..opts() });
    let mut model = Model::new();
    let b = until_waiting(&mut db, &mut model, 0);
    assert_eq!(db.stats.stalls, 0, "below the limit no commit waits");
    // Filling the next memtable needs the held flush: the commit that does stalls.
    let worker = std::thread::spawn(move || {
        let mut b = b;
        let mut max_waiting = 0;
        while db.stats.flushes == 0 {
            commit(&mut db, &mut model, b);
            max_waiting = max_waiting.max(db.immutable_memtables());
            b += 1;
        }
        (db, model, max_waiting)
    });
    r.gate.wait_for("the flush at the gate", |s| s.waiting == 1);
    wait_until("a stalled commit", || node.stalled_writers() == 1);
    // The stall lasts at least this long.
    std::thread::sleep(Duration::from_millis(5));
    r.gate.release();
    let (mut db, model, max_waiting) = worker.join().unwrap();
    assert_eq!(node.stalled_writers(), 0);
    assert!(max_waiting <= 1, "{max_waiting} memtables waited, the limit is 1");
    assert_eq!(db.stats.stalls, 1);
    // The reason: a memtable waiting for its flush, not level 0.
    assert!(db.stats.stall_memtable_micros >= 5000 && db.stats.stall_level0_micros == 0, "{:?}", db.stats);
    assert!(db.stats.stall_micros >= db.stats.stall_memtable_micros, "{:?}", db.stats);
    db.wait_background().unwrap();
    check(&db, &model);
}

#[test]
fn writers_stall_at_the_level0_limit_until_a_compaction_makes_room() {
    let r = rig(3);
    r.gate.hold("oliviadb-compact");
    let node = node();
    let o = Options { l0_compaction_trigger: 2, l0_stop_trigger: 3, node: Some(node.clone()), ..opts() };
    let mut db = open(&r.vfs, o);
    // Flushes go on while the compaction is held, up to the stop trigger; then a commit
    // that fills a memtable waits for the compaction.
    let worker = std::thread::spawn(move || {
        let mut model = Model::new();
        let mut b = 0;
        let mut max_l0 = 0;
        while db.stats.compactions == 0 {
            commit(&mut db, &mut model, b);
            max_l0 = max_l0.max(db.level_counts()[0]);
            b += 1;
        }
        (db, model, max_l0)
    });
    r.gate.wait_for("the compaction at the gate", |s| s.waiting == 1);
    wait_until("a stalled commit", || node.stalled_writers() == 1);
    // The stall seen may still be a short one for a memtable whose flush is running; the one at
    // level 0 follows and lasts until the release, so wait far longer than the 5 ms asserted below.
    std::thread::sleep(Duration::from_millis(100));
    r.gate.release();
    let (mut db, model, max_l0) = worker.join().unwrap();
    // The stop trigger plus the flushes already under way (max_immutable_memtables).
    assert!(max_l0 <= 3 + 2, "level 0 held {max_l0} tables");
    assert!(db.stats.stalls >= 1);
    assert!(db.stats.stall_level0_micros >= 5000, "{:?}", db.stats);
    db.wait_background().unwrap();
    // The compaction read what the tables of level 0 held and wrote level 1.
    assert!(db.stats.compaction_read_bytes[1] > 0 && db.stats.compaction_written_bytes[1] > 0, "{:?}", db.stats);
    assert_eq!(db.stats.compaction_written_bytes.iter().sum::<u64>(), db.stats.bytes_compacted);
    check(&db, &model);
}

/// The model's keys after a crash: every acknowledged commit (sync on) is there.
fn reopen_after_crash(r: &Rig, model: &Model) -> Db {
    let v: Arc<dyn Vfs> = r.sim.clone();
    let db = open(&v, Options::tiny());
    check(&db, model);
    db
}

#[test]
fn a_crash_while_a_background_flush_writes_loses_no_commit() {
    let r = rig(4);
    r.gate.hold("oliviadb-flush");
    let mut db = open(&r.vfs, opts());
    let mut model = Model::new();
    let mut b = until_waiting(&mut db, &mut model, 0);
    b = more(&mut db, &mut model, b, 5);
    r.gate.wait_for("the flush at the gate", |s| s.waiting == 1);
    r.sim.crash();
    r.gate.fail();
    drop(db);
    let mut db = reopen_after_crash(&r, &model);
    // The tree goes on from there.
    commit(&mut db, &mut model, b);
    db.compact_all().unwrap();
    check(&db, &model);
}

#[test]
fn a_crash_after_the_table_is_written_but_before_it_is_installed_loses_no_commit() {
    let r = rig(5);
    let mut db = open(&r.vfs, opts());
    let mut model = Model::new();
    let b = until_waiting(&mut db, &mut model, 0);
    // The table is durable; no commit has installed it in the manifest yet.
    r.gate.wait_for("the flushed table synced", |s| s.tables_synced == 1);
    assert_eq!(db.stats.flushes, 0);
    r.sim.crash();
    drop(db);
    let mut db = reopen_after_crash(&r, &model);
    // The orphan table is gone and its id is used again without harm.
    let names = r.sim.list("t").unwrap();
    assert!(!names.iter().any(|n| n.ends_with(".sst")), "{names:?}");
    commit(&mut db, &mut model, b);
    db.flush().unwrap();
    check(&db, &model);
}

#[test]
fn a_crash_during_a_background_compaction_loses_no_commit() {
    let r = rig(6);
    r.gate.hold("oliviadb-compact");
    let mut db = open(&r.vfs, Options { l0_compaction_trigger: 2, ..opts() });
    let mut model = Model::new();
    let mut b = 0;
    while db.level_counts()[0] < 2 {
        commit(&mut db, &mut model, b);
        b += 1;
        db.maintain().unwrap();
        assert!(b < 10_000, "level 0 never held two tables");
    }
    r.gate.wait_for("the compaction at the gate", |s| s.waiting == 1);
    b = more(&mut db, &mut model, b, 5);
    r.sim.crash();
    r.gate.fail();
    drop(db);
    let mut db = reopen_after_crash(&r, &model);
    commit(&mut db, &mut model, b);
    db.compact_all().unwrap();
    check(&db, &model);
}

#[test]
fn online_reorg_keeps_concurrent_memtable_and_flushed_writes() {
    let r = rig(21);
    let options = Options { l0_compaction_trigger: 100, l0_stop_trigger: 100, ..opts() };
    let mut db = open(&r.vfs, options);
    let mut model = Model::new();
    commit(&mut db, &mut model, 0);
    db.compact_all().unwrap();
    // Two versions in different levels, plus a tombstone the watermark lets go.
    let cut = db.commit(&[(b"k000000".to_vec(), None)]).unwrap();
    model.remove(b"k000000".as_slice());
    db.flush().unwrap();
    db.set_gc_watermark(cut).unwrap();
    let before = db.table_bytes();
    let done = db.request_reorg().unwrap();
    assert!(db.request_reorg().is_err());
    r.gate.hold("oliviadb-compact");
    db.maintain().unwrap();
    r.gate.wait_for("reorg output at the gate", |s| s.waiting == 1);

    // Advance a distinct writer until a flush started *after* the inputs were
    // fixed is already in the manifest, while output is still gated.
    let (release, written) = mpsc::channel();
    let writer = std::thread::spawn(move || {
        let next = until_waiting(&mut db, &mut model, 1);
        wait_until("concurrent flush installed", || {
            db.maintain().unwrap();
            db.immutable_memtables() == 0
        });
        commit(&mut db, &mut model, next); // leave a new commit in the WAL too
        check(&db, &model);
        release.send(()).unwrap();
        (db, model)
    });
    let outcome = written.recv_timeout(BOUND);
    r.gate.release();
    let (mut db, model) = writer.join().unwrap();
    outcome.expect("reads, writes or background flush waited for the held reorg");
    db.wait_background().unwrap();
    let report = done.recv_timeout(BOUND).unwrap().unwrap();
    assert_eq!(report.before_bytes, before);
    assert_eq!(report.after_bytes, db.table_bytes());
    assert_eq!(db.get(b"k000000", cut).unwrap(), None);
    assert!(db.get(b"k000001", cut).unwrap().is_some());
    assert!(db.level_counts()[0] > 0, "the later level-0 table was not selected");
    check(&db, &model);
    r.sim.crash();
    drop(db);
    reopen_after_crash(&r, &model);
}

#[test]
fn group_commit_keeps_the_commits_of_a_memtable_that_waits_for_its_flush() {
    // Without per-commit sync, a commit is durable once a later sync covers it. A sync
    // after the memtable switched covers the new log only: the switch syncs the old one.
    let r = rig(7);
    r.gate.hold("oliviadb-flush");
    let mut db = open(&r.vfs, Options { sync: false, ..opts() });
    let mut model = Model::new();
    let b = until_waiting(&mut db, &mut model, 0);
    commit(&mut db, &mut model, b);
    db.sync_log().unwrap();
    r.gate.wait_for("the flush at the gate", |s| s.waiting == 1);
    r.sim.crash();
    r.gate.fail();
    drop(db);
    reopen_after_crash(&r, &model);
}

#[test]
fn a_log_syncer_also_syncs_the_log_of_a_memtable_that_waits_for_its_flush() {
    // Group commit outside the tree's lock: the switch to a new log does not sync the old
    // one; the next syncer handed out does, before it reports the commits durable.
    let r = rig(9);
    r.gate.hold("oliviadb-flush");
    let mut db = open(&r.vfs, Options { sync: false, ..opts() });
    let mut model = Model::new();
    let b = until_waiting(&mut db, &mut model, 0);
    let last = commit(&mut db, &mut model, b);
    let (sync, upto) = db.log_syncer().expect("a syncer");
    assert_eq!(upto, last);
    sync().unwrap();
    r.gate.wait_for("the flush at the gate", |s| s.waiting == 1);
    r.sim.crash();
    r.gate.fail();
    drop(db);
    reopen_after_crash(&r, &model);
}

#[test]
fn background_trees_read_as_the_model_says_at_every_version() {
    // Random batches with deletes, read at the newest and at older versions while
    // flushes and compactions run behind.
    let r = rig(8);
    let mut db = open(&r.vfs, Options { l0_compaction_trigger: 2, level1_bytes: 32 << 10, ..opts() });
    let mut rng = 0x9e3779b97f4a7c15u64;
    let mut next = || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng
    };
    let mut model = Model::new();
    let mut snaps: Vec<(u64, Model)> = vec![];
    for step in 0..1500 {
        let ops: Vec<(Vec<u8>, Option<Vec<u8>>)> = (0..1 + next() % 20)
            .map(|_| {
                let k = format!("k{:05}", next() % 2000).into_bytes();
                let v = (next() % 5 != 0).then(|| format!("s{step} {}", "y".repeat((next() % 60) as usize)).into_bytes());
                (k, v)
            })
            .collect();
        let ts = db.commit(&ops).unwrap();
        for (k, v) in ops {
            match v {
                Some(v) => model.insert(k, v),
                None => model.remove(&k),
            };
        }
        if step % 100 == 0 {
            snaps.push((ts, model.clone()));
        }
        if step % 250 == 0 {
            for (ts, m) in &snaps {
                for k in (0..2000).map(|i| format!("k{i:05}").into_bytes()) {
                    assert_eq!(db.get(&k, *ts).unwrap().as_ref(), m.get(&k), "at {ts}");
                }
            }
        }
    }
    assert!(db.stats.flushes > 3 && db.stats.compactions > 0, "{:?}", db.stats);
    check(&db, &model);
    db.wait_background().unwrap();
    check(&db, &model);
    for (ts, m) in &snaps {
        let mut it = db.iter(*ts);
        it.seek(b"").unwrap();
        let mut got = Model::new();
        while it.valid() {
            got.insert(it.key().to_vec(), it.value().to_vec());
            it.next().unwrap();
        }
        assert_eq!(&got, m, "scan at {ts}");
    }
}
