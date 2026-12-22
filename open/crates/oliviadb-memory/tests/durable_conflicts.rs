// SPDX-License-Identifier: Apache-2.0
//! Refusals decided on committed-but-not-yet-durable data must wait until that revision is
//! readable (without holding the tree lock), and a failed flush must surface as a failed write,
//! never as a conflict about a revision that may not survive.
//!
//! Expected values come from the linearizability / monotonic-reads contract of optimistic
//! concurrency (`expected_revision` / `expected_version`): once a refusal tells a caller an
//! actual revision, a read starting after that refusal must observe at least that revision, and
//! a commit whose flush fails must not be reported as a conflict.

use oliviadb_core::clock::ManualClock;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::{Syncer, VFile, Vfs};
use oliviadb_core::{Db, Error as CoreError, Options, Result};
use oliviadb_memory::state::{Put, StateError, TxPolicy};
use oliviadb_memory::*;
use serde_json::json;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::Duration;

/// Controls syncs on [`SlowVfs`]: while `held`, syncs wait; if `fail` is set, syncs fail with
/// an I/O error; `delay_ms` optionally delays each sync by a fixed time (for concurrent stress).
#[derive(Default)]
struct SyncGate {
    held: Mutex<bool>,
    changed: Condvar,
    fail: AtomicBool,
    sync_entered: AtomicUsize,
    delay_ms: AtomicUsize,
}

impl SyncGate {
    fn hold(&self, on: bool) {
        *self.held.lock().unwrap() = on;
        self.changed.notify_all();
    }

    fn wait_and_check(&self) -> Result<()> {
        self.sync_entered.fetch_add(1, Ordering::SeqCst);
        let mut h = self.held.lock().unwrap();
        while *h {
            h = self.changed.wait(h).unwrap();
        }
        drop(h);
        let d = self.delay_ms.load(Ordering::SeqCst);
        if d > 0 {
            std::thread::sleep(Duration::from_millis(d as u64));
        }
        if self.fail.load(Ordering::SeqCst) {
            return Err(CoreError::Io(std::io::Error::other("injected sync failure")));
        }
        Ok(())
    }
}

struct SlowFile {
    inner: Box<dyn VFile>,
    gate: Arc<SyncGate>,
}

impl VFile for SlowFile {
    fn len(&self) -> Result<u64> {
        self.inner.len()
    }
    fn read_at(&self, off: u64, buf: &mut [u8]) -> Result<()> {
        self.inner.read_at(off, buf)
    }
    fn append(&mut self, data: &[u8]) -> Result<()> {
        self.inner.append(data)
    }
    fn sync(&mut self) -> Result<()> {
        self.gate.wait_and_check()?;
        self.inner.sync()
    }
    fn syncer(&self) -> Option<Syncer> {
        let gate = self.gate.clone();
        Some(Box::new(move || gate.wait_and_check()))
    }
    fn truncate(&mut self, len: u64) -> Result<()> {
        self.inner.truncate(len)
    }
}

struct SlowVfs {
    inner: Arc<dyn Vfs>,
    gate: Arc<SyncGate>,
}

impl Vfs for SlowVfs {
    fn create(&self, path: &str) -> Result<Box<dyn VFile>> {
        Ok(Box::new(SlowFile { inner: self.inner.create(path)?, gate: self.gate.clone() }))
    }
    fn open(&self, path: &str) -> Result<Box<dyn VFile>> {
        Ok(Box::new(SlowFile { inner: self.inner.open(path)?, gate: self.gate.clone() }))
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

fn ns(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn open_state_slow(name: &str, gate: &Arc<SyncGate>) -> (Memory, std::path::PathBuf) {
    let d = std::env::temp_dir().join(format!("oliviadb-durable-conflicts-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let plain: Arc<dyn Vfs> = SimVfs::new(11);
    let slow: Arc<dyn Vfs> = Arc::new(SlowVfs { inner: SimVfs::new(12), gate: gate.clone() });
    let clock = Arc::new(ManualClock::new(1_700_000_000_000));
    let opts = Options { sync: false, ..Options::point_reads() };
    let durable = Db::open(plain.clone(), "durable", opts.clone(), clock.clone()).unwrap();
    let session = Db::open(plain, "session", opts.clone(), clock.clone()).unwrap();
    let state = Db::open(slow, "state", opts, clock.clone()).unwrap();
    let mut c = Config::new(&d, oliviadb_testkit::key("master-9"));
    c.clock = clock;
    (Memory::open_with_state(c, durable, session, Some(state)).unwrap(), d)
}

fn open_durable_slow(name: &str, gate: &Arc<SyncGate>) -> (Memory, std::path::PathBuf) {
    let d = std::env::temp_dir().join(format!("oliviadb-durable-conflicts-mem-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let plain: Arc<dyn Vfs> = SimVfs::new(13);
    let slow: Arc<dyn Vfs> = Arc::new(SlowVfs { inner: SimVfs::new(14), gate: gate.clone() });
    let clock = Arc::new(ManualClock::new(1_700_000_000_000));
    let opts = Options { sync: false, ..Options::point_reads() };
    let durable = Db::open(slow, "durable", opts.clone(), clock.clone()).unwrap();
    let session = Db::open(plain, "session", opts, clock.clone()).unwrap();
    let mut c = Config::new(&d, oliviadb_testkit::key("master-9"));
    c.clock = clock;
    (Memory::open_with_trees(c, durable, session).unwrap(), d)
}

fn wait_state_committed_after(m: &Memory, than: u64) -> u64 {
    loop {
        let t = m.state.with_tree(|db| db.last_ts());
        if t > than {
            return t;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn wait_durable_committed_after(m: &Memory, than: u64) -> u64 {
    loop {
        let t = m.with_tree(true, |db| db.last_ts());
        if t > than {
            return t;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn state_put_conflict_waits_until_actual_revision_is_readable_without_holding_tree_lock() {
    let gate = Arc::new(SyncGate::default());
    let (m, d) = open_state_slow("put-wait", &gate);
    let m = Arc::new(m);
    let put = Put { tenant_visible: true, index: Some(vec![]), ..Default::default() };
    m.state.put("t", "p", &ns(&["docs"]), "base", json!({"v": 0}), &put).unwrap();
    let before = m.state.with_tree(|db| db.last_ts());

    gate.hold(true);
    let w1 = {
        let (m, put) = (m.clone(), put.clone());
        std::thread::spawn(move || m.state.put("t", "p", &ns(&["docs"]), "k", json!({"v": 1}), &put))
    };
    wait_state_committed_after(&m, before);

    // Writer 2 expects revision 0 while writer 1's revision 1 is committed but not yet synced.
    let (tx, rx) = mpsc::channel();
    let w2 = {
        let m = m.clone();
        let opt = Put { expected_version: Some(0), ..put.clone() };
        std::thread::spawn(move || {
            let r = m.state.put("t", "p", &ns(&["docs"]), "k", json!({"v": 2}), &opt);
            let _ = tx.send(());
            r
        })
    };

    // Writer 2 must wait until the flush completes (must not answer Conflict while k is unreadable).
    assert!(rx.recv_timeout(Duration::from_millis(80)).is_err(), "Conflict returned before actual revision was readable");

    // While writer 2 waits, it must NOT hold the tree lock: a concurrent read completes at once.
    let got_base = m.state.get("t", "q", &ns(&["docs"]), "base").unwrap();
    assert_eq!(got_base.unwrap().value, json!({"v": 0}));
    assert!(m.state.get("t", "q", &ns(&["docs"]), "k").unwrap().is_none());

    // Release the flush: both finish, and an immediate read after Conflict sees revision 1.
    gate.hold(false);
    assert_eq!(w1.join().unwrap().unwrap(), 1);
    let err = w2.join().unwrap().unwrap_err();
    assert!(matches!(err, StateError::Conflict { expected: 0, actual: 1 }), "expected Conflict(0, 1), got {err:?}");
    let item = m.state.get("t", "p", &ns(&["docs"]), "k").unwrap().expect("revision 1 must be readable right after Conflict");
    assert_eq!(item.version, 1);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn state_put_conflict_returns_failed_write_error_when_flush_fails() {
    let gate = Arc::new(SyncGate::default());
    let (m, d) = open_state_slow("put-fail", &gate);
    let m = Arc::new(m);
    let put = Put { tenant_visible: true, index: Some(vec![]), ..Default::default() };
    let before = m.state.with_tree(|db| db.last_ts());

    gate.hold(true);
    let w1 = {
        let (m, put) = (m.clone(), put.clone());
        std::thread::spawn(move || m.state.put("t", "p", &ns(&["docs"]), "k", json!({"v": 1}), &put))
    };
    wait_state_committed_after(&m, before);

    let (tx, rx) = mpsc::channel();
    let w2 = {
        let m = m.clone();
        let opt = Put { expected_version: Some(0), ..put.clone() };
        std::thread::spawn(move || {
            let r = m.state.put("t", "p", &ns(&["docs"]), "k", json!({"v": 2}), &opt);
            let _ = tx.send(());
            r
        })
    };
    assert!(rx.recv_timeout(Duration::from_millis(80)).is_err(), "Conflict returned before flush finished");

    gate.fail.store(true, Ordering::SeqCst);
    gate.hold(false);

    let e1 = w1.join().unwrap().unwrap_err();
    assert!(matches!(e1, StateError::Unconfirmed { .. }), "writer 1 expected Unconfirmed, got {e1:?}");
    let e2 = w2.join().unwrap().unwrap_err();
    assert!(matches!(e2, StateError::Unavailable(_) | StateError::Unconfirmed { .. }), "failed flush must give a failed-write error, never Conflict: {e2:?}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn state_tx_put_conflict_waits_until_readable_and_fails_on_flush_error() {
    // 1. Held flush -> waits without holding tree lock -> readable on Conflict.
    {
        let gate = Arc::new(SyncGate::default());
        let (m, d) = open_state_slow("tx-wait", &gate);
        let m = Arc::new(m);
        let put = Put { tenant_visible: true, index: Some(vec![]), ..Default::default() };
        m.state.put("t", "p", &ns(&["docs"]), "base", json!({"v": 0}), &put).unwrap();
        let before = m.state.with_tree(|db| db.last_ts());

        gate.hold(true);
        let w1 = {
            let (m, put) = (m.clone(), put.clone());
            std::thread::spawn(move || m.state.put("t", "p", &ns(&["docs"]), "k", json!({"v": 1}), &put))
        };
        wait_state_committed_after(&m, before);

        let (tx_done, rx_done) = mpsc::channel();
        let w2 = {
            let m = m.clone();
            let opt = Put { expected_version: Some(0), ..put.clone() };
            std::thread::spawn(move || {
                let r = m.state.transact("t", "p", TxPolicy::default(), |stx| stx.put(&ns(&["docs"]), "k", json!({"v": 2}), &opt));
                let _ = tx_done.send(());
                r
            })
        };
        assert!(rx_done.recv_timeout(Duration::from_millis(80)).is_err(), "StateTx::put Conflict returned before flush completed");
        assert_eq!(m.state.get("t", "q", &ns(&["docs"]), "base").unwrap().unwrap().value, json!({"v": 0}));

        gate.hold(false);
        w1.join().unwrap().unwrap();
        let err = w2.join().unwrap().unwrap_err();
        assert!(matches!(err, StateError::Conflict { expected: 0, actual: 1 }), "expected Conflict(0, 1), got {err:?}");
        assert_eq!(m.state.get("t", "p", &ns(&["docs"]), "k").unwrap().unwrap().version, 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    // 2. Failed flush -> returns failed-write error, never Conflict.
    {
        let gate = Arc::new(SyncGate::default());
        let (m, d) = open_state_slow("tx-fail", &gate);
        let m = Arc::new(m);
        let put = Put { tenant_visible: true, index: Some(vec![]), ..Default::default() };
        let before = m.state.with_tree(|db| db.last_ts());

        gate.hold(true);
        let w1 = {
            let (m, put) = (m.clone(), put.clone());
            std::thread::spawn(move || m.state.put("t", "p", &ns(&["docs"]), "k", json!({"v": 1}), &put))
        };
        wait_state_committed_after(&m, before);

        let (tx_done, rx_done) = mpsc::channel();
        let w2 = {
            let m = m.clone();
            let opt = Put { expected_version: Some(0), ..put.clone() };
            std::thread::spawn(move || {
                let r = m.state.transact("t", "p", TxPolicy::default(), |stx| stx.put(&ns(&["docs"]), "k", json!({"v": 2}), &opt));
                let _ = tx_done.send(());
                r
            })
        };
        assert!(rx_done.recv_timeout(Duration::from_millis(80)).is_err(), "StateTx::put Conflict returned before flush completed");
        gate.fail.store(true, Ordering::SeqCst);
        gate.hold(false);
        let _ = w1.join().unwrap();
        let err = w2.join().unwrap().unwrap_err();
        assert!(
            matches!(err, StateError::Unavailable(_) | StateError::Unconfirmed { .. }),
            "failed flush in StateTx::put must give failed-write error, never Conflict: {err:?}"
        );
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[test]
fn state_append_and_put_many_wait_on_unreadable_conflict_and_fail_on_flush_error() {
    // append: with ManualClock fixed, two concurrent appends pick the same initial key.
    // On flush failure the second append must fail with a write error, never spin or return Conflict.
    {
        let gate = Arc::new(SyncGate::default());
        let (m, d) = open_state_slow("append-fail", &gate);
        let m = Arc::new(m);
        let put = Put { tenant_visible: true, index: Some(vec![]), ..Default::default() };
        let before = m.state.with_tree(|db| db.last_ts());

        gate.hold(true);
        let w1 = {
            let (m, put) = (m.clone(), put.clone());
            std::thread::spawn(move || m.state.append("t", "p", &ns(&["log"]), json!({"n": 1}), &put))
        };
        wait_state_committed_after(&m, before);

        let (tx, rx) = mpsc::channel();
        let w2 = {
            let (m, put) = (m.clone(), put.clone());
            std::thread::spawn(move || {
                let r = m.state.append("t", "p", &ns(&["log"]), json!({"n": 2}), &put);
                let _ = tx.send(());
                r
            })
        };
        // Must wait for w1's flush rather than spinning through 1000 attempts and returning Conflict.
        assert!(rx.recv_timeout(Duration::from_millis(400)).is_err(), "append exhausted retries and returned Conflict before flush finished");
        gate.fail.store(true, Ordering::SeqCst);
        gate.hold(false);
        let _ = w1.join().unwrap();
        let e2 = w2.join().unwrap().unwrap_err();
        assert!(
            matches!(e2, StateError::Unavailable(_) | StateError::Unconfirmed { .. }),
            "append after failed flush must return failed-write error, never Conflict: {e2:?}"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    // put_many: same for appended items in put_many.
    {
        let gate = Arc::new(SyncGate::default());
        let (m, d) = open_state_slow("putmany-fail", &gate);
        let m = Arc::new(m);
        let put = Put { tenant_visible: true, index: Some(vec![]), ..Default::default() };
        let before = m.state.with_tree(|db| db.last_ts());

        gate.hold(true);
        let w1 = {
            let (m, put) = (m.clone(), put.clone());
            std::thread::spawn(move || m.state.put_many("t", "p", &ns(&["log"]), &[(None, json!({"n": 1}), put)], false))
        };
        wait_state_committed_after(&m, before);

        let (tx, rx) = mpsc::channel();
        let w2 = {
            let (m, put) = (m.clone(), put.clone());
            std::thread::spawn(move || {
                let r = m.state.put_many("t", "p", &ns(&["log"]), &[(None, json!({"n": 2}), put)], false);
                let _ = tx.send(());
                r
            })
        };
        assert!(rx.recv_timeout(Duration::from_millis(400)).is_err(), "put_many exhausted retries and returned Conflict before flush finished");
        gate.fail.store(true, Ordering::SeqCst);
        gate.hold(false);
        let _ = w1.join().unwrap();
        let e2 = w2.join().unwrap().unwrap_err();
        assert!(
            matches!(e2, StateError::Unavailable(_) | StateError::Unconfirmed { .. }),
            "put_many after failed flush must return failed-write error, never Conflict: {e2:?}"
        );
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[test]
fn twenty_four_parallel_cas_writers_observe_zero_stale_reads() {
    // 24 concurrent writers performing standard optimistic CAS (get -> put expected_version)
    // with a 2 ms sync delay (modeling real disk fsync): zero reads after a Conflict may ever
    // return a revision strictly older than the actual revision the Conflict reported.
    let gate = Arc::new(SyncGate::default());
    gate.delay_ms.store(2, Ordering::SeqCst);
    let (m, d) = open_state_slow("24-writers", &gate);
    let m = Arc::new(m);
    let put = Put { tenant_visible: true, index: Some(vec![]), ..Default::default() };

    for round in 0..5 {
        let key = format!("meta-{round}");
        let barrier = Arc::new(std::sync::Barrier::new(24));
        let hs: Vec<_> = (0..24)
            .map(|i| {
                let (m, put, key, barrier) = (m.clone(), put.clone(), key.clone(), barrier.clone());
                std::thread::spawn(move || {
                    barrier.wait();
                    let mut last_actual: Option<u64> = None;
                    let mut stale_reads = 0usize;
                    for attempt in 1..=200 {
                        let got = m.state.get("t", "p", &ns(&["cas"]), &key).unwrap();
                        let v = got.map_or(0, |item| item.version);
                        if let Some(a) = last_actual
                            && v < a
                        {
                            stale_reads += 1;
                        }
                        let opt = Put { expected_version: Some(v), ..put.clone() };
                        match m.state.put("t", "p", &ns(&["cas"]), &key, json!({"w": i, "v": v + 1}), &opt) {
                            Ok(_) => return (attempt, stale_reads),
                            Err(StateError::Conflict { actual, .. }) => {
                                last_actual = Some(actual);
                            }
                            Err(e) => panic!("unexpected error: {e}"),
                        }
                    }
                    panic!("worker {i} exhausted 200 CAS attempts in round {round}");
                })
            })
            .collect();
        let mut total_stale = 0usize;
        let mut max_tries = 0usize;
        for h in hs {
            let (tries, stale) = h.join().unwrap();
            total_stale += stale;
            max_tries = max_tries.max(tries);
        }
        assert_eq!(total_stale, 0, "round {round}: observed {total_stale} stale reads after Conflict (max_tries={max_tries})");
        assert!(max_tries <= 24, "round {round}: 24 single-shot writers needed {max_tries} attempts (> 24)");
        assert_eq!(m.state.get("t", "p", &ns(&["cas"]), &key).unwrap().unwrap().version, 24);
    }
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn memory_assert_fact_conflict_and_remember_step_id_conflict_wait_until_durable() {
    // 1. assert_fact expected_version conflict waits until durable and readable.
    {
        let gate = Arc::new(SyncGate::default());
        let (m, d) = open_durable_slow("fact-wait", &gate);
        let m = Arc::new(m);
        // Seed the entity so only the claim commit is under the held sync.
        m.assert_fact("t", "p", "Ann", "role", "engineer", "seed", SourceKind::Agent, Some(0)).unwrap();
        let before = m.with_tree(true, |db| db.last_ts());

        gate.hold(true);
        let w1 = {
            let m = m.clone();
            std::thread::spawn(move || m.assert_fact("t", "p", "Ann", "city", "Rome", "e1", SourceKind::Agent, Some(0)))
        };
        wait_durable_committed_after(&m, before);

        let (tx, rx) = mpsc::channel();
        let w2 = {
            let m = m.clone();
            std::thread::spawn(move || {
                let r = m.assert_fact("t", "p", "Ann", "city", "Paris", "e2", SourceKind::Agent, Some(0));
                let _ = tx.send(());
                r
            })
        };
        assert!(rx.recv_timeout(Duration::from_millis(80)).is_err(), "assert_fact returned Conflict before flush completed");
        // Tree lock is not held while waiting: a read of the entity version returns immediately.
        assert_eq!(m.version("t", "Ann", "city").unwrap(), 0);

        gate.hold(false);
        w1.join().unwrap().unwrap();
        let err = w2.join().unwrap().unwrap_err();
        assert!(matches!(err, MemError::Conflict { expected: 0, actual: 1 }), "expected Conflict(0, 1), got {err:?}");
        assert_eq!(m.version("t", "Ann", "city").unwrap(), 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    // 2. assert_fact conflict on failed flush -> failed-write error, never Conflict.
    {
        let gate = Arc::new(SyncGate::default());
        let (m, d) = open_durable_slow("fact-fail", &gate);
        let m = Arc::new(m);
        m.assert_fact("t", "p", "Ann", "role", "engineer", "seed", SourceKind::Agent, Some(0)).unwrap();
        let before = m.with_tree(true, |db| db.last_ts());

        gate.hold(true);
        let w1 = {
            let m = m.clone();
            std::thread::spawn(move || m.assert_fact("t", "p", "Ann", "city", "Rome", "e1", SourceKind::Agent, Some(0)))
        };
        wait_durable_committed_after(&m, before);

        let (tx, rx) = mpsc::channel();
        let w2 = {
            let m = m.clone();
            std::thread::spawn(move || {
                let r = m.assert_fact("t", "p", "Ann", "city", "Paris", "e2", SourceKind::Agent, Some(0));
                let _ = tx.send(());
                r
            })
        };
        assert!(rx.recv_timeout(Duration::from_millis(80)).is_err(), "assert_fact returned Conflict before flush completed");
        gate.fail.store(true, Ordering::SeqCst);
        gate.hold(false);
        let _ = w1.join().unwrap();
        let err = w2.join().unwrap().unwrap_err();
        assert!(
            matches!(err, MemError::Unavailable(_) | MemError::Unconfirmed { .. }),
            "failed flush in assert_fact must give failed-write error, never Conflict: {err:?}"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    // 3. remember with mismatched step_id waits until durable and fails on flush error.
    {
        let gate = Arc::new(SyncGate::default());
        let (m, d) = open_durable_slow("step-fail", &gate);
        let m = Arc::new(m);
        let before = m.with_tree(true, |db| db.last_ts());
        let make = |text: &str| Remember {
            tenant: "t".into(),
            principal: "p".into(),
            thread: "th".into(),
            step_id: "s1".into(),
            text: text.into(),
            at_ms: None,
            entities: vec![],
            claims: vec![],
            durability: Durability::Durable,
            visibility: Visibility::Tenant,
        };

        gate.hold(true);
        let w1 = {
            let m = m.clone();
            let r = make("first episode");
            std::thread::spawn(move || m.remember(&r))
        };
        wait_durable_committed_after(&m, before);

        let (tx, rx) = mpsc::channel();
        let w2 = {
            let m = m.clone();
            let r = make("different episode");
            std::thread::spawn(move || {
                let res = m.remember(&r);
                let _ = tx.send(());
                res
            })
        };
        assert!(rx.recv_timeout(Duration::from_millis(80)).is_err(), "remember refused step_id before flush completed");
        gate.fail.store(true, Ordering::SeqCst);
        gate.hold(false);
        let _ = w1.join().unwrap();
        let err = w2.join().unwrap().unwrap_err();
        assert!(
            matches!(err, MemError::Unavailable(_) | MemError::Unconfirmed { .. }),
            "failed flush in remember step_id conflict must give failed-write error, never Invalid: {err:?}"
        );
        let _ = std::fs::remove_dir_all(&d);
    }
}
