// SPDX-License-Identifier: Apache-2.0
//! MCP over HTTP for clients of the revisions 2025-06-18 and 2025-11-25 (issue 80). Expected
//! values come from the specification of each revision
//! (https://modelcontextprotocol.io/specification/<revision>/):
//! basic/lifecycle ("Version Negotiation": same version when supported, else another supported
//! one; the `initialize` result's fields; `notifications/initialized`), basic/transports
//! ("Sending Messages to the Server": a notification gets 202 without a body, a request one JSON
//! object; "Session Management": the session id is optional ("MAY"); "Protocol Version Header":
//! an unsupported `MCP-Protocol-Version` gets 400; "Listening for Messages": GET is 405 when the
//! server offers no stream), server/tools (`tools/list`, `tools/call`, `structuredContent`).

#![allow(dead_code)]

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, JwtConfig, sha256};
use oliviadb_server::{App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const V: &str = "2026-07-28";

async fn raw(a: std::net::SocketAddr, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> (u16, String, Value) {
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    let mut h = format!(
        "{method} {path} HTTP/1.1\r\nhost: {a}\r\nconnection: close\r\ncontent-type: application/json\r\naccept: application/json, text/event-stream\r\n"
    );
    for (k, v) in headers {
        h.push_str(&format!("{k}: {v}\r\n"));
    }
    h.push_str(&format!("content-length: {}\r\n\r\n{body}", body.len()));
    s.write_all(h.as_bytes()).await.unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    let (head, b) = out.split_once("\r\n\r\n").unwrap();
    (head.split(' ').nth(1).unwrap().parse().unwrap(), head.to_lowercase(), serde_json::from_str(b).unwrap_or(Value::Null))
}

async fn start(name: &str, jwt: bool) -> (std::net::SocketAddr, std::path::PathBuf) {
    let d = std::env::temp_dir().join(format!("oliviadb-server-earlier-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let core = Core::new(Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-disc"))).unwrap()));
    let k = ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(b"key-a"),
        identity: Identity { tenant: "acme".into(), principal: "agent-a".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        attrs: HashMap::new(),
        act_for: vec![],
    };
    let jwt = jwt.then(|| JwtConfig {
        issuer: "https://issuer.test".into(),
        audience: "https://db.example/mcp".into(),
        jwks: json!({"keys": []}),
        tenant_claim: "t".into(),
        default_tenant: None,
        teams_claim: "g".into(),
        attr_claims: HashMap::new(),
        ..Default::default()
    });
    let app = App::new(core, AuthConfig { jwt, api_keys: vec![k] }, Arc::new(MemoryOnly));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));
    (a, d)
}

fn client_headers(version: Option<&'static str>) -> Vec<(&'static str, &'static str)> {
    // What a client of these revisions sends: no Mcp-Method, no Mcp-Name, no _meta version.
    let mut h = vec![("authorization", "Token key-a")];
    if let Some(v) = version {
        h.push(("mcp-protocol-version", v));
    }
    h
}

fn rpc(id: u64, method: &str, params: Value) -> String {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string()
}

async fn session_of(version: &'static str) {
    let (a, d) = start(&format!("earlier-{version}"), false).await;
    // initialize: no protocol version header yet; the same version comes back.
    let init = rpc(1, "initialize", json!({"protocolVersion": version, "capabilities": {}, "clientInfo": {"name": "c", "version": "1"}}));
    let (st, h, v) = raw(a, "POST", "/mcp", &client_headers(None), &init).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["result"]["protocolVersion"], json!(version), "{v}");
    assert_eq!(v["result"]["serverInfo"]["name"], json!("oliviadb-mcp"));
    assert!(v["result"]["capabilities"]["tools"].is_object(), "{v}");
    assert!(v["result"]["instructions"].is_string());
    assert!(v["result"].get("resultType").is_none() && v["result"].get("supportedVersions").is_none(), "{v}");
    assert!(!h.contains("mcp-session-id"), "no session id is assigned (the specification makes it optional): {h}");
    // initialized: 202, no body.
    let n = json!({"jsonrpc": "2.0", "method": "notifications/initialized"}).to_string();
    let (st, _, v) = raw(a, "POST", "/mcp", &client_headers(Some(version)), &n).await;
    assert_eq!((st, v), (202, Value::Null));
    // ping
    let (st, _, v) = raw(a, "POST", "/mcp", &client_headers(Some(version)), &rpc(2, "ping", json!({}))).await;
    assert_eq!((st, &v["result"]), (200, &json!({})), "{v}");
    // tools/list without _meta, Mcp-Method or Mcp-Name.
    let (st, _, v) = raw(a, "POST", "/mcp", &client_headers(Some(version)), &rpc(3, "tools/list", json!({}))).await;
    assert_eq!(st, 200, "{v}");
    let tools = v["result"]["tools"].as_array().unwrap();
    assert!(tools.iter().any(|t| t["name"] == "memory_recall"), "{v}");
    for k in ["resultType", "ttlMs", "cacheScope"] {
        assert!(v["result"].get(k).is_none(), "{k} is not part of {version}: {v}");
    }
    // tools/call: write then read back.
    let call = rpc(
        4,
        "tools/call",
        json!({"name": "memory_remember", "arguments": {"step_id": "s1", "thread": "t", "text": "The widget service runs on port 9090.",
               "facts": [{"entity": "widget", "attr": "port", "value": "9090"}]}}),
    );
    let (st, _, v) = raw(a, "POST", "/mcp", &client_headers(Some(version)), &call).await;
    assert_eq!(st, 200, "{v}");
    assert!(v["result"]["content"][0]["text"].is_string() && v["result"].get("resultType").is_none(), "{v}");
    assert_ne!(v["result"]["isError"], json!(true), "{v}");
    let call = rpc(5, "tools/call", json!({"name": "memory_recall", "arguments": {"query": "widget port"}}));
    let (st, _, v) = raw(a, "POST", "/mcp", &client_headers(Some(version)), &call).await;
    assert_eq!(st, 200, "{v}");
    assert!(v["result"]["content"][0]["text"].as_str().unwrap().contains("9090"), "{v}");
    // An unknown tool is a protocol error, as in both revisions' tools page.
    let (_, _, v) = raw(a, "POST", "/mcp", &client_headers(Some(version)), &rpc(6, "tools/call", json!({"name": "no_such", "arguments": {}}))).await;
    assert_eq!(v["error"]["code"], json!(-32602), "{v}");
    // server/discover is not part of these revisions.
    let (_, _, v) = raw(a, "POST", "/mcp", &client_headers(Some(version)), &rpc(7, "server/discover", json!({}))).await;
    assert_eq!(v["error"]["code"], json!(-32601), "{v}");
    // GET offers no stream: 405.
    let (st, _, _) = raw(a, "GET", "/mcp", &client_headers(Some(version)), "").await;
    assert_eq!(st, 405);
    let _ = std::fs::remove_dir_all(d);
}

#[tokio::test(flavor = "multi_thread")]
async fn client_of_2025_06_18() {
    session_of("2025-06-18").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn client_of_2025_11_25() {
    session_of("2025-11-25").await;
}

/// Version negotiation: a version the server does not serve is answered with one it does (the
/// latest of the earlier revisions); an unsupported `MCP-Protocol-Version` is 400.
#[tokio::test(flavor = "multi_thread")]
async fn negotiation_and_unsupported_versions() {
    let (a, d) = start("earlier-neg", false).await;
    for asked in ["2024-11-05", "2025-03-26", "2099-01-01"] {
        let init = rpc(1, "initialize", json!({"protocolVersion": asked, "capabilities": {}, "clientInfo": {"name": "c", "version": "1"}}));
        let (st, _, v) = raw(a, "POST", "/mcp", &client_headers(None), &init).await;
        assert_eq!((st, &v["result"]["protocolVersion"]), (200, &json!("2025-11-25")), "{asked}: {v}");
    }
    let (st, _, v) = raw(a, "POST", "/mcp", &client_headers(Some("2025-03-26")), &rpc(2, "tools/list", json!({}))).await;
    assert_eq!(st, 400, "{v}");
    let _ = std::fs::remove_dir_all(d);
}

/// A client of revision 2026-07-28 is unaffected: `initialize` with its header is still not found.
#[tokio::test(flavor = "multi_thread")]
async fn current_revision_is_unchanged() {
    let (a, d) = start("earlier-cur", false).await;
    let mut h = client_headers(Some("2026-07-28"));
    h.push(("mcp-method", "initialize"));
    let (st, _, v) = raw(a, "POST", "/mcp", &h, &rpc(1, "initialize", json!({"protocolVersion": "2026-07-28"}))).await;
    assert_eq!((st, v["error"]["code"].as_i64()), (404, Some(-32601)), "{v}");
    let _ = std::fs::remove_dir_all(d);
}

/// A body without `id` is taken (202) only when it is a JSON-RPC notification: MCP 2025-11-25,
/// basic/transports, "Sending Messages to the Server" ("If the server cannot accept the input,
/// it MUST return an HTTP error status code"), JSON-RPC 2.0 section 5.1 (-32600 Invalid
/// Request). Members a notification adds are not a reason to refuse it, and a query string is
/// not part of the protocol.
#[tokio::test(flavor = "multi_thread")]
async fn a_body_that_is_no_json_rpc_message_is_refused() {
    let (a, _dir) = start("no-message", false).await;
    for version in [None, Some("2025-11-25")] {
        let headers = client_headers(version);
        for body in [r#"{"zzz_unknown":1}"#, r#"{"jsonrpc":"2.0"}"#, r#"{"method":"notifications/initialized"}"#] {
            let (status, _, v) = raw(a, "POST", "/mcp", &headers, body).await;
            assert_eq!(status, 400, "{version:?} {body}");
            assert_eq!(v["error"]["code"], -32600, "{v}");
            assert!(v.get("id").is_none_or(Value::is_null), "{v}");
        }
        let note = r#"{"jsonrpc":"2.0","method":"notifications/initialized","zzz_unknown":1}"#;
        assert_eq!(raw(a, "POST", "/mcp?zzz_unknown=1", &headers, note).await.0, 202, "{version:?}");
    }
}
