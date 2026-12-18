// SPDX-License-Identifier: Apache-2.0
//! MCP over HTTP, issues 57-60: method lookup before parameter validation, discovery that does
//! not advertise what the transport does not serve, a watch that can be read without a stream,
//! and the OAuth protected resource metadata. Expected values come from the MCP specification
//! revision 2026-07-28 (https://modelcontextprotocol.io/specification/2026-07-28):
//! basic/transports/streamable-http ("unknown method: 404, -32601"), basic/versioning
//! ("an error to initialize names the supported versions"), server/resources ("subscribe"),
//! basic/authorization/authorization-server-discovery ("WWW-Authenticate resource_metadata",
//! "well-known URI"); and RFC 9728 sections 3 and 5.1.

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

fn msg(method: &str, params: Value, with_meta: bool) -> String {
    let mut p = params;
    if with_meta {
        p["_meta"] = json!({"io.modelcontextprotocol/protocolVersion": V});
    }
    json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": p}).to_string()
}

async fn start(name: &str, jwt: bool) -> (std::net::SocketAddr, std::path::PathBuf) {
    start_aud(name, jwt.then_some("https://db.example/mcp")).await
}

async fn start_aud(name: &str, audience: Option<&str>) -> (std::net::SocketAddr, std::path::PathBuf) {
    let d = std::env::temp_dir().join(format!("oliviadb-server-discovery-{name}-{}", std::process::id()));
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
    let jwt = audience.map(|aud| JwtConfig {
        issuer: "https://issuer.test".into(),
        audience: aud.into(),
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

fn hdr<'a>(m: &'a str, method: &'a str) -> Vec<(&'a str, &'a str)> {
    let _ = m;
    vec![("authorization", "Token key-a"), ("mcp-protocol-version", V), ("mcp-method", method)]
}

/// JSON-RPC 2.0 §5.1 distinguishes invalid JSON from an invalid Request. The MCP
/// Streamable HTTP revisions we serve take one message per POST, not an array.
#[tokio::test]
async fn issue_173_mcp_rejects_batches_as_invalid_requests_not_parse_errors() {
    let (a, d) = start("batch", false).await;
    for (body, code) in [("[", -32700), ("[]", -32600), (r#"[1, {"jsonrpc":"2.0","id":1,"method":"tools/list"}]"#, -32600)] {
        let (st, _, v) = raw(a, "POST", "/mcp", &hdr("", "tools/list"), body).await;
        assert_eq!((st, v["error"]["code"].as_i64()), (400, Some(code)), "{body}: {v}");
        assert_eq!(v.get("id"), Some(&Value::Null), "{v}");
    }
    std::fs::remove_dir_all(d).unwrap();
}

/// Issue 57: `initialize` is "Method not found" with or without `_meta`, and the error names the
/// versions served.
#[tokio::test(flavor = "multi_thread")]
async fn initialize_is_method_not_found_with_or_without_meta() {
    let (a, d) = start("init", false).await;
    for with_meta in [false, true] {
        let body = msg("initialize", json!({"protocolVersion": V, "capabilities": {}, "clientInfo": {"name": "e", "version": "1"}}), with_meta);
        let (st, _, v) = raw(a, "POST", "/mcp", &hdr("", "initialize"), &body).await;
        assert_eq!((st, v["error"]["code"].as_i64()), (404, Some(-32601)), "with_meta={with_meta}: {v}");
        assert_eq!(v["error"]["data"]["supportedVersions"], json!([V]));
        assert!(v["error"]["message"].as_str().unwrap().contains("server/discover"));
    }
    let _ = std::fs::remove_dir_all(d);
}

/// Issues 58 and 60: over HTTP `server/discover` does not advertise resource subscriptions, and
/// `memory_watch` does not send the agent to `subscriptions/listen`.
#[tokio::test(flavor = "multi_thread")]
async fn http_discovery_and_watch_description_match_what_is_served() {
    let (a, d) = start("disc", false).await;
    let (st, _, v) = raw(a, "POST", "/mcp", &hdr("", "server/discover"), &msg("server/discover", json!({}), true)).await;
    assert_eq!(st, 200);
    assert_eq!(v["result"]["capabilities"]["resources"]["subscribe"], json!(false), "{v}");
    let (_, _, v) = raw(a, "POST", "/mcp", &hdr("", "tools/list"), &msg("tools/list", json!({}), true)).await;
    let tools = v["result"]["tools"].as_array().unwrap();
    let w = tools.iter().find(|t| t["name"] == "memory_watch").unwrap()["description"].as_str().unwrap();
    assert!(!w.contains("subscribe to its URI with subscriptions/listen"), "{w}");
    assert!(w.contains("resources/read") && w.contains("/v1/watches/{id}/events"), "{w}");
    let _ = std::fs::remove_dir_all(d);
}

/// Issue 59 with OAuth configured: the 401 carries `resource_metadata`, the metadata is served
/// without credentials at both well-known URIs and names the authorization server.
#[tokio::test(flavor = "multi_thread")]
async fn oauth_metadata_is_discoverable_without_credentials() {
    let (a, d) = start("oauth", true).await;
    let (st, h, _) = raw(a, "POST", "/mcp", &[], "{}").await;
    assert_eq!(st, 401);
    assert!(
        h.contains("www-authenticate: bearer realm=\"oliviadb\", resource_metadata=\"https://db.example/.well-known/oauth-protected-resource/mcp\""),
        "{h}"
    );
    assert!(h.contains("www-authenticate: token realm=\"oliviadb\""), "{h}");
    for path in ["/.well-known/oauth-protected-resource", "/.well-known/oauth-protected-resource/mcp"] {
        let (st, _, v) = raw(a, "GET", path, &[], "").await;
        assert_eq!(st, 200, "{path}");
        assert_eq!(v["authorization_servers"], json!(["https://issuer.test"]));
        assert_eq!(v["resource"], json!("https://db.example/mcp"));
    }
    // RFC 9728 section 3.3: the resource is the identifier the well-known URI was made from.
    let (st, _, v) = raw(a, "GET", "/.well-known/oauth-protected-resource/other", &[], "").await;
    assert_eq!((st, v["resource"].as_str()), (200, Some("https://db.example/other")), "{v}");
    let _ = std::fs::remove_dir_all(d);
}

/// Issue 273 item 3: with an audience that is the bare origin, the 401 on `/mcp` still names the
/// document suffixed with `/mcp` (RFC 9728 section 3.3), whose `resource` is the endpoint URL.
#[tokio::test(flavor = "multi_thread")]
async fn the_401_on_mcp_names_the_path_suffixed_document_for_an_origin_audience() {
    let (a, d) = start_aud("oauth-origin", Some("https://db.example")).await;
    let (st, h, _) = raw(a, "POST", "/mcp", &[], "{}").await;
    assert_eq!(st, 401);
    assert!(h.contains("resource_metadata=\"https://db.example/.well-known/oauth-protected-resource/mcp\""), "{h}");
    let (st, _, v) = raw(a, "GET", "/.well-known/oauth-protected-resource/mcp", &[], "").await;
    assert_eq!((st, v["resource"].as_str()), (200, Some("https://db.example/mcp")), "{v}");
    let _ = std::fs::remove_dir_all(d);
}

/// Issue 59 without OAuth: the 401 names the schemes; the metadata route says OAuth is off.
#[tokio::test(flavor = "multi_thread")]
async fn without_oauth_the_401_names_the_schemes() {
    let (a, d) = start("nooauth", false).await;
    let (st, h, _) = raw(a, "POST", "/mcp", &[], "{}").await;
    assert_eq!(st, 401);
    assert!(h.contains("token realm=\"oliviadb\"") && h.contains("bearer realm=\"oliviadb\""), "{h}");
    assert!(!h.contains("resource_metadata"), "{h}");
    let (st, _, v) = raw(a, "GET", "/.well-known/oauth-protected-resource", &[], "").await;
    assert_eq!(st, 404, "{v}");
    let _ = std::fs::remove_dir_all(d);
}
