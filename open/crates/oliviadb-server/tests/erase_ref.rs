// SPDX-License-Identifier: Apache-2.0
//! `on erase cascade` on a `ref` field (OliviaDB/oliviadb#331): erasing a data subject also erases
//! the records that refer to it through such a field, and the records that refer to those in turn,
//! whatever their `on delete` rule says (erasure is not stopped by a reference); a reference with
//! no `on erase` clause leaves the referring record where it is, as before. Expected results follow
//! from the rule as docs/schema-language.md states it, not from an earlier run.

use oliviadb_core::clock::{MonotonicClock, SystemClock};
use oliviadb_core::retention::{DAY_MS, History, Keeper, Window};
use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const SCHEMA: &str = r#"schema bankx version 1
aggregate Customer {
  key id: string(12)
  subject id
  1 name: string(40)
}
aggregate Posting {
  key id: string(8)
  1 customer: ref Customer on delete restrict on erase cascade
  2 amount: decimal(9,2)
}
aggregate Detail {
  key id: string(8)
  1 posting: ref Posting on delete cascade on erase cascade
}
aggregate Note {
  key id: string(8)
  1 customer: ref Customer on delete keep
  2 text: string(8) optional
}
profile loader for service "loader" {
  idempotency keep 1d
  insert Customer
  insert Posting
  insert Detail
  insert Note
  delete Customer/{id}
  update Customer/{id}
  update Posting/{id}
  get Customer/{id}
  get Posting/{id}
  get Detail/{id}
  get Note/{id}
}
profile clerk for service "clerk" {
  get Note/{id} except Note.customer
  update Note/{id}
}
"#;

fn key(k: &str, principal: &str, profiles: Vec<Profile>) -> ApiKey {
    ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(k.as_bytes()),
        identity: Identity { tenant: "acme".into(), principal: principal.into(), teams: vec![], profiles },
        attrs: HashMap::new(),
        act_for: vec![],
    }
}

async fn start(name: &str) -> std::net::SocketAddr {
    start_with(name, SCHEMA).await.0
}

/// The server, its application and memory, and the directory of its files.
async fn start_with(name: &str, schema: &str) -> (std::net::SocketAddr, Arc<App>, Arc<Memory>, std::path::PathBuf) {
    start_keeping(name, schema, None).await
}

/// [`start_with`], history released as `history` says.
async fn start_keeping(name: &str, schema: &str, history: Option<History>) -> (std::net::SocketAddr, Arc<App>, Arc<Memory>, std::path::PathBuf) {
    let d = std::env::temp_dir().join(format!("oliviadb-server-erase-ref-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-7"))).unwrap());
    let auth = AuthConfig {
        jwt: None,
        api_keys: vec![
            key("k-loader", "loader", vec![Profile::Read, Profile::Memory]),
            key("k-ops", "ops", vec![Profile::Read, Profile::Admin]),
            key("k-ops2", "ops2", vec![Profile::Read, Profile::Admin]),
            key("k-clerk", "clerk", vec![Profile::Read, Profile::Memory]),
        ],
    };
    let ap = AccessProfiles::new(oliviadb_schema::load(schema).unwrap(), false).unwrap();
    let mut app = App::new(Core::new(mem.clone()), auth, Arc::new(MemoryOnly)).with_profiles(ap).with_native_data().unwrap();
    if let Some(h) = history {
        let file = d.join("history.state");
        app.set_history(Arc::new(Keeper::open(file, h, false, Arc::new(SystemClock), Arc::new(MonotonicClock::default()))));
    }
    let app = Arc::new(app);
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(app.clone(), l, None));
    (a, app, mem, d)
}

async fn call(a: std::net::SocketAddr, method: &str, path: &str, k: &str, body: Option<Value>) -> (u16, Value) {
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    let b = body.map(|v| v.to_string()).unwrap_or_default();
    let r = format!(
        "{method} {path} HTTP/1.1\r\nhost: test\r\nconnection: close\r\nauthorization: Token {k}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{b}",
        b.len()
    );
    s.write_all(r.as_bytes()).await.unwrap();
    let mut out = vec![];
    s.read_to_end(&mut out).await.unwrap();
    let text = String::from_utf8_lossy(&out).into_owned();
    let (head, rest) = text.split_once("\r\n\r\n").unwrap();
    let status: u16 = head.split(' ').nth(1).unwrap().parse().unwrap();
    (status, serde_json::from_str(rest).unwrap_or(Value::String(rest.to_string())))
}

async fn put(a: std::net::SocketAddr, path: &str, fields: Value) {
    let (st, v) = call(a, "POST", &format!("/v1/aggregates/{path}"), "k-loader", Some(json!({"fields": fields}))).await;
    assert_eq!(st, 201, "{path}: {v}");
}

async fn status(a: std::net::SocketAddr, path: &str) -> u16 {
    call(a, "GET", &format!("/v1/aggregates/{path}"), "k-loader", None).await.0
}

async fn erase(a: std::net::SocketAddr, subject: &str) -> Value {
    let body = json!({"aggregate": "Customer", "subject": subject});
    let (st, v) = call(a, "POST", "/v1/admin/aggregates/erase", "k-ops", Some(body)).await;
    assert_eq!(st, 202, "{v}");
    let state = v["request_state"].as_str().unwrap().to_string();
    let (st, v) = call(a, "POST", &format!("/v1/admin/confirmations/{}", state.strip_prefix("ae_").unwrap()), "k-ops2", None).await;
    assert_eq!(st, 200, "{v}");
    let (st, v) =
        call(a, "POST", "/v1/admin/aggregates/erase", "k-ops", Some(json!({"aggregate": "Customer", "subject": subject, "request_state": state}))).await;
    assert_eq!(st, 200, "{v}");
    v
}

#[tokio::test(flavor = "multi_thread")]
async fn erasing_a_subject_erases_the_records_that_refer_to_it_on_erase_cascade() {
    let a = start("cascade").await;
    for c in ["C1", "C2"] {
        put(a, &format!("Customer/{c}"), json!({"name": "Ann"})).await;
        put(a, &format!("Posting/P-{c}"), json!({"customer": c, "amount": "5.00"})).await;
        put(a, &format!("Detail/D-{c}"), json!({"posting": format!("P-{c}")})).await;
        put(a, &format!("Note/N-{c}"), json!({"customer": c})).await;
    }
    // Before the erasure, `on delete restrict` stops an ordinary delete.
    let (st, v) = call(a, "DELETE", "/v1/aggregates/Customer/C1", "k-loader", None).await;
    assert_eq!(st, 409, "{v}");
    let v = erase(a, "C1").await;
    // Customer C1, its posting and the detail of that posting: three nodes.
    assert_eq!(v["nodes_deleted"], json!(3), "{v}");
    for gone in ["Customer/C1", "Posting/P-C1", "Detail/D-C1"] {
        assert_eq!(status(a, gone).await, 404, "{gone}");
    }
    // A note's reference says nothing on erase: it stays; the other customer's records stay.
    for kept in ["Note/N-C1", "Customer/C2", "Posting/P-C2", "Detail/D-C2", "Note/N-C2"] {
        assert_eq!(status(a, kept).await, 200, "{kept}");
    }
}

/// OliviaDB/oliviadb#322, spec/schema.md 6.4: the stored result under an idempotency key keeps
/// no value of an erased node; the key still replays.
#[tokio::test(flavor = "multi_thread")]
async fn erasure_removes_the_erased_values_from_stored_results() {
    let schema = SCHEMA.replace("  1 name: string(40)", "  1 name: string(40) pii(name)");
    let a = start_with("idempotency", &schema).await.0;
    let body = json!({"idempotency_key": "k", "ops": [
        {"op": "insert", "path": "Customer/C1", "fields": {"name": "Ann Lee"}, "returning": true}]});
    let (st, first) = call(a, "POST", "/v1/txn", "k-loader", Some(body.clone())).await;
    assert_eq!(st, 200, "{first}");
    assert!(first.to_string().contains("Ann Lee"), "{first}");
    erase(a, "C1").await;
    for req in [body, json!({"idempotency_key": "k", "lookup": true})] {
        let (st, v) = call(a, "POST", "/v1/txn", "k-loader", Some(req)).await;
        assert_eq!(st, 200, "{v}");
        assert_eq!(v["replayed"], true, "{v}");
        assert_eq!(v["results"][0]["path"], first["results"][0]["path"], "{v}");
        assert!(!v.to_string().contains("Ann Lee"), "{v}");
        assert_eq!((&v["erased"], &v["results_omitted"]), (&json!(true), &json!(true)), "{v}");
    }
}

/// A read as of a version before an erasure does not give the erased values back
/// (OliviaDB/oliviadb#325; spec/schema.md 6: erasure destroys a subject's data).
#[tokio::test(flavor = "multi_thread")]
async fn a_read_as_of_before_an_erasure_shows_no_erased_value() {
    let schema = SCHEMA
        .replace("  1 name: string(40)", "  1 name: string(40) pii(name)")
        .replace("profile loader for service \"loader\" {", "profile loader for service \"loader\" {\n  consistency strong, as_of allowed");
    let a = start_with("asof-erase", &schema).await.0;
    put(a, "Customer/C1", json!({"name": "Ann Lee"})).await;
    let (st, before) = call(a, "GET", "/v1/aggregates/Customer/C1", "k-loader", None).await;
    assert_eq!(st, 200, "{before}");
    let at = before["version"].as_str().unwrap();
    erase(a, "C1").await;
    let (st, v) = call(a, "GET", &format!("/v1/aggregates/Customer/C1?as_of={at}"), "k-loader", None).await;
    assert!(!v.to_string().contains("Ann Lee"), "{st} {v}");
}

/// Erasing a data subject is not history release: a short window, a long one and `all` give
/// the same answers about an erased subject, before a release round and after it
/// (spec/server-limits.md 15: erasure does not depend on the setting).
#[tokio::test(flavor = "multi_thread")]
async fn erasure_does_not_depend_on_the_history_window() {
    let schema = SCHEMA
        .replace("  1 name: string(40)", "  1 name: string(40) pii(name)")
        .replace("profile loader for service \"loader\" {", "profile loader for service \"loader\" {\n  consistency strong, as_of allowed");
    let mut answers = vec![];
    for (name, window) in [("short", Window::Keep(DAY_MS)), ("long", Window::Keep(3650 * DAY_MS)), ("all", Window::All)] {
        let (a, app, _, dir) = start_keeping(&format!("erase-history-{name}"), &schema, Some(History::all_kinds(window))).await;
        put(a, "Customer/C1", json!({"name": "Ann Lee"})).await;
        let (_, before) = call(a, "GET", "/v1/aggregates/Customer/C1", "k-loader", None).await;
        let old = format!("/v1/aggregates/Customer/C1?as_of={}", before["version"].as_str().unwrap());
        let erased = erase(a, "C1").await;
        let read = || async {
            let now = call(a, "GET", "/v1/aggregates/Customer/C1", "k-loader", None).await;
            let then = call(a, "GET", &old, "k-loader", None).await;
            assert!(!then.1.to_string().contains("Ann Lee") && !now.1.to_string().contains("Ann Lee"), "{name}: {now:?} {then:?}");
            (now.0, then.0)
        };
        let first = read().await;
        app.release_history().unwrap();
        assert_eq!(read().await, first, "{name}");
        assert!(!files_hold(&dir, "Ann Lee"), "{name}");
        answers.push((erased["erased"].clone(), first));
    }
    assert!(answers.iter().all(|a| *a == answers[0]), "{answers:?}");
}

/// Whether any file under `dir` holds `text`.
fn files_hold(dir: &std::path::Path, text: &str) -> bool {
    std::fs::read_dir(dir).unwrap().any(|e| {
        let p = e.unwrap().path();
        if p.is_dir() { files_hold(&p, text) } else { std::fs::read(&p).is_ok_and(|b| b.windows(text.len()).any(|w| w == text.as_bytes())) }
    })
}

/// The idempotency records of the store, as (key, value).
fn records(mem: &Memory) -> Vec<(Vec<u8>, Vec<u8>)> {
    let prefix = [oliviadb_memory::state::NATIVE_LAYOUTS, b"idem"].concat();
    let end = oliviadb_core::pathkey::prefix_successor(&prefix);
    mem.state.native_transact(Default::default(), |tx| tx.scan(&prefix, end.as_deref(), 1000)).unwrap().0
}

async fn read_keyed(a: std::net::SocketAddr, key: &str, path: &str) -> Value {
    let body = json!({"ops": [{"op": "read", "path": path}], "idempotency_key": key});
    let (st, v) = call(a, "POST", "/v1/txn", "k-loader", Some(body)).await;
    assert_eq!(st, 200, "{v}");
    v
}

/// One write under a key: the status and the body.
async fn write_keyed(a: std::net::SocketAddr, key: &str, op: Value) -> (u16, Value) {
    call(a, "POST", "/v1/txn", "k-loader", Some(json!({"ops": [op], "idempotency_key": key}))).await
}

/// An erasure never lets a committed request run a second time: the key and its expiry stay,
/// only the stored answer goes, and a retry is told the write was done.
#[tokio::test(flavor = "multi_thread")]
async fn a_retry_after_an_erasure_does_not_write_twice() {
    let (a, _app, mem, _) = start_with("retry", SCHEMA).await;
    for c in ["C1", "C2"] {
        put(a, &format!("Customer/{c}"), json!({"name": "Ann"})).await;
        put(a, &format!("Posting/P-{c}"), json!({"customer": c, "amount": "5.00"})).await;
    }
    let book = json!({"op": "update", "path": "Posting/P-C2", "add": {"amount": "1.00"}});
    let rename = json!({"op": "update", "path": "Customer/C1", "fields": {"name": "Bo"}});
    for (key, op) in [("book", &book), ("old", &book), ("rename", &rename)] {
        assert_eq!(write_keyed(a, key, op.clone()).await.0, 200, "{key}");
    }
    // "old" as 0.6.8 wrote its records: hash and results in clear, no form number.
    let (k, mut old) = records(&mem).into_iter().map(|(k, v)| (k, serde_json::from_slice::<Value>(&v).unwrap())).find(|(k, _)| k.ends_with(b"old")).unwrap();
    let o = old.as_object_mut().unwrap();
    o.remove("v");
    o.remove("sealed");
    o.insert("results".into(), json!([{"op": "update", "path": "Posting/P-C2"}]));
    mem.state
        .native_transact(Default::default(), |tx| {
            tx.put(&k, old.to_string().as_bytes());
            Ok(())
        })
        .unwrap();
    erase(a, "C1").await;
    for (key, op, path) in [("book", &book, "Posting/P-C2"), ("old", &book, "Posting/P-C2"), ("rename", &rename, "Customer/C1")] {
        let (st, v) = write_keyed(a, key, op.clone()).await;
        assert_eq!((st, &v["replayed"], &v["results"][0]["path"]), (200, &json!(true), &json!(path)), "{key}: {v}");
        assert!(v["version"].is_string(), "{v}");
        // Another subject's erasure leaves a result that names no erased subject.
        let erased = key != "book";
        assert_eq!(v["erased"] == json!(true), erased, "{key}: {v}");
        assert_eq!(v["results_omitted"] == json!(true) && v["request_compared"] == json!(false), erased, "{key}: {v}");
    }
    // Another request under the same key is no replay: another path, or another number of
    // operations where the record is of 0.6.8.
    let (st, v) = write_keyed(a, "rename", json!({"op": "delete", "path": "Customer/C2"})).await;
    assert_eq!(st, 409, "{v}");
    let two = json!({"ops": [book, rename], "idempotency_key": "old"});
    let (st, v) = call(a, "POST", "/v1/txn", "k-loader", Some(two)).await;
    assert_eq!(st, 409, "{v}");
    let (_, p) = call(a, "GET", "/v1/aggregates/Posting/P-C2", "k-loader", None).await;
    assert_eq!(p["fields"]["amount"], "7.00", "two keys, two bookings: {p}");
    assert_eq!(status(a, "Customer/C1").await, 404);
}

/// The stored result of an idempotency key is a copy of a subject's values: it is sealed
/// under the subject's key, so an erasure makes it unreadable in the replay and in the files.
#[tokio::test(flavor = "multi_thread")]
async fn a_stored_idempotent_result_is_erased_with_its_subject() {
    let (a, _app, mem, dir) = start_with("idem", SCHEMA).await;
    put(a, "Customer/C1", json!({"name": "ZQX-marker-one"})).await;
    put(a, "Customer/C2", json!({"name": "ZQX-marker-two"})).await;
    let first = read_keyed(a, "r1", "Customer/C1").await;
    assert!(first["results"][0].to_string().contains("ZQX-marker-one"), "{first}");
    let again = read_keyed(a, "r1", "Customer/C1").await;
    assert_eq!((&again["replayed"], &again["results"]), (&json!(true), &first["results"]), "{again}");
    read_keyed(a, "r2", "Customer/C2").await;
    assert!(!files_hold(&dir, "ZQX-marker"), "a subject's value is stored in clear");
    // A record as 0.6.8 wrote it (results in clear, no form number), in the place of r2's.
    let (k, mut old) = records(&mem).into_iter().map(|(k, v)| (k, serde_json::from_slice::<Value>(&v).unwrap())).find(|(k, _)| k.ends_with(b"r2")).unwrap();
    let o = old.as_object_mut().unwrap();
    o.remove("v");
    o.remove("sealed");
    o.insert("results".into(), json!([{"op": "read", "path": "Customer/C2", "value": {"name": "ZQX-old"}}]));
    mem.state
        .native_transact(Default::default(), |tx| {
            tx.put(&k, old.to_string().as_bytes());
            Ok(())
        })
        .unwrap();
    erase(a, "C1").await;
    // Its own subject's record, and a record in clear: neither answers values any more.
    for (key, path) in [("r1", "Customer/C1"), ("r2", "Customer/C2")] {
        let body = json!({"ops": [{"op": "read", "path": path}], "idempotency_key": key});
        let (st, gone) = call(a, "POST", "/v1/txn", "k-loader", Some(body)).await;
        assert_eq!((st, &gone["erased"]), (200, &json!(true)), "{key}: {gone}");
        assert_eq!(gone["results"], json!([{"op": "read", "path": path}]), "{gone}");
        assert!(!gone.to_string().contains("ZQX"), "{gone}");
    }
    assert!(records(&mem).iter().all(|(_, v)| !String::from_utf8_lossy(v).contains("ZQX")));
}

/// A record whose time has passed is deleted by maintenance, not only overwritten when its key
/// is used again.
#[tokio::test(flavor = "multi_thread")]
async fn expired_idempotency_records_are_swept() {
    let (a, app, mem, _) = start_with("sweep", SCHEMA).await;
    put(a, "Customer/C1", json!({"name": "Ann"})).await;
    read_keyed(a, "kept", "Customer/C1").await;
    let (k, mut rec) = records(&mem).into_iter().map(|(k, v)| (k, serde_json::from_slice::<Value>(&v).unwrap())).next().unwrap();
    read_keyed(a, "past", "Customer/C1").await;
    rec["exp"] = json!(1);
    mem.state
        .native_transact(Default::default(), |tx| {
            tx.put(&k, rec.to_string().as_bytes());
            Ok(())
        })
        .unwrap();
    app.native.as_ref().unwrap().maintain().unwrap();
    let left = records(&mem);
    assert_eq!(left.len(), 1, "{left:?}");
    assert!(left[0].0.ends_with(b"past"));
}

/// OliviaDB/oliviadb#993: a repeat that says not to run it erases nothing, and the
/// confirmation stays good.
#[tokio::test(flavor = "multi_thread")]
async fn a_repeat_that_refuses_the_erasure_erases_nothing() {
    let a = start("refused").await;
    put(a, "Customer/C1", json!({"name": "Ann"})).await;
    let body = json!({"aggregate": "Customer", "subject": "C1"});
    let (st, v) = call(a, "POST", "/v1/admin/aggregates/erase", "k-ops", Some(body.clone())).await;
    assert_eq!(st, 202, "{v}");
    let state = v["request_state"].as_str().unwrap().to_string();
    let (st, v) = call(a, "POST", &format!("/v1/admin/confirmations/{}", state.strip_prefix("ae_").unwrap()), "k-ops2", None).await;
    assert_eq!(st, 200, "{v}");
    let mut repeat = body.clone();
    repeat["request_state"] = json!(state);
    for (member, value) in [
        ("confirm", json!(false)),
        ("confirm", json!("no")),
        ("inputResponses", json!({"confirm": {"action": "decline"}})),
        ("inputResponses", json!({"confirm": {"action": "cancel"}})),
    ] {
        let mut refused = repeat.clone();
        refused[member] = value.clone();
        let (st, v) = call(a, "POST", "/v1/admin/aggregates/erase", "k-ops", Some(refused)).await;
        assert_eq!(st, 422, "{member} {value}: {v}");
        assert_eq!(status(a, "Customer/C1").await, 200, "{member} {value}");
    }
    repeat["confirm"] = json!(true);
    let (st, v) = call(a, "POST", "/v1/admin/aggregates/erase", "k-ops", Some(repeat)).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(status(a, "Customer/C1").await, 404);
}

/// A reference to an erased subject is its key: a caller who may not see the field is not
/// told it by a refusal of another write.
#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_does_not_show_the_key_of_an_erased_subject() {
    let a = start("hidden").await;
    put(a, "Customer/SECRSUB", json!({"name": "Ann"})).await;
    put(a, "Note/N1", json!({"customer": "SECRSUB"})).await;
    erase(a, "SECRSUB").await;
    let body = json!({"ops": [{"op": "update", "path": "Note/N1", "fields": {"text": "x"}}]});
    let (st, v) = call(a, "POST", "/v1/txn", "k-clerk", Some(body)).await;
    assert_eq!(st, 422, "{v}");
    assert!(!v.to_string().contains("SECRSUB") && !v.to_string().contains("ref-field"), "{v}");
}
