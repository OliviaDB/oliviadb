// SPDX-License-Identifier: Apache-2.0
//! An argument of agent state and memory of another type or out of its range is refused (422),
//! naming it, and nothing is written (OliviaDB/oliviadb#927): taken as absent, a `ttl_ms` given
//! as text kept for ever what was meant to expire.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::{App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

async fn post(a: std::net::SocketAddr, path: &str, body: &Value) -> (u16, Value) {
    post_as(a, "key", path, body).await
}

async fn post_as(a: std::net::SocketAddr, key: &str, path: &str, body: &Value) -> (u16, Value) {
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    let b = body.to_string();
    let r =
        format!("POST {path} HTTP/1.0\r\nhost: t\r\nauthorization: Token {key}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{b}", b.len());
    s.write_all(r.as_bytes()).await.unwrap();
    let mut out = vec![];
    s.read_to_end(&mut out).await.unwrap();
    let text = String::from_utf8_lossy(&out).into_owned();
    let (head, rest) = text.split_once("\r\n\r\n").unwrap();
    (head.split(' ').nth(1).unwrap().parse().unwrap(), serde_json::from_str(rest).unwrap_or(Value::String(rest.into())))
}

async fn refused(a: std::net::SocketAddr, path: &str, body: Value, says: &str) {
    let (st, r) = post(a, path, &body).await;
    assert_eq!(st, 422, "{path} {body}: {r}");
    assert!(r["detail"].as_str().unwrap_or_default().contains(says), "{path} {body}: {r}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_argument_is_refused_and_nothing_is_written() {
    let d = std::env::temp_dir().join(format!("oliviadb-server-wrong-args-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-args"))).unwrap());
    let key = ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(b"key"),
        identity: Identity { tenant: "acme".into(), principal: "app".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        attrs: HashMap::new(),
        act_for: vec![],
    };
    let app = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![key] }, Arc::new(MemoryOnly));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));

    let ns = json!(["ttl"]);
    let ttl = "ttl_ms: a whole number of ms, at least 1";
    for bad in [json!(0), json!(-1), json!("60000"), json!(1.5), json!(true)] {
        refused(a, "/v1/state/put", json!({"namespace": ns, "key": "k", "value": {"a": 1}, "ttl_ms": bad}), ttl).await;
        refused(a, "/v1/state/append", json!({"namespace": ns, "value": {"a": 1}, "ttl_ms": bad}), ttl).await;
        refused(a, "/v1/state/put", json!({"namespace": ns, "items": [{"key": "i0", "value": {}}, {"key": "i1", "value": {}, "ttl_ms": bad}]}), ttl).await;
    }
    // A time to live too large to add to the clock wrapped, and the document written was expired
    // at once: there is a maximum of 100 years of 365 days (spec server-limits.md 14).
    const MOST: u64 = 3_153_600_000_000;
    let over = "ttl_ms: a whole number of ms, at most 3153600000000";
    for bad in [MOST + 1, 1 << 63, u64::MAX] {
        refused(a, "/v1/state/put", json!({"namespace": ns, "key": "k", "value": {"a": 1}, "ttl_ms": bad}), over).await;
        refused(a, "/v1/state/append", json!({"namespace": ns, "value": {"a": 1}, "ttl_ms": bad}), over).await;
        refused(a, "/v1/state/put", json!({"namespace": ns, "items": [{"key": "i0", "value": {}}, {"key": "i1", "value": {}, "ttl_ms": bad}]}), over).await;
    }
    // A version that is not one must not make the write unconditional.
    refused(a, "/v1/state/put", json!({"namespace": ns, "key": "k", "value": {}, "expected_version": "one"}), "expected_version: ").await;
    refused(a, "/v1/state/put", json!({"namespace": ns, "key": "k", "value": {}, "shared": "true"}), "shared: true or false").await;
    refused(a, "/v1/state/list", json!({"namespace": ns, "limit": "5"}), "limit: a whole number").await;
    refused(a, "/v1/state/list", json!({"namespace": ns, "reverse": 1}), "reverse: true or false").await;
    refused(a, "/v1/state/search", json!({"namespace_prefix": ns, "filter": {"a": {"$ge": 1}}}), "$gte").await;
    refused(a, "/v1/memory/recall", json!({"query": "x", "budget": "100"}), "budget: ").await;
    refused(a, "/v1/memory/search", json!({"query": "x", "limit": 2.5}), "limit: ").await;
    refused(a, "/v1/memory/query", json!({"sql": "SELECT 1", "max_rows": "10"}), "max_rows: ").await;
    refused(a, "/v1/memory/recall", json!({"query": "x", "min_ts": "yesterday"}), "min_ts: ").await;
    let (st, r) = post(a, "/v1/state/list", &json!({"namespace": ns})).await;
    assert_eq!((st, &r["items"]), (200, &json!([])), "nothing was written: {r}");

    // The maximum itself is taken, and the document is there.
    let (st, r) = post(a, "/v1/state/put", &json!({"namespace": ["ttl", "most"], "key": "k", "value": {"v": 1}, "ttl_ms": MOST})).await;
    assert_eq!(st, 200, "{r}");
    let (st, r) = post(a, "/v1/state/get", &json!({"namespace": ["ttl", "most"], "key": "k"})).await;
    assert_eq!((st, &r["value"]), (200, &json!({"v": 1})), "{r}");
    // The accepted forms, and a null as a member not given.
    let (st, r) = post(a, "/v1/state/put", &json!({"namespace": ns, "key": "k", "value": {}, "ttl_ms": 60000, "expected_version": null})).await;
    assert_eq!(st, 200, "{r}");
    let (st, r) = post(a, "/v1/state/put", &json!({"namespace": ns, "key": "k", "value": {}, "expected_version": "1"})).await;
    assert_eq!(st, 200, "{r}");
    let _ = std::fs::remove_dir_all(d);
}

/// An App with two administrators, for the erasure and its confirmation.
async fn admins(name: &str) -> (std::net::SocketAddr, std::path::PathBuf) {
    let d = std::env::temp_dir().join(format!("oliviadb-server-wrong-args-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-args"))).unwrap());
    let key = |k: &str| ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(k.as_bytes()),
        identity: Identity {
            tenant: "acme".into(),
            principal: format!("p-{k}"),
            teams: vec![],
            profiles: vec![Profile::Read, Profile::Memory, Profile::Admin],
        },
        attrs: HashMap::new(),
        act_for: vec![],
    };
    let app = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![key("key"), key("key2")] }, Arc::new(MemoryOnly));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));
    (a, d)
}

/// A `namespace` left out is the root namespace, the same as `[]`, and the published schema
/// says so; deleting a whole subtree needs it said.
#[tokio::test(flavor = "multi_thread")]
async fn a_namespace_left_out_is_the_root_but_not_for_a_subtree() {
    let (a, d) = admins("namespace").await;
    let (st, r) = post(a, "/v1/state/put", &json!({"key": "k", "value": {}})).await;
    assert_eq!(st, 200, "{r}");
    let (st, r) = post(a, "/v1/state/get", &json!({"namespace": [], "key": "k"})).await;
    assert_eq!(st, 200, "{r}");
    refused(a, "/v1/state/delete", json!({"prefix": true}), "namespace: required with prefix true").await;
    refused(a, "/v1/state/delete", json!({"namespace": [], "key": "k", "prefix": true}), "key: not combined with prefix true").await;
    let (st, r) = post(a, "/v1/state/list", &json!({})).await;
    assert_eq!((st, r["items"].as_array().map(|i| i.len())), (200, Some(1)), "nothing was deleted: {r}");
    let (st, r) = post(a, "/v1/state/delete", &json!({"namespace": [], "prefix": true})).await;
    assert_eq!((st, &r["deleted"]), (200, &json!(1)), "{r}");
    let api: Value = serde_json::from_str(include_str!("../openapi/oliviadb-api.openapi.json")).unwrap();
    for tool in ["state_put", "state_update", "state_append", "state_delete", "state_get", "state_get_many", "state_list", "state_search"] {
        let s = &api["components"]["schemas"][format!("{tool}_request")];
        let ns = if tool == "state_search" { "namespace_prefix" } else { "namespace" };
        assert!(!s["required"].as_array().is_some_and(|r| r.iter().any(|x| x == ns)), "{tool}: {ns} is optional");
        assert_eq!(s["properties"][ns]["default"], json!([]), "{tool}");
    }
    let _ = std::fs::remove_dir_all(d);
}

/// `confirm: false` on the call that carries the confirmed `request_state` does not erase.
#[tokio::test(flavor = "multi_thread")]
async fn an_erasure_said_not_to_run_does_not_run() {
    let (a, d) = admins("confirm").await;
    let (st, r) = post(a, "/v1/memory/remember", &json!({"thread": "t", "step_id": "s", "text": "Bo Ek lives in Rome.", "entities": ["Bo Ek"]})).await;
    assert_eq!(st, 200, "{r}");
    let (st, r) = post(a, "/v1/admin/subjects/erase", &json!({"entity": "Bo Ek"})).await;
    assert_eq!(st, 202, "{r}");
    let url = r["input_required"]["confirm"]["params"]["url"].as_str().unwrap().to_string();
    let state = r["request_state"].clone();
    // Without a public_url the confirmation is named under a placeholder host.
    let path = &format!("/v1/admin/confirmations/{}", url.rsplit('/').next().unwrap());
    let (st, c) = post_as(a, "key2", path, &json!({})).await;
    assert_eq!(st, 200, "{c}");
    refused(a, "/v1/admin/subjects/erase", json!({"entity": "Bo Ek", "request_state": state, "confirm": false}), "confirm").await;
    let (st, r) = post(a, "/v1/admin/subjects/export", &json!({"entity": "Bo Ek"})).await;
    assert_eq!(st, 200, "the subject is still there: {r}");
    let (st, r) = post(a, "/v1/admin/subjects/erase", &json!({"entity": "Bo Ek", "request_state": state, "confirm": true})).await;
    assert_eq!(st, 200, "the confirmation is not used up by the refusal: {r}");
    let _ = std::fs::remove_dir_all(d);
}
