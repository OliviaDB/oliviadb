// SPDX-License-Identifier: Apache-2.0
//! A reader does not see a write of the agent-state store (and so of the native aggregates,
//! which live in the same tree) before a sync covers it (issue 297): the tree is opened without
//! `sync`, a commit is in memory as soon as it is appended, and the group commit that makes it
//! durable follows. The log's sync is held here, so that "appended, not yet durable" lasts as
//! long as the test needs; the expected values follow from that state (the write is not
//! durable, so no reader may have seen it) and from the acknowledgement (it is, so every reader sees it).

use oliviadb_core::clock::ManualClock;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::{Syncer, VFile, Vfs};
use oliviadb_core::{Db, Options, Result};
use oliviadb_memory::state::Put;
use oliviadb_memory::*;
use serde_json::json;
use std::sync::{Arc, Condvar, Mutex};

/// While `held`, every sync of a file of the tree waits.
#[derive(Default)]
struct Hold {
    held: Mutex<bool>,
    changed: Condvar,
}

impl Hold {
    fn set(&self, on: bool) {
        *self.held.lock().unwrap() = on;
        self.changed.notify_all();
    }

    fn wait(&self) {
        let mut h = self.held.lock().unwrap();
        while *h {
            h = self.changed.wait(h).unwrap();
        }
    }
}

struct SlowFile {
    inner: Box<dyn VFile>,
    hold: Arc<Hold>,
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
        self.hold.wait();
        self.inner.sync()
    }
    fn syncer(&self) -> Option<Syncer> {
        // The simulated file has no handle of its own: this one only waits (the file is not
        // a real disk, there is nothing to make durable), so that a sync is taken outside the
        // tree's lock as on a real file.
        let hold = self.hold.clone();
        Some(Box::new(move || {
            hold.wait();
            Ok(())
        }))
    }
    fn truncate(&mut self, len: u64) -> Result<()> {
        self.inner.truncate(len)
    }
}

struct SlowVfs {
    inner: Arc<dyn Vfs>,
    hold: Arc<Hold>,
}

impl Vfs for SlowVfs {
    fn create(&self, path: &str) -> Result<Box<dyn VFile>> {
        Ok(Box::new(SlowFile { inner: self.inner.create(path)?, hold: self.hold.clone() }))
    }
    fn open(&self, path: &str) -> Result<Box<dyn VFile>> {
        Ok(Box::new(SlowFile { inner: self.inner.open(path)?, hold: self.hold.clone() }))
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

fn store(name: &str, hold: &Arc<Hold>) -> Memory {
    let d = std::env::temp_dir().join(format!("oliviadb-durable-reads-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let plain: Arc<dyn Vfs> = SimVfs::new(5);
    let slow: Arc<dyn Vfs> = Arc::new(SlowVfs { inner: SimVfs::new(6), hold: hold.clone() });
    let clock = Arc::new(ManualClock::new(1_700_000_000_000));
    let opts = Options { sync: false, ..Options::point_reads() };
    let durable = Db::open(plain.clone(), "durable", opts.clone(), clock.clone()).unwrap();
    let session = Db::open(plain, "session", opts.clone(), clock.clone()).unwrap();
    let state = Db::open(slow, "state", opts, clock.clone()).unwrap();
    let mut c = Config::new(&d, oliviadb_testkit::key("master-9"));
    c.clock = clock;
    Memory::open_with_state(c, durable, session, Some(state)).unwrap()
}

/// Wait until the tree holds a commit newer than `than`: the write has committed and waits for its sync.
fn committed_after(m: &Memory, than: u64) -> u64 {
    loop {
        let t = m.state.with_tree(|db| db.last_ts());
        if t > than {
            return t;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

#[test]
fn a_write_is_not_seen_before_it_is_durable_and_is_seen_once_it_is() {
    let hold = Arc::new(Hold::default());
    let m = Arc::new(store("state", &hold));
    let put = Put { tenant_visible: true, ..Default::default() };
    // One write that is durable: the baseline every reader sees.
    m.state.put("t", "p", &ns(&["docs"]), "old", json!({"v": 0}), &put).unwrap();
    let before = m.state.with_tree(|db| db.last_ts());
    hold.set(true);
    let w = {
        let m = m.clone();
        let put = put.clone();
        std::thread::spawn(move || m.state.put("t", "p", &ns(&["docs"]), "new", json!({"v": 1}), &put))
    };
    let at = committed_after(&m, before);
    // Committed in the tree, not durable: another principal of the tenant does not see it, a
    // read of the native data does not read at its version, the older write is still there.
    assert!(m.state.get("t", "q", &ns(&["docs"]), "new").unwrap().is_none(), "a reader saw a write that is not durable");
    assert!(m.state.get("t", "p", &ns(&["docs"]), "new").unwrap().is_none(), "even its writer's own read waits for the acknowledgement");
    assert_eq!(m.state.get("t", "q", &ns(&["docs"]), "old").unwrap().unwrap().value, json!({"v": 0}));
    assert!(m.state.native_read(|_, ts| ts) < at, "the native read is at a version that is not durable");
    let listed = m.state.list("t", "q", &ns(&["docs"]), None, 10, false).unwrap();
    assert_eq!(listed.len(), 1, "a listing shows only what is durable");
    // The sync completes: acknowledged, and visible to everyone.
    hold.set(false);
    w.join().unwrap().unwrap();
    assert_eq!(m.state.get("t", "q", &ns(&["docs"]), "new").unwrap().unwrap().value, json!({"v": 1}));
    assert!(m.state.native_read(|_, ts| ts) >= at);
    assert_eq!(m.state.list("t", "q", &ns(&["docs"]), None, 10, false).unwrap().len(), 2);
}

#[test]
fn a_writer_sees_its_write_after_the_acknowledgement_while_another_write_is_in_flight() {
    // Two writes in flight, the older not durable when the newer is: once the newer is
    // acknowledged (a sync covered both), its writer reads it.
    let hold = Arc::new(Hold::default());
    let m = Arc::new(store("two", &hold));
    let put = Put { tenant_visible: true, ..Default::default() };
    let before = m.state.with_tree(|db| db.last_ts());
    hold.set(true);
    let ws: Vec<_> = ["a", "b"]
        .into_iter()
        .map(|k| {
            let (m, put) = (m.clone(), put.clone());
            std::thread::spawn(move || m.state.put("t", "p", &ns(&["docs"]), k, json!({"k": k}), &put))
        })
        .collect();
    // Both committed: the tree's last version has moved and then stays where it is.
    let mut last = committed_after(&m, before);
    let mut calm = 0;
    while calm < 5 {
        std::thread::sleep(std::time::Duration::from_millis(10));
        let now = m.state.with_tree(|db| db.last_ts());
        if now == last {
            calm += 1;
        } else {
            last = now;
            calm = 0;
        }
    }
    assert!(m.state.get("t", "q", &ns(&["docs"]), "a").unwrap().is_none());
    assert!(m.state.get("t", "q", &ns(&["docs"]), "b").unwrap().is_none());
    hold.set(false);
    for w in ws {
        w.join().unwrap().unwrap();
    }
    for k in ["a", "b"] {
        assert_eq!(m.state.get("t", "p", &ns(&["docs"]), k).unwrap().unwrap().value, json!({"k": k}));
    }
}

/// The agent memory's durable tree: an episode another principal could recall is not recalled
/// before its group-commit sync has finished (issue 297). The log of the durable tree is held
/// here; the expected values follow from "committed, not durable, so not seen" and from the
/// acknowledgement (every reader sees it).
#[test]
fn a_remembered_episode_is_not_recalled_before_it_is_durable() {
    let hold = Arc::new(Hold::default());
    let d = std::env::temp_dir().join(format!("oliviadb-durable-reads-memory-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let plain: Arc<dyn Vfs> = SimVfs::new(7);
    let slow: Arc<dyn Vfs> = Arc::new(SlowVfs { inner: SimVfs::new(8), hold: hold.clone() });
    let clock = Arc::new(ManualClock::new(1_700_000_000_000));
    let opts = Options { sync: false, ..Options::point_reads() };
    let durable = Db::open(slow, "durable", opts.clone(), clock.clone()).unwrap();
    let session = Db::open(plain, "session", opts, clock.clone()).unwrap();
    let mut c = Config::new(&d, oliviadb_testkit::key("master-9"));
    c.clock = clock;
    let m = Arc::new(Memory::open_with_trees(c, durable, session).unwrap());
    let remember = |m: &Memory, step: &str, text: &str| {
        m.remember(&Remember {
            tenant: "t".into(),
            principal: "writer".into(),
            thread: "th".into(),
            step_id: step.into(),
            text: text.into(),
            at_ms: None,
            entities: vec![],
            claims: vec![],
            durability: Durability::Durable,
            visibility: Visibility::Tenant,
        })
    };
    let recall = |m: &Memory, text: &str| {
        m.recall_as_with(
            &Recall {
                tenant: "t".into(),
                principal: "reader".into(),
                teams: vec![],
                thread: None,
                query: text.into(),
                budget: 2000,
                min_ts: None,
                known_at: None,
                valid_at: None,
                already: vec![],
                alternatives: false,
            },
            &oliviadb_memory::policy::Policy::allow_all(),
            &Default::default(),
            &RecallOpts { only_matches: true, ..Default::default() },
        )
        .unwrap()
        .items
        .len()
    };
    remember(&m, "s0", "pineapple harvest in March").unwrap();
    assert_eq!(recall(&m, "pineapple"), 1);
    let before = m.with_tree(true, |db| db.last_ts());
    hold.set(true);
    let w = {
        let m = m.clone();
        std::thread::spawn(move || {
            m.remember(&Remember {
                tenant: "t".into(),
                principal: "writer".into(),
                thread: "th".into(),
                step_id: "s1".into(),
                text: "mango harvest in April".into(),
                at_ms: None,
                entities: vec![],
                claims: vec![],
                durability: Durability::Durable,
                visibility: Visibility::Tenant,
            })
        })
    };
    loop {
        if m.with_tree(true, |db| db.last_ts()) > before {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert_eq!(recall(&m, "mango"), 0, "a recall returned an episode whose commit is not durable");
    assert_eq!(recall(&m, "pineapple"), 1, "the durable one is still there");
    hold.set(false);
    w.join().unwrap().unwrap();
    assert_eq!(recall(&m, "mango"), 1, "visible once acknowledged");
    let _ = std::fs::remove_dir_all(&d);
}
