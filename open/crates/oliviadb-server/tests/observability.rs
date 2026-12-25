// SPDX-License-Identifier: Apache-2.0
//! OTLP protobuf/HTTP and gRPC against an in-process collector. The remote parent
//! is a fixture of W3C Trace Context §3.2, not a correlation inferred from the logs.

#[path = "support/collector.rs"]
mod collector;

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory, ReplicationGate};
use oliviadb_observe::otlp::{Config as OtlpConfig, Otlp, Transport};
use oliviadb_server::auth::{ApiKey, AuthConfig, Caller, sha256};
use oliviadb_server::wire::{self, op, route};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const PARENT: &str = "00-11111111111111111111111111111111-2222222222222222-01";
const KEY: &str = "RECORD-KEY";
const VALUE: &str = "RECORD-PII";
const TOKEN: &str = "fixture-not-a-secret";
const SCHEMA: &str = r#"schema data version 1
aggregate Doc {
    key id: string(16)
    1 title: string(24) pii(name)
}
profile read for service "fixture" {
    get Doc/{id}
    list Doc limit 100
    insert Doc
    pii masked
}
"#;

// A standby that confirms writes immediately; exercise both request-side replication gates.
struct Confirmed;
impl ReplicationGate for Confirmed {
    fn admit(&self) -> Result<(), String> {
        Ok(())
    }
    fn wait_replicated(&self, _: u64) -> Result<(), String> {
        Ok(())
    }
    fn visible_ts(&self) -> u64 {
        u64::MAX
    }
    fn wait_state_replicated(&self, _: u64) -> Result<(), String> {
        Ok(())
    }
}

fn fixture(dir: &std::path::Path, otlp: &Otlp, hot: bool) -> Arc<App> {
    fixture_audited(dir, otlp, hot, None)
}

fn fixture_audited(dir: &std::path::Path, otlp: &Otlp, hot: bool, audit: Option<Box<dyn std::io::Write + Send>>) -> Arc<App> {
    let mut config = Config::new(dir, oliviadb_testkit::key("observation fixture"));
    if hot {
        config.gate = Some(Arc::new(Confirmed));
    }
    let mem = Arc::new(Memory::open(config).unwrap());
    let identity =
        Identity { tenant: "fixture".into(), principal: "fixture".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory, Profile::Admin] };
    let api_key =
        |token: &str, identity| ApiKey { id: None, expires_ms: None, sha256: sha256(token.as_bytes()), identity, attrs: Default::default(), act_for: vec![] };
    let mut reader = identity.clone();
    reader.profiles = vec![Profile::Read];
    let auth = AuthConfig { jwt: None, api_keys: vec![api_key(TOKEN, identity.clone()), api_key("read-only-fixture", reader)] };
    let mut app = App::new(Core::new(mem), auth, Arc::new(MemoryOnly));
    if let Some(audit) = audit {
        app = app.with_audit(audit);
    }
    let app =
        app.with_observability(otlp).with_profiles(AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap()).with_native_data().unwrap();
    let caller = Caller { key_id: None, identity, user: None, attrs: Default::default(), method: "api-key" };
    let path = format!("/v1/aggregates/Doc/{KEY}");
    let body = json!({"fields": {"title": VALUE}}).to_string();
    let (st, _) = oliviadb_server::native::handle(&app, &caller, "POST", &path, &BTreeMap::new(), body.as_bytes()).unwrap().unwrap();
    assert_eq!(st, 201);
    Arc::new(if hot { app.with_hot_profiling() } else { app })
}

async fn http(at: std::net::SocketAddr, method: &str, path: &str, token: &str, meta: &str, body: &str) -> (u16, Value) {
    let mut conn = tokio::net::TcpStream::connect(at).await.unwrap();
    let request = format!(
        "{method} {path} HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\nauthorization: Token {token}\r\ntraceparent: {PARENT}\r\n{meta}content-length: {}\r\n\r\n{body}",
        body.len()
    );
    conn.write_all(request.as_bytes()).await.unwrap();
    let mut data = String::new();
    conn.read_to_string(&mut data).await.unwrap();
    let (head, body) = data.split_once("\r\n\r\n").unwrap();
    (head.split_whitespace().nth(1).unwrap().parse().unwrap(), serde_json::from_str(body).unwrap())
}

async fn read_frame(conn: &mut tokio::io::DuplexStream) -> wire::Frame {
    let head = conn.read_u32().await.unwrap();
    let mut bytes = vec![0; head as usize];
    conn.read_exact(&mut bytes).await.unwrap();
    let frame = [head.to_be_bytes().as_slice(), &bytes].concat();
    wire::parse(&frame, 1 << 24).unwrap().unwrap().0
}

async fn requests(app: &Arc<App>) {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = l.local_addr().unwrap();
    let server = tokio::spawn(oliviadb_server::serve(app.clone(), l, None));
    let path = format!("/v1/aggregates/Doc/{KEY}?profile=explain");
    let (status, reply) = http(at, "GET", &path, TOKEN, "", "").await;
    assert_eq!(status, 200);
    assert_eq!(reply["plan"], json!({"path":"Doc", "access":"point", "index":"primary", "segments_visited":1}));
    assert!(reply["stats"]["reads"].as_u64().unwrap() >= 1);
    assert!(!reply.to_string().contains(KEY) && !reply.to_string().contains(VALUE));
    assert_eq!(http(at, "GET", &path, "read-only-fixture", "", "").await.0, 403);
    assert_eq!(http(at, "GET", "/v1/admin/hot", "read-only-fixture", "", "").await.0, 403);
    let (status, hot) = http(at, "GET", "/v1/admin/hot?limit=1", TOKEN, "", "").await;
    assert_eq!(status, 200);
    assert_eq!(hot["aggregates"], json!([{"id":"Doc", "count_lower_bound":1}]));
    assert_eq!(hot["keys"][0]["id"].as_str().unwrap().len(), 32);
    assert!(!hot.to_string().contains(KEY));
    // Issue 257: `explain=plan` is the name of `profile=explain`; `explain=stats` of `profile=stats`.
    let renamed = format!("/v1/aggregates/Doc/{KEY}?explain=plan");
    let (status, again) = http(at, "GET", &renamed, TOKEN, "", "").await;
    assert_eq!((status, &again["plan"]), (200, &reply["plan"]));
    let (status, stats) = http(at, "GET", &format!("/v1/aggregates/Doc/{KEY}?explain=stats"), TOKEN, "", "").await;
    assert!(status == 200 && stats["result"].is_object() && stats["stats"].is_object(), "{stats}");
    assert_eq!(http(at, "GET", &renamed, "read-only-fixture", "", "").await.0, 403);

    let mcp_path = format!("Doc/{KEY}");
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
        "_meta": {"io.modelcontextprotocol/protocolVersion": oliviadb_server::mcp::PROTOCOL},
        "name": "aggregate_read", "arguments": {"path": mcp_path, "profile": "explain"}
    }})
    .to_string();
    let meta = format!("mcp-protocol-version: {}\r\nmcp-method: tools/call\r\nmcp-name: aggregate_read\r\n", oliviadb_server::mcp::PROTOCOL);
    let (status, mcp) = http(at, "POST", "/mcp", TOKEN, &meta, &body).await;
    assert_eq!(status, 200, "{mcp}");
    assert_eq!(mcp["result"]["structuredContent"]["plan"], reply["plan"]);
    assert!(!mcp.to_string().contains(VALUE));

    let body = json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {
        "_meta": {"io.modelcontextprotocol/protocolVersion": oliviadb_server::mcp::PROTOCOL},
        "name": "profile_hot", "arguments": {"limit": 1}
    }})
    .to_string();
    let meta = format!("mcp-protocol-version: {}\r\nmcp-method: tools/call\r\nmcp-name: profile_hot\r\n", oliviadb_server::mcp::PROTOCOL);
    let (_, summary) = http(at, "POST", "/mcp", TOKEN, &meta, &body).await;
    assert_eq!(summary["result"]["structuredContent"]["keys"][0]["id"], hot["keys"][0]["id"]);
    let (_, refused) = http(at, "POST", "/mcp", "read-only-fixture", &meta, &body).await;
    assert!(refused["error"].is_object() || refused["result"]["isError"] == true, "{refused}");

    let body = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {
        "_meta": {"io.modelcontextprotocol/protocolVersion": oliviadb_server::mcp::PROTOCOL},
        "name": "memory_remember", "arguments": {"text": VALUE, "thread": "fixture", "step_id": "once"}
    }})
    .to_string();
    let meta = format!("mcp-protocol-version: {}\r\nmcp-method: tools/call\r\nmcp-name: memory_remember\r\n", oliviadb_server::mcp::PROTOCOL);
    let (status, write) = http(at, "POST", "/mcp", TOKEN, &meta, &body).await;
    assert_eq!(status, 200);
    assert!(write["error"].is_null() && write["result"]["isError"] != true, "{write}");

    // Issue 609: `explain` of `aggregate_txn` is the request statistics, and the transaction is applied (the tool is a write
    // tool whatever it is asked to explain).
    let body = json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {
        "_meta": {"io.modelcontextprotocol/protocolVersion": oliviadb_server::mcp::PROTOCOL},
        "name": "aggregate_txn", "arguments": {"explain": "stats", "ops": [{"op": "insert", "path": "Doc/EXPLAINED", "fields": {"title": "kept"}}]}
    }})
    .to_string();
    let meta = format!("mcp-protocol-version: {}\r\nmcp-method: tools/call\r\nmcp-name: aggregate_txn\r\n", oliviadb_server::mcp::PROTOCOL);
    let (status, txn) = http(at, "POST", "/mcp", TOKEN, &meta, &body).await;
    assert!(status == 200 && txn["error"].is_null() && txn["result"]["isError"] != true, "{txn}");
    assert!(txn["result"]["structuredContent"]["stats"].is_object(), "{txn}");
    let (status, node) = http(at, "GET", "/v1/aggregates/Doc/EXPLAINED", TOKEN, "", "").await;
    assert_eq!(status, 200, "the explained transaction was applied: {node}");

    let (mut client, session) = wire_client(app).await;
    let mut req = vec![route::GET];
    wire::put_lp(&mut req, mcp_path.as_bytes());
    wire::put_map(&mut req, &BTreeMap::from([("traceparent".into(), PARENT.into()), ("profile".into(), "stats".into())]));
    wire::put_lp(&mut req, &[]);
    client.write_all(&wire::frame(op::REQUEST, 2, &req)).await.unwrap();
    let f = read_frame(&mut client).await;
    assert_eq!(f.op, op::JSON);
    let mut r = wire::Rd::new(&f.body);
    assert_eq!(r.u16().unwrap(), 200);
    let v: Value = serde_json::from_slice(r.lp().unwrap()).unwrap();
    assert_eq!(v["result"]["key"]["id"], KEY);
    assert!(v["stats"]["bytes"].as_u64().unwrap() > 0);
    let mut req = vec![route::PROFILE_HOT];
    wire::put_lp(&mut req, &[]);
    wire::put_map(&mut req, &BTreeMap::new());
    wire::put_lp(&mut req, &[]);
    client.write_all(&wire::frame(op::REQUEST, 2, &req)).await.unwrap();
    assert_eq!(read_frame(&mut client).await.op, op::JSON);
    drop(client);
    session.await.unwrap();
    server.abort();
}

async fn wire_client(app: &Arc<App>) -> (tokio::io::DuplexStream, tokio::task::JoinHandle<()>) {
    let (mut client, socket) = tokio::io::duplex(16 * 1024);
    let session = tokio::spawn(wire::session(app.clone(), socket, None, wire::Limits::default(), false));
    let mut hello = vec![0, 1, 0, 1];
    wire::put_map(&mut hello, &BTreeMap::new());
    client.write_all(&wire::frame(op::HELLO, 1, &hello)).await.unwrap();
    assert_eq!(read_frame(&mut client).await.op, op::READY);
    let mut auth = Vec::new();
    wire::put_lp(&mut auth, b"token");
    wire::put_lp(&mut auth, TOKEN.as_bytes());
    client.write_all(&wire::frame(op::AUTH, 1, &auth)).await.unwrap();
    assert_eq!(read_frame(&mut client).await.op, op::AUTH_OK);
    (client, session)
}

fn exercise(transport: Transport, ratio: f64, tag: &str) {
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let (endpoint, rx) = rt.block_on(collector::start(true));
    let otlp = Otlp::start(&OtlpConfig { transport: Some(transport), endpoint: Some(endpoint), ratio, ..OtlpConfig::default() }, "obs-test").unwrap();
    // Create a fresh directory, not an existing fixture. Only remove our own directory.
    let dir = std::env::temp_dir().join(format!("oliviadb-otlp-{tag}-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let app = fixture(&dir, &otlp, true);
    rt.block_on(async { tokio::time::timeout(std::time::Duration::from_secs(10), requests(&app)).await }).unwrap();
    otlp.flush().unwrap();
    let (traces, metrics) = collector::collected(&rx);
    if ratio == 0.0 {
        assert!(traces.is_empty(), "ratio zero ignores even an upstream sampled bit");
    } else {
        for protocol in ["http", "mcp", "native"] {
            let parent = traces.iter().find(|s| {
                s.trace_id == [0x11; 16]
                    && s.parent_span_id == [0x22; 8]
                    && s.attributes.iter().any(|a| {
                        use opentelemetry_proto::tonic::common::v1::any_value::Value::StringValue;
                        a.key == "oliviadb.protocol" && a.value.as_ref().and_then(|v| v.value.as_ref()) == Some(&StringValue(protocol.into()))
                    })
                    && traces.iter().any(|c| c.parent_span_id == s.span_id && c.name == "storage.read")
            });
            assert!(parent.is_some(), "{protocol} must propagate the remote context and parent storage spans");
        }
        // Issue 286: spans are named by what they do, and the storage reads of a request are one span
        // with their count, not one span each.
        let names =
            ["GET /v1/aggregates/{path}", "mcp tools/call", "mcp tools/call memory_remember", "mcp tools/call aggregate_read", "mcp tools/call aggregate_txn"];
        for name in names {
            assert!(
                traces.iter().any(|s| s.name == name),
                "missing root span {name:?}; have {:?}",
                traces.iter().map(|s| s.name.clone()).collect::<std::collections::BTreeSet<_>>()
            );
        }
        assert!(!traces.iter().any(|s| s.name == "GET" || s.name == "POST" || s.name == "mcp.request"), "a root span named by its method or protocol only");
        let int = |s: &opentelemetry_proto::tonic::trace::v1::Span, key: &str| {
            use opentelemetry_proto::tonic::common::v1::any_value::Value::IntValue;
            s.attributes.iter().find(|a| a.key == key).and_then(|a| match a.value.as_ref()?.value.as_ref()? {
                IntValue(n) => Some(*n),
                _ => None,
            })
        };
        let reads: Vec<_> = traces.iter().filter(|s| s.name == "storage.read").collect();
        assert!(!reads.is_empty());
        for r in &reads {
            assert!(int(r, "oliviadb.storage.reads").is_some_and(|n| n >= 1), "a storage.read span says how many reads it stands for");
            assert_eq!(
                reads.iter().filter(|o| o.parent_span_id == r.parent_span_id && o.trace_id == r.trace_id).count(),
                1,
                "one storage.read span per request"
            );
        }
        for phase in ["storage.commit", "storage.write", "storage.lock_wait", "model.embed", "index.vector.maintain", "index.bm25.maintain", "replication"] {
            assert!(traces.iter().any(|s| s.name == phase), "missing span {phase}");
        }
        let payload = format!("{traces:?}");
        for forbidden in [KEY, VALUE, TOKEN] {
            assert!(!payload.contains(forbidden));
        }
    }
    for name in [
        "oliviadb_http_requests_total",
        "oliviadb_http_in_flight",
        "oliviadb_stream_polls_total",
        "oliviadb_txn_commits_total",
        "oliviadb_txn_attempts_total",
        "oliviadb_txn_pessimistic_total",
        "oliviadb_txn_records_total",
        "oliviadb_txn_refused_total",
    ] {
        assert!(metrics.iter().any(|m| m.name == name), "missing metric {name}");
    }
    drop(app);
    drop(otlp);
    drop(rt);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn otlp_http_traces_metrics_and_admin_profiling() {
    exercise(Transport::Http, 1.0, "http");
}

#[test]
fn otlp_grpc_traces_and_metrics() {
    exercise(Transport::Grpc, 1.0, "grpc");
}

#[test]
fn ratio_zero_exports_metrics_but_no_spans() {
    exercise(Transport::Http, 0.0, "zero");
}

/// OpenTelemetry HTTP semantic conventions (https://opentelemetry.io/docs/specs/semconv/http/http-spans/):
/// 1. Server span status is Unset on 4xx (404, 422) and Error only on 5xx (503).
/// 2. Server spans carry `http.request.method`, `http.response.status_code`, `http.route`,
///    `url.scheme`, and `server.address`.
/// 3. `/healthz`, `/livez`, `/readyz`, and `/metrics` are not traced by default.
#[test]
fn http_server_spans_follow_otel_semconv_and_skip_health_by_default() {
    use opentelemetry_proto::tonic::trace::v1::status::StatusCode;

    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let (endpoint, rx) = rt.block_on(collector::start(true));
    let otlp = Otlp::start(
        &OtlpConfig { transport: Some(Transport::Http), endpoint: Some(endpoint), ratio: 1.0, metrics: false, ..OtlpConfig::default() },
        "http-semconv-test",
    )
    .unwrap();
    let dir = std::env::temp_dir().join(format!("oliviadb-otlp-semconv-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    let app = fixture(&dir, &otlp, false);

    rt.block_on(async {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = l.local_addr().unwrap();
        let server = tokio::spawn(oliviadb_server::serve(app.clone(), l, None));

        // Health / metrics probes should produce no spans by default.
        for probe in ["/healthz", "/readyz", "/livez", "/metrics"] {
            let mut conn = tokio::net::TcpStream::connect(at).await.unwrap();
            let req = format!("GET {probe} HTTP/1.1\r\nhost: db.example.test:8443\r\nconnection: close\r\nauthorization: Token {TOKEN}\r\n\r\n");
            conn.write_all(req.as_bytes()).await.unwrap();
            let mut buf = String::new();
            conn.read_to_string(&mut buf).await.unwrap();
        }

        // 200 OK
        let (st, _) = http(at, "GET", &format!("/v1/aggregates/Doc/{KEY}"), TOKEN, "", "").await;
        assert_eq!(st, 200);
        // 404 Not Found
        let (st, _) = http(at, "GET", "/v1/aggregates/Doc/NO-SUCH-KEY", TOKEN, "", "").await;
        assert_eq!(st, 404);
        // 422 Unprocessable Entity
        let (st, _) = http(at, "POST", "/v1/aggregates/Doc/BAD", TOKEN, "", "{\"fields\":{}}").await;
        assert_eq!(st, 422);

        server.abort();
    });
    otlp.flush().unwrap();
    let (traces, _) = collector::collected(&rx);

    fn str_attr<'a>(s: &'a opentelemetry_proto::tonic::trace::v1::Span, key: &str) -> Option<&'a str> {
        use opentelemetry_proto::tonic::common::v1::any_value::Value::StringValue;
        s.attributes.iter().find(|a| a.key == key).and_then(|a| match a.value.as_ref()?.value.as_ref()? {
            StringValue(v) => Some(v.as_str()),
            _ => None,
        })
    }
    fn int_attr(s: &opentelemetry_proto::tonic::trace::v1::Span, key: &str) -> Option<i64> {
        use opentelemetry_proto::tonic::common::v1::any_value::Value::IntValue;
        s.attributes.iter().find(|a| a.key == key).and_then(|a| match a.value.as_ref()?.value.as_ref()? {
            IntValue(v) => Some(*v),
            _ => None,
        })
    }

    // 3. No health/metrics spans by default.
    for probe in ["/healthz", "/readyz", "/livez", "/metrics"] {
        assert!(
            !traces.iter().any(|s| s.name.contains(probe) || str_attr(s, "http.route") == Some(probe)),
            "probe {probe} must not be traced by default; got {:?}",
            traces.iter().map(|s| &s.name).collect::<Vec<_>>()
        );
    }

    // 1 & 2. Check 200, 404, 422 HTTP server spans.
    let http_spans: Vec<_> = traces.iter().filter(|s| str_attr(s, "oliviadb.protocol") == Some("http")).collect();
    assert_eq!(http_spans.len(), 3, "expected exactly 3 HTTP spans (200, 404, 422), got {:?}", http_spans.iter().map(|s| &s.name).collect::<Vec<_>>());
    for (method, expected_status) in [("GET", 200i64), ("GET", 404i64), ("POST", 422i64)] {
        let span = http_spans
            .iter()
            .find(|s| int_attr(s, "http.response.status_code") == Some(expected_status))
            .unwrap_or_else(|| panic!("missing span with http.response.status_code={expected_status}; attrs: {http_spans:?}"));
        assert_eq!(str_attr(span, "http.request.method"), Some(method));
        assert_eq!(str_attr(span, "http.route"), Some("/v1/aggregates/{path}"));
        assert_eq!(str_attr(span, "url.scheme"), Some("http"));
        assert_eq!(str_attr(span, "server.address"), Some("localhost"));
        let code = span.status.as_ref().map(|st| st.code).unwrap_or(StatusCode::Unset as i32);
        assert_eq!(code, StatusCode::Unset as i32, "HTTP {expected_status} server span status must be Unset, got {code}");
    }

    drop(app);
    drop(otlp);

    // 4. Verify 5xx sets Status::Error with error.type AND trace_health=true re-enables probe spans.
    struct FailingWriter;
    impl std::io::Write for FailingWriter {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("disk full"))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Err(std::io::Error::other("disk full"))
        }
    }
    let (ep2, rx2) = rt.block_on(collector::start(true));
    let otlp2 = Otlp::start(
        &OtlpConfig { transport: Some(Transport::Http), endpoint: Some(ep2), ratio: 1.0, metrics: false, trace_health: true, ..OtlpConfig::default() },
        "http-semconv-5xx-test",
    )
    .unwrap();
    let dir2 = std::env::temp_dir().join(format!("oliviadb-otlp-semconv-5xx-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir2);
    std::fs::create_dir(&dir2).unwrap();
    let base = Arc::try_unwrap(fixture_audited(&dir2, &otlp2, false, Some(Box::new(FailingWriter)))).ok().expect("unique arc");
    let app2 = Arc::new(base.with_audit_fail_closed(true));
    rt.block_on(async {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = l.local_addr().unwrap();
        let server = tokio::spawn(oliviadb_server::serve(app2.clone(), l, None));
        // First audited request triggers the audit writer error and trips audit_fail=closed.
        let _ = http(at, "GET", &format!("/v1/aggregates/Doc/{KEY}"), TOKEN, "", "").await;
        let (st, _) = http(at, "GET", "/readyz", TOKEN, "", "").await;
        assert_eq!(st, 503);
        let (st, _) = http(at, "GET", &format!("/v1/aggregates/Doc/{KEY}"), TOKEN, "", "").await;
        assert_eq!(st, 503);
        server.abort();
    });
    otlp2.flush().unwrap();
    let (traces2, _) = collector::collected(&rx2);
    let readyz = traces2.iter().find(|s| str_attr(s, "http.route") == Some("/readyz")).expect("trace_health=true must trace /readyz");
    assert_eq!(int_attr(readyz, "http.response.status_code"), Some(503));
    assert_eq!(readyz.status.as_ref().map(|s| s.code), Some(StatusCode::Error as i32));
    assert_eq!(str_attr(readyz, "error.type"), Some("503"));
    let doc503 = traces2
        .iter()
        .find(|s| str_attr(s, "http.route") == Some("/v1/aggregates/{path}") && int_attr(s, "http.response.status_code") == Some(503))
        .expect("missing 503 doc span");
    assert_eq!(doc503.status.as_ref().map(|s| s.code), Some(StatusCode::Error as i32));
    assert_eq!(str_attr(doc503, "error.type"), Some("503"));

    drop(app2);
    drop(otlp2);
    drop(rt);
    std::fs::remove_dir_all(dir).unwrap();
    std::fs::remove_dir_all(dir2).unwrap();
}

/// OpenTelemetry database spans (https://opentelemetry.io/docs/specs/semconv/db/database-spans/):
/// `db.collection.name` when one collection is read, `db.query.summary` = operation and target,
/// low cardinality and without values; a failed operation has `db.response.status_code` (a
/// string) and `error.type`.
#[test]
fn a_database_span_names_the_collection_and_the_failure_without_values() {
    use opentelemetry_proto::tonic::common::v1::any_value::Value::StringValue;

    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let (endpoint, rx) = rt.block_on(collector::start(true));
    let otlp = Otlp::start(
        &OtlpConfig { transport: Some(Transport::Http), endpoint: Some(endpoint), ratio: 1.0, metrics: false, ..OtlpConfig::default() },
        "db-semconv-test",
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let app = fixture(dir.path(), &otlp, false);
    rt.block_on(async {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = l.local_addr().unwrap();
        let server = tokio::spawn(oliviadb_server::serve(app.clone(), l, None));
        assert_eq!(http(at, "GET", &format!("/v1/aggregates/Doc/{KEY}"), TOKEN, "", "").await.0, 200);
        assert_eq!(http(at, "GET", "/v1/aggregates/Doc?limit=5", TOKEN, "", "").await.0, 200);
        // A name the catalogue does not have is the caller's text: it must not reach a span.
        assert_eq!(http(at, "GET", "/v1/aggregates/Invented/x", TOKEN, "", "").await.0, 404);
        let (mut client, session) = wire_client(&app).await;
        let mut req = vec![route::GET];
        wire::put_lp(&mut req, b"Doc/NO-SUCH-KEY");
        wire::put_map(&mut req, &BTreeMap::new());
        wire::put_lp(&mut req, &[]);
        client.write_all(&wire::frame(op::REQUEST, 2, &req)).await.unwrap();
        read_frame(&mut client).await;
        drop(client);
        session.await.unwrap();
        server.abort();
    });
    otlp.flush().unwrap();
    let (traces, _) = collector::collected(&rx);
    let attr = |s: &opentelemetry_proto::tonic::trace::v1::Span, key: &str| {
        s.attributes.iter().find(|a| a.key == key).and_then(|a| match a.value.as_ref()?.value.as_ref()? {
            StringValue(v) => Some(v.clone()),
            _ => None,
        })
    };
    let summaries: Vec<_> = traces.iter().filter_map(|s| Some((attr(s, "db.collection.name")?, attr(s, "db.query.summary")?))).collect();
    assert_eq!(summaries, vec![("Doc".to_string(), "GET Doc".to_string()); 2], "{traces:?}");
    let failed = traces.iter().find(|s| attr(s, "oliviadb.protocol").as_deref() == Some("native")).expect("the native span");
    assert_eq!(attr(failed, "db.response.status_code").as_deref(), Some("404"));
    assert_eq!(attr(failed, "error.type").as_deref(), Some("404"));
    let all = format!("{traces:?}");
    for secret in [KEY, VALUE, "Invented", "NO-SUCH-KEY"] {
        assert!(!all.contains(secret), "{secret} reached a span");
    }
}

#[derive(Clone, Default)]
struct Shared(Arc<std::sync::Mutex<Vec<u8>>>);
impl std::io::Write for Shared {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Hot keys are data about data: reading them is audited on every transport, MCP included
/// (where the audit line would otherwise say only `POST /mcp`).
#[test]
fn reading_hot_counts_is_audited_by_route_on_mcp() {
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let otlp = Otlp::start(&OtlpConfig::default(), "audit-test").unwrap();
    let dir = std::env::temp_dir().join(format!("oliviadb-otlp-audit-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let log = Shared::default();
    let app = fixture_audited(&dir, &otlp, true, Some(Box::new(log.clone())));
    rt.block_on(async {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = l.local_addr().unwrap();
        let server = tokio::spawn(oliviadb_server::serve(app.clone(), l, None));
        for token in [TOKEN] {
            let body = json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {
                "_meta": {"io.modelcontextprotocol/protocolVersion": oliviadb_server::mcp::PROTOCOL},
                "name": "profile_hot", "arguments": {}
            }})
            .to_string();
            let meta = format!("mcp-protocol-version: {}\r\nmcp-method: tools/call\r\nmcp-name: profile_hot\r\n", oliviadb_server::mcp::PROTOCOL);
            let _ = http(at, "POST", "/mcp", token, &meta, &body).await;
        }
        server.abort();
    });
    let text = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    let lines: Vec<Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert!(lines.iter().any(|l| l["path"] == "/v1/admin/hot" && l["status"] == 200 && l["principal"] == "fixture"), "{text}");
    drop(app);
    drop(otlp);
    std::fs::remove_dir_all(dir).unwrap();
}

/// One outstanding native GET on a warm store. Run explicitly, not in correctness CI.
#[test]
#[ignore = "non-functional benchmark; compare on a quiet host"]
fn native_get_overhead() {
    let repeats: u32 = std::env::var("OLIVIADB_BENCH_REPS").ok().and_then(|s| s.parse().ok()).filter(|n| *n > 0).unwrap_or(30_000);
    let collector_rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
    let (endpoint, _rx) = collector_rt.block_on(collector::start(false));
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let mut req = vec![route::GET];
    wire::put_lp(&mut req, format!("Doc/{KEY}").as_bytes());
    wire::put_map(&mut req, &BTreeMap::new());
    wire::put_lp(&mut req, &[]);
    let req = wire::frame(op::REQUEST, 2, &req);
    let mut measurements: [Vec<f64>; 3] = Default::default();
    for round in 0..9 {
        for step in 0..3 {
            let mode = (round + step) % 3;
            let cfg = OtlpConfig {
                transport: (mode > 0).then_some(Transport::Http),
                endpoint: Some(endpoint.clone()),
                ratio: if mode == 1 { 0.0 } else { 1.0 },
                metrics: false,
                ..OtlpConfig::default()
            };
            let otlp = Otlp::start(&cfg, "native-get-bench").unwrap();
            let dir = std::env::temp_dir().join(format!("oliviadb-native-get-{round}-{mode}-{}", std::process::id()));
            std::fs::create_dir(&dir).unwrap();
            let app = fixture(&dir, &otlp, false);
            let ns = rt.block_on(async {
                let (mut client, session) = wire_client(&app).await;
                async fn get(client: &mut tokio::io::DuplexStream, request: &[u8]) {
                    client.write_all(request).await.unwrap();
                    loop {
                        let f = read_frame(client).await;
                        match f.op {
                            op::ROWS if f.flags & wire::F_MORE == 0 => break,
                            op::ROWS | op::DESCRIBE | op::UNDESCRIBE => {}
                            _ => panic!("a GET must return rows, not opcode {}", f.op),
                        }
                    }
                }
                for _ in 0..1000 {
                    get(&mut client, &req).await;
                }
                let started = std::time::Instant::now();
                for _ in 0..repeats {
                    get(&mut client, &req).await;
                }
                let ns = started.elapsed().as_secs_f64() * 1e9 / f64::from(repeats);
                drop(client);
                session.await.unwrap();
                ns
            });
            measurements[mode].push(ns);
            drop(app);
            drop(otlp);
            std::fs::remove_dir_all(dir).unwrap();
        }
    }
    let medians = measurements.map(|mut runs| {
        runs.sort_by(f64::total_cmp);
        eprintln!("native GET sorted ns/op: {runs:?}");
        runs[runs.len() / 2]
    });
    eprintln!(
        "native GET ({repeats} requests/run), median ns/op: off {:.1}, ratio 0 {:.1} ({:+.2}%), ratio 1 {:.1} ({:+.2}%)",
        medians[0],
        medians[1],
        (medians[1] / medians[0] - 1.0) * 100.0,
        medians[2],
        (medians[2] / medians[0] - 1.0) * 100.0,
    );
}

/// One outstanding HTTP/1.1 keep-alive point read on a warm store. Run explicitly to compare
/// before/after histogram instrumentation cost.
#[test]
#[ignore = "non-functional benchmark; compare on a quiet host"]
fn http_point_read_overhead() {
    let repeats: u32 = std::env::var("OLIVIADB_BENCH_REPS").ok().and_then(|s| s.parse().ok()).filter(|n| *n > 0).unwrap_or(5_000);
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let otlp = Otlp::start(&OtlpConfig::default(), "http-get-bench").unwrap();
    let dir = std::env::temp_dir().join(format!("oliviadb-http-get-bench-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let app = fixture(&dir, &otlp, false);
    let req = format!("GET /v1/aggregates/Doc/{KEY} HTTP/1.1\r\nhost: localhost\r\nauthorization: Token {TOKEN}\r\nconnection: keep-alive\r\n\r\n");
    let mut runs = Vec::new();
    rt.block_on(async {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = l.local_addr().unwrap();
        let server = tokio::spawn(oliviadb_server::serve(app.clone(), l, None));
        let mut conn = tokio::net::TcpStream::connect(at).await.unwrap();
        conn.set_nodelay(true).unwrap();
        let mut buf = vec![0u8; 4096];
        async fn one(conn: &mut tokio::net::TcpStream, req: &[u8], buf: &mut [u8]) {
            conn.write_all(req).await.unwrap();
            let mut n = 0;
            let mut body_end = None;
            loop {
                let k = conn.read(&mut buf[n..]).await.unwrap();
                assert!(k > 0, "unexpected EOF");
                n += k;
                if body_end.is_none()
                    && let Some(pos) = buf[..n].windows(4).position(|w| w == b"\r\n\r\n")
                {
                    let head = std::str::from_utf8(&buf[..pos]).unwrap();
                    let cl: usize = head
                        .lines()
                        .find_map(|l| l.split_once(':').filter(|(k, _)| k.eq_ignore_ascii_case("content-length")).and_then(|(_, v)| v.trim().parse().ok()))
                        .unwrap();
                    body_end = Some(pos + 4 + cl);
                }
                if body_end.is_some_and(|e| n >= e) {
                    break;
                }
            }
        }
        for _ in 0..500 {
            one(&mut conn, req.as_bytes(), &mut buf).await;
        }
        for _ in 0..5 {
            let started = std::time::Instant::now();
            for _ in 0..repeats {
                one(&mut conn, req.as_bytes(), &mut buf).await;
            }
            runs.push(started.elapsed().as_secs_f64() * 1e6 / f64::from(repeats));
        }
        server.abort();
    });
    runs.sort_by(f64::total_cmp);
    eprintln!("http point read ({repeats} reqs/run, 5 rounds): sorted us/op: {runs:?}, median {:.2} us/op", runs[runs.len() / 2]);
    drop(app);
    drop(otlp);
    drop(rt);
    let _ = std::fs::remove_dir_all(&dir);
}
