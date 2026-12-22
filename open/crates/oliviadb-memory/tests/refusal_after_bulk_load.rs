// SPDX-License-Identifier: Apache-2.0
//! A tree whose newest version came from a bulk load (a standby seeded by snapshot and then
//! promoted, a restored or migrated store): the first write that is refused must be answered
//! with its refusal. The refusal waits for what it was decided on to be durable, and that
//! wait must end.

use oliviadb_core::clock::ManualClock;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_core::{Db, Options, VersionCursor};
use oliviadb_memory::state::{Put, StateError};
use oliviadb_memory::*;
use serde_json::json;
use std::sync::{Arc, mpsc};
use std::time::Duration;

/// Well after the clock of the test: the version a snapshot brings.
const LOADED: u64 = 2_000_000_000_000 << 16;

fn clock() -> Arc<ManualClock> {
    Arc::new(ManualClock::new(1_700_000_000_000))
}

fn tree(vfs: &Arc<SimVfs>, dir: &str) -> Db {
    let v: Arc<dyn Vfs> = vfs.clone();
    Db::open(v, dir, Options { sync: false, ..Options::point_reads() }, clock()).unwrap()
}

fn loaded(vfs: &Arc<SimVfs>, dir: &str) -> Db {
    let mut db = tree(vfs, dir);
    let mut load = db.bulk_load().unwrap();
    load.add(b"t\0\x01zz\0\x01", LOADED, Some(b"1")).unwrap();
    db.finish_bulk_load(load, LOADED, 0).unwrap();
    db
}

/// The answer of `f`, which must come.
fn answer<T: Send + 'static>(what: &str, f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || tx.send(f()));
    rx.recv_timeout(Duration::from_secs(20)).unwrap_or_else(|_| panic!("{what}: no answer (the wait for durability does not end)"))
}

fn config(name: &str) -> (Config, std::path::PathBuf) {
    let d = std::env::temp_dir().join(format!("oliviadb-refusal-bulk-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mut c = Config::new(&d, oliviadb_testkit::key("master-9"));
    c.clock = clock();
    (c, d)
}

fn state_refusal(name: &str, state: Db, vfs: &Arc<SimVfs>) {
    let (c, d) = config(name);
    let m = Memory::open_with_state(c, tree(vfs, "durable"), tree(vfs, "session"), Some(state)).unwrap();
    let r = answer(name, move || {
        let put = Put { tenant_visible: true, index: Some(vec![]), expected_version: Some(5), ..Default::default() };
        m.state.put("t", "p", &["docs".to_string()], "k", json!({"v": 1}), &put)
    });
    assert!(matches!(r, Err(StateError::Conflict { expected: 5, actual: 0 })), "{name}: {r:?}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_state_refusal_after_a_bulk_load_is_answered() {
    let vfs = SimVfs::new(21);
    state_refusal("state", loaded(&vfs, "state"), &vfs);
}

/// The clock may be ahead of everything in the log (a dependency on another store's commit,
/// `Db::observe_version`).
#[test]
fn a_state_refusal_with_the_clock_ahead_of_the_log_is_answered() {
    let vfs = SimVfs::new(22);
    let mut db = tree(&vfs, "state");
    db.observe_version(LOADED);
    state_refusal("observed", db, &vfs);
}

/// The same for agent memory, on a durable tree rebuilt from another's history the way a
/// snapshot seeds a standby.
#[test]
fn a_memory_refusal_after_a_bulk_load_is_answered() {
    let vfs = SimVfs::new(23);
    let (c, d) = config("memory");
    let m = Memory::open_with_trees(c, tree(&vfs, "durable"), tree(&vfs, "session")).unwrap();
    m.declare_cardinality("t", "tags", Cardinality::Many).unwrap();
    drop(m);
    let src = tree(&vfs, "durable");
    let mut seeded = tree(&vfs, "seeded");
    let mut load = seeded.bulk_load().unwrap();
    let mut cur = VersionCursor::new(src.last_ts());
    loop {
        let page = src.next_versions(&mut cur, 1 << 20).unwrap();
        if page.is_empty() {
            break;
        }
        for (k, ts, v) in page {
            load.add(&k, ts, v.as_deref()).unwrap();
        }
    }
    seeded.finish_bulk_load(load, LOADED, 0).unwrap();
    drop(src);
    let mut c = Config::new(&d, oliviadb_testkit::key("master-9"));
    c.clock = clock();
    let m = Memory::open_with_trees(c, seeded, tree(&vfs, "session")).unwrap();
    // Nothing is written: the answer is what the tree already holds.
    let r = answer("declare_cardinality", move || m.declare_cardinality("t", "tags", Cardinality::Many));
    assert_eq!(r.unwrap(), Cardinality::Many);
    let _ = std::fs::remove_dir_all(&d);
}

/// A node that lost the primary role: replication of what a refusal was decided on fails,
/// and nothing is visible to other readers.
struct Demoted;

impl ReplicationGate for Demoted {
    fn admit(&self) -> Result<(), String> {
        Ok(())
    }
    fn wait_replicated(&self, _ts: u64) -> Result<(), String> {
        Err("this node is not the primary".into())
    }
    fn visible_ts(&self) -> u64 {
        0
    }
    fn wait_state_replicated(&self, _ts: u64) -> Result<(), String> {
        Err("this node is not the primary".into())
    }
}

/// A refusal that cannot be confirmed is a retryable failure, never a conflict.
#[test]
fn a_refusal_on_a_demoted_node_is_retryable_not_a_conflict() {
    let vfs = SimVfs::new(24);
    let (mut c, d) = config("demoted");
    c.gate = Some(Arc::new(Demoted));
    // What the standby does not hold is not visible to readers.
    let mut state = loaded(&vfs, "state");
    state.set_visible_limit(Some(0));
    let m = Memory::open_with_state(c, tree(&vfs, "durable"), tree(&vfs, "session"), Some(state)).unwrap();
    let r = answer("demoted", move || {
        let put = Put { tenant_visible: true, index: Some(vec![]), expected_version: Some(5), ..Default::default() };
        m.state.put("t", "p", &["docs".to_string()], "k", json!({"v": 1}), &put)
    });
    assert!(matches!(r, Err(StateError::Unavailable(_))), "{r:?}");
    let _ = std::fs::remove_dir_all(&d);
}
