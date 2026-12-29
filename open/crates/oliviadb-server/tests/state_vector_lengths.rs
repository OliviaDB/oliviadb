// SPDX-License-Identifier: Apache-2.0
//! Two principals in one namespace, over HTTP and MCP: an item of another principal with a vector
//! of another length does not fail a search whose vector fits other items there, and an expired
//! item counts for no length.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::{App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

async fn post(a: std::net::SocketAddr, key: &str, path: &str, headers: &str, body: &Value) -> (u16, Value) {
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    let b = body.to_string();
    let r = format!(
        "POST {path} HTTP/1.0\r\nhost: t\r\nauthorization: Token {key}\r\ncontent-type: application/json\r\n{headers}content-length: {}\r\n\r\n{b}",
        b.len()
    );
    s.write_all(r.as_bytes()).await.unwrap();
    let mut out = vec![];
    s.read_to_end(&mut out).await.unwrap();
    let text = String::from_utf8_lossy(&out).into_owned();
    let (head, rest) = text.split_once("\r\n\r\n").unwrap();
    (head.split(' ').nth(1).unwrap().parse().unwrap(), serde_json::from_str(rest).unwrap_or(Value::String(rest.into())))
}

/// The state operation `op` as principal `key`: the HTTP status and body, or for MCP the tool's
/// status (200 when it did not fail) and structured result.
async fn state(a: std::net::SocketAddr, mcp: bool, key: &str, op: &str, args: Value) -> (u16, Value) {
    if !mcp {
        return post(a, key, &format!("/v1/state/{op}"), "", &args).await;
    }
    let tool = format!("state_{op}");
    let version = oliviadb_server::mcp::PROTOCOL;
    let headers = format!("accept: application/json, text/event-stream\r\nmcp-protocol-version: {version}\r\nmcp-method: tools/call\r\nmcp-name: {tool}\r\n");
    let params = json!({"name": tool, "arguments": args, "_meta": {"io.modelcontextprotocol/protocolVersion": version}});
    let (st, r) = post(a, key, "/mcp", &headers, &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": params})).await;
    assert_eq!(st, 200, "{tool}: {r}");
    let result = &r["result"];
    let body = result["structuredContent"].clone();
    let status = if result["isError"] == true { body["status"].as_u64().unwrap() as u16 } else { 200 };
    (status, body)
}

#[tokio::test(flavor = "multi_thread")]
async fn another_principals_vector_length_does_not_fail_a_search() {
    let d = std::env::temp_dir().join(format!("oliviadb-server-vector-lengths-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-lengths"))).unwrap());
    let key = |who: &str| ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(who.as_bytes()),
        identity: Identity { tenant: "acme".into(), principal: who.into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        attrs: HashMap::new(),
        act_for: vec![],
    };
    let app = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![key("a"), key("b")] }, Arc::new(MemoryOnly));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));

    let four = json!([1, 0, 0, 0]);
    let five = json!([1, 0, 0, 0, 0]);
    for (mcp, name) in [(false, "http"), (true, "mcp")] {
        let ns = json!([name]);
        let put = |who: &'static str, key: &'static str, vector: &Value, more: Value| {
            let mut args = json!({"namespace": ns, "key": key, "value": {"text": key}, "vector": vector});
            args.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            state(a, mcp, who, "put", args)
        };
        let search = |who: &'static str, vector: &Value| state(a, mcp, who, "search", json!({"namespace_prefix": ns, "vector": vector}));
        let shared = json!({"visibility": "tenant"});

        let (st, r) = put("b", "own", &four, json!({})).await;
        assert_eq!(st, 200, "{name}: {r}");
        let (st, r) = put("a", "theirs", &five, shared.clone()).await;
        assert_eq!(st, 200, "{name}: {r}");
        let (st, r) = search("b", &four).await;
        assert_eq!((st, r["items"].as_array().unwrap().len()), (200, 1), "{name}: {r}");
        assert_eq!((&r["items"][0]["key"], &r["skipped_namespaces"]), (&json!("own"), &json!([[name]])), "{name}: {r}");
        // Nothing fits, and the shared scope keeps one length on write: refused.
        let (st, r) = search("b", &json!([1, 0])).await;
        assert_eq!(st, 422, "{name}: {r}");
        let (st, r) = put("b", "more", &four, shared.clone()).await;
        assert_eq!(st, 422, "{name}: {r}");

        // Once the other item has expired it counts neither on a write nor in a search.
        let (st, r) = put("a", "theirs", &five, json!({"visibility": "tenant", "ttl_ms": 1})).await;
        assert_eq!(st, 200, "{name}: {r}");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        let (st, r) = search("b", &four).await;
        assert_eq!((st, r["items"].as_array().unwrap().len()), (200, 1), "{name}: {r}");
        assert!(r["skipped_namespaces"].is_null(), "{name}: {r}");
        let (st, r) = put("b", "more", &four, shared.clone()).await;
        assert_eq!(st, 200, "{name}: {r}");
    }
    let _ = std::fs::remove_dir_all(d);
}
