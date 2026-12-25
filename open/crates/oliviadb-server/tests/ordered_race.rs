// SPDX-License-Identifier: Apache-2.0
//! spec/schema.md 4.5: an online build must include every committed write.
mod common;
use common::T;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::{Db, Options};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::native::build::BUILD_HOOK;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

const BASE: &str = r#"schema shop version 1
aggregate Customer {
 key id: string(12)
 1 name: string(20)
}
profile p for service "svc" {
 get Customer/{id}
 insert Customer
 update Customer/{id}
 delete Customer/{id}
}
"#;

fn indexed() -> String {
    // For the measurement: a unique index over values that are distinct (the key).
    let decl = if std::env::var_os("OLIVIADB_TEST_INDEX_UNIQUE").is_some() { "(id) unique" } else { "(name)" };
    BASE.replace("version 1", "version 2")
        .replace("profile p", &format!("index by_name on Customer{decl}\nprofile p"))
        .replace(" get Customer", " lookup by_name -> Customer\n get Customer")
}

fn put(t: &T, id: &str, name: &str) {
    t.ok("POST", &format!("/v1/aggregates/Customer/{id}"), json!({"fields":{"name":name}}));
}

// Repeat a single plain encoded row at distinct keys: this times construction,
// not a million JSON requests. The writer below uses the ordinary transaction API.
fn seed(dir: &Path, count: usize) {
    let t = T::try_open(dir, BASE).unwrap();
    put(&t, "0", "Ada");
    fill(&t, count);
}

fn fill(t: &T, count: usize) {
    let db = &t.app.core.memory().state;
    let native = t.app.native.as_ref().unwrap();
    let k = native.root_key("t", "Customer/0").unwrap();
    let row = db.native_read(|db, v| db.get(&k, v).unwrap().unwrap());
    for first in (1..count).step_by(2000) {
        let keys: Vec<_> = (first..count.min(first + 2000)).map(|i| native.root_key("t", &format!("Customer/{i}")).unwrap()).collect();
        db.native_transact(Default::default(), |tx| {
            for k in &keys {
                tx.put(k, &row);
            }
            Ok(())
        })
        .unwrap();
    }
}

fn update(t: &T, id: &str, name: &str) {
    t.txn(json!([{"op":"update","path":format!("Customer/{id}"),"fields":{"name":name}}])).unwrap();
}

fn hits(t: &T, name: &str) -> Vec<String> {
    t.ok("GET", &format!("/v1/lookup/by_name?key={name}"), Value::Null)["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["record"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn crash_between_pages() {
    const VAR: &str = "OLIVIADB_TEST_INDEX_CRASH_DIR";
    if let Some(path) = std::env::var_os(VAR) {
        let t = Arc::new(T::try_open(Path::new(&path), &indexed()).unwrap());
        let writer = t.clone();
        *BUILD_HOOK.lock().unwrap() = Some(Box::new(move || {
            update(&writer, "1", "Bob");
            writer.txn(json!([{"op":"delete","path":"Customer/2"}])).unwrap();
            let writer = writer.clone();
            *BUILD_HOOK.lock().unwrap() = Some(Box::new(move || {
                // The first page is durable. Delete and insert behind its cursor,
                // and change a key in the page about to be read.
                update(&writer, "0", "Cal");
                put(&writer, "00", "Cal");
                update(&writer, "999", "Dee");
                use std::io::Write;
                writeln!(std::io::stdout().lock(), "page committed").unwrap();
                // Wait for the parent to kill this process, without any
                // opportunity to run a destructor or close the store.
                std::thread::park_timeout(Duration::from_secs(30));
                panic!("parent did not stop the child");
            }));
        }));
        t.app.native.as_ref().unwrap().maintain().unwrap();
        panic!("the build must have multiple pages")
    }
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path(), 1000);
    use std::io::BufRead;
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "crash_between_pages", "--nocapture"])
        .env(VAR, dir.path())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = std::io::BufReader::new(child.stdout.take().unwrap()).lines();
    assert!(lines.any(|l| l.unwrap().contains("page committed")));
    child.kill().unwrap();
    assert!(!child.wait().unwrap().success());
    let t = T::try_open(dir.path(), &indexed()).unwrap();
    let err = t.run("GET", "/v1/lookup/by_name?key=Ada", Value::Null).unwrap_err();
    assert_eq!(err.status, 503);
    // Only the second page is left: no second write of the first 512 entries.
    let ops = t.app.native.as_ref().unwrap().maintain().unwrap().index_ops;
    assert!((1..512).contains(&ops));
    assert_eq!(hits(&t, "Bob"), ["Customer/1"]);
    assert_eq!(hits(&t, "Cal"), ["Customer/0", "Customer/00"]);
    assert_eq!(hits(&t, "Dee"), ["Customer/999"]);
    assert_eq!(t.ok("GET", "/v1/lookup/by_name?key=Ada&count=true&limit=1000", Value::Null)["count"], 996);
}

/// The check of a store that cannot be proven complete: entries that are right stay,
/// stale ones go, and a kill between two pages loses neither.
#[test]
fn crash_during_the_check() {
    const VAR: &str = "OLIVIADB_TEST_INDEX_CHECK_CRASH_DIR";
    if let Some(path) = std::env::var_os(VAR) {
        let t = Arc::new(T::try_open(Path::new(&path), &indexed()).unwrap());
        let writer = t.clone();
        *BUILD_HOOK.lock().unwrap() = Some(Box::new(move || {
            let writer = writer.clone();
            *BUILD_HOOK.lock().unwrap() = Some(Box::new(move || {
                update(&writer, "0", "Cal");
                use std::io::Write;
                writeln!(std::io::stdout().lock(), "page committed").unwrap();
                std::thread::park_timeout(Duration::from_secs(30));
                panic!("parent did not stop the child");
            }));
        }));
        t.app.native.as_ref().unwrap().maintain().unwrap();
        panic!("the check must have multiple pages")
    }
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path(), 1000);
    let t = T::try_open(dir.path(), &indexed()).unwrap();
    maintain(&t);
    let gone = t.app.native.as_ref().unwrap().root_key("t", "Customer/gone").unwrap();
    t.app
        .core
        .memory()
        .state
        .native_transact(Default::default(), |tx| {
            tx.delete(b"x\0\x06by_name");
            tx.put(b"xt\0\x02by_name\0zz-stale", &gone);
            Ok(())
        })
        .unwrap();
    drop(t);
    use std::io::BufRead;
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "crash_during_the_check", "--nocapture"])
        .env(VAR, dir.path())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = std::io::BufReader::new(child.stdout.take().unwrap()).lines();
    assert!(lines.any(|l| l.unwrap().contains("page committed")));
    child.kill().unwrap();
    assert!(!child.wait().unwrap().success());
    let t = T::try_open(dir.path(), &indexed()).unwrap();
    assert_eq!(t.run("GET", "/v1/lookup/by_name?key=Ada", Value::Null).unwrap_err().status, 503);
    maintain(&t);
    assert_eq!(hits(&t, "Cal"), ["Customer/0"]);
    assert_eq!(t.ok("GET", "/v1/lookup/by_name?key=Ada&count=true&limit=1000", Value::Null)["count"], 999);
    assert_eq!(entries(&t), 1000);
}

fn entries(t: &T) -> usize {
    t.app.core.memory().state.native_read(|db, v| {
        let mut it = db.iter(v);
        it.seek(b"xt\0\x02by_name\0").unwrap();
        let mut n = 0;
        while it.valid() && it.key().starts_with(b"xt\0\x02by_name\0") {
            n += 1;
            it.next().unwrap();
        }
        n
    })
}

fn maintain(t: &T) {
    t.app.native.as_ref().unwrap().maintain().unwrap();
}

#[test]
#[ignore = "manual build measurement: set OLIVIADB_TEST_INDEX_BENCH to a new directory and run seed, build and check separately"]
fn measure() {
    let dir = std::env::var_os("OLIVIADB_TEST_INDEX_BENCH").unwrap();
    let dir = Path::new(&dir);
    let mode = std::env::var("OLIVIADB_TEST_INDEX_MODE").unwrap();
    let count = std::env::var("OLIVIADB_TEST_INDEX_COUNT").map_or(1_000_000, |n| n.parse().unwrap());
    if mode == "seed" {
        assert!(!dir.exists());
        seed(dir, count);
        return;
    }
    if mode == "check" {
        // Force the legacy check. Previous deployments predate the declaration.
        let t = T::try_open(dir, &indexed()).unwrap();
        t.app
            .core
            .memory()
            .state
            .native_transact(Default::default(), |tx| {
                tx.delete(b"x\0\x06by_name");
                Ok(())
            })
            .unwrap();
    } else {
        // "idle": the same writer with no build, the latency to compare with.
        assert!(mode == "build" || mode == "idle");
    }
    let opening = Instant::now();
    let t = Arc::new(T::try_open(dir, &indexed()).unwrap());
    eprintln!("open: {:?}", opening.elapsed());
    if let Ok(pages) = std::env::var("OLIVIADB_TEST_INDEX_GROUP") {
        t.app.native.as_ref().unwrap().build_group_pages.store(pages.parse().unwrap(), Ordering::Relaxed);
    }
    let writer = t.clone();
    let (send, recv) = std::sync::mpsc::channel();
    let thread = std::thread::spawn(move || {
        let mut samples = vec![];
        while recv.recv_timeout(Duration::from_millis(20)).is_err() {
            let start = Instant::now();
            update(&writer, "999999", if samples.len() % 2 == 0 { "Bob" } else { "Eve" });
            samples.push(start.elapsed().as_micros());
        }
        samples
    });
    let start = Instant::now();
    let report = if mode == "idle" {
        std::thread::sleep(Duration::from_secs(10));
        Default::default()
    } else {
        t.app.native.as_ref().unwrap().maintain().unwrap()
    };
    let elapsed = start.elapsed();
    send.send(()).unwrap();
    let mut us = thread.join().unwrap();
    us.sort_unstable();
    eprintln!(
        "{mode} {elapsed:?}, {} index ops, {} writes, us p50={} p95={} p99={} max={}",
        report.index_ops,
        us.len(),
        us[us.len() / 2],
        us[us.len() * 95 / 100],
        us[us.len() * 99 / 100],
        us.last().unwrap()
    );
    if std::env::var_os("OLIVIADB_TEST_INDEX_UNIQUE").is_none() {
        assert_eq!(hits(&t, if us.len() % 2 == 0 { "Eve" } else { "Bob" }), ["Customer/999999"]);
    }
}

/// The server's store on a simulated disk, which loses what was not synced at a crash.
fn open_sim(vfs: &Arc<SimVfs>, dir: &Path, schema: &str) -> T {
    let cfg = Config::new(dir, oliviadb_testkit::key("master-9"));
    let clock = cfg.clock.clone();
    let tree = |name: &str, opts: Options| Db::open(vfs.clone(), name, opts, clock.clone()).unwrap();
    let grouped = Options { sync: false, ..Options::point_reads() };
    let durable = tree("durable", grouped.clone());
    let session = tree("session", grouped.clone());
    let state = tree("state", Options { log_prealloc: oliviadb_core::db::LOG_PREALLOC, ..grouped });
    let mem = Arc::new(Memory::open_with_state(cfg, durable, session, Some(state)).unwrap());
    T::serve(mem, schema).unwrap()
}

/// Power off after every changing disk operation of a build in turn: between page writes,
/// a group's sync, the progress record and the completion record. Whatever survives, the
/// index is never read as whole when it is not, and the build finishes after the restart.
#[test]
fn power_loss_at_any_point_of_a_build() {
    const N: usize = 1800;
    let mut cuts = 0;
    let mut resumed = 0;
    for step in 0.. {
        let dir = tempfile::tempdir().unwrap();
        let vfs = SimVfs::new(100 + step);
        let t = open_sim(&vfs, dir.path(), BASE);
        put(&t, "0", "Ada");
        fill(&t, N);
        drop(t);
        let t = open_sim(&vfs, dir.path(), &indexed());
        // Two pages to a group, so that there are cuts inside one and between two.
        t.app.native.as_ref().unwrap().build_group_pages.store(2, Ordering::Relaxed);
        vfs.power_off_after(Some(step));
        let finished = t.app.native.as_ref().unwrap().maintain().is_ok();
        drop(t);
        vfs.crash();
        let t = open_sim(&vfs, dir.path(), &indexed());
        let all = "/v1/lookup/by_name?key=Ada&limit=1";
        match t.run("GET", all, Value::Null) {
            Ok(_) => assert_eq!(entries(&t), N, "step {step}: read as whole"),
            Err(e) => {
                assert_eq!(e.status, 503, "step {step}: {}", e.detail);
                assert!(!finished, "step {step}: a build reported done must survive");
                resumed += usize::from(maintain_ops(&t) < N);
            }
        }
        maintain(&t);
        t.ok("GET", all, Value::Null);
        assert_eq!(entries(&t), N, "step {step}");
        if finished {
            break;
        }
        cuts += 1;
    }
    assert!(cuts > 8 && resumed > 0, "{cuts} cuts, {resumed} resumed from a synced group");
}

fn maintain_ops(t: &T) -> usize {
    t.app.native.as_ref().unwrap().maintain().unwrap().index_ops
}
