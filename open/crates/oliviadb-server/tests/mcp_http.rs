// SPDX-License-Identifier: Apache-2.0
//! MCP over HTTP (`POST /mcp`, Streamable HTTP of revision 2026-07-28) over a real
//! socket. Expected statuses and error codes are the transport specification's
//! (`basic/transports/streamable-http.mdx`: header validation 400 / -32020, unsupported
//! version 400 / -32022, unknown method 404 / -32601, notifications 202, GET and DELETE
//! 405, a foreign `Origin` 403); results equal the stdio server's answer to the same
//! message for the same identity (one implementation, two transports); profiles hold
//! over HTTP as on stdio.

use oliviadb_mcp::{Core, Identity, Profile, Server};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::{App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const V: &str = "2026-07-28";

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

/// A raw request: (status, body as JSON or Null).
async fn req(a: std::net::SocketAddr, method: &str, headers: &[(&str, &str)], body: &str) -> (u16, Value) {
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    let default_host = a.to_string();
    let host = headers.iter().find(|(k, _)| *k == "host").map_or(default_host.as_str(), |(_, v)| *v);
    let mut h = format!(
        "{method} /mcp HTTP/1.1\r\nhost: {host}\r\nconnection: close\r\ncontent-type: application/json\r\naccept: application/json, text/event-stream\r\n"
    );
    for (k, v) in headers.iter().filter(|(k, _)| *k != "host") {
        h.push_str(&format!("{k}: {v}\r\n"));
    }
    h.push_str(&format!("content-length: {}\r\n\r\n{body}", body.len()));
    s.write_all(h.as_bytes()).await.unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    let (head, b) = out.split_once("\r\n\r\n").unwrap();
    (head.split(' ').nth(1).unwrap().parse().unwrap(), serde_json::from_str(b).unwrap_or(Value::Null))
}

fn msg(id: u64, method: &str, mut params: Value) -> Value {
    params["_meta"] = json!({"io.modelcontextprotocol/protocolVersion": V, "io.modelcontextprotocol/clientInfo": {"name": "t", "version": "1"}, "io.modelcontextprotocol/clientCapabilities": {}});
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_over_http() {
    let d = std::env::temp_dir().join(format!("oliviadb-server-mcp-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let core = Core::new(Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-9"))).unwrap()));
    let auth =
        AuthConfig { jwt: None, api_keys: vec![key("key-a", "agent-a", vec![Profile::Read, Profile::Memory]), key("key-ro", "agent-ro", vec![Profile::Read])] };
    let mut app = App::new(core.clone(), auth, Arc::new(MemoryOnly));
    app.mcp_origin = oliviadb_server::mcp::origin_from_public_url("https://db.example/proxy");
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));
    let std_headers = |m: &'static str, name: Option<&'static str>| {
        let mut v = vec![("authorization", "Token key-a"), ("mcp-protocol-version", V), ("mcp-method", m)];
        if let Some(n) = name {
            v.push(("mcp-name", n));
        }
        v
    };

    // Discovery and the tool list: as the stdio server answers for the same identity.
    let stdio = Server::session(
        core.clone(),
        Identity { tenant: "acme".into(), principal: "agent-a".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
    )
    // The network server adds the SQL engine behind memory_query; the stdio server has none.
    .with_memory_sql(std::sync::Arc::new(oliviadb_server::memquery::SqlEngine::default()))
    // HTTP serves no subscriptions/listen stream (discovery and the watch tools say so).
    .without_listen();
    for (i, m) in ["server/discover", "tools/list"].into_iter().enumerate() {
        let body = msg(i as u64 + 1, m, json!({}));
        let (st, r) = req(a, "POST", &std_headers(m, None), &body.to_string()).await;
        assert_eq!(st, 200, "{r}");
        assert_eq!(r, stdio.handle(&body)[0], "{m}");
    }

    // A tool call writes; a second call reads it back through memory.
    let rem = msg(
        3,
        "tools/call",
        json!({"name": "memory_remember", "arguments": {"step_id": "s1", "thread": "t1", "text": "Ann works at Acme.", "entities": ["Ann"], "facts": [{"entity": "Ann", "attr": "employer", "value": "Acme"}]}}),
    );
    let (st, r) = req(a, "POST", &std_headers("tools/call", Some("memory_remember")), &rem.to_string()).await;
    assert_eq!(st, 200, "{r}");
    assert!(r["result"]["isError"] != json!(true) && r["result"]["structuredContent"]["episode"].is_string(), "{r}");
    let path = msg(4, "tools/call", json!({"name": "memory_browse", "arguments": {"path": "ENTITY=Ann"}}));
    let (st, r) = req(a, "POST", &std_headers("tools/call", Some("=?base64?bWVtb3J5X2Jyb3dzZQ==?=")), &path.to_string()).await;
    assert_eq!(st, 200, "{r}");
    assert!(r["result"].to_string().contains("Acme"), "{r}");

    // Profiles: the read-only key does not get the writing tool (as on stdio).
    let mut ro = std_headers("tools/call", Some("memory_remember"));
    ro[0] = ("authorization", "Token key-ro");
    let (st, r) = req(a, "POST", &ro, &rem.to_string()).await;
    assert_eq!((st, r["error"]["code"].as_i64()), (400, Some(-32602)), "{r}");

    // Header validation: missing, mismatching.
    let (st, r) = req(a, "POST", &[("authorization", "Token key-a"), ("mcp-method", "tools/list")], &msg(5, "tools/list", json!({})).to_string()).await;
    assert_eq!((st, r["error"]["code"].as_i64()), (400, Some(-32020)), "{r}");
    let (st, r) = req(a, "POST", &std_headers("tools/call", Some("memory_recall")), &path.to_string()).await;
    assert_eq!((st, r["error"]["code"].as_i64()), (400, Some(-32020)), "{r}");
    let (st, r) = req(a, "POST", &std_headers("tools/list", None), &msg(6, "prompts/list", json!({})).to_string()).await;
    assert_eq!((st, r["error"]["code"].as_i64()), (400, Some(-32020)), "{r}");
    let (st, r) = req(a, "POST", &std_headers("tools/call", None), &path.to_string()).await;
    assert_eq!((st, r["error"]["code"].as_i64()), (400, Some(-32020)), "{r}");
    // An unsupported version, an unknown method.
    let mut old = msg(7, "tools/list", json!({}));
    old["params"]["_meta"]["io.modelcontextprotocol/protocolVersion"] = json!("2025-03-26");
    let (st, r) =
        req(a, "POST", &[("authorization", "Token key-a"), ("mcp-protocol-version", "2025-03-26"), ("mcp-method", "tools/list")], &old.to_string()).await;
    assert_eq!((st, r["error"]["code"].as_i64()), (400, Some(-32022)), "{r}");
    assert_eq!(r["error"]["data"]["supported"], json!([V, "2025-06-18", "2025-11-25"]));
    // An earlier revision's client: `Mcp-Method` and `Mcp-Name` are not required, but when
    // sent they must agree with the body (as on the current path).
    let legacy_list = json!({"jsonrpc": "2.0", "id": 20, "method": "tools/list", "params": {}});
    let legacy_call = json!({"jsonrpc": "2.0", "id": 21, "method": "tools/call", "params": {"name": "memory_browse", "arguments": {"path": "ENTITY=Ann"}}});
    let lh = |extra: &[(&'static str, &'static str)]| {
        let mut v = vec![("authorization", "Token key-a"), ("mcp-protocol-version", "2025-06-18")];
        v.extend_from_slice(extra);
        v
    };
    let (st, r) = req(a, "POST", &lh(&[]), &legacy_list.to_string()).await;
    assert_eq!((st, r["error"].is_null()), (200, true), "{r}");
    let (st, r) = req(a, "POST", &lh(&[("mcp-method", "tools/list")]), &legacy_list.to_string()).await;
    assert_eq!((st, r["error"].is_null()), (200, true), "{r}");
    let (st, r) = req(a, "POST", &lh(&[("mcp-method", "tools/call")]), &legacy_list.to_string()).await;
    assert_eq!((st, r["error"]["code"].as_i64()), (400, Some(-32020)), "{r}");
    let (st, r) = req(a, "POST", &lh(&[("mcp-method", "tools/call"), ("mcp-name", "memory_browse")]), &legacy_call.to_string()).await;
    assert_eq!((st, r["error"].is_null()), (200, true), "{r}");
    let (st, r) = req(a, "POST", &lh(&[("mcp-method", "tools/call"), ("mcp-name", "memory_recall")]), &legacy_call.to_string()).await;
    assert_eq!((st, r["error"]["code"].as_i64()), (400, Some(-32020)), "{r}");
    let (st, r) = req(a, "POST", &lh(&[("mcp-name", "memory_browse")]), &legacy_list.to_string()).await;
    assert_eq!((st, r["error"]["code"].as_i64()), (400, Some(-32020)), "{r}");
    let (st, r) = req(a, "POST", &std_headers("no/such", None), &msg(8, "no/such", json!({})).to_string()).await;
    assert_eq!((st, r["error"]["code"].as_i64()), (404, Some(-32601)), "{r}");
    // A notification: 202, no body.
    let (st, r) =
        req(a, "POST", &[("authorization", "Token key-a")], &json!({"jsonrpc": "2.0", "method": "notifications/progress", "params": {}}).to_string()).await;
    assert_eq!((st, r), (202, Value::Null));
    // No standalone stream, no sessions; a foreign origin; no credentials.
    assert_eq!(req(a, "GET", &[("authorization", "Token key-a")], "").await.0, 405);
    assert_eq!(req(a, "DELETE", &[("authorization", "Token key-a")], "").await.0, 405);
    let mut evil = std_headers("tools/list", None);
    evil.push(("origin", "https://evil.example"));
    assert_eq!(req(a, "POST", &evil, &msg(9, "tools/list", json!({})).to_string()).await.0, 403);
    let mut untrusted = std_headers("tools/list", None);
    untrusted.extend([("host", "untrusted.example"), ("origin", "https://untrusted.example")]);
    assert_eq!(req(a, "POST", &untrusted, &msg(9, "tools/list", json!({})).to_string()).await.0, 403);
    let mut ok = std_headers("tools/list", None);
    ok.push(("origin", "https://db.example"));
    assert_eq!(req(a, "POST", &ok, &msg(10, "tools/list", json!({})).to_string()).await.0, 200);
    assert_eq!(req(a, "POST", &std_headers("tools/list", None)[1..], &msg(11, "tools/list", json!({})).to_string()).await.0, 401);
    let _ = std::fs::remove_dir_all(&d);
}

/// The console's files are served without credentials and hold no data; operator reports
/// need the admin profile and a provider that has them (memory alone has none: 404).
#[tokio::test(flavor = "multi_thread")]
async fn reorg_tools_available_to_an_operator_on_a_memory_only_server() {
    let dir = std::env::temp_dir().join(format!("oliviadb-mcp-reorg-{}", std::process::id()));
    let core = Core::new(Arc::new(Memory::open(Config::new(&dir, oliviadb_testkit::key("master-reorg"))).unwrap()));
    let auth = AuthConfig { jwt: None, api_keys: vec![key("k-admin", "ops", vec![Profile::Admin]), key("k-reader", "reader", vec![Profile::Read])] };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = listener.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(App::new(core, auth, Arc::new(MemoryOnly))), listener, None));
    for (auth, offer) in [("Token k-admin", true), ("Token k-reader", false)] {
        let body = msg(1, "tools/list", json!({})).to_string();
        let headers = [("authorization", auth), ("mcp-protocol-version", V), ("mcp-method", "tools/list")];
        let (st, res) = req(a, "POST", &headers, &body).await;
        assert_eq!(st, 200);
        let tools = res["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.iter().any(|t| t["name"] == "admin_reorg_start"), offer);
        assert_eq!(tools.iter().any(|t| t["name"] == "admin_reorg_status"), offer);
    }
    let body = msg(1, "tools/call", json!({"name": "admin_reorg_start", "arguments": {}})).to_string();
    let headers = [("authorization", "Token k-admin"), ("mcp-protocol-version", V), ("mcp-method", "tools/call"), ("mcp-name", "admin_reorg_start")];
    let (st, res) = req(a, "POST", &headers, &body).await;
    assert_eq!(st, 200);
    assert_eq!(res["result"]["structuredContent"]["state"], "running", "{res}");
    let id = res["result"]["structuredContent"]["id"].as_str().unwrap();
    let body = msg(2, "tools/call", json!({"name": "admin_reorg_status", "arguments": {"id": id}})).to_string();
    let mut headers = headers;
    headers[3].1 = "admin_reorg_status";
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        loop {
            let (st, res) = req(a, "POST", &headers, &body).await;
            assert_eq!(st, 200);
            let report = &res["result"]["structuredContent"];
            if report["state"] != "running" {
                assert_eq!(report["state"], "complete", "{res}");
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("reorg finished");
}

#[tokio::test(flavor = "multi_thread")]
async fn console_and_reports() {
    let d = std::env::temp_dir().join(format!("oliviadb-server-console-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let core = Core::new(Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-9"))).unwrap()));
    let auth =
        AuthConfig { jwt: None, api_keys: vec![key("key-adm", "op", vec![Profile::Read, Profile::Admin]), key("key-ro", "agent-ro", vec![Profile::Read])] };
    let app = App::new(core, auth, Arc::new(MemoryOnly));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));
    let get = |path: &'static str, k: Option<&'static str>| async move {
        let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
        let auth = k.map(|k| format!("authorization: Token {k}\r\n")).unwrap_or_default();
        s.write_all(format!("GET {path} HTTP/1.1\r\nhost: {a}\r\nconnection: close\r\n{auth}\r\n").as_bytes()).await.unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).await.unwrap();
        out
    };
    let page = get("/console", None).await;
    assert!(page.starts_with("HTTP/1.1 200") && page.to_ascii_lowercase().contains("content-security-policy"), "{page}");
    assert!(get("/console/app.js", None).await.starts_with("HTTP/1.1 200"));
    assert!(get("/console/app.css", None).await.starts_with("HTTP/1.1 200"));
    assert!(get("/v1/admin/stats", None).await.starts_with("HTTP/1.1 401"));
    assert!(get("/v1/admin/stats", Some("key-ro")).await.starts_with("HTTP/1.1 403"));
    // The open server's own report over its storage (no provider report here).
    let c = get("/v1/admin/check", Some("key-adm")).await;
    assert!(c.starts_with("HTTP/1.1 200") && c.contains("\"result\":\"clean\""), "{c}");
    // The read-only layouts view: a tab of the page, reading the admin route it needs.
    assert!(page.contains("data-tab=\"layouts\""), "{page}");
    assert!(get("/console/app.js", None).await.contains("\"/v1/admin/layouts\""));
    assert!(get("/v1/admin/layouts", Some("key-ro")).await.starts_with("HTTP/1.1 403"));
    let l = get("/v1/admin/layouts", Some("key-adm")).await;
    assert!(l.starts_with("HTTP/1.1 200") && l.contains("\"layouts\":[]"), "{l}");
    let _ = std::fs::remove_dir_all(&d);
}

/// `state_update` over REST: concurrent increments of one tally are all counted.
#[tokio::test(flavor = "multi_thread")]
async fn state_update_counts_every_increment() {
    let d = std::env::temp_dir().join(format!("oliviadb-server-update-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let core = Core::new(Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-9"))).unwrap()));
    let auth = AuthConfig { jwt: None, api_keys: vec![key("key-a", "agent-a", vec![Profile::Read, Profile::Memory])] };
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(App::new(core, auth, Arc::new(MemoryOnly))), l, None));
    let body = json!({"namespace": ["stats"], "key": "calls", "ops": [{"op": "inc", "path": "/n", "by": 1}]}).to_string();
    let tasks: Vec<_> = (0..4)
        .map(|_| {
            let body = body.clone();
            tokio::spawn(async move {
                for _ in 0..10 {
                    let (st, r) = post_update(a, body.clone()).await;
                    assert_eq!(st, 200, "{r}");
                }
            })
        })
        .collect();
    for t in tasks {
        t.await.unwrap();
    }
    let (st, r) = post_update(a, json!({"namespace": ["stats"], "key": "calls", "ops": [{"op": "inc", "path": "/n", "by": 0}]}).to_string()).await;
    assert_eq!(st, 200, "{r}");
    assert_eq!(r["value"]["n"], json!(40), "{r}");
    // create: false on a missing document is refused.
    let (st, _) =
        post_update(a, json!({"namespace": ["stats"], "key": "none", "ops": [{"op": "inc", "path": "/n", "by": 1}], "create": false}).to_string()).await;
    assert!(st >= 400);
    let _ = std::fs::remove_dir_all(&d);
}

async fn post_update(a: std::net::SocketAddr, body: String) -> (u16, Value) {
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    s.write_all(
        format!("POST /v1/state/update HTTP/1.1\r\nhost: {a}\r\nconnection: close\r\nauthorization: Token key-a\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}", body.len()).as_bytes(),
    )
    .await
    .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    let (head, b) = out.split_once("\r\n\r\n").unwrap();
    (head.split(' ').nth(1).unwrap().parse::<u16>().unwrap(), serde_json::from_str::<Value>(b).unwrap_or(Value::Null))
}

/// A transport header that appears more than once is refused with 400 / -32020 whatever the
/// order and whether the values agree: an intermediary that routes or authorises by
/// `Mcp-Method` / `Mcp-Name` may read another occurrence than the server does (spec
/// `basic/transports/streamable-http.mdx`, "Server Validation": a header value must match the
/// body; RFC 9110 section 5.3: repeated field lines are one comma-separated list, which names
/// no method).
#[tokio::test(flavor = "multi_thread")]
async fn a_repeated_transport_header_is_refused() {
    let d = std::env::temp_dir().join(format!("oliviadb-server-mcp-dup-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let core = Core::new(Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-9"))).unwrap()));
    let auth = AuthConfig { jwt: None, api_keys: vec![key("key-a", "agent-a", vec![Profile::Read, Profile::Memory])] };
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(App::new(core, auth, Arc::new(MemoryOnly))), l, None));
    let list = msg(1, "tools/list", json!({})).to_string();
    let call = msg(2, "tools/call", json!({"name": "memory_recall", "arguments": {"query": "x"}})).to_string();
    let auth = ("authorization", "Token key-a");
    // The control: one header of each is served.
    let (st, _) = req(a, "POST", &[auth, ("mcp-protocol-version", V), ("mcp-method", "tools/list")], &list).await;
    assert_eq!(st, 200);
    for (what, headers, body) in [
        ("two Mcp-Method, the body's value first", vec![auth, ("mcp-protocol-version", V), ("mcp-method", "tools/list"), ("mcp-method", "tools/call")], &list),
        ("two Mcp-Method, the body's value last", vec![auth, ("mcp-protocol-version", V), ("mcp-method", "tools/call"), ("mcp-method", "tools/list")], &list),
        ("two equal Mcp-Method", vec![auth, ("mcp-protocol-version", V), ("mcp-method", "tools/list"), ("mcp-method", "tools/list")], &list),
        ("two MCP-Protocol-Version", vec![auth, ("mcp-protocol-version", V), ("mcp-protocol-version", V), ("mcp-method", "tools/list")], &list),
        (
            "two Mcp-Name",
            vec![auth, ("mcp-protocol-version", V), ("mcp-method", "tools/call"), ("mcp-name", "memory_recall"), ("mcp-name", "memory_search")],
            &call,
        ),
    ] {
        let (st, b) = req(a, "POST", &headers, body).await;
        assert_eq!((st, &b["error"]["code"]), (400, &json!(-32020)), "{what}: {b}");
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// Issue 265: a tools/call without `Mcp-Name` is refused with a message that names the value the
/// header must hold (the tool name of the body), not only that the header is missing.
#[tokio::test(flavor = "multi_thread")]
async fn a_missing_mcp_name_header_names_the_expected_value() {
    let d = std::env::temp_dir().join(format!("oliviadb-server-mcp-name-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let core = Core::new(Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-9"))).unwrap()));
    let auth = AuthConfig { jwt: None, api_keys: vec![key("key-a", "agent-a", vec![Profile::Read, Profile::Memory])] };
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(App::new(core, auth, Arc::new(MemoryOnly))), l, None));
    let call = msg(2, "tools/call", json!({"name": "memory_recall", "arguments": {"query": "x"}})).to_string();
    let headers = [("authorization", "Token key-a"), ("mcp-protocol-version", V), ("mcp-method", "tools/call")];
    let (st, b) = req(a, "POST", &headers, &call).await;
    assert_eq!((st, &b["error"]["code"]), (400, &json!(-32020)), "{b}");
    let m = b["error"]["message"].as_str().unwrap_or_default();
    assert!(m.contains("Mcp-Name header missing") && m.contains("tool name") && m.contains("'memory_recall'"), "{m}");
    let _ = std::fs::remove_dir_all(&d);
}

/// Issue 168: an MCP call is audited with its protocol, the tool and the data it names (never
/// the values), and a refused key is told apart by its id or a hash prefix.
#[tokio::test(flavor = "multi_thread")]
async fn mcp_audit_names_the_tool_and_the_path() {
    #[derive(Clone, Default)]
    struct Log(Arc<std::sync::Mutex<Vec<u8>>>);
    impl std::io::Write for Log {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let d = std::env::temp_dir().join(format!("oliviadb-server-mcp-audit-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let core = Core::new(Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-9"))).unwrap()));
    let auth = AuthConfig { jwt: None, api_keys: vec![key("key-a", "agent-a", vec![Profile::Read, Profile::Memory])] };
    let log = Log::default();
    let app = App::new(core, auth, Arc::new(MemoryOnly)).with_audit(Box::new(log.clone()));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));
    let call = msg(1, "tools/call", json!({"name": "memory_browse", "arguments": {"path": "ENTITY=Ann", "note": "secret value"}}));
    let h = |k: &'static str| vec![("authorization", k), ("mcp-protocol-version", V), ("mcp-method", "tools/call"), ("mcp-name", "memory_browse")];
    let (st, _) = req(a, "POST", &h("Token key-a"), &call.to_string()).await;
    assert_eq!(st, 200);
    let (st, _) = req(a, "POST", &h("Token not-a-key"), &call.to_string()).await;
    assert_eq!(st, 401);
    let text = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    let lines: Vec<Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let ok = lines.iter().find(|l| l["status"] == 200).unwrap_or_else(|| panic!("{text}"));
    assert_eq!(ok["protocol"], "mcp", "{ok}");
    assert_eq!((ok["mcp"][0]["tool"].as_str(), ok["mcp"][0]["path"].as_str()), (Some("memory_browse"), Some("ENTITY=Ann")), "{ok}");
    assert!(!text.contains("secret value") && !text.contains("key-a"), "{text}");
    let bad = lines.iter().find(|l| l["status"] == 401).unwrap();
    let want = format!("sha256:{}", sha256(b"not-a-key").iter().take(4).map(|b| format!("{b:02x}")).collect::<String>());
    assert_eq!(bad["key"], json!(want), "{bad}");
    assert!(!text.contains("not-a-key"), "{text}");
    let _ = std::fs::remove_dir_all(&d);
}

/// OliviaDB/oliviadb#273: the audit line says how each message ended. A tool the server refused
/// (a `memory_attribute` without the admin profile, a `memory_erase_subject` with a request
/// state that is not valid, as a replayed or foreign one is) is `isError`, a JSON-RPC error has
/// its code, and only a call that worked has neither.
#[tokio::test(flavor = "multi_thread")]
async fn mcp_audit_says_which_calls_were_refused() {
    #[derive(Clone, Default)]
    struct Log(Arc<std::sync::Mutex<Vec<u8>>>);
    impl std::io::Write for Log {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let d = std::env::temp_dir().join(format!("oliviadb-server-mcp-audit2-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let core = Core::new(Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-9"))).unwrap()));
    let auth = AuthConfig {
        jwt: None,
        api_keys: vec![
            key("key-a", "agent-a", vec![Profile::Read, Profile::Memory]),
            key("key-admin", "admin", vec![Profile::Read, Profile::Memory, Profile::Admin]),
        ],
    };
    let log = Log::default();
    let app = App::new(core, auth, Arc::new(MemoryOnly)).with_audit(Box::new(log.clone()));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));
    let call = |id: u64, tool: &str, args: Value| msg(id, "tools/call", json!({"name": tool, "arguments": args}));
    let post = |key: &'static str, tool: &'static str, body: Value| async move {
        let h = vec![("authorization", key), ("mcp-protocol-version", V), ("mcp-method", "tools/call"), ("mcp-name", tool)];
        req(a, "POST", &h, &body.to_string()).await
    };
    // A call that works.
    let (st, b) = post("Token key-a", "memory_browse", call(1, "memory_browse", json!({"path": "ENTITY=Ann"}))).await;
    assert_eq!((st, &b["result"]["isError"]), (200, &Value::Null), "{b}");
    // Refused: the admin profile is missing.
    let (st, b) = post("Token key-a", "memory_attribute", call(2, "memory_attribute", json!({"attr": "tags", "cardinality": "many"}))).await;
    assert_eq!((st, &b["result"]["isError"]), (200, &json!(true)), "{b}");
    // Refused: a request state that is not valid (a replayed or foreign one fails the same way).
    let mut erase = call(3, "memory_erase_subject", json!({"entity": "Eve"}));
    erase["params"]["requestState"] = json!("not-a-state");
    let (st, b) = post("Token key-admin", "memory_erase_subject", erase).await;
    assert_eq!((st, &b["result"]["isError"]), (200, &json!(true)), "{b}");
    // A JSON-RPC error: no such tool.
    let (_, b) = post("Token key-a", "no_such_tool", call(4, "no_such_tool", json!({}))).await;
    assert!(b["error"]["code"].is_i64() || b["result"]["isError"] == json!(true), "{b}");
    let text = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    let lines: Vec<Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let of = |tool: &str| lines.iter().map(|l| &l["mcp"][0]).find(|m| m["tool"] == tool).unwrap_or_else(|| panic!("{tool}: {text}"));
    let ok = of("memory_browse");
    assert!(ok.get("isError").is_none() && ok.get("error").is_none(), "a call that worked is logged as such: {ok}");
    assert_eq!(of("memory_attribute")["isError"], json!(true), "{text}");
    assert_eq!(of("memory_erase_subject")["isError"], json!(true), "{text}");
    let unknown = of("no_such_tool");
    assert!(unknown["isError"] == json!(true) || unknown["error"].is_i64(), "{unknown}");
    let _ = std::fs::remove_dir_all(&d);
}
