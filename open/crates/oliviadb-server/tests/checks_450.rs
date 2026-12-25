// SPDX-License-Identifier: Apache-2.0
//! `check` rules (spec/schema.md 4.13; OliviaDB/oliviadb#450) on the write paths. Expected values: the
//! rule's own text, and for null PostgreSQL 16, 5.5.1 "Check Constraints": "a check constraint is satisfied
//! if the check expression evaluates to true or the null value".

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const SCHEMA: &str = r#"schema bank version 1
aggregate Customer {
  key id: string(8)
  1 name: string(20)
  child Account [no: string(8)] unique {
    1 balance: decimal(9,2)
    2 overdraft: decimal(9,2) optional
    3 status: enum { open = "O", closed = "C" }
    check funds: balance >= -overdraft
    check closed_is_empty: status = closed implies balance = 0
  }
  child Wallet [no: string(8)] unique {
    1 balance: decimal(9,2)
    2 floor: decimal(9,2) optional
    check above_floor: balance >= -coalesce(floor, 0)
  }
}
aggregate Payment {
  key id: string(4)
  1 cust: ref Customer on delete keep
  2 acct: ref Customer/Account on delete keep
  check same_customer: part(acct, 1) = cust
}
profile admin for service "svc-admin" {
  consistency strong
  get Customer/{id}/**
  list Customer limit 100
  insert Customer
  insert Customer/{id}/Account
  insert Customer/{id}/Wallet
  update Customer/{id}/Account/{n}
  get Payment/{id}
  insert Payment
}
"#;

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
    let d = std::env::temp_dir().join(format!("oliviadb-server-checks450-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-3"))).unwrap());
    let auth = AuthConfig { jwt: None, api_keys: vec![key("k-admin", "svc-admin")] };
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

async fn setup(name: &str) -> std::net::SocketAddr {
    let (a, _app) = start(name).await;
    post(a, "/v1/aggregates/Customer/C1", json!({"name": "Ada"})).await;
    post(a, "/v1/aggregates/Customer/C2", json!({"name": "Bo"})).await;
    post(a, "/v1/aggregates/Customer/C1/Account/A1", json!({"balance": "10.00", "overdraft": "50.00", "status": "open"})).await;
    a
}

/// 422 names the rule, on the member `rule` and in the text.
async fn refused(a: std::net::SocketAddr, method: &str, path: &str, body: Value, rule: &str) {
    let (st, v) = call(a, method, path, Some(body)).await;
    assert_eq!(st, 422, "{method} {path}: {v}");
    assert_eq!(v["rule"], rule, "{v}");
    assert!(v["detail"].as_str().unwrap().contains(&format!("check {rule} failed")), "{v}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_write_that_breaks_a_rule_is_refused_with_the_rule_named() {
    let a = setup("state").await;
    // balance -999 against an overdraft of 50: false.
    refused(a, "POST", "/v1/aggregates/Customer/C1/Account/A2", json!({"fields": {"balance": "-999.00", "overdraft": "50.00", "status": "open"}}), "funds")
        .await;
    assert_eq!(call(a, "GET", "/v1/aggregates/Customer/C1/Account/A2", None).await.0, 404, "nothing written");
    // The boundary holds (>=).
    post(a, "/v1/aggregates/Customer/C1/Account/A3", json!({"balance": "-50.00", "overdraft": "50.00", "status": "open"})).await;
    // An update that leaves the node breaking the rule is refused and changes nothing.
    refused(a, "PATCH", "/v1/aggregates/Customer/C1/Account/A1", json!({"fields": {"balance": "-60.00"}}), "funds").await;
    let (_, n) = call(a, "GET", "/v1/aggregates/Customer/C1/Account/A1", None).await;
    assert_eq!(n["fields"]["balance"], "10.00");
    // An implication: a closed account holds nothing.
    refused(a, "PATCH", "/v1/aggregates/Customer/C1/Account/A1", json!({"fields": {"status": "closed"}}), "closed_is_empty").await;
    // The same through a transaction.
    let (st, v) = call(
        a,
        "POST",
        "/v1/txn",
        Some(json!({"ops": [{"op": "insert", "path": "Customer/C1/Account/A9", "fields": {"balance": "-999", "overdraft": "1", "status": "open"}}]})),
    )
    .await;
    assert_eq!(st, 422, "{v}");
    assert_eq!(v["rule"], "funds", "{v}");
}

/// PostgreSQL 16, 5.5.1: a check is satisfied when it is true or null. No overdraft: the comparison
/// is unknown and the write passes; `coalesce` says what null means.
#[tokio::test(flavor = "multi_thread")]
async fn a_rule_that_is_unknown_because_of_null_passes_as_in_sql() {
    let a = setup("null").await;
    post(a, "/v1/aggregates/Customer/C1/Account/A4", json!({"balance": "-999.00", "status": "open"})).await;
    refused(a, "POST", "/v1/aggregates/Customer/C1/Wallet/W1", json!({"fields": {"balance": "-1.00"}}), "above_floor").await;
    post(a, "/v1/aggregates/Customer/C1/Wallet/W2", json!({"balance": "-1.00", "floor": "5.00"})).await;
}

/// Two references that contradict each other: the payment's account belongs to C1, its customer is C2.
#[tokio::test(flavor = "multi_thread")]
async fn a_rule_between_two_references_is_checked() {
    let a = setup("refs").await;
    post(a, "/v1/aggregates/Payment/P1", json!({"cust": "C1", "acct": "C1/A1"})).await;
    refused(a, "POST", "/v1/aggregates/Payment/P2", json!({"fields": {"cust": "C2", "acct": "C1/A1"}}), "same_customer").await;
}
