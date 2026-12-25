// SPDX-License-Identifier: Apache-2.0
//! Expiry of nodes (`expires`, spec/schema.md 4.12; OliviaDB/oliviadb#442).
//!
//! Expected values come from the schema and its documentation: a node expires at its field's
//! value (plus the duration), and a read at that instant does not return it, removed or not.
//! The behaviour users know from other systems is Amazon DynamoDB's "Using time to live (TTL)
//! in DynamoDB" (an item without the attribute is not touched; the removal comes later and is
//! marked in the stream as a service deletion) and Apache Cassandra's CQL `USING TTL` ("A TTL of
//! 0 is equivalent to no TTL"; expired values are removed and not returned). The clock is fixed
//! with `Native::set_expiry_clock_us`, so the boundary is exact.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::sql::{NativeProvider, SqlUser};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use oliviadb_sql::data::Provider;
use oliviadb_sql::exec::{Limits, Session};
use oliviadb_sql::wire::Verifier;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const SCHEMA: &str = r#"schema sess version 1
aggregate Session {
  key id: string(8)
  1 owner: string(8)
  2 valid_until: timestamp optional
  expires at valid_until
  child Event [n: int32] unique {
    1 created: timestamp
    2 note: string(8) optional
    expires 1h after created
  }
  child Plain [n: int32] unique { 1 x: int16 }
}
index session_owner on Session(owner) unique
aggregate Note {
  key id: int32
  1 title: string(60)
  2 body: text
  3 until: timestamp optional
  expires at until
}
index note_text text on Note(title, body) language en
aggregate Pointer {
  key id: string(4)
  1 sess: ref Session on delete cascade
}
profile admin for service "svc-admin" {
  consistency strong, as_of allowed
  get Session/{id}/**
  list Session limit 100
  list Session/{id}/Event
  list Session/{id}/Plain
  insert Session
  insert Session/{id}/Event
  insert Session/{id}/Plain
  update Session/{id}
  delete Session/{id}
  insert Pointer
  get Pointer/{id}
  get Note/{id}
  insert Note
  search Note by text budget 100000 tokens
  watch Session/**
}
"#;

const BASE: &str = "2030-01-01T00:00:10.000000Z";

fn us(t: &str) -> i64 {
    oliviadb_schema::codec::parse_timestamp(t).unwrap()
}

fn key(k: &str, principal: &str) -> ApiKey {
    ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(k.as_bytes()),
        identity: Identity { tenant: "acme".into(), principal: principal.into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        attrs: Default::default(),
        act_for: vec![],
    }
}

async fn start(name: &str) -> (std::net::SocketAddr, Arc<App>) {
    let d = std::env::temp_dir().join(format!("oliviadb-server-expiry442-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-3"))).unwrap());
    let mut ops = key("k-ops", "ops");
    ops.identity.profiles.push(Profile::Admin);
    let auth = AuthConfig { jwt: None, api_keys: vec![key("k-admin", "svc-admin"), ops] };
    let app = App::new(Core::new(mem), auth, Arc::new(MemoryOnly))
        .with_profiles(AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap())
        .with_native_data()
        .unwrap();
    let mut app = app;
    app.http.rate_per_address = oliviadb_server::limits::Rate { per_second: 0, burst: 0 };
    app.http.rate_per_caller = oliviadb_server::limits::Rate { per_second: 0, burst: 0 };
    let app = Arc::new(app);
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(app.clone(), l, None));
    (a, app)
}

async fn raw(a: std::net::SocketAddr, method: &str, path: &str, body: Option<Value>) -> (u16, String) {
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    let b = body.map(|v| v.to_string()).unwrap_or_default();
    let r = format!(
        "{method} {path} HTTP/1.1\r\nhost: test\r\nconnection: close\r\nauthorization: Token k-admin\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{b}",
        b.len()
    );
    s.write_all(r.as_bytes()).await.unwrap();
    let mut out = vec![];
    s.read_to_end(&mut out).await.unwrap();
    let text = String::from_utf8_lossy(&out).into_owned();
    let (head, rest) = text.split_once("\r\n\r\n").unwrap();
    (head.split(' ').nth(1).unwrap().parse().unwrap(), rest.to_string())
}

async fn call(a: std::net::SocketAddr, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    let (st, rest) = raw(a, method, path, body).await;
    (st, serde_json::from_str(&rest).unwrap_or(Value::String(rest)))
}

async fn post(a: std::net::SocketAddr, path: &str, fields: Value) -> Value {
    let (st, v) = call(a, "POST", path, Some(json!({ "fields": fields }))).await;
    assert_eq!(st, 201, "{path}: {v}");
    v
}

fn at(app: &App, us: i64) {
    app.native.as_ref().unwrap().set_expiry_clock_us(us);
}

async fn status(a: std::net::SocketAddr, path: &str) -> u16 {
    call(a, "GET", path, None).await.0
}

async fn ids(a: std::net::SocketAddr, path: &str) -> Vec<String> {
    let (st, v) = call(a, "GET", path, None).await;
    assert_eq!(st, 200, "{path}: {v}");
    v["nodes"].as_array().unwrap().iter().map(|n| n["path"].as_str().unwrap().to_string()).collect()
}

/// The boundary: before the instant the node is there, at it and after it is not, on every read
/// of one node, a listing and a count; a node without a value in the field never expires.
#[tokio::test(flavor = "multi_thread")]
async fn a_read_at_the_expiry_instant_does_not_return_the_node() {
    let (a, app) = start("boundary").await;
    post(a, "/v1/aggregates/Session/S1", json!({"owner": "o1", "valid_until": BASE})).await;
    post(a, "/v1/aggregates/Session/S2", json!({"owner": "o2"})).await;
    let t = us(BASE);
    at(&app, t - 1);
    assert_eq!(status(a, "/v1/aggregates/Session/S1").await, 200);
    assert_eq!(ids(a, "/v1/aggregates/Session?limit=10").await, ["Session/S1", "Session/S2"]);
    at(&app, t);
    assert_eq!(status(a, "/v1/aggregates/Session/S1").await, 404);
    assert_eq!(ids(a, "/v1/aggregates/Session?limit=10").await, ["Session/S2"]);
    let (_, c) = call(a, "GET", "/v1/aggregates/Session?count=true&limit=10", None).await;
    assert_eq!(c["count"], 1, "{c}");
    at(&app, t + 365 * 86_400_000_000);
    assert_eq!(status(a, "/v1/aggregates/Session/S2").await, 200, "no value, no expiry");
}

/// `expires DURATION after FIELD` on a child type, and the descendants of an expired node.
#[tokio::test(flavor = "multi_thread")]
async fn a_child_type_expires_after_a_duration_and_an_expired_node_takes_its_subtree() {
    let (a, app) = start("subtree").await;
    post(a, "/v1/aggregates/Session/S1", json!({"owner": "o1", "valid_until": "2031-01-01T00:00:00Z"})).await;
    post(a, "/v1/aggregates/Session/S1/Event/1", json!({"created": "2030-01-01T00:00:00Z"})).await;
    post(a, "/v1/aggregates/Session/S1/Event/2", json!({"created": "2030-01-01T00:30:00Z"})).await;
    post(a, "/v1/aggregates/Session/S1/Plain/1", json!({"x": 1})).await;
    let h1 = us("2030-01-01T01:00:00Z");
    at(&app, h1 - 1);
    assert_eq!(ids(a, "/v1/aggregates/Session/S1/Event").await.len(), 2);
    at(&app, h1);
    assert_eq!(ids(a, "/v1/aggregates/Session/S1/Event").await, ["Session/S1/Event/2"]);
    assert_eq!(status(a, "/v1/aggregates/Session/S1/Event/1").await, 404);
    // The tree read leaves the expired child out as well.
    let (_, tree) = call(a, "GET", "/v1/aggregates/Session/S1?tree=true", None).await;
    assert!(!tree.to_string().contains("Event/1\""), "{tree}");
    // The session expires: its children, of a type that does not expire, go with it.
    at(&app, us("2031-01-01T00:00:00Z"));
    assert_eq!(status(a, "/v1/aggregates/Session/S1/Plain/1").await, 404);
    assert_eq!(status(a, "/v1/aggregates/Session/S1/Event/2").await, 404);
    assert_eq!(status(a, "/v1/aggregates/Session/S1/Plain").await, status(a, "/v1/aggregates/Session/NOPE/Plain").await, "as a parent that is not there");
}

/// A write finds an expired node absent: an insert replaces it (and its subtree), an update and a
/// delete are 404, a unique index value it held is free.
#[tokio::test(flavor = "multi_thread")]
async fn a_write_sees_an_expired_node_as_absent() {
    let (a, app) = start("writes").await;
    post(a, "/v1/aggregates/Session/S1", json!({"owner": "o1", "valid_until": BASE})).await;
    post(a, "/v1/aggregates/Session/S1/Plain/1", json!({"x": 1})).await;
    at(&app, us(BASE));
    let (st, v) = call(a, "PATCH", "/v1/aggregates/Session/S1", Some(json!({"fields": {"owner": "o9"}}))).await;
    assert_eq!(st, 404, "{v}");
    let (st, v) = call(a, "DELETE", "/v1/aggregates/Session/S1", None).await;
    assert_eq!(st, 404, "{v}");
    let (st, v) = call(a, "POST", "/v1/aggregates/Session/S1/Plain/2", Some(json!({"fields": {"x": 2}}))).await;
    assert_eq!(st, 404, "a child of an expired parent: {v}");
    // The unique index on owner: S1 holds o1, expired; another session may take it.
    post(a, "/v1/aggregates/Session/S2", json!({"owner": "o1"})).await;
    assert_eq!(status(a, "/v1/aggregates/Session/S2").await, 200);
    // The key itself: an insert replaces, and the old children are gone.
    post(a, "/v1/aggregates/Session/S1", json!({"owner": "o3"})).await;
    assert_eq!(status(a, "/v1/aggregates/Session/S1").await, 200);
    assert_eq!(status(a, "/v1/aggregates/Session/S1/Plain/1").await, 404);
    // A reference to an expired node is a reference to nothing.
    post(a, "/v1/aggregates/Session/S4", json!({"owner": "o4", "valid_until": BASE})).await;
    let (st, v) = call(a, "POST", "/v1/aggregates/Pointer/P1", Some(json!({"fields": {"sess": "S4"}}))).await;
    assert_eq!(st, 422, "{v}");
}

/// The removal: expired nodes go with their subtrees as ordinary deletes (a read at an earlier
/// clock, which would show them, finds nothing), bounded per pass, and the change stream tells
/// the expiry from a user's delete.
#[tokio::test(flavor = "multi_thread")]
async fn the_sweep_removes_expired_nodes_and_the_change_stream_says_why() {
    let (a, app) = start("sweep").await;
    let n = app.native.as_ref().unwrap();
    // Real time: valid_until a moment from now, so the commit of the removal is after it. The
    // moment leaves room for the sixty inserts below on a loaded machine (at 0.5 s a later insert
    // found its parent already expired, 404).
    let deadline = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
    let soon = oliviadb_schema::codec::timestamp_text(deadline.duration_since(std::time::UNIX_EPOCH).unwrap().as_micros() as i64);
    for i in 0..30 {
        post(a, &format!("/v1/aggregates/Session/E{i:02}"), json!({"owner": format!("e{i}"), "valid_until": soon})).await;
        post(a, &format!("/v1/aggregates/Session/E{i:02}/Plain/1"), json!({"x": 1})).await;
    }
    post(a, "/v1/aggregates/Session/K1", json!({"owner": "keep"})).await;
    post(a, "/v1/aggregates/Session/U1", json!({"owner": "user"})).await;
    let (st, _) = call(a, "DELETE", "/v1/aggregates/Session/U1", None).await;
    assert_eq!(st, 200);
    // Until the clock is past the moment.
    while std::time::SystemTime::now() <= deadline {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let rep = n.sweep_expired().unwrap();
    assert_eq!(rep.found, 30, "{rep:?}");
    assert_eq!(rep.removed, 60, "30 sessions and their children: {rep:?}");
    assert_eq!(rep.blocked, 0);
    assert_eq!(n.sweep_expired().unwrap().found, 0);
    // Physically gone: with the clock set back, where they would not be expired, they stay gone.
    at(&app, us("2000-01-01T00:00:00Z"));
    assert_eq!(status(a, "/v1/aggregates/Session/E00").await, 404);
    assert_eq!(status(a, "/v1/aggregates/Session/E00/Plain/1").await, 404);
    assert_eq!(status(a, "/v1/aggregates/Session/K1").await, 200);
    // The stream: the removals say `expired`, the user's delete does not.
    let (recs, _) = n.changes(&app, &caller(), &["Session".to_string()], "start", 500).unwrap();
    let deletes: Vec<&Value> = recs.iter().filter(|r| r["op"] == "delete" && r["type"] == "Session").collect();
    assert_eq!(deletes.iter().filter(|r| r["expired"] == true).count(), 30, "{deletes:?}");
    let user: Vec<&&Value> = deletes.iter().filter(|r| r["path"] == "Session/U1").collect();
    assert_eq!(user.len(), 1);
    assert!(user[0].get("expired").is_none(), "{user:?}");
    // The metrics count what was hidden and removed.
    let m = metrics(a).await;
    assert!(m.contains(r#"oliviadb_expiry_nodes_total{aggregate="Session",state="removed"} 60"#), "{m}");
    assert!(m.contains("oliviadb_expiry_blocked_nodes 0"), "{m}");
    assert!(m.contains("oliviadb_expiry_scanned_nodes_total"), "{m}");
}

async fn metrics(a: std::net::SocketAddr) -> String {
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    s.write_all(b"GET /metrics HTTP/1.1\r\nhost: t\r\nauthorization: Token k-ops\r\nconnection: close\r\n\r\n").await.unwrap();
    let mut out = vec![];
    s.read_to_end(&mut out).await.unwrap();
    String::from_utf8_lossy(&out).into_owned()
}

fn caller() -> oliviadb_server::auth::Caller {
    oliviadb_server::auth::Caller {
        key_id: None,
        identity: Identity { tenant: "acme".into(), principal: "svc-admin".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        user: None,
        attrs: HashMap::new(),
        method: "api-key",
    }
}

/// A read as of a version before the expiry shows the node, and the clock is that version's:
/// expiry is not erasure.
#[tokio::test(flavor = "multi_thread")]
async fn a_read_as_of_a_past_version_sees_the_node_as_it_then_was() {
    let (a, app) = start("asof").await;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_micros() as i64;
    let v = post(a, "/v1/aggregates/Session/S1", json!({"owner": "o1", "valid_until": oliviadb_schema::codec::timestamp_text(now + 3_600_000_000)})).await;
    let version = v["version"].as_str().map(String::from).unwrap_or_else(|| v["version"].to_string());
    at(&app, now + 2 * 3_600_000_000);
    assert_eq!(status(a, "/v1/aggregates/Session/S1").await, 404);
    let (st, body) = call(a, "GET", &format!("/v1/aggregates/Session/S1?as_of={version}"), None).await;
    assert_eq!(st, 200, "{body}");
    assert_eq!(body["fields"]["owner"], "o1");
}

fn user() -> SqlUser {
    SqlUser {
        verifier: Verifier::from_password("change-me", b"0123456789abcdef", 4096),
        tenant: "acme".into(),
        principal: "svc-admin".into(),
        attrs: Default::default(),
        limits: Limits { scan_rows: None, timeout_ms: Some(10_000) },
        profile: true,
    }
}

/// SQL sees what the HTTP reads see.
#[tokio::test(flavor = "multi_thread")]
async fn sql_does_not_return_expired_rows() {
    let (a, app) = start("sql").await;
    post(a, "/v1/aggregates/Session/S1", json!({"owner": "o1", "valid_until": BASE})).await;
    post(a, "/v1/aggregates/Session/S2", json!({"owner": "o2"})).await;
    post(a, "/v1/aggregates/Session/S2/Event/1", json!({"created": "2030-01-01T00:00:00Z"})).await;
    let mut users = HashMap::new();
    users.insert("u".to_string(), user());
    let p = NativeProvider { app: app.clone(), users };
    let (limits, (tables, data)) = (p.user("u").unwrap().1, p.open("u", [0; 32], None).unwrap());
    let mut s = Session::with_data(tables, data, limits);
    s.can_profile = p.can_profile("u");
    let rows = |s: &mut Session, q: &str| -> Vec<String> {
        oliviadb_sql::server::text_rows(&s.query(q).unwrap()).into_iter().map(|r| r.into_iter().flatten().collect::<Vec<_>>().join(",")).collect()
    };
    at(&app, us(BASE) - 1);
    assert_eq!(rows(&mut s, "SELECT id FROM session ORDER BY id"), ["S1", "S2"]);
    assert_eq!(rows(&mut s, "SELECT session_id FROM event"), ["S2"]);
    at(&app, us(BASE));
    assert_eq!(rows(&mut s, "SELECT id FROM session ORDER BY id"), ["S2"]);
    at(&app, us("2030-01-01T01:00:00Z"));
    assert!(rows(&mut s, "SELECT session_id FROM event").is_empty(), "the child's own expiry: one hour after created");
}

/// A text search does not return an expired node, though its entries stay until it is removed.
#[tokio::test(flavor = "multi_thread")]
async fn search_does_not_return_expired_nodes() {
    let (a, app) = start("search").await;
    post(a, "/v1/aggregates/Note/1", json!({"title": "Rust compiler", "body": "ownership and borrowing", "until": BASE})).await;
    post(a, "/v1/aggregates/Note/2", json!({"title": "Rust book", "body": "learning rust takes practice"})).await;
    let hits = |a| async move {
        let (st, v) = call(a, "POST", "/v1/text-search/note_text", Some(json!({"query": "rust"}))).await;
        assert_eq!(st, 200, "{v}");
        let mut p: Vec<String> = v["results"].as_array().unwrap().iter().map(|x| x["path"].as_str().unwrap().to_string()).collect();
        p.sort();
        p
    };
    at(&app, us(BASE) - 1);
    assert_eq!(hits(a).await, ["Note/1", "Note/2"]);
    at(&app, us(BASE));
    assert_eq!(hits(a).await, ["Note/2"]);
    // Removed, the entries go too, whatever the clock says.
    assert_eq!(app.native.as_ref().unwrap().sweep_expired().unwrap().removed, 1);
    at(&app, us("2000-01-01T00:00:00Z"));
    assert_eq!(hits(a).await, ["Note/2"]);
}
