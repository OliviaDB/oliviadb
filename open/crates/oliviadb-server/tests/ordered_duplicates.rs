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
    unbuilt_as(dir, t, &indexed());
}
fn unbuilt_as(dir: &Path, t: T, schema: &str) {
    let d = tempfile::tempdir().unwrap();
    let record = deployed_of(&T::try_open(d.path(), schema).unwrap());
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

// A unique index never has a hole: the transaction that takes the value from the record the
// index answers with gives the entry to another record that has it (spec/schema.md 4.5).
// Nothing here waits for a maintenance pass after the change.

/// `ids` all holding `held`, met by an upgrade check.
fn held_by(dir: &Path, ids: &[&str], schema: &str) -> T {
    let t = T::try_open(dir, BASE).unwrap();
    for id in ids {
        put(&t, id, "held");
    }
    unbuilt(dir, t);
    let t = T::try_open(dir, schema).unwrap();
    maintain(&t);
    t
}
/// The `index-conflict` messages as they stand, before any further pass.
fn listed(t: &T) -> Vec<String> {
    let progress = t.app.core.memory().state.native_read(|db, v| db.get(b"x\0\x0aby_email", v).unwrap());
    let Some(v) = progress else { return vec![] };
    let v: Value = serde_json::from_slice(&v).unwrap();
    v["pairs"].as_array().unwrap().iter().map(|p| p[2].as_str().unwrap().to_string()).collect()
}
fn not_free(t: &T, key: &str) {
    assert_eq!(refused(t, "new", key), 409);
}

#[test]
fn the_value_passes_on_when_its_holder_is_deleted_or_changed() {
    let _one = alone();
    for delete_it in [true, false] {
        let d = tempfile::tempdir().unwrap();
        let t = held_by(d.path(), &["a", "b", "c"], &indexed());
        assert_eq!((hits(&t, "held"), listed(&t).len()), (vec!["a".to_string()], 2));
        let leave = |id: &str| if delete_it { delete(&t, id) } else { email(&t, id, &format!("moved-{id}")) };
        leave("a");
        assert_eq!(hits(&t, "held"), ["b"]);
        not_free(&t, "held");
        let l = listed(&t);
        assert!(l.len() == 1 && l[0].contains("Customer/b and Customer/c"), "{l:?}");
        leave("b");
        assert_eq!(hits(&t, "held"), ["c"]);
        not_free(&t, "held");
        assert!(listed(&t).is_empty());
        drop(t);
        let t = T::try_open(d.path(), &indexed()).unwrap();
        assert_eq!(hits(&t, "held"), ["c"]);
        drop(t);
        assert_eq!(reported(d.path()), (vec![], 0));
    }
}

#[test]
fn the_other_holders_leave_first_or_all_at_once() {
    let _one = alone();
    let d = tempfile::tempdir().unwrap();
    let t = held_by(d.path(), &["a", "b", "c"], &indexed());
    delete(&t, "b");
    let l = listed(&t);
    assert!(l.len() == 1 && l[0].contains("Customer/c"), "{l:?}");
    email(&t, "c", "other");
    assert_eq!((hits(&t, "held"), listed(&t)), (vec!["a".to_string()], vec![]));
    delete(&t, "a");
    assert!(hits(&t, "held").is_empty());
    put(&t, "new", "held");
    for order in [["a", "b"], ["b", "a"]] {
        let d = tempfile::tempdir().unwrap();
        let t = held_by(d.path(), &["a", "b"], &indexed().replace(" insert Customer\n", " insert Customer\n txn scope cross max 10 records\n"));
        t.txn(json!([{"op":"delete","path":format!("Customer/{}", order[0])}, {"op":"delete","path":format!("Customer/{}", order[1])}])).unwrap();
        assert_eq!((hits(&t, "held"), listed(&t)), (vec![], vec![]));
        put(&t, "new", "held");
    }
}

#[test]
fn two_holders_leave_at_the_same_time() {
    let _one = alone();
    for _ in 0..5 {
        let d = tempfile::tempdir().unwrap();
        let t = held_by(d.path(), &["a", "b", "c"], &indexed());
        std::thread::scope(|s| {
            for id in ["a", "b"] {
                let t = &t;
                s.spawn(move || delete(t, id));
            }
        });
        assert_eq!((hits(&t, "held"), listed(&t)), (vec!["c".to_string()], vec![]));
    }
}

#[test]
fn a_renamed_holder_keeps_the_value() {
    let _one = alone();
    let d = tempfile::tempdir().unwrap();
    let t = held_by(d.path(), &["a", "b"], &indexed().replace(" insert Customer\n", " insert Customer\n txn scope cross max 10 records\n"));
    t.txn(json!([{"op":"move","path":"Customer/a","to":"Customer/z"}])).unwrap();
    assert_eq!(hits(&t, "held"), ["z"]);
    let l = listed(&t);
    assert!(l.len() == 1 && l[0].contains("Customer/z and Customer/b"), "{l:?}");
    delete(&t, "z");
    assert_eq!((hits(&t, "held"), listed(&t)), (vec!["b".to_string()], vec![]));
}

#[test]
fn an_expired_holder_passes_the_value_on() {
    let _one = alone();
    let expiring = |s: &str| s.replace(" 2 email: string(30) optional\n", " 2 email: string(30) optional\n 3 until: timestamp optional expires at until\n");
    let d = tempfile::tempdir().unwrap();
    let t = T::try_open(d.path(), &expiring(BASE)).unwrap();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_micros() as i64;
    let soon = oliviadb_schema::codec::timestamp_text(now + 1_500_000);
    t.ok("POST", "/v1/aggregates/Customer/a", json!({"fields":{"name":"Ada","email":"held","until":soon}}));
    put(&t, "b", "held");
    unbuilt_as(d.path(), t, &expiring(&indexed()));
    let t = T::try_open(d.path(), &expiring(&indexed())).unwrap();
    maintain(&t);
    std::thread::sleep(std::time::Duration::from_millis(1700));
    t.app.native.as_ref().unwrap().sweep_expired().unwrap();
    assert_eq!((hits(&t, "held"), listed(&t)), (vec!["b".to_string()], vec![]));
    not_free(&t, "held");
}

/// Beyond the hundred listed the other holder is kept too, also in a store whose duplicates
/// an earlier release only counted.
#[test]
fn the_value_passes_on_beyond_the_hundred_listed() {
    let _one = alone();
    for counted_only in [false, true] {
        let d = tempfile::tempdir().unwrap();
        legacy(d.path(), 150);
        let t = T::try_open(d.path(), &indexed()).unwrap();
        maintain(&t);
        if counted_only {
            let kept = t.app.core.memory().state.native_read(|db, v| {
                let mut it = db.iter(v);
                it.seek(b"x\0\x0b").unwrap();
                let mut kept = vec![];
                while it.valid() && it.key().starts_with(b"x\0\x0b") {
                    kept.push(it.key().to_vec());
                    it.next().unwrap();
                }
                kept
            });
            assert_eq!(kept.len(), 50);
            earlier_release(&t, None, &kept);
            for _ in 0..3 {
                maintain(&t);
            }
        }
        // `b120` is one of those only counted.
        delete(&t, "a120");
        assert_eq!(hits(&t, "d120"), ["b120"]);
        not_free(&t, "d120");
        delete(&t, "b130");
        delete(&t, "a130");
        assert!(hits(&t, "d130").is_empty());
        drop(t);
        assert_eq!(reported(d.path()).1, 48);
    }
}

fn holder_keys(t: &T) -> Vec<Vec<u8>> {
    t.app.core.memory().state.native_read(|db, v| {
        let mut it = db.iter(v);
        it.seek(b"x\0\x0b").unwrap();
        let mut kept = vec![];
        while it.valid() && it.key().starts_with(b"x\0\x0b") {
            kept.push(it.key().to_vec());
            it.next().unwrap();
        }
        kept
    })
}

/// When the hundred listed are resolved, the ones kept beyond them come into the list: no
/// pass over the records runs, during which nobody would know them.
#[test]
fn those_kept_come_into_the_list_without_a_pass() {
    let _one = alone();
    let d = tempfile::tempdir().unwrap();
    legacy(d.path(), 150);
    let t = T::try_open(d.path(), &indexed()).unwrap();
    maintain(&t);
    for i in 0..100 {
        delete(&t, &format!("b{i:03}"));
    }
    *BUILD_HOOK.lock().unwrap() = Some(Box::new(|| panic!("a pass over the records")));
    maintain(&t);
    *BUILD_HOOK.lock().unwrap() = None;
    assert_eq!((listed(&t).len(), holder_keys(&t).len()), (50, 0));
    delete(&t, "a120");
    assert_eq!(hits(&t, "d120"), ["b120"]);
}

#[test]
fn a_list_an_earlier_release_emptied_leaves_no_holder_keys() {
    let _one = alone();
    let d = tempfile::tempdir().unwrap();
    legacy(d.path(), 150);
    let t = T::try_open(d.path(), &indexed()).unwrap();
    maintain(&t);
    assert_eq!(holder_keys(&t).len(), 50);
    earlier_release(&t, None, &[b"x\0\x0aby_email".to_vec()]);
    maintain(&t);
    assert!(holder_keys(&t).is_empty());
}

#[test]
fn a_live_holder_is_preferred_to_an_expired_one() {
    let _one = alone();
    let expiring = |s: &str| s.replace(" 2 email: string(30) optional\n", " 2 email: string(30) optional\n 3 until: timestamp optional expires at until\n");
    let d = tempfile::tempdir().unwrap();
    let t = T::try_open(d.path(), &expiring(BASE)).unwrap();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_micros() as i64;
    put(&t, "a", "held");
    let soon = oliviadb_schema::codec::timestamp_text(now + 1_500_000);
    t.ok("POST", "/v1/aggregates/Customer/b", json!({"fields":{"name":"Ada","email":"held","until":soon}}));
    put(&t, "c", "held");
    unbuilt_as(d.path(), t, &expiring(&indexed()));
    let t = T::try_open(d.path(), &expiring(&indexed())).unwrap();
    maintain(&t);
    std::thread::sleep(std::time::Duration::from_millis(1700));
    delete(&t, "a");
    assert_eq!(hits(&t, "held"), ["c"]);
}

fn with_subjects(s: &str) -> String {
    s.replace(" key id: string(12)\n", " key id: string(12)\n subject id\n")
}

/// Erase `subject`, with the second administrator's confirmation.
fn erase(dir: &Path, schema: &str, subject: &str) {
    use oliviadb_mcp::{Core, Identity, Profile};
    use std::io::{Read, Write};
    let mem = Arc::new(oliviadb_memory::Memory::open(oliviadb_memory::Config::new(dir, oliviadb_testkit::key("master-9"))).unwrap());
    let key = |k: &str| oliviadb_server::auth::ApiKey {
        id: None,
        expires_ms: None,
        sha256: oliviadb_server::auth::sha256(k.as_bytes()),
        identity: Identity { tenant: "t".into(), principal: k.into(), teams: vec![], profiles: vec![Profile::Read, Profile::Admin] },
        attrs: Default::default(),
        act_for: vec![],
    };
    let auth = oliviadb_server::auth::AuthConfig { jwt: None, api_keys: vec![key("ops"), key("ops2")] };
    let profiles = oliviadb_server::AccessProfiles::new(oliviadb_schema::load(schema).unwrap(), false).unwrap();
    let app = oliviadb_server::App::new(Core::new(mem), auth, Arc::new(oliviadb_server::MemoryOnly)).with_profiles(profiles).with_native_data().unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let at = listener.local_addr().unwrap();
    rt.spawn(oliviadb_server::serve(Arc::new(app), listener, None));
    let call = |path: &str, k: &str, b: String| -> Value {
        let mut c = std::net::TcpStream::connect(at).unwrap();
        write!(c, "POST {path} HTTP/1.1\r\nhost: x\r\nconnection: close\r\nauthorization: Token {k}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{b}", b.len())
            .unwrap();
        let mut s = String::new();
        c.read_to_string(&mut s).unwrap();
        serde_json::from_str(s.split_once("\r\n\r\n").unwrap().1).unwrap()
    };
    let asked = json!({"aggregate":"Customer","subject":subject});
    let state = call("/v1/admin/aggregates/erase", "ops", asked.to_string())["request_state"].as_str().unwrap().to_string();
    call(&format!("/v1/admin/confirmations/{}", state.strip_prefix("ae_").unwrap()), "ops2", String::new());
    let done = call("/v1/admin/aggregates/erase", "ops", json!({"aggregate":"Customer","subject":subject,"request_state":state}).to_string());
    assert_eq!(done["nodes_deleted"], 1, "{done}");
}

/// A holder whose key is lost keeps the value, stops nobody else from leaving, and leaves
/// nothing behind when it is erased.
#[test]
fn a_holder_whose_key_is_lost() {
    let _one = alone();
    let (base, with) = (with_subjects(BASE), with_subjects(&indexed()));
    let d = tempfile::tempdir().unwrap();
    let t = T::try_open(d.path(), &base).unwrap();
    for i in 0..102 {
        put(&t, &format!("a{i:03}"), &format!("d{i:03}"));
        put(&t, &format!("b{i:03}"), &format!("d{i:03}"));
    }
    unbuilt_as(d.path(), t, &with);
    let t = T::try_open(d.path(), &with).unwrap();
    maintain(&t);
    assert_eq!(holder_keys(&t).len(), 2);
    drop(t);
    // Listed (b000) and kept beyond the list (b100, b101).
    for id in ["b000", "b100", "b101"] {
        let file = format!("n:t:Customer:{id}").bytes().map(|b| format!("{b:02x}")).collect::<String>();
        std::fs::remove_file(d.path().join("keys").join(file)).unwrap();
    }
    let t = T::try_open(d.path(), &with).unwrap();
    for id in ["a000", "a100"] {
        delete(&t, id);
    }
    not_free(&t, "d000");
    not_free(&t, "d100");
    drop(t);
    erase(d.path(), &with, "b101");
    let t = T::try_open(d.path(), &with).unwrap();
    assert!(holder_keys(&t).is_empty());
    not_free(&t, "d100");
}
