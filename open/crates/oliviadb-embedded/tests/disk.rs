// SPDX-License-Identifier: Apache-2.0
//! A database on disk (OliviaDB/oliviadb#980). Expected values follow from the documented
//! guarantees (docs/embedded-database.md: what `open_at` refuses and keeps, docs/network-api.md:
//! the routes, spec/schema.md 4.5: schema evolution), not from what the code printed.

use oliviadb_embedded::{Durability, Embedded, Mode};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const V1: &str = r#"schema ledger version 1
aggregate Account {
  key id: string(8)
  1 balance: decimal(9,2)
}
aggregate Customer {
  key id: string(12)
  subject id
  1 name: string(40)
}
profile teller for service "svc" {
  txn scope cross
  get Account/{id}
  insert Account
  watch Account
  update Account/{id}
  get Customer/{id}
  insert Customer
}
"#;

/// A compatible change: one new optional field.
fn v2() -> String {
    V1.replace("version 1", "version 2").replace("1 balance: decimal(9,2)\n", "1 balance: decimal(9,2)\n  2 note: string(20) optional\n")
}

/// A breaking change: the balance becomes a string.
fn v3_breaking() -> String {
    V1.replace("version 1", "version 3").replace("1 balance: decimal(9,2)", "1 balance: string(9)")
}

fn dir() -> (tempfile::TempDir, PathBuf) {
    let t = tempfile::tempdir().unwrap();
    let d = t.path().join("db");
    (t, d)
}

/// Every file under `d` with its bytes.
fn files(d: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut out = BTreeMap::new();
    let Ok(rd) = std::fs::read_dir(d) else { return out };
    for e in rd.flatten() {
        if e.path().is_dir() {
            out.insert(e.path(), vec![]);
            out.extend(files(&e.path()));
        } else {
            out.insert(e.path(), std::fs::read(e.path()).unwrap());
        }
    }
    out
}

/// `open_at` is refused with a message that says `why`, and no file changes.
fn refused(d: &Path, schema: &str, mode: Mode, why: &str) {
    let before = files(d);
    let m = match Embedded::open_at(d, schema, mode) {
        Ok(_) => panic!("opened, expected a refusal about {why:?}"),
        Err(m) => m,
    };
    assert!(m.contains(why), "{m}");
    let after = files(d);
    let changed: Vec<&PathBuf> = before.keys().chain(after.keys()).filter(|p| before.get(*p) != after.get(*p)).collect();
    assert!(changed.is_empty(), "the refusal changed {changed:?}: {m}");
}

fn insert(e: &Embedded, id: &str, balance: &str) {
    e.session("t", "svc").post(&format!("/v1/aggregates/Account/{id}"), json!({"balance": balance})).unwrap();
}

fn balance(e: &Embedded, id: &str) -> Value {
    e.session("t", "svc").get(&format!("/v1/aggregates/Account/{id}")).unwrap()["fields"]["balance"].clone()
}

fn check(d: &Path) {
    let c = oliviadb_ops::backup::check_server(d, false).unwrap();
    assert!(c.problems.is_empty(), "{:?}", c.problems);
}

#[test]
fn what_was_written_is_there_after_a_reopen() {
    let (_t, d) = dir();
    for durability in [Durability::Synced, Durability::MayLoseDataOnPowerFailure] {
        let e = Embedded::open_with(&d, V1, Mode::OpenOrCreate, durability).unwrap();
        let id = if durability == Durability::Synced { "A1" } else { "A2" };
        insert(&e, id, "10.50");
        e.close().unwrap();
    }
    let e = Embedded::open_at(&d, V1, Mode::Open).unwrap();
    assert_eq!(balance(&e, "A1"), "10.50");
    assert_eq!(balance(&e, "A2"), "10.50");
    drop(e);
    check(&d);
    // The clean close left the server's mark of an orderly stop.
    assert!(d.join("clean-shutdown").is_file());
}

#[test]
fn the_mode_says_what_may_happen() {
    let (_t, d) = dir();
    refused(&d, V1, Mode::Open, "there is no database here");
    assert!(!d.exists());
    Embedded::open_at(&d, V1, Mode::Create).unwrap().close().unwrap();
    refused(&d, V1, Mode::Create, "a database is there already");
    Embedded::open_at(&d, V1, Mode::Open).unwrap().close().unwrap();

    let t = tempfile::tempdir().unwrap();
    std::fs::write(t.path().join("notes.txt"), "mine").unwrap();
    for mode in [Mode::Create, Mode::Open, Mode::OpenOrCreate] {
        refused(t.path(), V1, mode, "not a database directory");
    }
    refused(&t.path().join("notes.txt"), V1, Mode::OpenOrCreate, "not a database directory");
    // An empty directory is a place for a new one.
    let empty = tempfile::tempdir().unwrap();
    Embedded::open_at(empty.path(), V1, Mode::Create).unwrap().close().unwrap();
}

#[test]
fn a_wrong_schema_is_refused_before_anything_is_made() {
    let (_t, d) = dir();
    assert!(Embedded::open_at(&d, "schema x version 1\nnonsense", Mode::Create).is_err());
    assert!(!d.exists());
}

/// A key file that is there before a database is made is the caller's: a creation that is
/// refused after it opened the directory takes away what it made, and only that.
#[test]
fn a_refused_creation_leaves_a_key_that_was_there() {
    let unknown = format!("{V1}index near vector on Account(note) using \"no-such-model\"\n")
        .replace("1 balance: decimal(9,2)\n}", "1 balance: decimal(9,2)\n  2 note: string(20)\n}");
    let (_t, d) = dir();
    refused(&d, &unknown, Mode::Create, "no-such-model");
    assert!(!d.exists());
    std::fs::create_dir(&d).unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(&d, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    write_key(&d, &[7; 32]);
    for mode in [Mode::Create, Mode::OpenOrCreate] {
        refused(&d, &unknown, mode, "no-such-model");
    }
    Embedded::open_at(&d, V1, Mode::Create).unwrap().close().unwrap();
    assert_eq!(std::fs::read(d.join("master.key")).unwrap(), [7; 32]);
}

#[test]
fn a_new_schema_follows_the_servers_rules() {
    let (_t, d) = dir();
    let e = Embedded::open_at(&d, V1, Mode::Create).unwrap();
    insert(&e, "A1", "1.00");
    e.close().unwrap();
    refused(&d, &v3_breaking(), Mode::Open, "cannot replace the deployed schema");
    let e = Embedded::open_at(&d, &v2(), Mode::Open).unwrap();
    assert_eq!(balance(&e, "A1"), "1.00");
    e.session("t", "svc").post("/v1/aggregates/Account/A2", json!({"balance": "2.00", "note": "new"})).unwrap();
    e.close().unwrap();
    // A server that has served a schema does not go back to an older version of it.
    refused(&d, V1, Mode::Open, "older than the deployed version 2");
}

#[test]
fn a_newer_format_damage_and_a_lost_or_wrong_key_are_refused() {
    let (_t, d) = dir();
    let e = Embedded::open_at(&d, V1, Mode::Create).unwrap();
    // A subject's record makes a data key, which only this master key opens.
    e.session("t", "svc").post("/v1/aggregates/Customer/C1", json!({"name": "Ann"})).unwrap();
    insert(&e, "A1", "1.00");
    e.close().unwrap();

    let mark = d.join("memory/FORMAT");
    let good = std::fs::read(&mark).unwrap();
    std::fs::write(&mark, r#"{"oliviadb_format":99,"written_by":"9.0.0","features":[]}"#).unwrap();
    refused(&d, V1, Mode::Open, "9.0.0");
    std::fs::write(&mark, good).unwrap();

    let key = std::fs::read(d.join("master.key")).unwrap();
    std::fs::remove_file(d.join("master.key")).unwrap();
    refused(&d, V1, Mode::Open, "master key");
    refused(&d, V1, Mode::OpenOrCreate, "master key");
    let mut wrong = key.clone();
    wrong[0] ^= 1;
    write_key(&d, &wrong);
    refused(&d, V1, Mode::Open, "master.key does not open");
    write_key(&d, &key);

    // A log cut after an orderly stop has lost acknowledged data.
    let log = std::fs::read_dir(d.join("memory/state"))
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "log"))
        .max_by_key(|p| p.metadata().unwrap().len())
        .unwrap();
    let bytes = std::fs::read(&log).unwrap();
    std::fs::write(&log, &bytes[..20]).unwrap();
    refused(&d, V1, Mode::Open, "since the last orderly stop");
    std::fs::write(&log, bytes).unwrap();
    let e = Embedded::open_at(&d, V1, Mode::Open).unwrap();
    assert_eq!(balance(&e, "A1"), "1.00");
}

fn write_key(d: &Path, key: &[u8]) {
    use std::io::Write;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o.open(d.join("master.key")).unwrap().write_all(key).unwrap();
}

#[test]
fn a_directory_in_use_is_refused_and_close_frees_it() {
    let (_t, d) = dir();
    let e = Embedded::open_at(&d, V1, Mode::Create).unwrap();
    insert(&e, "A1", "1.00");
    let m = Embedded::open_at(&d, V1, Mode::Open).err().unwrap();
    assert!(m.contains("in use"), "{m}");
    // The refusal took nothing away: the first one still works.
    insert(&e, "A2", "2.00");
    e.close().unwrap();
    let again = Embedded::open_at(&d, V1, Mode::Open).unwrap();
    assert_eq!(balance(&again, "A2"), "2.00");
}

#[test]
fn calls_after_close_are_refused_and_close_waits_for_the_running_ones() {
    let (_t, d) = dir();
    let e = Embedded::open_at(&d, V1, Mode::Create).unwrap();
    let written = std::thread::scope(|s| {
        let writers: Vec<_> = (0..4)
            .map(|w| {
                let e = &e;
                s.spawn(move || {
                    let mut ok = vec![];
                    for i in 0.. {
                        let id = format!("W{w}{i:05}");
                        match e.session("t", "svc").post(&format!("/v1/aggregates/Account/{id}"), json!({"balance": "1.00"})) {
                            Ok(_) => ok.push(id),
                            Err(p) => {
                                assert_eq!(p.kind, "embedded-closed", "{}", p.detail);
                                break;
                            }
                        }
                    }
                    ok
                })
            })
            .collect();
        while e.session("t", "svc").get("/v1/aggregates/Account/W000003").is_err() {
            std::thread::yield_now();
        }
        e.close().unwrap();
        writers.into_iter().flat_map(|w| w.join().unwrap()).collect::<Vec<_>>()
    });
    e.close().unwrap();
    assert!(e.session("t", "svc").get("/v1/aggregates/Account/W00000").is_err());
    assert!(e.admin().backup(d.with_extension("b")).is_err());
    let again = Embedded::open_at(&d, V1, Mode::Open).unwrap();
    for id in written {
        assert_eq!(balance(&again, &id), "1.00");
    }
}

#[test]
fn memory_state_watches_and_the_change_stream_work_in_process() {
    let (_t, d) = dir();
    let e = Embedded::open_at(&d, V1, Mode::Create).unwrap();
    let s = e.session("t", "svc");
    s.request("POST", "/v1/state/put", json!({"namespace": ["app"], "key": "k", "value": {"n": 1}})).unwrap();
    s.request("POST", "/v1/memory/remember", json!({"step_id": "s1", "thread": "th", "text": "Ann lives in Oslo"})).unwrap();
    let from = s.get("/v1/changes?path=Account&from=now").unwrap()["position"].as_str().unwrap().to_string();
    insert(&e, "A1", "1.00");
    let got = s.get(&format!("/v1/changes?path=Account&from={from}")).unwrap();
    assert_eq!(got["changes"][0]["op"], "insert", "{got}");
    assert_eq!(got["changes"][0]["path"], "Account/A1", "{got}");
    e.close().unwrap();

    let e = Embedded::open_at(&d, V1, Mode::Open).unwrap();
    let s = e.session("t", "svc");
    let st = s.request("POST", "/v1/state/get", json!({"namespace": ["app"], "key": "k"})).unwrap();
    assert!(st.to_string().contains(r#""n":1"#), "{st}");
    let r = s.request("POST", "/v1/memory/recall", json!({"query": "where does Ann live"})).unwrap();
    assert!(r.to_string().contains("Oslo"), "{r}");
    // Another tenant sees none of it.
    let other = e.session("u", "svc").request("POST", "/v1/memory/recall", json!({"query": "where does Ann live"})).unwrap();
    assert!(!other.to_string().contains("Oslo"), "{other}");
}

#[test]
fn administration_is_asked_for_by_name() {
    let (t, d) = dir();
    let e = Embedded::open_at(&d, V1, Mode::Create).unwrap();
    e.session("t", "svc").post("/v1/aggregates/Customer/C1", json!({"name": "Ann"})).unwrap();
    let body = json!({"aggregate": "Customer", "subject": "C1"});
    let p = e.session("t", "svc").request("POST", "/v1/admin/aggregates/erase", body.clone()).unwrap_err();
    assert_eq!(p.status, 403, "{}", p.detail);

    // A backup taken while the database is open, restored, holds the record.
    let backup = t.path().join("backup");
    e.admin().backup(&backup).unwrap();
    let restored = t.path().join("restored");
    Embedded::restore_backup(&backup, &restored).unwrap();
    let r = Embedded::open_at(&restored, V1, Mode::Open).unwrap();
    assert_eq!(r.session("t", "svc").get("/v1/aggregates/Customer/C1").unwrap()["fields"]["name"], "Ann");
    r.close().unwrap();

    // The erasure, as on a server: asked for by one administrator, confirmed by another.
    let (ops, ops2) = (e.admin().session("t", "ops"), e.admin().session("t", "ops2"));
    let (st, v) = ops.request_status("POST", "/v1/admin/aggregates/erase", body.clone()).unwrap();
    assert_eq!(st, 202, "{v}");
    let state = v["request_state"].as_str().unwrap().to_string();
    ops2.request("POST", &format!("/v1/admin/confirmations/{}", state.strip_prefix("ae_").unwrap()), Value::Null).unwrap();
    let mut confirmed = body;
    confirmed["request_state"] = json!(state);
    let v = ops.request("POST", "/v1/admin/aggregates/erase", confirmed).unwrap();
    assert_eq!(v["key_destroyed"], true, "{v}");
    assert_eq!(e.session("t", "svc").get("/v1/aggregates/Customer/C1").unwrap_err().status, 404);
    // Nothing is released in the first day of a new database; the call says so or releases.
    e.admin().release_history().unwrap();
}

#[test]
fn a_creation_that_was_killed_does_not_lock_the_directory_out() {
    // What a process killed between the files of a new tree leaves: an empty first log, and
    // the first manifest before CURRENT names it.
    let (_t, d) = dir();
    let e = Embedded::open_at(&d, V1, Mode::Create).unwrap();
    e.close().unwrap();
    for name in ["clean-shutdown", "memory/TREES"] {
        std::fs::remove_file(d.join(name)).unwrap();
    }
    let tree = d.join("memory/session");
    std::fs::remove_dir_all(&tree).unwrap();
    std::fs::create_dir(&tree).unwrap();
    std::fs::write(tree.join("wal-00000001.log"), b"").unwrap();
    std::fs::write(tree.join("MANIFEST-00000001"), b"").unwrap();
    let e = Embedded::open_at(&d, V1, Mode::OpenOrCreate).unwrap();
    insert(&e, "A1", "1.00");
    assert_eq!(balance(&e, "A1"), "1.00");
}
