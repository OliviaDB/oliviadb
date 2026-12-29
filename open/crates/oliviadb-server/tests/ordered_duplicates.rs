// SPDX-License-Identifier: Apache-2.0
//! spec/schema.md 4.5: an upgrade check of a unique index that already has two records
//! with one value takes no lookup away. A newly declared unique index stays strict
//! (`ordered_build.rs`).
mod common;
use common::T;
use oliviadb_server::native::build::BUILD_HOOK;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

/// `BUILD_HOOK` is one for the process: one test at a time.
fn alone() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    let guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    *BUILD_HOOK.lock().unwrap_or_else(|e| e.into_inner()) = None;
    guard
}

const BASE: &str = r#"schema shop version 1
aggregate Customer {
 key id: string(12)
 1 name: string(20)
 2 email: string(30) optional
}
profile p for service "svc" {
 get Customer/{id}
 insert Customer
 update Customer/{id}
 delete Customer/{id}
}
"#;

fn indexed() -> String {
    BASE.replace("version 1", "version 2")
        .replace("profile p", "index by_email on Customer(email) unique\nprofile p")
        .replace(" get Customer", " lookup by_email -> Customer\n get Customer")
}

fn put(t: &T, id: &str, email: &str) {
    t.ok("POST", &format!("/v1/aggregates/Customer/{id}"), json!({"fields":{"name":"Ada","email":email}}));
}
fn refused(t: &T, id: &str, email: &str) -> u16 {
    t.run("POST", &format!("/v1/aggregates/Customer/{id}"), json!({"fields":{"name":"Eve","email":email}})).unwrap_err().status
}
fn email(t: &T, id: &str, email: &str) {
    t.txn(json!([{"op":"update","path":format!("Customer/{id}"),"fields":{"email":email}}])).unwrap();
}
fn delete(t: &T, id: &str) {
    t.txn(json!([{"op":"delete","path":format!("Customer/{id}")}])).unwrap();
}
fn hits(t: &T, key: &str) -> Vec<String> {
    t.ok("GET", &format!("/v1/lookup/by_email?key={key}"), Value::Null)["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["record"].as_str().unwrap().strip_prefix("Customer/").unwrap().to_string())
        .collect()
}
fn maintain(t: &T) {
    t.app.native.as_ref().unwrap().maintain().unwrap();
}

fn deployed_key() -> Vec<u8> {
    [oliviadb_memory::state::NATIVE_LAYOUTS, b"deployed"].concat()
}
fn deployed_of(t: &T) -> Vec<u8> {
    t.app.core.memory().state.native_read(|db, v| db.get(&deployed_key(), v).unwrap().unwrap())
}
/// What an earlier release does to a store's deployed record and data: it knows nothing
/// of the completion records.
fn earlier_release(t: &T, put: Option<Vec<u8>>, delete: &[Vec<u8>]) {
    t.app
        .core
        .memory()
        .state
        .native_transact(Default::default(), |tx| {
            if let Some(v) = &put {
                tx.put(&deployed_key(), v);
            }
            for k in delete {
                tx.delete(k);
            }
            Ok(())
        })
        .unwrap();
}
/// A store on which an earlier release recorded the index without building it.
fn unbuilt(dir: &Path, t: T) {
    let d = tempfile::tempdir().unwrap();
    let record = deployed_of(&T::try_open(d.path(), &indexed()).unwrap());
    assert_ne!(dir, d.path());
    earlier_release(&t, Some(record), &[]);
}
/// `dups` values held twice (`aNNN` and `bNNN` hold `dNNN`), and two held once.
fn legacy(dir: &Path, dups: usize) {
    let t = T::try_open(dir, BASE).unwrap();
    for i in 0..dups {
        put(&t, &format!("a{i:03}"), &format!("d{i:03}"));
        put(&t, &format!("b{i:03}"), &format!("d{i:03}"));
    }
    put(&t, "u1", "one");
    put(&t, "u2", "two");
    unbuilt(dir, t);
}

/// The duplicates `check` and `stats` report, and how many they do not list.
fn reported(dir: &Path) -> (Vec<String>, u64) {
    let check = common::admin_get(dir, &indexed(), "/v1/admin/check");
    let stats = common::admin_get(dir, &indexed(), "/v1/admin/stats");
    let ix = &check["index_builds"]["by_email"];
    assert_eq!(ix["duplicates"], stats["index_builds"]["by_email"]["duplicates"], "{stats}");
    let listed: Vec<String> = ix["duplicates"].as_array().map_or_else(Vec::new, |a| a.iter().map(|m| m.as_str().unwrap().to_string()).collect());
    let more = ix["duplicates_not_listed"].as_u64().unwrap_or(0);
    let findings = check["findings"].as_array().map_or(0, |f| f.iter().filter(|f| f["code"] == "index-conflict").count());
    assert_eq!(findings, listed.len() + usize::from(more > 0), "{check}");
    if findings > 0 {
        assert_ne!(check["result"], "ok", "{check}");
    }
    (listed, more)
}

#[test]
fn lookups_stay_with_one_duplicate_and_with_150() {
    let _one = alone();
    for n in [1, 150] {
        let d = tempfile::tempdir().unwrap();
        legacy(d.path(), n);
        let t = T::try_open(d.path(), &indexed()).unwrap();
        maintain(&t);
        for i in 0..n {
            assert_eq!(hits(&t, &format!("d{i:03}")), [format!("a{i:03}")]);
        }
        assert_eq!(hits(&t, "one"), ["u1"]);
        assert!(hits(&t, "nobody").is_empty());
        // New values are checked against the complete index.
        assert_eq!(refused(&t, "c", "d000"), 409);
        assert_eq!(refused(&t, "c", "two"), 409);
        put(&t, "c", "three");
        // The second owner's other fields can be changed.
        t.txn(json!([{"op":"update","path":"Customer/b000","fields":{"name":"Bea","email":"d000"}}])).unwrap();
        assert_eq!(hits(&t, "d000"), ["a000"]);
        drop(t);
        let (listed, more) = reported(d.path());
        assert_eq!((listed.len(), more), (n.min(100), n.saturating_sub(100) as u64));
        assert!(
            listed[0].contains("by_email") && listed[0].contains("Customer/a000") && listed[0].contains("Customer/b000") && !listed[0].contains("d000"),
            "{}",
            listed[0]
        );
    }
}

/// `oliviadb check --server-dir` on the stopped directory lists what `/v1/admin/check` does
/// (OliviaDB/oliviadb#991).
#[test]
fn the_offline_check_lists_the_duplicates_too() {
    let _one = alone();
    let d = tempfile::tempdir().unwrap();
    // A server's data directory: the master key beside the memory directory.
    std::fs::write(d.path().join("master.key"), oliviadb_testkit::key("master-9")).unwrap();
    let dir = d.path().join("memory");
    legacy(&dir, 101);
    let t = T::try_open(&dir, &indexed()).unwrap();
    maintain(&t);
    drop(t);
    let (listed, more) = reported(&dir);
    assert_eq!((listed.len(), more), (100, 1));
    let offline = oliviadb_ops::backup::check_server(d.path(), false).unwrap();
    assert!(offline.problems.is_empty(), "{:?}", offline.problems);
    for m in &listed {
        assert!(offline.warnings.contains(m), "{m}: {:?}", offline.warnings);
    }
    assert!(offline.warnings.iter().any(|w| w.contains("1 more duplicates")), "{:?}", offline.warnings);
    assert_eq!(offline.exit_code(), 1);
    // `--json` uses the same finding code as `GET /v1/admin/check` (`index-conflict`), once per
    // warning (not duplicated under `storage` and `state-too-deep`).
    let j: Value = serde_json::from_str(&offline.to_json().canonical()).unwrap();
    let findings = j["findings"].as_array().unwrap();
    assert_eq!(findings.len(), offline.warnings.len(), "{findings:?}");
    for f in findings {
        assert_eq!(f["severity"], "warning", "{f}");
        assert_eq!(f["code"], "index-conflict", "{f}");
    }
}

#[test]
fn resolved_by_editing_or_deleting_either_owner() {
    let _one = alone();
    let d = tempfile::tempdir().unwrap();
    legacy(d.path(), 5);
    let t = T::try_open(d.path(), &indexed()).unwrap();
    maintain(&t);
    email(&t, "a000", "x0");
    email(&t, "b001", "x1");
    drop(t);
    // Restarted before the pass that sees what the operator did.
    let t = T::try_open(d.path(), &indexed()).unwrap();
    maintain(&t);
    drop(t);
    assert_eq!(reported(d.path()).0.len(), 3);
    let t = T::try_open(d.path(), &indexed()).unwrap();
    delete(&t, "a002");
    delete(&t, "b003");
    maintain(&t);
    for (key, owner) in [("d000", "b000"), ("x0", "a000"), ("d001", "a001"), ("x1", "b001"), ("d002", "b002"), ("d003", "a003"), ("d004", "a004")] {
        assert_eq!(hits(&t, key), [owner], "{key}");
    }
    drop(t);
    let (listed, _) = reported(d.path());
    assert!(listed.len() == 1 && listed[0].contains("Customer/b004"), "{listed:?}");
    let t = T::try_open(d.path(), &indexed()).unwrap();
    delete(&t, "b004");
    maintain(&t);
    drop(t);
    assert_eq!(reported(d.path()), (vec![], 0));
}

#[test]
fn those_beyond_the_hundred_listed_are_found_again() {
    let _one = alone();
    let d = tempfile::tempdir().unwrap();
    legacy(d.path(), 150);
    let t = T::try_open(d.path(), &indexed()).unwrap();
    maintain(&t);
    for i in 0..100 {
        delete(&t, &format!("b{i:03}"));
    }
    maintain(&t);
    assert_eq!(hits(&t, "d120"), ["a120"]);
    assert!(hits(&t, "nobody").is_empty());
    drop(t);
    let (listed, more) = reported(d.path());
    assert_eq!((listed.len(), more), (50, 0));
    let t = T::try_open(d.path(), &indexed()).unwrap();
    for i in 100..150 {
        delete(&t, &format!("a{i:03}"));
    }
    maintain(&t);
    assert_eq!(hits(&t, "d149"), ["b149"]);
    drop(t);
    assert_eq!(reported(d.path()), (vec![], 0));
}

/// The entry of `key`'s owner, as the release before keeps it.
fn entry_of(t: &T, owner: &str) -> Vec<u8> {
    let node = t.app.native.as_ref().unwrap().root_key("t", &format!("Customer/{owner}")).unwrap();
    t.app.core.memory().state.native_read(|db, v| {
        let prefix = b"xt\0\x02by_email\0";
        let mut it = db.iter(v);
        it.seek(prefix).unwrap();
        while it.valid() && it.key().starts_with(prefix) {
            if it.value() == node {
                return it.key().to_vec();
            }
            it.next().unwrap();
        }
        panic!("no entry of {owner}")
    })
}

#[test]
fn downgrade_and_back_with_duplicates() {
    let _one = alone();
    let d = tempfile::tempdir().unwrap();
    legacy(d.path(), 2);
    let t = T::try_open(d.path(), &indexed()).unwrap();
    maintain(&t);
    // The release before starts again, deletes the second record of d000 and so the
    // entry of the first.
    let b = t.app.native.as_ref().unwrap().root_key("t", "Customer/b000").unwrap();
    let entry = entry_of(&t, "a000");
    earlier_release(&t, Some(deployed_of(&t)), &[b, entry]);
    drop(t);
    let t = T::try_open(d.path(), &indexed()).unwrap();
    assert_eq!(hits(&t, "d001"), ["a001"]);
    assert!(hits(&t, "nobody").is_empty());
    maintain(&t);
    assert_eq!(hits(&t, "d000"), ["a000"]);
    drop(t);
    let (listed, _) = reported(d.path());
    assert!(listed.len() == 1 && listed[0].contains("Customer/b001"), "{listed:?}");
}

#[test]
fn during_the_pass_and_after_a_restart_in_it() {
    let _one = alone();
    let d = tempfile::tempdir().unwrap();
    let t = T::try_open(d.path(), BASE).unwrap();
    t.ok("POST", "/v1/aggregates/Customer/0", json!({"fields":{"name":"Ada"}}));
    put(&t, "0a", "dup");
    put(&t, "0b", "dup");
    put(&t, "0c", "early");
    put(&t, "z", "late");
    // More than a page of records that have no value in the index, between them.
    let native = t.app.native.as_ref().unwrap();
    let state = &t.app.core.memory().state;
    let row = state.native_read(|db, v| db.get(&native.root_key("t", "Customer/0").unwrap(), v).unwrap().unwrap());
    state
        .native_transact(Default::default(), |tx| {
            for i in 1..1200 {
                tx.put(&native.root_key("t", &format!("Customer/{i}")).unwrap(), &row);
            }
            Ok(())
        })
        .unwrap();
    unbuilt(d.path(), t);

    let t = Arc::new(T::try_open(d.path(), &indexed()).unwrap());
    // Readers see a page once its group is synced.
    t.app.native.as_ref().unwrap().build_group_pages.store(1, std::sync::atomic::Ordering::Relaxed);
    let seen = t.clone();
    *BUILD_HOOK.lock().unwrap() = Some(Box::new(move || {
        let t = seen.clone();
        // Before the second page: the first one has met the duplicate.
        *BUILD_HOOK.lock().unwrap() = Some(Box::new(move || {
            assert_eq!(hits(&t, "dup"), ["0a"]);
            assert_eq!(hits(&t, "early"), ["0c"]);
            for key in ["late", "nobody"] {
                let e = t.run("GET", &format!("/v1/lookup/by_email?key={key}"), Value::Null).unwrap_err();
                assert!(e.status == 503 && e.retryable && e.kind == "index-building", "{}", e.detail);
            }
            assert_eq!(refused(&t, "c", "dup"), 409);
            std::panic::resume_unwind(Box::new("stop here"));
        }));
    }));
    let stopped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| maintain(&t))).expect_err("stopped in the pass");
    assert_eq!(stopped.downcast_ref::<&str>(), Some(&"stop here"));
    drop(t);
    let t = T::try_open(d.path(), &indexed()).unwrap();
    assert_eq!(hits(&t, "dup"), ["0a"]);
    assert_eq!(t.run("GET", "/v1/lookup/by_email?key=late", Value::Null).unwrap_err().status, 503);
    maintain(&t);
    assert_eq!(hits(&t, "late"), ["z"]);
    assert_eq!(hits(&t, "dup"), ["0a"]);
    assert!(hits(&t, "nobody").is_empty());
    drop(t);
    let (listed, _) = reported(d.path());
    assert!(listed.len() == 1 && listed[0].contains("Customer/0b"), "{listed:?}");
}
