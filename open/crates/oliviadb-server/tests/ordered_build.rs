// SPDX-License-Identifier: Apache-2.0
//! spec/schema.md 3, 4.5: adding and redefining ordered indexes over stored data.
mod common;
use common::T;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::{Db, Options};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::Ordering::SeqCst;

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
 consistency strong, as_of allowed
}
"#;

fn indexed() -> String {
    BASE.replace("version 1", "version 2")
        .replace("profile p", "index by_name on Customer(name)\nindex by_email on Customer(email) unique\nprofile p")
        .replace(" get Customer", " lookup by_name -> Customer\n lookup by_email -> Customer\n get Customer")
}

fn put(t: &T, id: &str, email: &str) -> Value {
    t.ok("POST", &format!("/v1/aggregates/Customer/{id}"), json!({"fields":{"name":"Ada","email":email}}))
}

fn hits(t: &T, ix: &str, key: &str) -> Vec<String> {
    t.ok("GET", &format!("/v1/lookup/{ix}?key={key}"), Value::Null)["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["record"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn old_nodes_are_indexed() {
    let d = tempfile::tempdir().unwrap();
    let t = T::try_open(d.path(), BASE).unwrap();
    put(&t, "a", "first");
    drop(t);
    let t = T::try_open(d.path(), &indexed()).unwrap();
    // The two entries that were missing.
    assert_eq!(t.app.native.as_ref().unwrap().maintain().unwrap().index_ops, 2);
    assert_eq!(hits(&t, "by_name", "Ada"), ["Customer/a"]);
    assert_eq!(hits(&t, "by_email", "first"), ["Customer/a"]);
    assert_eq!(t.run("POST", "/v1/aggregates/Customer/b", json!({"fields":{"name":"Bob","email":"first"}})).unwrap_err().status, 409);
}

#[test]
fn refuse_before_deploy() {
    let d = tempfile::tempdir().unwrap();
    let t = T::try_open(d.path(), BASE).unwrap();
    put(&t, "a", "private");
    put(&t, "b", "private");
    drop(t);
    let err = T::try_open(d.path(), &indexed()).err().expect("unique over duplicates");
    assert!(err.contains("by_email") && err.contains("Customer/a") && err.contains("Customer/b") && !err.contains("private"), "{err}");
    T::try_open(d.path(), BASE).unwrap();
}

fn maintain(t: &T) {
    t.app.native.as_ref().unwrap().maintain().unwrap();
}

#[test]
fn offline_apply_and_migration_refuse_the_same_duplicates() {
    use oliviadb_ops::{migrate_cmd as mig, schema_cmd};
    let d = tempfile::tempdir().unwrap();
    let t = T::try_open(&d.path().join("memory"), BASE).unwrap();
    put(&t, "a", "private");
    put(&t, "b", "private");
    drop(t);
    let dir = d.path().join("migrations");
    std::fs::create_dir(&dir).unwrap();
    let file = dir.join("V001_unique.olv");
    std::fs::write(&file, indexed()).unwrap();
    let run = |cmd: &str, flag: &str, out: &mut Vec<u8>| {
        schema_cmd::run("schema", &[cmd.into(), file.display().to_string(), flag.into(), d.path().display().to_string()], out)
    };
    // The plan reads the values and refuses too, naming the two records (issue 917).
    let mut plan = vec![];
    assert_eq!(run("plan", "--against", &mut plan).unwrap(), 3);
    let plan = String::from_utf8(plan).unwrap();
    for ix in ["by_name", "by_email"] {
        assert!(plan.contains(&format!("index {ix} online")), "{plan}");
    }
    assert!(plan.contains("Customer/a") && plan.contains("Customer/b") && !plan.contains("private"), "{plan}");
    let e = run("apply", "--store", &mut vec![]).unwrap_err();
    assert!(e.contains("Customer/a") && e.contains("Customer/b") && !e.contains("private"), "{e}");
    let cfg = mig::Config { store: Some(d.path()), api: None, opts: Default::default(), allow_breaking: false, materialize: false, filled: vec![] };
    let err = mig::run_items(&mig::read_items(&dir).unwrap(), cfg, &mut |_| {}, None).err().unwrap();
    assert!(err.contains("Customer/a") && err.contains("Customer/b") && !err.contains("private"), "{err}");
    T::try_open(&d.path().join("memory"), BASE).unwrap();
}

#[test]
fn subject_erasure_and_tenants() {
    let d = tempfile::tempdir().unwrap();
    let subject = |s: &str| s.replace(" 1 name:", " subject id\n 1 name:");
    let mut t = T::try_open(d.path(), &subject(BASE)).unwrap();
    put(&t, "a", "same");
    put(&t, "gone", "same");
    t.caller.identity.profiles.push(oliviadb_mcp::Profile::Admin);
    let mut body = json!({"aggregate":"Customer","subject":"gone"});
    let route = "/v1/admin/aggregates/erase";
    let state = t.ok("POST", route, body.clone())["request_state"].clone();
    t.app.core.confirm(state.as_str().unwrap().strip_prefix("ae_").unwrap(), "t", "other").unwrap();
    body["request_state"] = state;
    t.ok("POST", route, body);
    t.caller.identity.tenant = "other".into();
    put(&t, "b", "same");
    drop(t);
    let mut t = T::try_open(d.path(), &subject(&indexed())).unwrap();
    maintain(&t);
    assert_eq!(hits(&t, "by_email", "same"), ["Customer/a"]);
    assert_eq!(hits(&t, "by_name", "Ada"), ["Customer/a"]);
    t.caller.identity.tenant = "other".into();
    assert_eq!(hits(&t, "by_email", "same"), ["Customer/b"]);
}

#[test]
fn coverage_and_restore() {
    let d = tempfile::tempdir().unwrap();
    let t = T::try_open(d.path(), BASE).unwrap();
    put(&t, "a", "first");
    let before = t.app.core.memory().state.native_read(|_, v| v);
    drop(t);
    let t = T::try_open(d.path(), &indexed()).unwrap();
    let cut = t.app.core.memory().state.native_read(|_, v| v);
    for q in ["lookup/by_name?key=Ada", "lookup/by_name?from=A", "find/Customer?by=name&key=Ada"] {
        let e = t.run("GET", &format!("/v1/{q}"), Value::Null).unwrap_err();
        assert!(e.status == 503 && e.retryable && e.detail.contains("by_name"), "{}", e.detail);
    }
    maintain(&t);
    let built = t.app.core.memory().state.native_read(|_, v| v);
    // Replication's visible limit hides the completion transaction. A
    // process-local "built" flag would incorrectly authorize this snapshot.
    let state = &t.app.core.memory().state;
    state.with_tree(|db| db.set_visible_limit(Some(cut)));
    assert_eq!(t.run("GET", "/v1/lookup/by_name?key=Ada", Value::Null).unwrap_err().status, 503);
    state.with_tree(|db| db.set_visible_limit(None));
    assert_eq!(hits(&t, "by_name", "Ada"), ["Customer/a"]);
    let e = t.run("GET", &format!("/v1/lookup/by_name?key=Ada&as_of={before}"), Value::Null).unwrap_err();
    assert!(e.status == 410 && !e.retryable && e.detail.contains("by_name") && e.detail.contains("oldest"), "{}", e.detail);
    t.txn(json!([{"op":"delete","path":"Customer/a"}])).unwrap();
    assert_eq!(t.ok("GET", &format!("/v1/lookup/by_name?key=Ada&as_of={built}"), Value::Null)["results"][0]["record"], "Customer/a");
    put(&t, "b", "second");
    drop(t);
    let backup = d.path().join("backup");
    oliviadb_ops::backup::backup(&[d.path().join("state")], &backup).unwrap();
    let restored = tempfile::tempdir().unwrap();
    oliviadb_memory::format::open(restored.path(), false).unwrap();
    oliviadb_ops::backup::restore(&backup, &[restored.path().join("state")], None).unwrap();
    let t = T::try_open(restored.path(), &indexed()).unwrap();
    assert_eq!(hits(&t, "by_name", "Ada"), ["Customer/b"]);
    assert_eq!(hits(&t, "by_email", "second"), ["Customer/b"]);
}

fn forget(t: &T) {
    t.app
        .core
        .memory()
        .state
        .native_transact(Default::default(), |tx| {
            tx.delete(b"x\0\x06by_name");
            tx.delete(b"x\0\x06by_email");
            Ok(())
        })
        .unwrap();
}

#[test]
fn upgrade_with_and_without_deployment_history() {
    let d = tempfile::tempdir().unwrap();
    let t = T::try_open(d.path(), &indexed()).unwrap();
    put(&t, "a", "first");
    forget(&t);
    drop(t);
    // The recorded deployment precedes the very first layout allocation.
    let t = T::try_open(d.path(), &indexed()).unwrap();
    assert_eq!(hits(&t, "by_name", "Ada"), ["Customer/a"]);
    drop(t);
    // A later deployment + GC has lost the original schema.
    let changed = indexed().replace("version 2", "version 3").replace(" delete Customer/{id}", " list Customer");
    let t = T::try_open(d.path(), &changed).unwrap();
    forget(&t);
    t.app.core.memory().state.with_tree(|db| db.set_gc_watermark(db.last_ts()).unwrap());
    drop(t);
    let t = T::try_open(d.path(), &changed).unwrap();
    // With no proof, only an exact, current unique hit can be returned.
    assert_eq!(hits(&t, "by_email", "first"), ["Customer/a"]);
    for q in ["by_email?key=missing", "by_email?from=a", "by_name?key=Ada"] {
        let e = t.run("GET", &format!("/v1/lookup/{q}"), Value::Null).unwrap_err();
        assert!(e.status == 503 && e.retryable && e.detail.contains(q.split('?').next().unwrap()));
    }
    // Nothing was missing: the check changes no entry.
    assert_eq!(t.app.native.as_ref().unwrap().maintain().unwrap().index_ops, 0);
    assert_eq!(hits(&t, "by_name", "Ada"), ["Customer/a"]);
    drop(t);
    let t = T::try_open(d.path(), &changed).unwrap();
    assert!(hits(&t, "by_email", "missing").is_empty());
}

#[test]
fn widening_unique_and_promoting_an_index_validate_existing_values() {
    for first in [" where email is present unique", ""] {
        let dir = tempfile::tempdir().unwrap();
        let schema = |v, tail: &str| {
            BASE.replace("version 1", &format!("version {v}")).replace("profile p", &format!("index ix on Customer(lower(name)){tail}\nprofile p"))
        };
        let t = T::try_open(dir.path(), &schema(1, first)).unwrap();
        put(&t, "a", "first");
        t.ok("POST", "/v1/aggregates/Customer/b", json!({"fields":{"name":"ADA"}}));
        drop(t);
        let err = T::try_open(dir.path(), &schema(2, " unique")).err().unwrap();
        assert!(err.contains("Customer/a") && err.contains("Customer/b") && !err.contains("Ada"), "{err}");
        let t = T::try_open(dir.path(), &schema(1, first)).unwrap();
        t.txn(json!([{"op":"delete","path":"Customer/b"}])).unwrap();
        drop(t);
        let t = T::try_open(dir.path(), &schema(2, " unique")).unwrap();
        let e = t.run("POST", "/v1/aggregates/Customer/c", json!({"fields":{"name":"Ada"}})).unwrap_err();
        assert!(e.status == 503 && e.retryable);
        maintain(&t);
        assert_eq!(t.run("POST", "/v1/aggregates/Customer/c", json!({"fields":{"name":"ADA"}})).unwrap_err().status, 409);
    }
}

/// The affected release itself deploys v2: it records the declaration without
/// populating either index. Use a disposable loopback-only server; no API login.
/// Needs Docker and the released image, so it runs when `OLIVIADB_TEST_RELEASED_IMAGE`
/// names it (`ghcr.io/oliviadb/oliviadb:0.6.5`), as the acceptance does.
#[cfg(unix)]
#[test]
fn released_store() {
    use std::os::unix::fs::MetadataExt;
    let Some(image) = std::env::var_os("OLIVIADB_TEST_RELEASED_IMAGE") else {
        eprintln!("released_store: skipped, OLIVIADB_TEST_RELEASED_IMAGE is not set");
        return;
    };
    let d = tempfile::tempdir().unwrap();
    let mem = d.path().join("memory");
    let t = T::try_open(&mem, BASE).unwrap();
    put(&t, "a", "private");
    put(&t, "b", "private");
    drop(t);
    std::fs::write(d.path().join("v2.olv"), indexed()).unwrap();
    std::fs::write(d.path().join("config.json"), r#"{"dir":"/work","schema":"/work/v2.olv","listen":"127.0.0.1:8080"}"#).unwrap();
    let md = d.path().metadata().unwrap();
    let status = std::process::Command::new("docker")
        .args([
            "run",
            "--rm",
            "--network",
            "none",
            "--user",
            &format!("{}:{}", md.uid(), md.gid()),
            "-v",
            &format!("{}:/work", d.path().display()),
            "--entrypoint",
            "timeout",
            image.to_str().unwrap(),
            "30",
            "sh",
            "-ec",
            r#"
            oliviadb-server --config /work/config.json &
            p=$!
            until grep -q '0100007F:1F90 .* 0A ' /proc/net/tcp; do kill -0 "$p"; done
            kill -TERM "$p"
            wait "$p" || test $? = 143
        "#,
        ])
        .status()
        .unwrap();
    assert!(status.success());
    // If the image didn't deploy the schema the new deployment would fail.
    legacy_duplicates(&mem);
}

#[cfg(unix)]
fn legacy_duplicates(mem: &std::path::Path) {
    let t = T::try_open(mem, &indexed()).unwrap();
    let err = t.run("GET", "/v1/lookup/by_email?key=private", Value::Null).unwrap_err();
    assert!(err.status == 503 && err.retryable && err.detail.contains("by_email"));
    maintain(&t);
    assert_eq!(hits(&t, "by_name", "Ada"), ["Customer/a", "Customer/b"]);
    assert_eq!(hits(&t, "by_email", "private"), ["Customer/a"]);
    let e = t.run("POST", "/v1/aggregates/Customer/c", json!({"fields":{"name":"Eve","email":"private"}})).unwrap_err();
    assert_eq!(e.status, 409, "{}", e.detail);
    t.txn(json!([{"op":"update","path":"Customer/b","fields":{"email":"second"}}])).unwrap();
    maintain(&t);
    assert_eq!(hits(&t, "by_email", "private"), ["Customer/a"]);
    assert_eq!(hits(&t, "by_email", "second"), ["Customer/b"]);
}

// The oracle is an independent table of the writes, filtered and projected by
// spec/schema.md 3 (absent parts, expressions and partial index predicates).
#[test]
fn random_history() {
    let dir = tempfile::tempdir().unwrap();
    let mut seed = 17u32;
    let mut next = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        seed
    };
    let mut table = std::collections::BTreeMap::new();
    for (i, decl) in ["", "(name)", "(lower(name)) where email is present", "(name) async", "(name)", "", "(upper(name))"].iter().enumerate() {
        let mut schema = BASE.replace("version 1", &format!("version {}", i + 1));
        if !decl.is_empty() {
            schema = schema
                .replace("profile p", &format!("index ix on Customer{decl}\nprofile p"))
                .replace(" get Customer", " lookup ix -> Customer\n get Customer");
        }
        let t = T::try_open(dir.path(), &schema).unwrap();
        for round in 0..3 {
            for _ in 0..12 {
                let id = format!("Customer/{}", next() % 23);
                let name = ["Ada", "Bob", "ADA"][(next() % 3) as usize];
                let email = next() % 3 != 0;
                let mut fields = json!({"name":name});
                if email {
                    fields["email"] = json!("a");
                }
                if table.contains_key(&id) {
                    if next() % 3 == 0 {
                        t.txn(json!([{"op":"delete","path":id}])).unwrap();
                        table.remove(&id);
                        continue;
                    }
                    if !email {
                        fields["email"] = Value::Null;
                    }
                    t.txn(json!([{"op":"update","path":id,"fields":fields}])).unwrap();
                } else {
                    t.ok("POST", &format!("/v1/aggregates/{id}"), json!({"fields":fields}));
                }
                table.insert(id, (name, email));
            }
            maintain(&t);
            if decl.is_empty() {
                let n = t.app.core.memory().state.native_read(|db, v| {
                    let mut it = db.iter(v);
                    it.seek(b"x").unwrap();
                    let mut count = 0;
                    while it.valid() && it.key().starts_with(b"x") {
                        if it.key().starts_with(b"xt\0\x02ix\0") {
                            count += 1
                        }
                        it.next().unwrap();
                    }
                    count
                });
                assert_eq!(n, 0);
                continue;
            }
            for key in ["Ada", "Bob", "ADA"] {
                let mut expected: Vec<_> = table
                    .iter()
                    .filter(|(_, (n, has))| {
                        (!decl.contains("where") || *has)
                            && if decl.contains("lower") || decl.contains("upper") { n.eq_ignore_ascii_case(key) } else { *n == key }
                    })
                    .map(|(id, _)| id.clone())
                    .collect();
                let mut actual = hits(&t, "ix", key);
                expected.sort();
                actual.sort();
                assert_eq!(actual, expected, "{decl}, round {round}");
            }
        }
    }
}

fn deployed_key() -> Vec<u8> {
    [oliviadb_memory::state::NATIVE_LAYOUTS, b"deployed"].concat()
}
fn deployed_of(t: &T) -> Vec<u8> {
    t.app.core.memory().state.native_read(|db, v| db.get(&deployed_key(), v).unwrap().unwrap())
}
/// The bytes a server records as deployed for `schema`.
fn record_of(schema: &str) -> Vec<u8> {
    let d = tempfile::tempdir().unwrap();
    deployed_of(&T::try_open(d.path(), schema).unwrap())
}
/// What an earlier release does to a store: it knows the deployed record and the data,
/// not the completion records of indexes.
fn earlier_release(t: &T, key: Vec<u8>, value: Vec<u8>) {
    t.app
        .core
        .memory()
        .state
        .native_transact(Default::default(), |tx| {
            tx.put(&key, &value);
            Ok(())
        })
        .unwrap();
}
fn by_name(schema: &str) -> String {
    schema.replace("index by_email on Customer(email) unique\n", "").replace(" lookup by_email -> Customer\n", "")
}

#[test]
fn downgrade_that_redeploys_without_the_index_and_back() {
    let d = tempfile::tempdir().unwrap();
    let schema = by_name(&indexed());
    let t = T::try_open(d.path(), &schema).unwrap();
    put(&t, "a", "first");
    let with = deployed_of(&t);
    let n = t.app.native.as_ref().unwrap();
    let (a, b) = (n.root_key("t", "Customer/a").unwrap(), n.root_key("t", "Customer/b").unwrap());
    let row = t.app.core.memory().state.native_read(|db, v| db.get(&a, v).unwrap().unwrap());
    earlier_release(&t, deployed_key(), record_of(BASE));
    earlier_release(&t, b, row);
    earlier_release(&t, deployed_key(), with);
    drop(t);
    let t = T::try_open(d.path(), &schema).unwrap();
    maintain(&t);
    assert_eq!(hits(&t, "by_name", "Ada"), ["Customer/a", "Customer/b"]);
}

#[test]
fn a_build_record_of_a_dropped_index_does_not_stop_maintenance() {
    let d = tempfile::tempdir().unwrap();
    let t = T::try_open(d.path(), BASE).unwrap();
    put(&t, "a", "first");
    drop(t);
    let t = T::try_open(d.path(), &indexed()).unwrap();
    earlier_release(&t, deployed_key(), record_of(BASE));
    drop(t);
    let t = T::try_open(d.path(), BASE).unwrap();
    maintain(&t);
    maintain(&t);
    let left = t.app.core.memory().state.native_read(|db, v| {
        let mut it = db.iter(v);
        it.seek(b"x").unwrap();
        let mut left = vec![];
        while it.valid() && it.key().starts_with(b"x") {
            if [&b"x\0\x06"[..], b"x\0\x07", b"xt\0\x02"].iter().any(|p| it.key().starts_with(p)) {
                left.push(String::from_utf8_lossy(it.key()).into_owned());
            }
            it.next().unwrap();
        }
        left
    });
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn an_index_there_from_the_start_covers_history_after_the_upgrade() {
    let d = tempfile::tempdir().unwrap();
    let schema = by_name(&indexed());
    let t = T::try_open(d.path(), &schema).unwrap();
    // An earlier release wrote no completion record at any of these versions.
    forget(&t);
    put(&t, "a", "first");
    let before = t.app.core.memory().state.native_read(|_, v| v);
    drop(t);
    let t = T::try_open(d.path(), &schema).unwrap();
    put(&t, "b", "second");
    let r = t.ok("GET", &format!("/v1/lookup/by_name?key=Ada&as_of={before}"), Value::Null);
    assert_eq!(r["results"].as_array().unwrap().len(), 1);
    assert_eq!(r["results"][0]["record"], "Customer/a");
}

#[test]
fn an_async_index_there_from_the_start_is_not_rebuilt() {
    let d = tempfile::tempdir().unwrap();
    let schema = by_name(&indexed()).replace("on Customer(name)", "on Customer(name) async");
    let t = T::try_open(d.path(), &schema).unwrap();
    put(&t, "a", "first");
    maintain(&t);
    forget(&t);
    drop(t);
    let t = T::try_open(d.path(), &schema).unwrap();
    assert_eq!(hits(&t, "by_name", "Ada"), ["Customer/a"]);
}

#[test]
fn an_unresolved_duplicate_is_a_warning_of_the_check() {
    let d = tempfile::tempdir().unwrap();
    let t = T::try_open(d.path(), BASE).unwrap();
    put(&t, "a", "private");
    put(&t, "b", "private");
    earlier_release(&t, deployed_key(), record_of(&indexed()));
    drop(t);
    let t = T::try_open(d.path(), &indexed()).unwrap();
    maintain(&t);
    drop(t);
    let r = check_report(d.path(), &indexed());
    assert_eq!((r["result"].as_str(), r["exit_code"].as_i64()), (Some("warning"), Some(1)), "{r}");
    let f = r["findings"].as_array().unwrap().iter().find(|f| f["code"] == "index-conflict").expect("a finding");
    let m = f["message"].as_str().unwrap();
    assert!(m.contains("by_email") && m.contains("Customer/a") && m.contains("Customer/b") && !m.contains("private"), "{m}");
    assert_eq!(r["index_builds"]["by_email"]["duplicates"].as_array().unwrap().len(), 1, "{r}");
}

/// `GET /v1/admin/check` of a server on the store, as an administrator asks it.
fn check_report(dir: &std::path::Path, schema: &str) -> Value {
    common::admin_get(dir, schema, "/v1/admin/check")
}

/// While an upgrade checks an index whose declaration did not change, writes go on as they
/// did before the upgrade: a value an entry owns is refused, any other is accepted, and a
/// duplicate of a record the check had not reached is found by the check and reported.
#[test]
fn an_upgrade_check_does_not_refuse_new_unique_values() {
    let other_change = indexed().replace("version 2", "version 3").replace(" delete Customer/{id}", " list Customer");
    for opened_with in [indexed(), other_change] {
        let d = tempfile::tempdir().unwrap();
        let t = T::try_open(d.path(), BASE).unwrap();
        put(&t, "a", "first");
        earlier_release(&t, deployed_key(), record_of(&indexed()));
        drop(t);
        let t = T::try_open(d.path(), &opened_with).unwrap();
        put(&t, "b", "second");
        assert_eq!(hits(&t, "by_email", "second"), ["Customer/b"]);
        let e = t.run("POST", "/v1/aggregates/Customer/c", json!({"fields":{"name":"Eve","email":"second"}})).unwrap_err();
        assert_eq!(e.status, 409, "{}", e.detail);
        put(&t, "d", "first");
        maintain(&t);
        drop(t);
        let r = check_report(d.path(), &opened_with);
        let f = r["findings"].as_array().unwrap().iter().find(|f| f["code"] == "index-conflict").expect("a finding");
        let m = f["message"].as_str().unwrap();
        assert!(m.contains("Customer/a") && m.contains("Customer/d"), "{m}");
    }
}

/// A standby that is away: no write is admitted, or none is confirmed.
struct Standby {
    admits: std::sync::atomic::AtomicBool,
    confirms: std::sync::atomic::AtomicBool,
}
impl oliviadb_memory::ReplicationGate for Standby {
    fn admit(&self) -> Result<(), String> {
        if self.admits.load(SeqCst) { Ok(()) } else { Err("standby behind: durable writes blocked".into()) }
    }
    fn wait_replicated(&self, _: u64) -> Result<(), String> {
        if self.confirms.load(SeqCst) { Ok(()) } else { Err("standby did not confirm".into()) }
    }
    fn visible_ts(&self) -> u64 {
        u64::MAX
    }
    fn wait_state_replicated(&self, t: u64) -> Result<(), String> {
        self.wait_replicated(t)
    }
}

/// The server's store with its replication gate (`Memory::open` takes none).
fn open_gated(vfs: &Arc<SimVfs>, dir: &std::path::Path, gate: Option<Arc<Standby>>) -> Result<T, String> {
    let mut cfg = oliviadb_memory::Config::new(dir, oliviadb_testkit::key("master-9"));
    cfg.gate = gate.map(|g| g as Arc<dyn oliviadb_memory::ReplicationGate>);
    let clock = cfg.clock.clone();
    let tree = |name: &str| Db::open(vfs.clone(), name, Options::default(), clock.clone()).unwrap();
    let (durable, session, state) = (tree("durable"), tree("session"), tree("state"));
    T::serve(Arc::new(oliviadb_memory::Memory::open_with_state(cfg, durable, session, Some(state)).unwrap()), &indexed())
}

/// The first start after an upgrade writes the index records. A node that cannot write
/// them then (a failover during a rolling upgrade, say) still serves what it served.
#[test]
fn a_start_that_cannot_write_serves_as_before() {
    for (admits, confirms) in [(false, true), (true, false)] {
        let d = tempfile::tempdir().unwrap();
        let vfs = SimVfs::new(7);
        let t = open_gated(&vfs, d.path(), None).unwrap();
        put(&t, "a", "first");
        forget(&t);
        drop(t);
        let gate = Arc::new(Standby { admits: admits.into(), confirms: confirms.into() });
        let t = open_gated(&vfs, d.path(), Some(gate.clone())).expect("the server starts");
        assert_eq!(hits(&t, "by_email", "first"), ["Customer/a"]);
        assert!(hits(&t, "by_email", "nobody").is_empty());
        assert_eq!(hits(&t, "by_name", "Ada"), ["Customer/a"]);
        gate.admits.store(true, SeqCst);
        gate.confirms.store(true, SeqCst);
        // Writes go on at once, before the maintenance pass that writes the records.
        put(&t, "b", "second");
        assert_eq!(t.run("POST", "/v1/aggregates/Customer/c", json!({"fields":{"name":"Eve","email":"first"}})).unwrap_err().status, 409);
        maintain(&t);
        maintain(&t);
        assert_eq!(hits(&t, "by_email", "second"), ["Customer/b"]);
        let marked = t.app.core.memory().state.native_read(|db, v| db.get(b"x\0\x06by_email", v).unwrap().is_some());
        assert!(marked);
    }
}

fn mark_version(t: &T) -> u64 {
    t.app.core.memory().state.native_read(|db, v| {
        let mut it = db.iter(v);
        it.seek(b"x\0\x06by_name").unwrap();
        assert!(it.valid() && it.key() == b"x\0\x06by_name", "the index is marked complete");
        it.version()
    })
}

fn async_by_name() -> String {
    by_name(&indexed()).replace("on Customer(name)", "on Customer(name) async")
}

/// An asynchronous index that never had anything to build is never built again: its
/// position is written with its completion record, so a maintenance pass, on this node or
/// on one that takes over, goes on from there.
#[test]
fn a_new_async_index_has_nothing_to_build() {
    for data in [false, true] {
        let d = tempfile::tempdir().unwrap();
        if data {
            // Data, but nothing of the indexed aggregate.
            let other = BASE
                .replace("profile p", "aggregate Other {\n key id: string(12)\n 1 name: string(20)\n}\nprofile p")
                .replace(" get Customer", " insert Other\n get Customer");
            let t = T::try_open(d.path(), &other).unwrap();
            t.ok("POST", "/v1/aggregates/Other/o", json!({"fields":{"name":"Ada"}}));
        }
        let schema = if data {
            async_by_name().replace("profile p", "aggregate Other {\n key id: string(12)\n 1 name: string(20)\n}\nprofile p")
        } else {
            async_by_name()
        };
        let t = T::try_open(d.path(), &schema).unwrap();
        let marked = mark_version(&t);
        drop(t);
        // A node that takes over before the first pass.
        let t = T::try_open(d.path(), &schema).unwrap();
        maintain(&t);
        assert_eq!(mark_version(&t), marked, "data: {data}");
        put(&t, "a", "first");
        maintain(&t);
        assert_eq!(hits(&t, "by_name", "Ada"), ["Customer/a"]);
        assert_eq!(mark_version(&t), marked, "data: {data}");
    }
}

/// With nothing to apply for longer than the history is kept, the position goes on: the
/// index is not built again from the data.
#[test]
fn an_idle_async_index_is_not_built_again() {
    let d = tempfile::tempdir().unwrap();
    let t = T::try_open(d.path(), &async_by_name()).unwrap();
    t.app.native.as_ref().unwrap().min_history_ms.store(20, SeqCst);
    put(&t, "a", "first");
    maintain(&t);
    let marked = mark_version(&t);
    for _ in 0..4 {
        std::thread::sleep(std::time::Duration::from_millis(30));
        maintain(&t);
    }
    assert_eq!(mark_version(&t), marked);
    assert_eq!(hits(&t, "by_name", "Ada"), ["Customer/a"]);
}

/// An index added on a child type of which the store has no node has nothing to build,
/// whatever the store holds of the records above it.
#[test]
fn a_new_index_on_a_type_without_nodes_answers_at_once() {
    for mode in [" async", ""] {
        let d = tempfile::tempdir().unwrap();
        let child = BASE.replace(" 2 email: string(30) optional\n", " child Order [no: string(8)] unique {\n  1 state: string(8)\n }\n");
        let t = T::try_open(d.path(), &child).unwrap();
        t.ok("POST", "/v1/aggregates/Customer/a", json!({"fields":{"name":"Ada"}}));
        drop(t);
        let indexed = child
            .replace("version 1", "version 2")
            .replace("profile p", &format!("index by_state on Customer/Order(state){mode}\nprofile p"))
            .replace(" get Customer", " lookup by_state -> Customer\n insert Customer/{id}/Order\n get Customer/{id}/Order/{no}\n get Customer");
        let t = T::try_open(d.path(), &indexed).unwrap();
        assert!(t.ok("GET", "/v1/lookup/by_state?key=open", Value::Null)["results"].as_array().unwrap().is_empty(), "{mode}");
        maintain(&t);
        t.ok("POST", "/v1/aggregates/Customer/a/Order/1", json!({"fields":{"state":"open"}}));
        maintain(&t);
        assert_eq!(t.ok("GET", "/v1/lookup/by_state?key=open", Value::Null)["results"][0]["path"], "Customer/a/Order/1", "{mode}");
    }
}

/// A store that 0.6.7 left with a build under way (written by 0.6.7: two nodes in each of the
/// tenants a, b and c, then `index by_name` deployed and its build stopped after the first
/// tenant's page): the build goes on and finishes.
#[test]
fn an_unfinished_build_of_0_6_7_goes_on() {
    let d = tempfile::tempdir().unwrap();
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/unfinished_build_0_6_7.tar.gz");
    let status = std::process::Command::new("tar").arg("-xzf").arg(fixture).arg("-C").arg(d.path()).status().unwrap();
    assert!(status.success());
    let old = r#"schema shop version 1
aggregate Customer {
 key id: string(12)
 1 name: string(20)
}
profile p for service "svc" {
 get Customer/{id}
 insert Customer
 update Customer/{id}
}
"#;
    let new = old
        .replace("version 1", "version 2")
        .replace("profile p", "index by_name on Customer(name)\nprofile p")
        .replace(" get Customer", " lookup by_name -> Customer\n get Customer");
    let mut t = T::try_open(d.path(), &new).unwrap();
    t.caller.identity.tenant = "c".into();
    let e = t.run("GET", "/v1/lookup/by_name?key=n1", Value::Null).unwrap_err();
    assert_eq!((e.status, e.kind), (503, "index-building"), "{}", e.detail);
    // The first tenant's two nodes were done by 0.6.7.
    assert_eq!(t.app.native.as_ref().unwrap().maintain().unwrap().index_ops, 4);
    for tenant in ["a", "b", "c"] {
        t.caller.identity.tenant = tenant.into();
        assert_eq!(hits(&t, "by_name", "n1"), [format!("Customer/{tenant}1")]);
        assert_eq!(hits(&t, "by_name", "n2"), [format!("Customer/{tenant}2")]);
    }
}
