// SPDX-License-Identifier: Apache-2.0
//! Native aggregate refusals decided on committed-but-not-yet-durable data (`exists` 409,
//! `unique-index` 409, `if_version` 412, `If-Match` 412, `where` 412, `after` 412) must wait
//! until the conflicting commit is readable (without holding the tree lock), and a failed flush
//! must surface as 503 unavailable, never 409/412 for a write that may not survive.
//!
//! Expected values come from the durability and monotonic-read contract: once a 409/412 refusal
//! is returned, an immediate read sees the state that caused the refusal.

use oliviadb_core::clock::ManualClock;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::{Syncer, VFile, Vfs};
use oliviadb_core::{Db, Error as CoreError, Options, Result};
use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{AuthConfig, Caller};
use oliviadb_server::native::Cond;
use oliviadb_server::{AccessProfiles, App, MemoryOnly, Problem};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::Duration;

const SCHEMA: &str = r#"schema durable_conflicts version 1
aggregate Account {
  key id: string(4)
  1 balance: decimal(9,2)
  2 status: enum { open = "O", closed = "C" }
  3 code: string(8)
}
index account_by_code on Account(code) unique
profile teller for service "svc" {
  get Account/{id}
  insert Account
  update Account/{id}
  delete Account/{id}
}
"#;

#[derive(Default)]
struct SyncGate {
    held: Mutex<bool>,
    changed: Condvar,
    fail: AtomicBool,
}

impl SyncGate {
    fn hold(&self, on: bool) {
        *self.held.lock().unwrap() = on;
        self.changed.notify_all();
    }

    fn wait_and_check(&self) -> Result<()> {
        let mut h = self.held.lock().unwrap();
        while *h {
            h = self.changed.wait(h).unwrap();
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

struct Env {
    app: Arc<App>,
    caller: Caller,
    gate: Arc<SyncGate>,
    dir: std::path::PathBuf,
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Env {
    fn new(name: &str) -> Env {
        let gate = Arc::new(SyncGate::default());
        let dir = std::env::temp_dir().join(format!("oliviadb-native-durable-conflicts-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let plain: Arc<dyn Vfs> = SimVfs::new(21);
        let slow: Arc<dyn Vfs> = Arc::new(SlowVfs { inner: SimVfs::new(22), gate: gate.clone() });
        let clock = Arc::new(ManualClock::new(1_700_000_000_000));
        let opts = Options { sync: false, ..Options::point_reads() };
        let durable = Db::open(plain.clone(), "durable", opts.clone(), clock.clone()).unwrap();
        let session = Db::open(plain, "session", opts.clone(), clock.clone()).unwrap();
        let state = Db::open(slow, "state", opts, clock.clone()).unwrap();
        let mut c = Config::new(&dir, oliviadb_testkit::key("master-9"));
        c.clock = clock;
        let mem = Arc::new(Memory::open_with_state(c, durable, session, Some(state)).unwrap());
        let app = Arc::new(
            App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly))
                .with_profiles(AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap())
                .with_native_data()
                .unwrap(),
        );
        let caller = Caller {
            key_id: None,
            identity: Identity { tenant: "t".into(), principal: "svc".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
            user: None,
            attrs: HashMap::new(),
            method: "api-key",
        };
        Env { app, caller, gate, dir }
    }

    fn run(&self, method: &str, path: &str, body: Value) -> std::result::Result<Value, Problem> {
        self.run_cond(method, path, body, None)
    }

    fn run_cond(&self, method: &str, path: &str, body: Value, cond: Option<Cond>) -> std::result::Result<Value, Problem> {
        let q = BTreeMap::new();
        let b = if body.is_null() { String::new() } else { body.to_string() };
        oliviadb_server::native::handle_cond(&self.app, &self.caller, method, path, &q, b.as_bytes(), cond).unwrap().map(|(_, reply)| match reply {
            oliviadb_server::native::Reply::Json(v) => v,
            oliviadb_server::native::Reply::Raw(bytes) => serde_json::from_slice(&bytes).unwrap(),
        })
    }

    fn run_raw(&self, method: &str, path: &str) -> Vec<u8> {
        let q = BTreeMap::new();
        match oliviadb_server::native::handle_cond(&self.app, &self.caller, method, path, &q, b"", None).unwrap().unwrap().1 {
            oliviadb_server::native::Reply::Raw(bytes) => bytes,
            oliviadb_server::native::Reply::Json(v) => v.to_string().into_bytes(),
        }
    }

    fn last_ts(&self) -> u64 {
        self.app.core.memory().state.with_tree(|db| db.last_ts())
    }

    fn wait_committed_after(&self, than: u64) -> u64 {
        loop {
            let t = self.last_ts();
            if t > than {
                return t;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

fn check_waits_until_readable(
    name: &str,
    setup: impl FnOnce(&Env),
    writer1: impl FnOnce(&Env) -> std::result::Result<Value, Problem> + Send + 'static,
    writer2: impl FnOnce(&Env) -> std::result::Result<Value, Problem> + Send + 'static,
    expected_status: u16,
    verify_readable: impl FnOnce(&Env),
) {
    let env = Arc::new(Env::new(name));
    setup(&env);
    let before = env.last_ts();

    env.gate.hold(true);
    let e1 = env.clone();
    let h1 = std::thread::spawn(move || writer1(&e1));
    env.wait_committed_after(before);

    let (tx, rx) = mpsc::channel();
    let e2 = env.clone();
    let h2 = std::thread::spawn(move || {
        let r = writer2(&e2);
        let _ = tx.send(());
        r
    });

    assert!(rx.recv_timeout(Duration::from_millis(80)).is_err(), "{name}: refusal returned before conflicting commit was durable");
    // Tree lock must not be held while waiting: a read returns immediately.
    let _ = env.run("GET", "/v1/aggregates/Account/BASE", Value::Null).unwrap();

    env.gate.hold(false);
    h1.join().unwrap().unwrap();
    let err = h2.join().unwrap().unwrap_err();
    assert_eq!(err.status, expected_status, "{name}: expected {expected_status}, got {err:?}");
    verify_readable(&env);
}

#[test]
fn native_duplicate_key_conflict_waits_until_readable() {
    check_waits_until_readable(
        "dup-key",
        |e| {
            e.run("POST", "/v1/aggregates/Account/BASE", json!({"fields": {"balance": "1.00", "status": "open", "code": "CBASE"}})).unwrap();
        },
        |e| e.run("POST", "/v1/aggregates/Account/A1", json!({"fields": {"balance": "10.00", "status": "open", "code": "C001"}})),
        |e| e.run("POST", "/v1/aggregates/Account/A1", json!({"fields": {"balance": "20.00", "status": "open", "code": "C002"}})),
        409,
        |e| {
            let got = e.run("GET", "/v1/aggregates/Account/A1", Value::Null).expect("A1 must be readable right after 409 exists");
            assert_eq!(got["fields"]["balance"], "10.00");
        },
    );
}

#[test]
fn native_unique_index_conflict_waits_until_readable() {
    check_waits_until_readable(
        "uniq-ix",
        |e| {
            e.run("POST", "/v1/aggregates/Account/BASE", json!({"fields": {"balance": "1.00", "status": "open", "code": "CBASE"}})).unwrap();
        },
        |e| e.run("POST", "/v1/aggregates/Account/A1", json!({"fields": {"balance": "10.00", "status": "open", "code": "UNIQ1"}})),
        |e| e.run("POST", "/v1/aggregates/Account/A2", json!({"fields": {"balance": "20.00", "status": "open", "code": "UNIQ1"}})),
        409,
        |e| {
            let got = e.run("GET", "/v1/aggregates/Account/A1", Value::Null).expect("A1 must be readable right after 409 unique-index");
            assert_eq!(got["fields"]["code"], "UNIQ1");
        },
    );
}

#[test]
fn native_if_version_conflict_waits_until_readable() {
    let base_ver = Arc::new(Mutex::new(0u64));
    let bv1 = base_ver.clone();
    let bv2 = base_ver.clone();
    check_waits_until_readable(
        "if-ver",
        move |e| {
            e.run("POST", "/v1/aggregates/Account/BASE", json!({"fields": {"balance": "1.00", "status": "open", "code": "CBASE"}})).unwrap();
            e.run("POST", "/v1/aggregates/Account/A1", json!({"fields": {"balance": "10.00", "status": "open", "code": "C001"}})).unwrap();
            let v_val = e.run("GET", "/v1/aggregates/Account/A1", Value::Null).unwrap()["version"].clone();
            let v = v_val.as_u64().or_else(|| v_val.as_str().and_then(|s| s.parse().ok())).unwrap();
            *bv1.lock().unwrap() = v;
        },
        |e| e.run("PATCH", "/v1/aggregates/Account/A1", json!({"fields": {"balance": "15.00"}})),
        move |e| {
            let v = *bv2.lock().unwrap();
            e.run("POST", "/v1/txn", json!({"ops": [{"op": "update", "path": "Account/A1", "fields": {"balance": "20.00"}, "if_version": v}]}))
        },
        412,
        |e| {
            let got = e.run("GET", "/v1/aggregates/Account/A1", Value::Null).unwrap();
            assert_eq!(got["fields"]["balance"], "15.00");
        },
    );
}

#[test]
fn native_if_match_conflict_waits_until_readable() {
    let etag = Arc::new(Mutex::new(String::new()));
    let et1 = etag.clone();
    let et2 = etag.clone();
    check_waits_until_readable(
        "if-match",
        move |e| {
            e.run("POST", "/v1/aggregates/Account/BASE", json!({"fields": {"balance": "1.00", "status": "open", "code": "CBASE"}})).unwrap();
            e.run("POST", "/v1/aggregates/Account/A1", json!({"fields": {"balance": "10.00", "status": "open", "code": "C001"}})).unwrap();
            let raw = e.run_raw("GET", "/v1/aggregates/Account/A1");
            let tag = oliviadb_server::native::node_etag(&raw).expect("ETag for node read");
            *et1.lock().unwrap() = tag;
        },
        |e| e.run("PATCH", "/v1/aggregates/Account/A1", json!({"fields": {"balance": "15.00"}})),
        move |e| {
            let tag = et2.lock().unwrap().clone();
            e.run_cond("PATCH", "/v1/aggregates/Account/A1", json!({"fields": {"balance": "20.00"}}), Some(Cond::Match(vec![tag])))
        },
        412,
        |e| {
            let got = e.run("GET", "/v1/aggregates/Account/A1", Value::Null).unwrap();
            assert_eq!(got["fields"]["balance"], "15.00");
        },
    );
}

#[test]
fn native_where_and_after_conflicts_wait_until_readable() {
    // where: writer 1 closes the account; writer 2 requires status == "open".
    check_waits_until_readable(
        "where",
        |e| {
            e.run("POST", "/v1/aggregates/Account/BASE", json!({"fields": {"balance": "1.00", "status": "open", "code": "CBASE"}})).unwrap();
            e.run("POST", "/v1/aggregates/Account/A1", json!({"fields": {"balance": "10.00", "status": "open", "code": "C001"}})).unwrap();
        },
        |e| e.run("PATCH", "/v1/aggregates/Account/A1", json!({"fields": {"status": "closed"}})),
        |e| e.run("POST", "/v1/txn", json!({"ops": [{"op": "update", "path": "Account/A1", "add": {"balance": "-1.00"}, "where": {"status": "open"}}]})),
        412,
        |e| {
            let got = e.run("GET", "/v1/aggregates/Account/A1", Value::Null).unwrap();
            assert_eq!(got["fields"]["status"], "closed");
        },
    );

    // after: writer 1 debits 9.00 (leaving 1.00); writer 2 debits 5.00 with after balance >= 0.00.
    check_waits_until_readable(
        "after",
        |e| {
            e.run("POST", "/v1/aggregates/Account/BASE", json!({"fields": {"balance": "1.00", "status": "open", "code": "CBASE"}})).unwrap();
            e.run("POST", "/v1/aggregates/Account/A1", json!({"fields": {"balance": "10.00", "status": "open", "code": "C001"}})).unwrap();
        },
        |e| e.run("POST", "/v1/txn", json!({"ops": [{"op": "update", "path": "Account/A1", "add": {"balance": "-9.00"}}]})),
        |e| {
            e.run(
                "POST",
                "/v1/txn",
                json!({"ops": [{"op": "update", "path": "Account/A1", "add": {"balance": "-5.00"}, "after": {"balance": {"ge": "0.00"}}}]}),
            )
        },
        412,
        |e| {
            let got = e.run("GET", "/v1/aggregates/Account/A1", Value::Null).unwrap();
            assert_eq!(got["fields"]["balance"], "1.00");
        },
    );
}

#[test]
fn native_conflict_returns_failed_write_error_when_flush_fails() {
    let env = Arc::new(Env::new("fail"));
    env.run("POST", "/v1/aggregates/Account/BASE", json!({"fields": {"balance": "1.00", "status": "open", "code": "CBASE"}})).unwrap();
    let before = env.last_ts();

    env.gate.hold(true);
    let e1 = env.clone();
    let h1 = std::thread::spawn(move || e1.run("POST", "/v1/aggregates/Account/A1", json!({"fields": {"balance": "10.00", "status": "open", "code": "C001"}})));
    env.wait_committed_after(before);

    let (tx, rx) = mpsc::channel();
    let e2 = env.clone();
    let h2 = std::thread::spawn(move || {
        let r = e2.run("POST", "/v1/aggregates/Account/A1", json!({"fields": {"balance": "20.00", "status": "open", "code": "C002"}}));
        let _ = tx.send(());
        r
    });
    assert!(rx.recv_timeout(Duration::from_millis(80)).is_err(), "409 returned before flush finished");

    env.gate.fail.store(true, Ordering::SeqCst);
    env.gate.hold(false);
    let e1_err = h1.join().unwrap().unwrap_err();
    assert_eq!(e1_err.status, 504, "writer 1 expected 504 outcome-unknown, got {e1_err:?}");
    let e2_err = h2.join().unwrap().unwrap_err();
    assert_eq!(e2_err.status, 503, "failed flush must give 503 unavailable, never 409 conflict: {e2_err:?}");
}
