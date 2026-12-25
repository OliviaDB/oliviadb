// SPDX-License-Identifier: Apache-2.0
//! The test-only fault hooks per tenant (OliviaDB/oliviadb#651, docs/test-hooks.md). Needs the
//! cargo feature `test-hooks` (`required-features`): `cargo test -p oliviadb-server --features
//! test-hooks --test test_hooks`. Each test arms a fault for one tenant and shows what only the
//! fault can show; the same request without it (before arming, after the count ran out, or for
//! the other tenant) is served as ever. The expected statuses are those of docs/network-api.md
//! ("Errors": 504 `outcome-unknown`, 412 `precondition-failed`, 409 `conflict`, 503 retryable).
use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const SCHEMA: &str = "schema hooks version 1\naggregate Item {\n  key id: string(4)\n  1 label: string(8)\n  2 qty: int32\n}\n\
profile p for service \"svc\" {\n  get Item/{id}\n  insert Item\n  update Item/{id}\n  watch Item/**\n}\n";

fn key(secret: &str, tenant: &str, principal: &str, profiles: Vec<Profile>) -> ApiKey {
    ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(secret.as_bytes()),
        identity: Identity { tenant: tenant.into(), principal: principal.into(), teams: vec![], profiles },
        attrs: HashMap::new(),
        act_for: vec![],
    }
}

/// A server with two tenants (`t1`, `t2`, key `k1`, `k2`) and an operator of a third (`ops`,
/// `k-ops`, the admin profile). `hooks`: with the hooks on, as `--test-hooks` does.
async fn start(name: &str, hooks: bool) -> std::net::SocketAddr {
    let d = std::env::temp_dir().join(format!("oliviadb-server-hooks-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-hooks"))).unwrap());
    let keys = vec![
        key("k1", "t1", "svc", vec![Profile::Read, Profile::Memory]),
        key("k2", "t2", "svc", vec![Profile::Read, Profile::Memory]),
        key("k-ops", "ops", "ops", vec![Profile::Admin]),
    ];
    let mut app = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: keys }, Arc::new(MemoryOnly))
        .with_profiles(AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap())
        .with_native_data()
        .unwrap();
    if hooks {
        app = app.with_test_hooks();
    }
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));
    a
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
    let body = if head.to_ascii_lowercase().contains("transfer-encoding: chunked") {
        let mut o = String::new();
        let mut r = rest;
        while let Some((n, tail)) = r.split_once("\r\n") {
            let n = usize::from_str_radix(n.trim(), 16).unwrap_or(0);
            if n == 0 {
                break;
            }
            o.push_str(&tail[..n]);
            r = &tail[n + 2..];
        }
        o
    } else {
        rest.to_string()
    };
    (status, serde_json::from_str(&body).unwrap_or(Value::String(body)))
}

fn insert(id: &str) -> Value {
    json!({"ops": [{"op": "insert", "path": format!("Item/{id}"), "fields": {"label": "x", "qty": 1}}]})
}

async fn arm(a: std::net::SocketAddr, tenant: &str, fault: Value) {
    let mut body = fault;
    body["tenant"] = json!(tenant);
    let (st, v) = call(a, "POST", "/v1/admin/test/faults", "k-ops", Some(body)).await;
    assert_eq!(st, 200, "{v}");
}

async fn counts(a: std::net::SocketAddr, tenant: &str) -> (u64, u64) {
    let (st, v) = call(a, "GET", &format!("/v1/admin/test/requests?tenant={tenant}"), "k-ops", None).await;
    assert_eq!(st, 200, "{v}");
    (v["requests"].as_u64().unwrap(), v["commits"].as_u64().unwrap())
}

async fn exists(a: std::net::SocketAddr, k: &str, id: &str) -> bool {
    call(a, "GET", &format!("/v1/aggregates/Item/{id}"), k, None).await.0 == 200
}

/// The commit is done and the answer is lost: 504 `outcome-unknown`, and the node is there. Only the
/// server knows that; a proxy could not tell it from a request that never arrived.
#[tokio::test(flavor = "multi_thread")]
async fn lose_answer_commits_and_answers_outcome_unknown_once() {
    let a = start("lose", true).await;
    // Without the fault the same commit is answered.
    assert_eq!(call(a, "POST", "/v1/txn", "k1", Some(insert("I0"))).await.0, 200);
    arm(a, "t1", json!({"fault": "lose-answer"})).await;
    let (st, v) = call(a, "POST", "/v1/txn", "k1", Some(insert("I1"))).await;
    assert_eq!((st, v["type"].as_str().unwrap().ends_with("outcome-unknown")), (504, true), "{v}");
    assert_eq!(v["retryable"], json!(false), "{v}");
    assert!(exists(a, "k1", "I1").await, "the commit happened");
    // One firing: the next commit is answered.
    assert_eq!(call(a, "POST", "/v1/txn", "k1", Some(insert("I2"))).await.0, 200);
    // Counted: three commits, the one whose answer was lost too.
    assert_eq!(counts(a, "t1").await.1, 3, "I0, I1 and I2 committed");
}

/// The next commit fails as if a writer won: 412 `precondition-failed`, `reason: changed`, nothing written.
#[tokio::test(flavor = "multi_thread")]
async fn conflict_next_commit_refuses_once_and_writes_nothing() {
    let a = start("conflict", true).await;
    arm(a, "t1", json!({"fault": "conflict-next-commit"})).await;
    let (st, v) = call(a, "POST", "/v1/txn", "k1", Some(insert("I1"))).await;
    assert_eq!((st, v["reason"].clone()), (412, json!("changed")), "{v}");
    assert!(!exists(a, "k1", "I1").await, "a refused commit writes nothing");
    assert_eq!(call(a, "POST", "/v1/txn", "k1", Some(insert("I1"))).await.0, 200);
}

/// A write lands just before the commit: the same insert then finds the node there (409). Without the
/// hook it is inserted.
#[tokio::test(flavor = "multi_thread")]
async fn before_commit_runs_a_concurrent_write_first() {
    let a = start("before", true).await;
    arm(a, "t1", json!({"fault": "before-commit", "txn": insert("I1")})).await;
    let (st, v) = call(a, "POST", "/v1/txn", "k1", Some(insert("I1"))).await;
    assert_eq!(st, 409, "the injected writer won: {v}");
    assert!(exists(a, "k1", "I1").await, "the injected write is there");
    // Spent: the next commit is not preceded by anything.
    assert_eq!(call(a, "POST", "/v1/txn", "k1", Some(insert("I2"))).await.0, 200);
    // A fault whose transaction the caller may not run is not hidden.
    arm(a, "t1", json!({"fault": "before-commit", "txn": {"ops": [{"op": "delete", "path": "Item/I1"}]}})).await;
    let (st, v) = call(a, "POST", "/v1/txn", "k1", Some(insert("I3"))).await;
    assert_eq!(st, 500, "{v}");
    assert!(v["type"].as_str().unwrap().ends_with("test-fault-failed"), "{v}");
}

/// Requests are refused before they are done, for the time asked, and only for the tenant.
#[tokio::test(flavor = "multi_thread")]
async fn unreachable_refuses_for_the_time_asked() {
    let a = start("unreach", true).await;
    arm(a, "t1", json!({"fault": "unreachable", "ms": 600})).await;
    let (st, v) = call(a, "POST", "/v1/txn", "k1", Some(insert("I1"))).await;
    assert_eq!((st, v["retryable"].clone()), (503, json!(true)), "{v}");
    assert!(!exists(a, "k2", "I1").await);
    // Another tenant is served meanwhile.
    assert_eq!(call(a, "POST", "/v1/txn", "k2", Some(insert("I1"))).await.0, 200);
    tokio::time::sleep(std::time::Duration::from_millis(700)).await;
    assert_eq!(call(a, "POST", "/v1/txn", "k1", Some(insert("I1"))).await.0, 200);
}

/// The change stream gives nothing while delivery is stopped and gives the commit after the fault is cleared.
#[tokio::test(flavor = "multi_thread")]
async fn stop_delivery_pauses_the_change_stream_until_cleared() {
    let a = start("delivery", true).await;
    assert_eq!(call(a, "POST", "/v1/txn", "k1", Some(insert("I1"))).await.0, 200);
    arm(a, "t1", json!({"fault": "stop-delivery-after-commit"})).await;
    let (st, v) = call(a, "GET", "/v1/changes?path=Item/*&from=start", "k1", None).await;
    assert_eq!((st, v["changes"].clone()), (200, json!([])), "{v}");
    // Another tenant's stream is not paused (its own commit is read at once).
    assert_eq!(call(a, "POST", "/v1/txn", "k2", Some(insert("I1"))).await.0, 200);
    let (_, w) = call(a, "GET", "/v1/changes?path=Item/*&from=start", "k2", None).await;
    assert_eq!(w["changes"].as_array().unwrap().len(), 1, "{w}");
    let (st, _) = call(a, "DELETE", "/v1/admin/test/faults?tenant=t1", "k-ops", None).await;
    assert_eq!(st, 200);
    let (_, v) = call(a, "GET", "/v1/changes?path=Item/*&from=start", "k1", None).await;
    assert_eq!(v["changes"].as_array().unwrap().len(), 1, "{v}");
}

/// Faults and counters belong to one tenant; DELETE clears them; the counter counts round trips.
#[tokio::test(flavor = "multi_thread")]
async fn faults_and_counters_are_per_tenant_and_clear() {
    let a = start("scope", true).await;
    arm(a, "t1", json!({"fault": "lose-answer", "count": 2})).await;
    // t2 commits: no fault (and none of its answers is lost).
    assert_eq!(call(a, "POST", "/v1/txn", "k2", Some(insert("I1"))).await.0, 200);
    assert_eq!(call(a, "GET", "/v1/aggregates/Item/I1", "k2", None).await.0, 200);
    assert_eq!(counts(a, "t2").await, (2, 1));
    assert_eq!(counts(a, "t1").await, (0, 0));
    assert_eq!(call(a, "POST", "/v1/txn", "k1", Some(insert("I1"))).await.0, 504);
    assert_eq!(counts(a, "t1").await, (1, 1));
    // Cleared: the second lost answer does not come, and the counters start again.
    assert_eq!(call(a, "DELETE", "/v1/admin/test/faults?tenant=t1", "k-ops", None).await.0, 200);
    assert_eq!(counts(a, "t1").await, (0, 0));
    assert_eq!(call(a, "POST", "/v1/txn", "k1", Some(insert("I2"))).await.0, 200);
    // The firings are in /metrics.
    let (st, m) = call(a, "GET", "/metrics", "k-ops", None).await;
    assert_eq!(st, 200);
    assert!(m.as_str().unwrap().contains("oliviadb_test_faults_fired_total{fault=\"lose-answer\"} 1"), "{m}");
}

/// What the routes refuse: a caller without the admin profile, unknown faults and members, and the fault
/// of a follower that this server does not have (refused, never ignored).
#[tokio::test(flavor = "multi_thread")]
async fn the_routes_refuse_what_they_cannot_do() {
    let a = start("refuse", true).await;
    let (st, _) = call(a, "POST", "/v1/admin/test/faults", "k1", Some(json!({"tenant": "t1", "fault": "lose-answer"}))).await;
    assert_eq!(st, 403);
    let post = |b: Value| async move { call(a, "POST", "/v1/admin/test/faults", "k-ops", Some(b)).await };
    assert_eq!(post(json!({"tenant": "t1", "fault": "nope"})).await.0, 422);
    assert_eq!(post(json!({"tenant": "t1", "fault": "lose-answer", "extra": 1})).await.0, 422);
    assert_eq!(post(json!({"tenant": "t1", "fault": "unreachable"})).await.0, 422);
    assert_eq!(post(json!({"tenant": "t1", "fault": "before-commit"})).await.0, 422);
    let (st, v) = post(json!({"tenant": "t1", "fault": "follower-lag", "ms": 30000})).await;
    assert_eq!(st, 501, "{v}");
    assert_eq!(call(a, "GET", "/v1/admin/test/requests", "k-ops", None).await.0, 400);
}

/// Without `--test-hooks` the routes are not there, whatever the build.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_started_without_the_flag_has_no_routes() {
    let a = start("off", false).await;
    let (st, _) = call(a, "POST", "/v1/admin/test/faults", "k-ops", Some(json!({"tenant": "t1", "fault": "lose-answer"}))).await;
    assert_eq!(st, 404);
    assert_eq!(call(a, "GET", "/v1/admin/test/requests?tenant=t1", "k-ops", None).await.0, 404);
    // And a commit is answered as ever.
    assert_eq!(call(a, "POST", "/v1/txn", "k1", Some(insert("I1"))).await.0, 200);
}
