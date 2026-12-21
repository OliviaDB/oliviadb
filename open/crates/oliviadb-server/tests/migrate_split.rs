// SPDX-License-Identifier: Apache-2.0
//! `oliviadb migrate` steps that split a record into a child or merge a child back
//! (docs/migrations.md, "Split a record or merge a child", OliviaDB/oliviadb#244). Expected values
//! follow from the records written here and the step's text: which child a person gets, what its
//! fields hold, how many were created or left alone, and that a writer's change is never lost.

use oliviadb_backfill::http::HttpApi;
use oliviadb_backfill::{Api, ApiError, Options, Report, Runner, parse_step};
use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

const SCHEMA: &str = r#"schema people version 1
aggregate Person {
  key id: string(6)
  1 name: string(20)
  2 address_line: string(30)
  3 city: string(20)
  child Address [slot: string(8)] unique {
    1 line: string(30)
    2 city: string(20)
  }
}
profile app for service "svc" {
  get Person/{id}
  get Person/{id}/Address/{slot}
  list Person limit 1000
  insert Person
  insert Person/{id}/Address
  update Person/{id} fields(address_line, city)
  update Person/{id}/Address/{slot} fields(line, city)
}
"#;

fn server(name: &str) -> String {
    let d = std::env::temp_dir().join(format!("oliviadb-split-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        rt.block_on(async {
            let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-split"))).unwrap());
            let key = ApiKey {
                id: None,
                expires_ms: None,
                sha256: sha256(b"key-svc"),
                identity: Identity { tenant: "t".into(), principal: "svc".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
                attrs: HashMap::new(),
                act_for: vec![],
            };
            let app = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![key] }, Arc::new(MemoryOnly))
                .with_profiles(AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap())
                .with_native_data()
                .unwrap();
            let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            tx.send(l.local_addr().unwrap()).unwrap();
            let _ = oliviadb_server::serve(Arc::new(app), l, None).await;
        });
    });
    format!("http://{}", rx.recv().unwrap())
}

fn seed(a: &mut HttpApi, n: usize) {
    for i in 0..n {
        a.call(
            "POST",
            &format!("/v1/aggregates/Person/P{i:03}"),
            Some(&json!({"fields": {"name": "n", "address_line": format!("{i} Main St"), "city": format!("City{i}")}})),
        )
        .unwrap();
    }
}

fn run(a: &mut dyn Api, name: &str, text: &str, dry: bool) -> Result<Report, String> {
    let step = parse_step(name, text)?;
    let mut sink = |_: &str| {};
    let o = Options { page: 10, dry_run: dry, backoff: std::time::Duration::from_millis(5), ..Options::default() };
    Runner::new(a, o, &mut sink).run(&[step]).map(|mut r| r.remove(0))
}

const SPLIT: &str = "for Person into Address[main] set line = address_line, city = city";
const MERGE: &str = "for Person from Address[main] set address_line = line, city = city";

#[test]
fn a_split_makes_one_child_per_person_and_is_not_run_twice() {
    let mut a = HttpApi::new(&server("split"), "key-svc", None).unwrap();
    seed(&mut a, 25);
    // The dry run reports the records the step would touch and writes nothing.
    let r = run(&mut a, "V001_split", SPLIT, true).unwrap();
    assert_eq!((r.status.as_str(), r.examined, r.copied, r.skipped), ("dry run", 25, 25, 0));
    assert_eq!(a.call("GET", "/v1/aggregates/Person/P003/Address/main", None).unwrap_err().status, 404);
    let r = run(&mut a, "V001_split", SPLIT, false).unwrap();
    assert_eq!((r.status.as_str(), r.examined, r.copied, r.skipped), ("applied", 25, 25, 0));
    for i in [0usize, 7, 24] {
        let c = a.call("GET", &format!("/v1/aggregates/Person/P{i:03}/Address/main"), None).unwrap();
        assert_eq!((&c["fields"]["line"], &c["fields"]["city"]), (&json!(format!("{i} Main St")), &json!(format!("City{i}"))));
    }
    // Recorded as done: not run again, even with a person added since.
    seed_one(&mut a, "P999");
    let r = run(&mut a, "V001_split", SPLIT, false).unwrap();
    assert_eq!((r.status.as_str(), r.examined), ("already applied", 0));
    assert_eq!(a.call("GET", "/v1/aggregates/Person/P999/Address/main", None).unwrap_err().status, 404);
}

fn seed_one(a: &mut HttpApi, id: &str) {
    a.call("POST", &format!("/v1/aggregates/Person/{id}"), Some(&json!({"fields": {"name": "n", "address_line": "late", "city": "Late"}}))).unwrap();
}

#[test]
fn a_split_overwrites_nothing_that_exists() {
    let mut a = HttpApi::new(&server("exists"), "key-svc", None).unwrap();
    seed(&mut a, 4);
    // P001 has its address record already, with other values: left as it is.
    a.call("POST", "/v1/aggregates/Person/P001/Address/main", Some(&json!({"fields": {"line": "kept", "city": "Kept"}}))).unwrap();
    let r = run(&mut a, "V001_split", SPLIT, false).unwrap();
    assert_eq!((r.examined, r.copied, r.skipped), (4, 3, 1));
    assert_eq!(a.call("GET", "/v1/aggregates/Person/P001/Address/main", None).unwrap()["fields"]["line"], "kept");
}

#[test]
fn a_merge_brings_the_child_back_and_skips_a_person_without_one() {
    let mut a = HttpApi::new(&server("merge"), "key-svc", None).unwrap();
    seed(&mut a, 6);
    // Only P000, P002 and P004 have an address record; its values differ from the person's fields.
    for i in [0, 2, 4] {
        a.call(
            "POST",
            &format!("/v1/aggregates/Person/P{i:03}/Address/main"),
            Some(&json!({"fields": {"line": format!("new {i}"), "city": format!("New{i}")}})),
        )
        .unwrap();
    }
    let r = run(&mut a, "V002_merge", MERGE, false).unwrap();
    assert_eq!((r.examined, r.copied, r.skipped), (6, 3, 3));
    let p = a.call("GET", "/v1/aggregates/Person/P002", None).unwrap();
    assert_eq!((&p["fields"]["address_line"], &p["fields"]["city"]), (&json!("new 2"), &json!("New2")));
    let p = a.call("GET", "/v1/aggregates/Person/P001", None).unwrap();
    assert_eq!(p["fields"]["address_line"], "1 Main St");
}

#[test]
fn a_split_and_a_merge_in_a_row_leave_the_values_where_they_started() {
    let mut a = HttpApi::new(&server("round"), "key-svc", None).unwrap();
    seed(&mut a, 5);
    run(&mut a, "V001_split", SPLIT, false).unwrap();
    a.call("PATCH", "/v1/aggregates/Person/P002", Some(&json!({"fields": {"address_line": "changed"}}))).unwrap();
    let r = run(&mut a, "V002_merge", MERGE, false).unwrap();
    // The person's own value is replaced by the child's: the merge takes the child as the truth.
    assert_eq!((r.copied, r.skipped), (1, 4));
    assert_eq!(a.call("GET", "/v1/aggregates/Person/P002", None).unwrap()["fields"]["address_line"], "2 Main St");
}

#[test]
fn the_statements_are_checked_when_they_are_read() {
    let ok = parse_step("V1", "for Person into Address[main] set line = address_line, city = city").unwrap();
    assert_eq!(ok.pairs, [("line".to_string(), "address_line".to_string()), ("city".to_string(), "city".to_string())]);
    for bad in [
        "for Person into Address set line = address_line",
        "for Person into Address[] set line = address_line",
        "for Person into Address[a/b] set line = address_line",
        "for Person into Address[main] set line address_line",
        "for Person into Address[main] set line = a, line = b",
        "for Person into Address[main] set = a",
        "for Person/Child[x] into Address[main] set line = a",
    ] {
        assert!(parse_step("V1", bad).is_err(), "{bad}");
    }
}

/// A writer that changes the person between the runner's read and its transaction.
struct Racer {
    inner: HttpApi,
    armed: bool,
}

impl Api for Racer {
    fn call(&mut self, method: &str, path: &str, body: Option<&serde_json::Value>) -> Result<serde_json::Value, ApiError> {
        if self.armed && path == "/v1/txn" {
            self.armed = false;
            self.inner.call("PATCH", "/v1/aggregates/Person/P000", Some(&json!({"fields": {"address_line": "by a writer"}}))).unwrap();
        }
        self.inner.call(method, path, body)
    }
}

#[test]
fn a_writer_that_changes_a_source_meanwhile_is_not_lost() {
    let url = server("race");
    let mut a = HttpApi::new(&url, "key-svc", None).unwrap();
    seed(&mut a, 2);
    let mut r = Racer { inner: HttpApi::new(&url, "key-svc", None).unwrap(), armed: true };
    let rep = run(&mut r, "V001_split", SPLIT, false).unwrap();
    assert_eq!((rep.copied, rep.conflicts), (2, 1));
    let c = a.call("GET", "/v1/aggregates/Person/P000/Address/main", None).unwrap();
    assert_eq!(c["fields"]["line"], "by a writer");
}

/// Issue #244: a rollback runs the inverse of a finished step. After a split, the new code writes the child; the
/// rollback puts the child's value into the person (the new shape is the truth), skips a person without a child,
/// is recorded, and is not run twice. The expected values follow from the records written here.
#[test]
fn a_rolled_back_split_brings_the_new_values_back_to_the_old_fields() {
    let mut a = HttpApi::new(&server("rollback"), "key-svc", None).unwrap();
    seed(&mut a, 4);
    seed_one(&mut a, "P999");
    run(&mut a, "V001_split", SPLIT, false).unwrap();
    // P999 was added after the split: it has no child. P002's child is changed by code of the new version.
    a.call("PATCH", "/v1/aggregates/Person/P002/Address/main", Some(&json!({"fields": {"line": "New St 2"}}))).unwrap();
    let step = parse_step("V001_split", SPLIT).unwrap();
    let mut sink = |_: &str| {};
    let o = Options { page: 10, backoff: std::time::Duration::from_millis(5), ..Options::default() };
    let r = Runner::new(&mut a, Options { dry_run: true, ..o.clone() }, &mut sink).rollback(&step).unwrap();
    assert_eq!((r.examined, r.copied, r.skipped), (5, 1, 4));
    assert_eq!(a.call("GET", "/v1/aggregates/Person/P002", None).unwrap()["fields"]["address_line"], "2 Main St", "a dry run writes nothing");
    let r = Runner::new(&mut a, o.clone(), &mut sink).rollback(&step).unwrap();
    assert_eq!((r.status.as_str(), r.copied, r.skipped), ("rolled back", 1, 4));
    assert_eq!(a.call("GET", "/v1/aggregates/Person/P002", None).unwrap()["fields"]["address_line"], "New St 2");
    let h = a.call("POST", "/v1/state/get", Some(&json!({"namespace": ["migrations"], "key": "V001_split"}))).unwrap();
    assert_eq!(h["value"]["status"], "rolled_back");
    // Not twice, and the step cannot be run as if it were new.
    let r = Runner::new(&mut a, o.clone(), &mut sink).rollback(&step).unwrap();
    assert_eq!(r.status, "already rolled back");
    let e = Runner::new(&mut a, o.clone(), &mut sink).run(std::slice::from_ref(&step)).unwrap_err();
    // The refusal names the recorded state and the way forward (#598).
    assert!(e.contains("state rolled_back") && e.contains("new step name"), "{e}");
    // A step that never ran, and a fill step, are refused with their reason.
    let never = parse_step("V009_never", MERGE).unwrap();
    assert!(Runner::new(&mut a, o.clone(), &mut sink).rollback(&never).unwrap_err().contains("never run"));
    let fill = parse_step("V010_fill", "for Person fill name = \"x\"").unwrap();
    assert!(fill.inverse().unwrap_err().contains("not rolled back"));
}
