// SPDX-License-Identifier: Apache-2.0
//! Regression tests for #916 (server configuration error messages and HTTP 405 Allow header)
//! and #929 (agent memory, agent state, proposals, and MCP data tools validation and errors).

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config as MemConfig, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::config::Config;
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const SCHEMA: &str = r#"schema ledger version 1
aggregate Account {
  key id: string(8)
  1 balance: decimal(9,2)
}
profile teller for service "svc" {
  get Account/{id}
  list Account
  insert Account
  update Account/{id} fields(balance)
}
profile bot for agent "bot" {
  get Account/{id}
  propose update Account/{id} fields(balance)
}
"#;

async fn http_raw(a: std::net::SocketAddr, key: &str, method: &str, path: &str, body: Option<Value>) -> (u16, String, Value) {
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    let b = body.as_ref().map(|v| v.to_string()).unwrap_or_default();
    let mcp_hdrs = if path == "/mcp" {
        let name = body.as_ref().and_then(|v| v.pointer("/params/name")).and_then(Value::as_str).unwrap_or("");
        format!("mcp-protocol-version: 2026-07-28\r\nmcp-method: tools/call\r\nmcp-name: {name}\r\n")
    } else {
        String::new()
    };
    let r = format!(
        "{method} {path} HTTP/1.1\r\nhost: test\r\nconnection: close\r\nauthorization: Token {key}\r\n{mcp_hdrs}content-type: application/json\r\ncontent-length: {}\r\n\r\n{b}",
        b.len()
    );
    s.write_all(r.as_bytes()).await.unwrap();
    let mut out = vec![];
    s.read_to_end(&mut out).await.unwrap();
    let text = String::from_utf8_lossy(&out).into_owned();
    let (head, rest) = text.split_once("\r\n\r\n").unwrap();
    let st: u16 = head.split(' ').nth(1).unwrap().parse().unwrap();
    (st, head.to_string(), serde_json::from_str(rest).unwrap_or(Value::String(rest.into())))
}

#[test]
fn issue_916_config_messages_name_index_id_scope_and_schema() {
    let good_sha = "a".repeat(64);
    let base = std::env::temp_dir();

    // 1. sha256 of wrong length names index and id.
    let cfg = json!({
        "dir": ":memory:",
        "api_keys": [
            {"id": "ok", "sha256": good_sha, "tenant": "t", "principal": "p", "scopes": ["read"]},
            {"id": "teller", "sha256": "deadbeef", "tenant": "t", "principal": "p2", "scopes": ["read"]}
        ]
    });
    let err = Config::from_value(&base, cfg).err().expect("refused");
    assert!(err.contains("api_keys[1]") && err.contains("teller") && err.contains("64 hexadecimal digits"), "got: {err}");

    // 2. Empty tenant names index and id (not empty brackets `api_keys[]`).
    let cfg = json!({
        "dir": ":memory:",
        "api_keys": [
            {"id": "k0", "sha256": good_sha, "tenant": "", "principal": "p", "scopes": ["read"]}
        ]
    });
    let err = Config::from_value(&base, cfg).err().expect("refused");
    assert!(err.contains("api_keys[0]") && err.contains("k0") && !err.contains("api_keys[]"), "got: {err}");

    // 3. Misspelt scope names index, id, and includes `memory` in accepted scopes.
    let cfg = json!({
        "dir": ":memory:",
        "api_keys": [
            {"id": "writer", "sha256": good_sha, "tenant": "t", "principal": "p", "scopes": ["no-such-scope"]}
        ]
    });
    let err = Config::from_value(&base, cfg).err().expect("refused");
    assert!(err.contains("api_keys[0]") && err.contains("writer") && err.contains("memory"), "got: {err}");

    // 4. Missing schema file is prefixed with `schema:`.
    let cfg = json!({
        "dir": ":memory:",
        "schema": "nope-916-missing.olv",
        "api_keys": [{"id": "k0", "sha256": good_sha, "tenant": "t", "principal": "p", "scopes": ["read"]}]
    });
    let loaded = Config::from_value(&base, cfg).expect("loaded");
    let err = loaded.access_profiles().err().expect("refused");
    assert!(err.starts_with("schema:") && err.contains("nope-916-missing.olv"), "got: {err}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn issue_916_405_allow_header_and_issue_929_validation() {
    let d = std::env::temp_dir().join(format!("oliviadb-916-929-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(MemConfig::new(&d, oliviadb_testkit::key("master-916-929"))).unwrap());
    let key_a = ApiKey {
        id: Some("a".into()),
        expires_ms: None,
        sha256: sha256(b"key-a"),
        identity: Identity { tenant: "t".into(), principal: "svc".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory, Profile::Admin] },
        attrs: HashMap::new(),
        act_for: vec![],
    };
    let key_b = ApiKey {
        id: Some("b".into()),
        expires_ms: None,
        sha256: sha256(b"key-b"),
        identity: Identity { tenant: "t".into(), principal: "other".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        attrs: HashMap::new(),
        act_for: vec![],
    };
    let key_bot = ApiKey {
        id: Some("bot".into()),
        expires_ms: None,
        sha256: sha256(b"key-bot"),
        identity: Identity { tenant: "t".into(), principal: "bot".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        attrs: HashMap::new(),
        act_for: vec![],
    };
    let app = Arc::new(
        App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![key_a, key_b, key_bot] }, Arc::new(MemoryOnly))
            .with_profiles(AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap())
            .with_native_data()
            .unwrap(),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(app, l, None));

    // #916: DELETE /v1/txn returns 405 with an Allow: POST header (RFC 9110 15.5.6).
    let (st, head, _) = http_raw(a, "key-a", "DELETE", "/v1/txn", None).await;
    assert_eq!(st, 405, "{head}");
    assert!(head.to_ascii_lowercase().contains("\r\nallow: post"), "405 must include Allow: POST, got:\n{head}");

    // #929 item 1: memory_assert refuses empty entity, attr, or value with 422.
    for body in [
        json!({"entity": "", "attr": "a", "value": "v", "evidence": "x"}),
        json!({"entity": "e", "attr": "", "value": "v", "evidence": "x"}),
        json!({"entity": "e", "attr": "a", "value": "", "evidence": "x"}),
    ] {
        let (st, _, v) = http_raw(a, "key-a", "POST", "/v1/memory/facts", Some(body.clone())).await;
        assert_eq!(st, 422, "empty fact field should be 422 for {body}, got {st}: {v}");
    }

    // #929 item 2: negative expected_version is 422 on memory_assert and state_put.
    let (st, _, v) =
        http_raw(a, "key-a", "POST", "/v1/memory/facts", Some(json!({"entity": "e", "attr": "a", "value": "v", "evidence": "x", "expected_version": -1})))
            .await;
    assert_eq!(st, 422, "memory_assert negative expected_version should be 422: {v}");
    let (st, _, v) =
        http_raw(a, "key-a", "POST", "/v1/state/put", Some(json!({"namespace": ["n"], "key": "k", "value": {"a": 1}, "expected_version": -1}))).await;
    assert_eq!(st, 422, "state_put negative expected_version should be 422: {v}");

    // #929 item 3: recall budget below 16 is 422.
    let (st, _, v) = http_raw(a, "key-a", "POST", "/v1/memory/recall", Some(json!({"query": "x", "budget": 1}))).await;
    assert_eq!(st, 422, "recall budget 1 should be 422: {v}");

    // #929 item 4: memory_query max_rows above 1000 is 422.
    let (st, _, v) = http_raw(a, "key-a", "POST", "/v1/memory/query", Some(json!({"sql": "SELECT id FROM memory.episodes", "max_rows": 5000}))).await;
    assert_eq!(st, 422, "memory_query max_rows 5000 should be 422: {v}");

    // #929 item 5: memory_read cursor of another principal is 422 (not 200 empty).
    for i in 0..3 {
        let (st, _, v) = http_raw(
            a,
            "key-a",
            "POST",
            "/v1/memory/remember",
            Some(json!({"thread": "th1", "step_id": format!("s{i}"), "text": format!("episode number {i}"), "visibility": "tenant"})),
        )
        .await;
        assert_eq!(st, 200, "{v}");
    }
    let (st, _, page1) = http_raw(a, "key-a", "POST", "/v1/memory/read", Some(json!({"thread": "th1", "limit": 1}))).await;
    assert_eq!(st, 200, "{page1}");
    let cursor = page1["next"].as_str().expect("next cursor");
    // Same principal continues fine.
    let (st, _, page2) = http_raw(a, "key-a", "POST", "/v1/memory/read", Some(json!({"thread": "th1", "limit": 1, "cursor": cursor}))).await;
    assert_eq!(st, 200, "{page2}");
    assert_eq!(page2["episodes"].as_array().unwrap().len(), 1);
    // Another principal using that cursor gets 422.
    let (st, _, bad) = http_raw(a, "key-b", "POST", "/v1/memory/read", Some(json!({"thread": "th1", "limit": 1, "cursor": cursor}))).await;
    assert_eq!(st, 422, "memory_read cursor of another principal should be 422: {bad}");

    // #929 item 6: state limit as string is 422.
    let (st, _, v) = http_raw(a, "key-a", "POST", "/v1/state/list", Some(json!({"namespace": ["n"], "limit": "2"}))).await;
    assert_eq!(st, 422, "state_list string limit should be 422: {v}");

    // #929 item 7: durability: "fast" and visibility: null on remember are 422.
    let (st, _, v) =
        http_raw(a, "key-a", "POST", "/v1/memory/remember", Some(json!({"thread": "t", "step_id": "d1", "text": "hi", "durability": "fast"}))).await;
    assert_eq!(st, 422, "durability fast should be 422: {v}");
    let (st, _, v) = http_raw(a, "key-a", "POST", "/v1/memory/remember", Some(json!({"thread": "t", "step_id": "v1", "text": "hi", "visibility": null}))).await;
    assert_eq!(st, 422, "visibility null should be 422: {v}");

    // #929 item 8: unknown field in state/put items[0] (even named expected_version) is 422, not 409.
    let (st, _, v) =
        http_raw(a, "key-a", "POST", "/v1/state/put", Some(json!({"namespace": ["n"], "items": [{"key": "a", "value": {}, "expected_version": 0}]}))).await;
    assert_eq!(st, 422, "unknown field expected_version in items[0] must be 422, not 409: {v}");

    // #929 item 9: POST /v1/proposals refuses unknown members with 422.
    let (st, _, v) = http_raw(a, "key-a", "POST", "/v1/aggregates/Account/A1", Some(json!({"fields": {"balance": "1.00"}}))).await;
    assert_eq!(st, 201, "{v}");
    let (st, _, v) = http_raw(
        a,
        "key-bot",
        "POST",
        "/v1/proposals",
        Some(json!({"reason": "r", "bogus": 1, "ops": [{"op": "update", "path": "Account/A1", "fields": {"balance": "2.00"}}]})),
    )
    .await;
    assert_eq!(st, 422, "proposal with unknown member bogus should be 422: {v}");

    // #929 item 10: MCP explain: "plan" on aggregate_txn does not say HTTP "use GET", and explain: "bogus" on aggregate_read is 422.
    let (st, _, v) = http_raw(
        a,
        "key-a",
        "POST",
        "/mcp",
        Some(json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": "aggregate_txn", "_meta": {"io.modelcontextprotocol/protocolVersion": "2026-07-28"}, "arguments": {"ops": [{"op": "update", "path": "Account/A1", "fields": {"balance": "2.00"}}], "explain": "plan"}}
        })),
    )
    .await;
    assert_eq!(st, 200, "{v}");
    let msg = v["result"]["content"][0]["text"].as_str().unwrap_or("");
    assert!(!msg.contains("use GET"), "MCP answer must not use HTTP wording: {v}");
    assert!(msg.contains("aggregate_read") && msg.contains("dli_read"), "MCP answer should name tools that support explain: plan: {v}");
    assert_eq!(v["result"]["structuredContent"]["status"], 422, "{v}");

    let (st, _, v) = http_raw(
        a,
        "key-a",
        "POST",
        "/mcp",
        Some(json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": {"name": "aggregate_read", "_meta": {"io.modelcontextprotocol/protocolVersion": "2026-07-28"}, "arguments": {"path": "Account/A1", "explain": "bogus"}}
        })),
    )
    .await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["result"]["structuredContent"]["status"], 422, "MCP bogus explain should be 422, not 400: {v}");

    let _ = std::fs::remove_dir_all(&d);
}
