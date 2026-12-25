// SPDX-License-Identifier: Apache-2.0
//! Idempotency keys found reliably (OliviaDB/oliviadb#322, spec/schema.md 6.4): a replay only of
//! durable writes, the single-node writes, asking for a key (and `in-progress` while it runs),
//! requests that name nodes by type, a server backup, subject erasure and the removal of expired
//! records. Expected values follow from the contract: a balance changes once, an erased value is
//! gone.

mod common;

use common::{SCHEMA, T};
use oliviadb_core::clock::SystemClock;
use oliviadb_core::vfs::OsVfs;
use oliviadb_core::{Db, Options};
use oliviadb_memory::crypto::KeyStore;
use oliviadb_memory::{Config, Memory, ReplicationGate};
use oliviadb_server::native::store::{Body, ReadBody, Store};
use oliviadb_server::{AccessProfiles, App, MemoryOnly, Problem};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

fn schema(keep: &str) -> String {
    SCHEMA.replace("profile teller for service \"svc\" {", &format!("profile teller for service \"svc\" {{\n  idempotency keep {keep}"))
}

fn keyed(name: &str) -> T {
    T::with_schema(name, &schema("7d"))
}

fn add(key: &str, amount: &str) -> Value {
    json!({"idempotency_key": key, "ops": [{"op": "update", "path": "Account/A1", "add": {"balance": amount}}]})
}

fn lookup(t: &T, key: &str) -> Result<Value, Problem> {
    t.run("POST", "/v1/txn", json!({"idempotency_key": key, "lookup": true}))
}

fn balance(t: &T) -> String {
    t.ok("GET", "/v1/aggregates/Account/A1", Value::Null)["fields"]["balance"].as_str().unwrap().to_string()
}

#[test]
fn asking_for_a_key_answers_the_stored_result_or_not_found() {
    let t = keyed("i322-lookup");
    t.account("A1");
    let e = lookup(&t, "k").unwrap_err();
    assert_eq!((e.status, e.kind), (404, "not-found"), "{}", e.detail);
    let first = t.ok("POST", "/v1/txn", add("k", "5.00"));
    let found = lookup(&t, "k").unwrap();
    assert_eq!(found["replayed"], true, "{found}");
    assert_eq!(found["results"], first["results"]);
    assert_eq!(found["version"], first["version"]);
    assert_eq!(balance(&t), "5.00");
    // A lookup takes no operations.
    let mut both = add("k", "5.00");
    both["lookup"] = json!(true);
    assert_eq!(t.run("POST", "/v1/txn", both).unwrap_err().status, 422);
}

#[test]
fn a_single_node_write_takes_the_key() {
    let t = keyed("i322-single");
    t.account("A1");
    let body = json!({"add": {"balance": "2.00"}});
    let first = t.ok("PATCH", "/v1/aggregates/Account/A1?idempotency-key=p", body.clone());
    assert_eq!(first["replayed"], false, "{first}");
    let again = t.ok("PATCH", "/v1/aggregates/Account/A1?idempotency-key=p", body);
    assert_eq!(again["replayed"], true, "{again}");
    assert_eq!(again["values"], first["values"]);
    assert_eq!(balance(&t), "2.00");
    let new = json!({"fields": {"balance": "0.00", "next_seq": 0, "status": "open", "owner": "x", "peer": ""}});
    assert_eq!(t.ok("POST", "/v1/aggregates/Account/A2?idempotency-key=c", new.clone())["replayed"], false);
    // Without the key this insert would be 409 exists.
    assert_eq!(t.ok("POST", "/v1/aggregates/Account/A2?idempotency-key=c", new)["replayed"], true);
}

#[test]
fn a_request_that_named_a_node_by_type_replays_after_it_deleted_the_node() {
    let s = schema("7d").replace("  insert Account\n", "  insert Account\n  delete Account/{id}/Entry/{seq}\n");
    let t = T::with_schema("i322-gap", &s);
    t.account("A1");
    t.ok("POST", "/v1/aggregates/Account/A1/Entry/1", json!({"fields": {"amount": "1.00", "tag": "a"}}));
    let body = json!({"idempotency_key": "d", "ops": [{"op": "delete", "path": "Account/A1/**/Entry/1"}]});
    let first = t.ok("POST", "/v1/txn", body.clone());
    let again = t.ok("POST", "/v1/txn", body);
    assert_eq!(again["replayed"], true, "{again}");
    assert_eq!(again["results"], first["results"]);
}

#[test]
fn concurrent_requests_with_one_key_apply_once() {
    let t = keyed("i322-concurrent");
    t.account("A1");
    let answers: Vec<Value> = std::thread::scope(|s| {
        let h: Vec<_> = (0..8).map(|_| s.spawn(|| t.ok("POST", "/v1/txn", add("k", "1.00")))).collect();
        h.into_iter().map(|h| h.join().unwrap()).collect()
    });
    assert_eq!(answers.iter().filter(|a| a["replayed"] == false).count(), 1, "{answers:?}");
    assert_eq!(balance(&t), "1.00");
}

/// A standby that confirms only while `confirm`.
struct Standby(AtomicBool);
impl ReplicationGate for Standby {
    fn admit(&self) -> Result<(), String> {
        Ok(())
    }
    fn wait_replicated(&self, _: u64) -> Result<(), String> {
        self.wait_state_replicated(0)
    }
    fn visible_ts(&self) -> u64 {
        u64::MAX
    }
    fn wait_state_replicated(&self, _: u64) -> Result<(), String> {
        if self.0.load(Ordering::SeqCst) { Ok(()) } else { Err("standby did not confirm".into()) }
    }
}

/// An application over a server's data directory (`memory/{durable,session,state}`, keys and
/// master key); with a gate, its trees are opened as a replica node opens them.
fn app_over(dir: &std::path::Path, gate: Option<Arc<dyn ReplicationGate>>, schema: &str) -> App {
    std::fs::create_dir_all(dir).unwrap();
    let master = KeyStore::master_from_file(&dir.join("master.key")).unwrap();
    let mut c = Config::new(dir.join("memory"), master);
    let mem = match gate {
        None => Memory::open(c),
        Some(gate) => {
            // A first open writes the format mark of a new directory.
            let master = KeyStore::master_from_file(&dir.join("master.key")).unwrap();
            drop(Memory::open(Config::new(dir.join("memory"), master)).unwrap());
            c.gate = Some(gate);
            let tree = |n: &str| {
                let path = dir.join("memory").join(n);
                std::fs::create_dir_all(&path).unwrap();
                Db::open(OsVfs::arc(), path.to_str().unwrap(), Options::default(), Arc::new(SystemClock)).unwrap()
            };
            Memory::open_with_state(c, tree("durable"), tree("session"), Some(tree("state")))
        }
    };
    let mem = Arc::new(mem.unwrap());
    App::new(oliviadb_mcp::Core::new(mem), oliviadb_server::auth::AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly))
        .with_profiles(AccessProfiles::new(oliviadb_schema::load(schema).unwrap(), false).unwrap())
        .with_native_data()
        .unwrap()
}

fn dir(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("oliviadb-i322-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

#[test]
fn a_replay_is_not_answered_before_the_writes_are_confirmed() {
    let gate = Arc::new(Standby(AtomicBool::new(true)));
    let t = T { app: app_over(&dir("unconfirmed"), Some(gate.clone()), &schema("7d")), caller: keyed("i322-caller").caller };
    t.account("A1");
    gate.0.store(false, Ordering::SeqCst);
    assert_eq!(t.run("POST", "/v1/txn", add("k", "1.00")).unwrap_err().kind, "outcome-unknown");
    let e = t.run("POST", "/v1/txn", add("k", "1.00")).unwrap_err();
    assert_eq!((e.status, e.kind), (504, "outcome-unknown"), "{}", e.detail);
    assert_eq!(lookup(&t, "k").unwrap_err().kind, "outcome-unknown");
    gate.0.store(true, Ordering::SeqCst);
    assert_eq!(t.ok("POST", "/v1/txn", add("k", "1.00"))["replayed"], true);
    assert_eq!(balance(&t), "1.00");
}

#[test]
fn a_server_backup_keeps_the_key_with_its_writes() {
    let d = dir("backup");
    let caller = keyed("i322-backup-caller").caller;
    let t = T { app: app_over(&d.join("data"), None, &schema("7d")), caller: caller.clone() };
    t.account("A1");
    let first = t.ok("POST", "/v1/txn", add("k", "1.00"));
    drop(t);
    // A restart, then a backup of the stopped server, restored beside it.
    let t = T { app: app_over(&d.join("data"), None, &schema("7d")), caller: caller.clone() };
    assert_eq!(lookup(&t, "k").unwrap()["results"], first["results"]);
    drop(t);
    oliviadb_ops::backup::backup_server(&d.join("data"), &d.join("backup")).unwrap();
    oliviadb_ops::backup::restore_server(&d.join("backup"), &d.join("restored"), None).unwrap();
    let t = T { app: app_over(&d.join("restored"), None, &schema("7d")), caller };
    assert_eq!(t.ok("POST", "/v1/txn", add("k", "1.00"))["replayed"], true);
    assert_eq!(balance(&t), "1.00");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn maintenance_removes_expired_records_only() {
    let t = T::with_schema("i322-sweep", &schema("1s"));
    t.account("A1");
    t.ok("POST", "/v1/txn", add("short", "1.00"));
    let n = t.app.native.clone().unwrap();
    let t0 = std::time::Instant::now();
    loop {
        if n.maintain().unwrap().idempotency_removed == 1 {
            break;
        }
        assert!(t0.elapsed().as_secs() < 60, "the expired record stays");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert_eq!(n.maintain().unwrap().idempotency_removed, 0);
    let kept = keyed("i322-sweep-kept");
    kept.account("A1");
    kept.ok("POST", "/v1/txn", add("long", "1.00"));
    assert_eq!(kept.app.native.as_ref().unwrap().maintain().unwrap().idempotency_removed, 0);
    assert!(lookup(&kept, "long").is_ok());
}

/// The server's own store, whose next transaction waits before it starts while `hold` is set.
struct Held {
    mem: Arc<Memory>,
    hold: AtomicBool,
    entered: std::sync::Barrier,
    release: std::sync::Barrier,
}

impl Store for Held {
    fn confirm(&self) -> Result<(), Problem> {
        Store::confirm(&self.mem.state)
    }
    fn read(&self, body: &mut ReadBody<'_>) -> Result<(), Problem> {
        Store::read(&self.mem.state, body)
    }
    fn transact(&self, body: &mut Body<'_>) -> Result<oliviadb_core::otx::TxReport, Problem> {
        if self.hold.swap(false, Ordering::SeqCst) {
            self.entered.wait();
            self.release.wait();
        }
        Store::transact(&self.mem.state, body)
    }
}

#[test]
fn a_key_is_in_progress_not_unknown_while_its_request_runs() {
    let mem = Arc::new(Memory::open(Config::new(dir("running"), oliviadb_testkit::key("master-9"))).unwrap());
    let store = Arc::new(Held { mem: mem.clone(), hold: AtomicBool::new(false), entered: std::sync::Barrier::new(2), release: std::sync::Barrier::new(2) });
    let app = App::new(oliviadb_mcp::Core::new(mem), oliviadb_server::auth::AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly))
        .with_profiles(AccessProfiles::new(oliviadb_schema::load(&schema("7d")).unwrap(), false).unwrap())
        .with_native_store(store.clone())
        .unwrap();
    let t = T { app, caller: keyed("i322-running-caller").caller };
    t.account("A1");
    store.hold.store(true, Ordering::SeqCst);
    std::thread::scope(|s| {
        let first = s.spawn(|| t.ok("POST", "/v1/txn", add("k", "1.00")));
        store.entered.wait();
        let e = lookup(&t, "k");
        store.release.wait();
        first.join().unwrap();
        let e = e.unwrap_err();
        assert_eq!((e.status, e.kind, e.retryable), (409, "in-progress", true), "{}", e.detail);
    });
    assert_eq!(lookup(&t, "k").unwrap()["replayed"], true);
}
