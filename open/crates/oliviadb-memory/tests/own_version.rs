// SPDX-License-Identifier: Apache-2.0
//! The version a write waits for, and reports when the standby does not confirm it
//! (`Unconfirmed`, docs/ha.md "Outcome unknown"), is that write's own, also when another
//! write of the tree commits before the first has begun to wait.

use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_core::{Db, Options};
use oliviadb_memory::state::{Put, StateError};
use oliviadb_memory::text::{Embedder, HashEmbedder};
use oliviadb_memory::*;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock, Weak};

/// Confirms the state tree up to `limit`, no further.
struct UpTo {
    limit: AtomicU64,
}

impl ReplicationGate for UpTo {
    fn admit(&self) -> Result<(), String> {
        Ok(())
    }
    fn wait_replicated(&self, _: u64) -> Result<(), String> {
        Ok(())
    }
    fn visible_ts(&self) -> u64 {
        u64::MAX
    }
    fn wait_state_replicated(&self, ts: u64) -> Result<(), String> {
        if ts <= self.limit.load(Ordering::SeqCst) { Ok(()) } else { Err(format!("the standby does not hold {ts}")) }
    }
}

thread_local! {
    static FIRST_WRITER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Lets the test act inside the first writer's put: a put asks for the model's name once
/// before its commit and once after it, before it waits.
struct Between {
    inner: HashEmbedder,
    asked: AtomicUsize,
    mem: OnceLock<Weak<Memory>>,
    gate: Arc<UpTo>,
    second: std::sync::Mutex<Option<Result<u64, StateError>>>,
}

impl Embedder for Between {
    fn embed(&self, s: &str) -> Vec<f32> {
        self.inner.embed(s)
    }
    fn model_id(&self) -> &str {
        if FIRST_WRITER.get() && self.asked.fetch_add(1, Ordering::SeqCst) == 1 {
            let m = self.mem.get().unwrap().upgrade().unwrap();
            let first = m.state.native_read(|db, _| db.last_ts());
            // From here the standby holds the first write and nothing after it.
            self.gate.limit.store(first, Ordering::SeqCst);
            let second = std::thread::spawn(move || m.state.put("t", "p", &["docs".to_string()], "second", serde_json::json!({"text": "b"}), &Put::default()));
            *self.second.lock().unwrap() = Some(second.join().unwrap());
        }
        "test-between"
    }
    fn dims(&self) -> usize {
        64
    }
}

#[test]
fn a_write_waits_for_its_own_version() {
    let d = std::env::temp_dir().join(format!("oliviadb-mem-own-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let gate = Arc::new(UpTo { limit: AtomicU64::new(u64::MAX) });
    let embedder = Arc::new(Between {
        inner: HashEmbedder { dims: 64 },
        asked: AtomicUsize::new(0),
        mem: OnceLock::new(),
        gate: gate.clone(),
        second: Default::default(),
    });
    let mut c = Config::new(&d, oliviadb_testkit::key("master-7"));
    c.gate = Some(gate.clone());
    c.embedder = embedder.clone();
    let v: Arc<dyn Vfs> = SimVfs::new(5);
    let clock = c.clock.clone();
    let tree = |name: &str| Db::open(v.clone(), name, Options::default(), clock.clone()).unwrap();
    let m = Arc::new(Memory::open_with_state(c, tree("durable"), tree("session"), Some(tree("state"))).unwrap());
    embedder.mem.set(Arc::downgrade(&m)).ok().unwrap();
    FIRST_WRITER.set(true);
    let first = m.state.put("t", "p", &["docs".to_string()], "first", serde_json::json!({"text": "a"}), &Put::default());
    FIRST_WRITER.set(false);
    // The second write was not confirmed, and reports its own version.
    let second = embedder.second.lock().unwrap().take().expect("the second write ran inside the first");
    let Err(StateError::Unconfirmed { version: v, .. }) = second else { panic!("second: {second:?}") };
    assert!(v > gate.limit.load(Ordering::SeqCst));
    // The first is held by the standby: it is acknowledged.
    assert!(first.is_ok(), "first: {first:?}");
}
