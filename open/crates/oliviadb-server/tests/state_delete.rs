// SPDX-License-Identifier: Apache-2.0
//! `state_delete` of one key: what a repeated call does, and `visibility` (docs/mcp.md "Agent
//! state"), over REST and MCP. The expected answers follow from the documents written here and
//! that page's words.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::{App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn key(k: &str, principal: &str) -> ApiKey {
    ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(k.as_bytes()),
        identity: Identity { tenant: "acme".into(), principal: principal.into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        attrs: HashMap::new(),
        act_for: vec![],
    }
}

async fn start(name: &str) -> std::net::SocketAddr {
    let d = std::env::temp_dir().join(format!("oliviadb-state-delete-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-7"))).unwrap());
    let auth = AuthConfig { jwt: None, api_keys: vec![key("k-one", "one"), key("k-two", "two")] };
    let app = App::new(Core::new(mem), auth, Arc::new(MemoryOnly));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));
    a
}

async fn post(a: std::net::SocketAddr, path: &str, k: &str, body: Value) -> (u16, Value) {
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    let b = body.to_string();
    // /mcp as a client of an earlier revision asks it: the version header and no `Mcp-Method`.
    let mcp = if path == "/mcp" { "mcp-protocol-version: 2025-06-18\r\naccept: application/json, text/event-stream\r\n" } else { "" };
    let r = format!(
        "POST {path} HTTP/1.1\r\n{mcp}host: test\r\nconnection: close\r\nauthorization: Token {k}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{b}",
        b.len()
    );
    s.write_all(r.as_bytes()).await.unwrap();
    let mut out = vec![];
    s.read_to_end(&mut out).await.unwrap();
    let text = String::from_utf8_lossy(&out).into_owned();
    let (head, rest) = text.split_once("\r\n\r\n").unwrap();
    (head.split(' ').nth(1).unwrap().parse().unwrap(), serde_json::from_str(rest).unwrap_or(Value::String(rest.into())))
}

/// A tenant document and a private one of the same principal under `n/k`.
async fn both(a: std::net::SocketAddr, k: &str) {
    for (w, vis) in [("tenant", "tenant"), ("private", "private")] {
        let (st, r) = post(a, "/v1/state/put", "k-one", json!({"namespace": ["n"], "key": k, "value": {"w": w}, "visibility": vis})).await;
        assert_eq!(st, 200, "{r}");
    }
}

/// Which document a read of `n/k` shows: its `w`, or the status.
async fn shows(a: std::net::SocketAddr, k: &str) -> String {
    let (st, r) = post(a, "/v1/state/get", "k-one", json!({"namespace": ["n"], "key": k})).await;
    if st == 200 { r["value"]["w"].as_str().unwrap().into() } else { st.to_string() }
}

async fn delete(a: std::net::SocketAddr, who: &str, mut body: Value) -> (u16, Value) {
    body["namespace"] = json!(["n"]);
    post(a, "/v1/state/delete", who, body).await
}

#[tokio::test(flavor = "multi_thread")]
async fn without_visibility_the_answer_says_that_a_tenant_document_remains() {
    let a = start("default").await;
    both(a, "k").await;
    assert_eq!(delete(a, "k-one", json!({"key": "k"})).await, (200, json!({"deleted": 1, "tenant_document_remains": true})));
    assert_eq!(shows(a, "k").await, "tenant");
    // As before 0.7.1: the same call again deletes the tenant document.
    assert_eq!(delete(a, "k-one", json!({"key": "k"})).await, (200, json!({"deleted": 1})));
    assert_eq!(shows(a, "k").await, "404");
    assert_eq!(delete(a, "k-one", json!({"key": "k"})).await, (200, json!({"deleted": 0})));
}

#[tokio::test(flavor = "multi_thread")]
async fn with_visibility_only_that_document_is_touched() {
    let a = start("visibility").await;
    both(a, "p").await;
    let q = json!({"key": "p", "visibility": "private"});
    assert_eq!(delete(a, "k-one", q.clone()).await, (200, json!({"deleted": 1, "tenant_document_remains": true})));
    assert_eq!(delete(a, "k-one", q).await, (200, json!({"deleted": 0, "tenant_document_remains": true})));
    assert_eq!(shows(a, "p").await, "tenant");

    both(a, "t").await;
    let q = json!({"key": "t", "visibility": "tenant"});
    assert_eq!(delete(a, "k-one", q.clone()).await, (200, json!({"deleted": 1})));
    assert_eq!(delete(a, "k-one", q).await, (200, json!({"deleted": 0})));
    assert_eq!(shows(a, "t").await, "private");

    // Another principal's tenant document is refused as before.
    let (st, r) = delete(a, "k-two", json!({"key": "p", "visibility": "tenant"})).await;
    assert_eq!(st, 403, "{r}");
    // Its own answer says nothing of a document it could not delete.
    assert_eq!(delete(a, "k-two", json!({"key": "p", "visibility": "private"})).await, (200, json!({"deleted": 0})));

    for bad in [json!({"prefix": true, "visibility": "private"}), json!({"all": true, "visibility": "tenant"}), json!({"key": "p", "visibility": "team"})] {
        let (st, r) = delete(a, "k-one", bad.clone()).await;
        assert_eq!(st, 422, "{bad}: {r}");
        assert!(r["detail"].as_str().unwrap().contains("visibility"), "{bad}: {r}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_expired_private_document_is_named_in_the_answer() {
    let a = start("expired").await;
    both(a, "k").await;
    let (st, r) = post(a, "/v1/state/put", "k-one", json!({"namespace": ["n"], "key": "k", "value": {"w": "private"}, "ttl_ms": 1})).await;
    assert_eq!(st, 200, "{r}");
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(shows(a, "k").await, "tenant");
    let want = json!({"deleted": 0, "expired_removed": 1, "tenant_document_remains": true});
    assert_eq!(delete(a, "k-one", json!({"key": "k"})).await, (200, want));
    assert_eq!(shows(a, "k").await, "tenant");
}

#[tokio::test(flavor = "multi_thread")]
async fn over_mcp_the_tool_says_the_same_and_is_not_marked_idempotent() {
    let a = start("mcp").await;
    let rpc = |method: &str, params: Value| post(a, "/mcp", "k-one", json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}));
    let (_, list) = rpc("tools/list", json!({})).await;
    let tool = list["result"]["tools"].as_array().unwrap_or_else(|| panic!("{list}")).iter().find(|t| t["name"] == "state_delete").unwrap();
    assert_eq!(tool["annotations"]["idempotentHint"], false);
    assert_eq!(tool["inputSchema"]["properties"]["visibility"]["enum"], json!(["private", "tenant"]));
    let text = tool["description"].as_str().unwrap();
    assert!(text.contains("visibility") && text.contains("again"), "{text}");
    both(a, "k").await;
    let call = json!({"name": "state_delete", "arguments": {"namespace": ["n"], "key": "k", "visibility": "private"}});
    for n in [1, 0] {
        let (_, r) = rpc("tools/call", call.clone()).await;
        assert_eq!(r["result"]["structuredContent"], json!({"deleted": n, "tenant_document_remains": true}), "{r}");
    }
    assert_eq!(shows(a, "k").await, "tenant");
}
