// SPDX-License-Identifier: Apache-2.0
//! spec/schema.md 3 (OliviaDB/oliviadb#887, the second report): an index redefined under the same
//! name, or removed and declared again, holds the entries of its declaration and the data as they
//! are, never older ones. The schema changes between restarts of one server.
mod common;
use common::T;
use oliviadb_server::native::build::BUILD_HOOK;
use serde_json::{Value, json};
use std::path::Path;

const HEAD: &str = r#"schema s version 1
aggregate Customer {
  key id: string(8)
  1 name: string(40)
  2 city: string(20)
}
"#;
const PROFILE: &str = r#"profile app for service "svc" {
  get Customer/{id}
  insert Customer
  update Customer/{id} fields(name, city)
LOOKUP}
"#;

fn schema(index: &str) -> String {
    let lookup = if index.is_empty() { "" } else { "  lookup ix -> Customer\n" };
    format!("{HEAD}{index}\n{}", PROFILE.replace("LOOKUP", lookup))
}

fn open(d: &Path, index: &str) -> T {
    T::open(d, &schema(index), "master-9")
}

fn settle(t: &T) {
    let n = t.app.native.as_ref().unwrap();
    for _ in 0..10 {
        if n.maintain().unwrap().index_ops == 0 {
            return;
        }
    }
    panic!("maintenance does not come to rest");
}

fn post(t: &T, id: &str, name: &str, city: &str) -> Result<Value, (u16, String)> {
    t.run("POST", &format!("/v1/aggregates/Customer/{id}"), json!({"fields": {"name": name, "city": city}})).map_err(|e| (e.status, e.detail))
}

fn set_city(t: &T, id: &str, city: &str) {
    t.txn(json!([{"op": "update", "path": format!("Customer/{id}"), "fields": {"city": city}}])).unwrap();
}

/// The records a lookup answers, or its status.
fn hits(t: &T, key: &str) -> String {
    match t.run("GET", &format!("/v1/lookup/ix?key={key}"), Value::Null) {
        Ok(v) => v["results"].as_array().unwrap().iter().map(|r| r["record"].as_str().unwrap()[9..].to_string()).collect::<Vec<_>>().join(","),
        Err(e) => e.status.to_string(),
    }
}

fn start(d: &Path, index: &str) {
    let t = open(d, index);
    post(&t, "C1", "Ada", "Riga").unwrap();
    post(&t, "C2", "Bob", "Oslo").unwrap();
    settle(&t);
}

fn crash_at_page(n: u32) {
    BUILD_HOOK.lock().unwrap().replace(Box::new(move || {
        assert!(n > 1, "crash");
        crash_at_page(n - 1);
    }));
}

/// Redefined, and the server dies before the build's `page`th page.
fn crashed(index: &str, page: u32) -> Vec<String> {
    let d = tempfile::tempdir().unwrap();
    start(d.path(), index);
    let t = open(d.path(), &index.replace("(city)", "(name)"));
    crash_at_page(page);
    let died = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| t.app.native.as_ref().unwrap().maintain())).is_err();
    *BUILD_HOOK.lock().unwrap_or_else(|e| e.into_inner()) = None;
    drop(t);
    let mut out = if died { vec![] } else { vec!["the build did not reach the page".to_string()] };
    check(&open(d.path(), &index.replace("(city)", "(name)")), &[("Riga", ""), ("Ada", "C1"), ("Bob", "C2")], &mut out);
    out
}

/// Removed, and added again before the removal ran.
fn readded_at_once(index: &str) -> Vec<String> {
    let d = tempfile::tempdir().unwrap();
    start(d.path(), index);
    let t = open(d.path(), "");
    set_city(&t, "C1", "Paris");
    drop(t);
    let mut out = vec![];
    check(&open(d.path(), index), &[("Riga", ""), ("Paris", "C1"), ("Oslo", "C2")], &mut out);
    out
}

/// Before the build: the answer is right or 503. After it: right.
fn check(t: &T, want: &[(&str, &str)], out: &mut Vec<String>) {
    for (key, hit) in want {
        let before = hits(t, key);
        if before != "503" && before != *hit {
            out.push(format!("before the build {key}: {before:?}, not {hit:?} or 503"));
        }
    }
    settle(t);
    for (key, hit) in want {
        let after = hits(t, key);
        if after != *hit {
            out.push(format!("{key}: {after:?}, not {hit:?}"));
        }
    }
}

const PLAIN: &str = "index ix on Customer(city)";
const ASYNC: &str = "index ix on Customer(city) async";
const UNIQUE: &str = "index ix on Customer(city) unique";

fn redefined(from: &str, to: &str, want: &[(&str, &str)]) -> Vec<String> {
    let d = tempfile::tempdir().unwrap();
    start(d.path(), from);
    let mut out = vec![];
    check(&open(d.path(), to), want, &mut out);
    out
}

/// Removed, `C1` moves to Paris, declared again.
fn readded(index: &str) -> Vec<String> {
    let d = tempfile::tempdir().unwrap();
    start(d.path(), index);
    let t = open(d.path(), "");
    set_city(&t, "C1", "Paris");
    settle(&t);
    drop(t);
    let t = open(d.path(), index);
    let mut out = vec![];
    if index == UNIQUE {
        // Riga is free: never a refusal naming the record that left it.
        if let Err((s, detail)) = post(&t, "C3", "Cid", "Riga")
            && s != 503
        {
            out.push(format!("insert of a freed value before the build: {s} {detail}"));
        }
        if post(&t, "C4", "Dee", "Paris").is_ok() {
            out.push("insert of a taken value before the build: accepted".into());
        }
    }
    let riga = if index == UNIQUE && t.run("GET", "/v1/aggregates/Customer/C3", Value::Null).is_ok() { "C3" } else { "" };
    check(&t, &[("Riga", riga), ("Paris", "C1"), ("Oslo", "C2")], &mut out);
    if index == UNIQUE && riga.is_empty() {
        if let Err((s, detail)) = post(&t, "C3", "Cid", "Riga") {
            out.push(format!("insert of a freed value after the build: {s} {detail}"));
        }
        if post(&t, "C4", "Dee", "Paris").is_ok() {
            out.push("insert of a taken value after the build: accepted".into());
        }
    }
    out
}

#[test]
fn a_redefined_or_readded_index_holds_the_current_entries() {
    let _one = alone();
    let by_name = |i: &str| i.replace("(city)", "(name)");
    let names = [("Riga", ""), ("Ada", "C1"), ("Bob", "C2")];
    let mut bad = vec![];
    let mut case = |name: &str, out: Vec<String>| {
        println!("{name}: {}", if out.is_empty() { "right".to_string() } else { format!("WRONG {out:?}") });
        if !out.is_empty() {
            bad.push(name.to_string());
        }
    };
    case("A redefined sync", redefined(PLAIN, &by_name(PLAIN), &names));
    case("E redefined async", redefined(ASYNC, &by_name(ASYNC), &names));
    case("redefined unique", redefined(UNIQUE, &by_name(UNIQUE), &names));
    case("redefined by where alone", redefined(PLAIN, "index ix on Customer(city) where name = \"Bob\"", &[("Riga", ""), ("Oslo", "C2")]));
    case("redefined: where removed", redefined("index ix on Customer(city) where name = \"Bob\"", PLAIN, &[("Riga", "C1"), ("Oslo", "C2")]));
    case("redefined by unique alone (added)", redefined(PLAIN, UNIQUE, &[("Riga", "C1"), ("Oslo", "C2")]));
    case("redefined by unique alone (removed)", redefined(UNIQUE, PLAIN, &[("Riga", "C1"), ("Oslo", "C2")]));
    case("sync to async", redefined(PLAIN, &by_name(ASYNC), &names));
    case("async to sync", redefined(ASYNC, &by_name(PLAIN), &names));
    case("C removed and added again, sync", readded(PLAIN));
    case("U removed and added again, unique", readded(UNIQUE));
    case("removed and added again, async", readded(ASYNC));
    case("removed and added again at once, sync", readded_at_once(PLAIN));
    case("removed and added again at once, unique", readded_at_once(UNIQUE));
    case("removed and added again at once, async", readded_at_once(ASYNC));
    for page in 1..=2 {
        case("redefined, crash in the build, sync", crashed(PLAIN, page));
        case("redefined, crash in the build, unique", crashed(UNIQUE, page));
    }
    assert!(bad.is_empty(), "wrong: {bad:?}");
}

/// `BUILD_HOOK` is one for the process: one test that builds at a time.
static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
fn alone() -> std::sync::MutexGuard<'static, ()> {
    ONE.lock().unwrap_or_else(|e| e.into_inner())
}

fn status(r: Result<Value, (u16, String)>) -> u16 {
    r.map_or_else(|e| e.0, |_| 201)
}

/// A store of the fixture, the declaration it is opened with, the lookups' answers, and the
/// field and value of a free and of a taken one.
type Case<'a> = (String, &'a str, &'a [(&'a str, &'a str)], (&'a str, &'a str, &'a str, &'a str));

fn copy(a: &std::path::Path, b: &std::path::Path) {
    std::fs::create_dir_all(b).unwrap();
    for e in std::fs::read_dir(a).unwrap() {
        let e = e.unwrap();
        if e.file_type().unwrap().is_dir() {
            copy(&e.path(), &b.join(e.file_name()));
        } else {
            std::fs::copy(e.path(), b.join(e.file_name())).unwrap();
        }
    }
}

/// The server's log says when the check of an upgraded index begins and ends, and how many
/// records it found with a value twice. (The log is the process's stderr: a child process.)
#[test]
fn the_log_says_when_a_check_begins_and_ends() {
    let _one = alone();
    if let Ok(store) = std::env::var("OLIVIADB_TEST_UPGRADE_STORE") {
        let t = T::open(Path::new(&store), &schema(&UNIQUE.replace("(city)", "(name)")), "master-9");
        if std::env::var_os("OLIVIADB_TEST_UPGRADE_WRITE").is_some() {
            post(&t, "C4", "Ada", "Zed").unwrap();
        }
        settle(&t);
        return;
    }
    for (write, found) in [(false, 0), (true, 1)] {
        let stores = tempfile::tempdir().unwrap();
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/index_066.tar.gz");
        assert!(std::process::Command::new("tar").arg("-xzf").arg(fixture).arg("-C").arg(stores.path()).status().unwrap().success());
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child.args(["--exact", "the_log_says_when_a_check_begins_and_ends", "--nocapture"]);
        child.env("OLIVIADB_TEST_UPGRADE_STORE", stores.path().join("redefined-unique"));
        if write {
            child.env("OLIVIADB_TEST_UPGRADE_WRITE", "1");
        }
        let out = child.output().unwrap();
        let log = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{log}");
        let lines: Vec<Value> = log.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).filter(|v| v["index_check"] == "ix").collect();
        assert_eq!(lines.len(), 2, "{log}");
        assert_eq!((&lines[0]["state"], &lines[1]["state"]), (&"started".into(), &"finished".into()), "{log}");
        assert!(lines[0]["note"].as_str().is_some_and(|n| n.contains("/v1/admin/check")), "{log}");
        assert_eq!(lines[1]["duplicates"], found, "{log}");
        // The text docs/indexes.md quotes: members in alphabetical order, the note of a `unique` index
        // between `index_check` and `state` in the first line (OliviaDB/oliviadb#990).
        let raw: Vec<&str> = log.lines().filter(|l| l.contains("\"index_check\":\"ix\"")).collect();
        assert!(raw[0].starts_with("{\"index_check\":\"ix\",\"note\":") && raw[0].ends_with(",\"state\":\"started\"}"), "{log}");
        assert_eq!(raw[1], format!("{{\"duplicates\":{found},\"index_check\":\"ix\",\"state\":\"finished\"}}"), "{log}");
    }
}

/// Stores written by 0.6.6 (`index ix on Customer(city)`, sync, unique and async): C1 Ada of
/// Riga and C2 Bob of Oslo; `redefined-*` then ran `ix on Customer(name)`; `removed-*` then
/// ran without `ix` while C1 moved to Paris, and `readded-*` went on with `ix` again. 0.6.6
/// kept the old entries, so its lookups answer records that do not match.
#[test]
fn stores_of_0_6_6_with_stale_entries_are_healed() {
    let _one = alone();
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/index_066.tar.gz");
    let stores = tempfile::tempdir().unwrap();
    assert!(std::process::Command::new("tar").arg("-xzf").arg(fixture).arg("-C").arg(stores.path()).status().unwrap().success());
    let src = stores.path();
    let mut bad = vec![];
    for (kind, ix) in [("plain", "index ix on Customer(city)"), ("unique", "index ix on Customer(city) unique"), ("async", "index ix on Customer(city) async")]
    {
        let by_name = ix.replace("(city)", "(name)");
        let city = [("Riga", ""), ("Paris", "C1"), ("Oslo", "C2")];
        let name = [("Riga", ""), ("Ada", "C1"), ("Bob", "C2")];
        let old_city = [("Riga", "C1"), ("Ada", ""), ("Oslo", "C2")];
        let cases: [Case; 4] = [
            (format!("redefined-{kind}"), &by_name, &name, ("name", "Riga", "name", "Ada")),
            (format!("redefined-{kind}"), ix, &old_city, ("city", "Ada", "city", "Riga")),
            (format!("readded-{kind}"), ix, &city, ("city", "Riga", "city", "Paris")),
            (format!("removed-{kind}"), ix, &city, ("city", "Riga", "city", "Paris")),
        ];
        for (i, (store, decl, want, (ff, free, tf, taken))) in cases.into_iter().enumerate() {
            let tag = format!("{store} -> {}", ["same schema", "redefined at the upgrade", "same schema", "added at the upgrade"][i]);
            let mut wrong = vec![];
            for writes_first in [false, true] {
                if writes_first && kind != "unique" {
                    continue;
                }
                let d = tempfile::tempdir().unwrap();
                copy(&src.join(&store), d.path());
                let t = T::open(d.path(), &schema(decl), "master-9");
                let mut twice = false;
                if writes_first {
                    // Before any maintenance: a freed value is free, a taken one is not.
                    let fields = |f: &str, v: &str| if f == "name" { (v.to_string(), "Zed".to_string()) } else { ("Zed".to_string(), v.to_string()) };
                    let (n, c) = fields(ff, free);
                    let s = status(post(&t, "C3", &n, &c));
                    if s != 201 && s != 503 {
                        wrong.push(format!("insert of free {free} before the build: {s}"));
                    }
                    let (n, c) = fields(tf, taken);
                    let s = status(post(&t, "C4", &n, &c));
                    // With the same schema the upgrade goes on taking writes of a value no
                    // entry holds (docs/indexes.md): such a duplicate is listed by the check.
                    twice = s == 201 && i == 0 || s == 201 && i == 2;
                    if s != 409 && s != 503 && !twice {
                        wrong.push(format!("insert of taken {taken} before the build: {s}"));
                    }
                } else {
                    for (key, hit) in want {
                        let a = hits(&t, key);
                        if a != "503" && a != *hit {
                            wrong.push(format!("before the build {key}: {a:?} not {hit:?}"));
                        }
                    }
                }
                for _ in 0..10 {
                    t.app.native.as_ref().unwrap().maintain().unwrap();
                }
                {
                    // After a write before the build, the records it added are there too.
                    let written = |k: &str| writes_first && (k == free || k == taken);
                    for (key, hit) in want.iter().filter(|w| !written(w.0)) {
                        let a = hits(&t, key);
                        if a != *hit {
                            wrong.push(format!("{key}: {a:?} not {hit:?}"));
                        }
                    }
                }
                if twice {
                    drop(t);
                    let stats = common::admin_get(d.path(), &schema(decl), "/v1/admin/stats");
                    if stats["index_builds"]["ix"]["duplicates"].as_array().is_none_or(|a| a.len() != 1) {
                        wrong.push(format!("the duplicate is not listed: {}", stats["index_builds"]));
                    }
                }
            }
            println!("{tag}: {}", if wrong.is_empty() { "right".to_string() } else { format!("WRONG {wrong:?}") });
            if !wrong.is_empty() {
                bad.push(tag);
            }
        }
    }
    assert!(bad.is_empty());
}
