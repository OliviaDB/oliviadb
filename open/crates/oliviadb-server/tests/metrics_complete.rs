// SPDX-License-Identifier: Apache-2.0
//! Verifies every metric family on `/metrics` and OTLP export parity (Refs OliviaDB/oliviadb#936):
//! - HTTP request duration histogram by route template (never raw path or key), same buckets as native
//! - Data directory filesystem free/total bytes and `process_*` metrics (Prometheus client library guidelines)
//! - TLS leaf and chain certificate expiry timestamps, updated on reload (RFC 5280 §4.1.2.5)
//! - Last server-known backup (`POST /v1/admin/pitr/begin`) timestamp, duration and result
//! - Recall index resident & budget bytes, SQL queries, DL/I calls, MCP tool calls (bounded tool label)
//! - OTLP metric export contains the exact same set of metric names as `/metrics`

#[path = "support/collector.rs"]
mod collector;

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_observe::otlp::{Config as OtlpConfig, Otlp, Transport};
use oliviadb_server::auth::{ApiKey, AuthConfig, JwtConfig, RemoteJwks, sha256};
use oliviadb_server::dli::{Dli, DliConfig};
use oliviadb_server::pitr::{ArchivePlan, spawn_archive};
use oliviadb_server::sql::SqlConfig;
use oliviadb_server::wire::{self, op, route};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const TOKEN: &str = "metrics-complete-admin-token";
const SECRET_KEY: &str = "SECRET-RECORD-99";
const SCHEMA: &str = r#"schema m version 1
aggregate Item {
    key id: string(24)
    1 label: string(32)
}
profile admin for service "ops" {
    get Item/{id}/**
    list Item limit 100
    insert Item
}
"#;

const DBD: &str = "         DBD   NAME=ACCTDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=ACCT,PARENT=0,BYTES=16
         FIELD NAME=(ACCTNO,SEQ,U),BYTES=6,START=1,TYPE=C
         FIELD NAME=BAL,BYTES=10,START=7,TYPE=C
         DBDGEN
         FINISH
         END
";
const VIEW_PSB: &str = "         PCB   TYPE=DB,DBDNAME=ACCTDB,PROCOPT=G,KEYLEN=6
         SENSEG NAME=ACCT,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=ALLVIEW
         ROWS  DBDNAME=ACCTDB,ALL=YES
         END
";

async fn http_req(addr: std::net::SocketAddr, method: &str, path: &str, extra_headers: &str, body: &str) -> (u16, String) {
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    let req = format!(
        "{method} {path} HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\nauthorization: Bearer {TOKEN}\r\n{extra_headers}content-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    );
    s.write_all(req.as_bytes()).await.unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    let (head, body) = out.split_once("\r\n\r\n").unwrap();
    let status: u16 = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, body.to_string())
}

async fn read_frame(conn: &mut tokio::io::DuplexStream) -> wire::Frame {
    let head = conn.read_u32().await.unwrap();
    let mut bytes = vec![0; head as usize];
    conn.read_exact(&mut bytes).await.unwrap();
    let frame = [head.to_be_bytes().as_slice(), &bytes].concat();
    wire::parse(&frame, 1 << 24).unwrap().unwrap().0
}

fn pg_msg(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(5 + payload.len());
    out.push(kind);
    out.extend_from_slice(&((4 + payload.len()) as u32).to_be_bytes());
    out.extend_from_slice(payload);
    out
}

async fn run_pg_simple_query(addr: std::net::SocketAddr, user: &str, pass: &str, sql: &str) -> bool {
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    let mut startup = Vec::new();
    startup.extend_from_slice(&196608u32.to_be_bytes());
    startup.extend_from_slice(b"user\0");
    startup.extend_from_slice(user.as_bytes());
    startup.push(0);
    startup.extend_from_slice(b"database\0oliviadb\0\0");
    let mut pkt = ((4 + startup.len()) as u32).to_be_bytes().to_vec();
    pkt.extend_from_slice(&startup);
    s.write_all(&pkt).await.unwrap();

    // SCRAM-SHA-256 or cleartext handshake; use simple SCRAM client via oliviadb-sql wire?
    // Wait: let's check auth challenge from server.
    let _ = pass;
    let mut hdr = [0u8; 5];
    let mut saw_error = false;
    loop {
        s.read_exact(&mut hdr).await.unwrap();
        let kind = hdr[0];
        let len = u32::from_be_bytes([hdr[1], hdr[2], hdr[3], hdr[4]]) as usize - 4;
        let mut body = vec![0u8; len];
        s.read_exact(&mut body).await.unwrap();
        if kind == b'R' {
            let auth_type = u32::from_be_bytes([body[0], body[1], body[2], body[3]]);
            if auth_type == 0 {
                // Auth OK
            } else if auth_type == 10 {
                // SASL SCRAM-SHA-256
                let client_nonce = "metricstestnonce123456";
                let first_bare = format!("n=,r={client_nonce}");
                let first = format!("n,,{first_bare}");
                let mut sasl = b"SCRAM-SHA-256\0".to_vec();
                sasl.extend_from_slice(&(first.len() as u32).to_be_bytes());
                sasl.extend_from_slice(first.as_bytes());
                s.write_all(&pg_msg(b'p', &sasl)).await.unwrap();

                s.read_exact(&mut hdr).await.unwrap();
                let len = u32::from_be_bytes([hdr[1], hdr[2], hdr[3], hdr[4]]) as usize - 4;
                let mut b2 = vec![0u8; len];
                s.read_exact(&mut b2).await.unwrap();
                let server_first = std::str::from_utf8(&b2[4..]).unwrap();
                let mut parts = HashMap::new();
                for kv in server_first.split(',') {
                    if let Some((k, v)) = kv.split_once('=') {
                        parts.insert(k, v);
                    }
                }
                let r = parts["r"];
                let salt_b64 = parts["s"];
                let iters: u32 = parts["i"].parse().unwrap();
                let salt = b64_decode(salt_b64);
                let mut salted = [0u8; 32];
                ring::pbkdf2::derive(ring::pbkdf2::PBKDF2_HMAC_SHA256, std::num::NonZeroU32::new(iters).unwrap(), &salt, pass.as_bytes(), &mut salted);
                let hmac = |k: &[u8], m: &[u8]| -> [u8; 32] {
                    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, k);
                    ring::hmac::sign(&key, m).as_ref().try_into().unwrap()
                };
                let client_key = hmac(&salted, b"Client Key");
                let stored_key = ring::digest::digest(&ring::digest::SHA256, &client_key);
                let without_proof = format!("c=biws,r={r}");
                let auth_msg = format!("{first_bare},{server_first},{without_proof}");
                let client_sig = hmac(stored_key.as_ref(), auth_msg.as_bytes());
                let proof: Vec<u8> = client_key.iter().zip(client_sig.iter()).map(|(a, b)| a ^ b).collect();
                let final_msg = format!("{without_proof},p={}", b64_encode(&proof));
                s.write_all(&pg_msg(b'p', final_msg.as_bytes())).await.unwrap();
            }
        } else if kind == b'Z' {
            break;
        } else if kind == b'E' {
            panic!("SQL auth failed: {}", String::from_utf8_lossy(&body));
        }
    }
    let mut q = sql.as_bytes().to_vec();
    q.push(0);
    s.write_all(&pg_msg(b'Q', &q)).await.unwrap();
    loop {
        s.read_exact(&mut hdr).await.unwrap();
        let kind = hdr[0];
        let len = u32::from_be_bytes([hdr[1], hdr[2], hdr[3], hdr[4]]) as usize - 4;
        let mut body = vec![0u8; len];
        s.read_exact(&mut body).await.unwrap();
        if kind == b'E' {
            saw_error = true;
        } else if kind == b'Z' {
            break;
        }
    }
    s.write_all(&pg_msg(b'X', &[])).await.unwrap();
    !saw_error
}

fn b64_encode(input: &[u8]) -> String {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in input.chunks(3) {
        let b0 = c[0] as u32;
        let b1 = *c.get(1).unwrap_or(&0) as u32;
        let b2 = *c.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(T[((n >> 18) & 63) as usize] as char);
        out.push(T[((n >> 12) & 63) as usize] as char);
        out.push(if c.len() > 1 { T[((n >> 6) & 63) as usize] as char } else { '=' });
        out.push(if c.len() > 2 { T[(n & 63) as usize] as char } else { '=' });
    }
    out
}

fn b64_decode(s: &str) -> Vec<u8> {
    let val = |b: u8| match b {
        b'A'..=b'Z' => b - b'A',
        b'a'..=b'z' => b - b'a' + 26,
        b'0'..=b'9' => b - b'0' + 52,
        b'+' => 62,
        b'/' => 63,
        _ => 0,
    };
    let bytes: Vec<u8> = s.bytes().filter(|&b| b != b'=').collect();
    let mut out = Vec::new();
    for c in bytes.chunks(4) {
        let n = ((val(c[0]) as u32) << 18)
            | ((val(*c.get(1).unwrap_or(&b'A')) as u32) << 12)
            | ((val(*c.get(2).unwrap_or(&b'A')) as u32) << 6)
            | (val(*c.get(3).unwrap_or(&b'A')) as u32);
        out.push(((n >> 16) & 0xff) as u8);
        if c.len() > 2 {
            out.push(((n >> 8) & 0xff) as u8);
        }
        if c.len() > 3 {
            out.push((n & 0xff) as u8);
        }
    }
    out
}

/// Extract metric family names that have at least one emitted sample in Prometheus text output.
fn prometheus_sampled_families(body: &str) -> BTreeSet<String> {
    let mut types: HashMap<String, String> = HashMap::new();
    let mut sampled = BTreeSet::new();
    for line in body.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("# TYPE ") {
            let mut parts = rest.split_whitespace();
            if let (Some(name), Some(kind)) = (parts.next(), parts.next()) {
                types.insert(name.to_string(), kind.to_string());
            }
        } else if !line.is_empty() && !line.starts_with('#') {
            let raw = line.split(['{', ' ', '\t']).next().unwrap_or("");
            let family = raw
                .strip_suffix("_bucket")
                .or_else(|| raw.strip_suffix("_sum"))
                .or_else(|| raw.strip_suffix("_count"))
                .filter(|base| types.get(*base).map(String::as_str) == Some("histogram"))
                .unwrap_or(raw);
            if !family.is_empty() {
                sampled.insert(family.to_string());
            }
        }
    }
    sampled
}

/// The value of an unlabelled gauge in a Prometheus text body.
fn gauge(body: &str, name: &str) -> i64 {
    let line = body.lines().find_map(|l| l.strip_prefix(name).and_then(|r| r.strip_prefix(' ')));
    line.unwrap_or_else(|| panic!("no {name} in:\n{body}")).parse().unwrap()
}

/// `oliviadb_tls_cert_expires_in_seconds` is `not_after` minus the time of the scrape.
fn assert_expires_in(body: &str, not_after: i64) {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    let left = gauge(body, "oliviadb_tls_cert_expires_in_seconds");
    assert!((left - (not_after - now)).abs() <= 120, "expires in {left}, certificate ends at {not_after}, now {now}");
}

#[test]
fn missing_metrics_and_otlp_parity() {
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let (endpoint, rx) = rt.block_on(collector::start(true));
    let otlp = Otlp::start(
        &OtlpConfig { transport: Some(Transport::Http), endpoint: Some(endpoint), ratio: 0.0, metrics: true, ..OtlpConfig::default() },
        "metrics-complete-test",
    )
    .unwrap();

    let tmp = tempfile::tempdir().unwrap();
    let pitr_tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("data");
    let mut cfg = Config::new(data_dir.join("memory"), oliviadb_testkit::key("metrics-complete"));
    cfg.node = Some(oliviadb_core::node::Node::new(64 << 20, 256, 32 << 20));
    cfg.index_budget_bytes = 16 << 20;
    let mem = Arc::new(Memory::open(cfg).unwrap());

    let now_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
    let key = ApiKey {
        id: Some("ops-1".into()),
        expires_ms: Some(now_ms + 30 * 86_400 * 1000),
        sha256: sha256(TOKEN.as_bytes()),
        identity: Identity { tenant: "acme".into(), principal: "ops".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory, Profile::Admin] },
        attrs: HashMap::new(),
        act_for: vec![],
    };
    let jwt = JwtConfig {
        issuer: "https://iss.invalid".into(),
        audience: "https://api.invalid".into(),
        tenant_claim: "oliviadb_tenant".into(),
        teams_claim: "groups".into(),
        jwks_remote: Some(Arc::new(RemoteJwks::new(
            "http://127.0.0.1:1/jwks.json".into(),
            None,
            Duration::from_secs(300),
            Duration::from_secs(60),
            Duration::from_secs(300),
            Duration::from_secs(3600),
        ))),
        ..Default::default()
    };

    // Prepare a minimal DL/I view store.
    let dli_dir = tmp.path().join("dli");
    std::fs::create_dir_all(dli_dir.join("lib")).unwrap();
    std::fs::write(dli_dir.join("lib/acctdb.dbd"), DBD).unwrap();
    std::fs::write(dli_dir.join("view.psb"), VIEW_PSB).unwrap();
    let dli_cfg = DliConfig {
        store: dli_dir.join("store"),
        store_name: "dli/store".into(),
        library: dli_dir.join("lib"),
        databases: vec![],
        runtime: oliviadb_dli::Runtime::ASCII_BE,
        views: vec![],
        tenant_views: vec![("acme".into(), "ops".into(), dli_dir.join("view.psb"))],
        randomizers: vec![],
        mapping: None,
        programs: None,
    };
    let dli = Arc::new(Dli::open(&dli_cfg).unwrap());

    // Prepare a reloadable TLS leaf + intermediate CA chain with known expiry timestamps.
    let make_chain = |leaf_year: i32, ca_year: i32| -> (String, String, i64, i64) {
        use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair, date_time_ymd};
        let ca_key = KeyPair::generate().unwrap();
        let mut ca_params = CertificateParams::new(vec!["Test Intermediate CA".into()]).unwrap();
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        ca_params.not_before = date_time_ymd(2025, 1, 1);
        ca_params.not_after = date_time_ymd(ca_year, 1, 1);
        let ca_cert = ca_params.self_signed(&ca_key).unwrap();
        let issuer = Issuer::from_params(&ca_params, &ca_key);

        let leaf_key = KeyPair::generate().unwrap();
        let mut leaf_params = CertificateParams::new(vec!["localhost".into()]).unwrap();
        leaf_params.not_before = date_time_ymd(2025, 1, 1);
        leaf_params.not_after = date_time_ymd(leaf_year, 6, 15);
        let leaf_cert = leaf_params.signed_by(&leaf_key, &issuer).unwrap();

        let chain_pem = format!("{}{}", leaf_cert.pem(), ca_cert.pem());
        let key_pem = leaf_key.serialize_pem();
        let leaf_exp = oliviadb_server::cert_expiry::parse_not_after(leaf_cert.der().as_ref()).unwrap();
        let ca_exp = oliviadb_server::cert_expiry::parse_not_after(ca_cert.der().as_ref()).unwrap();
        (chain_pem, key_pem, leaf_exp, ca_exp)
    };
    let (chain1, key1, leaf1_exp, ca1_exp) = make_chain(2028, 2033);
    // The second chain's CA ends before its leaf, so the relative gauge must follow the chain.
    let (chain2, key2, leaf2_exp, ca2_exp) = make_chain(2036, 2030);
    assert_ne!(leaf1_exp, leaf2_exp);
    assert_ne!(ca1_exp, ca2_exp);
    let (_tls_cfg, tls_reloader) = oliviadb_server::tls_config_reloadable(chain1.as_bytes(), key1.as_bytes()).unwrap();

    let app = App::new(Core::new(mem), AuthConfig { jwt: Some(jwt), api_keys: vec![key] }, Arc::new(MemoryOnly))
        .with_audit(Box::new(std::io::sink()))
        .with_observability(&otlp)
        .with_tls(&tls_reloader)
        .with_dli(dli)
        .with_profiles(AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap())
        .with_native_data()
        .unwrap();
    let app = Arc::new(app);

    // Start SQL listener on ephemeral port.
    let sql_cfg = SqlConfig::from_json(&json!({
        "listen": "127.0.0.1:0",
        "users": [{
            "name": "analyst",
            "password": "plain:secret-sql-pw",
            "tenant": "acme",
            "principal": "ops"
        }]
    }))
    .unwrap();
    let sql_addr = oliviadb_server::sql::start(app.clone(), &sql_cfg, None).unwrap();

    let metrics_body = rt.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(oliviadb_server::serve(app.clone(), listener, None));

        // 1. HTTP point write & read + type stats refresh.
        let (st, _) = http_req(addr, "POST", &format!("/v1/aggregates/Item/{SECRET_KEY}"), "", &json!({"fields": {"label": "alpha"}}).to_string()).await;
        assert_eq!(st, 201);
        let (st, _) = http_req(addr, "GET", &format!("/v1/aggregates/Item/{SECRET_KEY}"), "", "").await;
        assert_eq!(st, 200);
        let (st, _) = http_req(addr, "GET", "/v1/admin/stats/types?refresh=1", "", "").await;
        assert_eq!(st, 200);

        // 2. Online PITR baseline backup (succeeds), then archive schedule.
        let base = pitr_tmp.path().join("pitr-base");
        let (st, body) = http_req(addr, "POST", "/v1/admin/pitr/begin", "", &json!({"out": base.to_str().unwrap()}).to_string()).await;
        assert_eq!(st, 200, "pitr begin failed: {body}");
        spawn_archive(
            &app,
            data_dir.clone(),
            ArchivePlan { baseline: base, out: pitr_tmp.path().join("pitr-out"), interval: Duration::from_secs(3600), s3: None },
        )
        .unwrap();

        // 3. Native wire GET.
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
        let mut req = vec![route::GET];
        wire::put_lp(&mut req, format!("Item/{SECRET_KEY}").as_bytes());
        wire::put_map(&mut req, &BTreeMap::new());
        wire::put_lp(&mut req, &[]);
        client.write_all(&wire::frame(op::REQUEST, 2, &req)).await.unwrap();
        loop {
            let f = read_frame(&mut client).await;
            match f.op {
                op::ROWS if f.flags & wire::F_MORE == 0 => break,
                op::ROWS | op::DESCRIBE | op::UNDESCRIBE => {}
                other => panic!("unexpected native opcode {other}"),
            }
        }
        drop(client);
        session.await.unwrap();

        // 4. SQL queries (one OK, one error).
        assert!(run_pg_simple_query(sql_addr, "analyst", "secret-sql-pw", "SELECT id FROM item.item").await);
        assert!(!run_pg_simple_query(sql_addr, "analyst", "secret-sql-pw", "SELECT * FROM no_such_table").await);

        // 5. DL/I read-view calls (one OK, one error).
        let (st, _) = http_req(addr, "GET", "/v1/dli/ACCTDB/ACCT?limit=5", "", "").await;
        assert_eq!(st, 200);
        let (st, _) = http_req(addr, "GET", "/v1/dli/NOSUCHDB/ACCT", "", "").await;
        assert_eq!(st, 404);

        // 6. MCP tool calls (one OK, one tool error, one unknown tool name).
        let mcp_hdrs = |name: &str| format!("mcp-protocol-version: {}\r\nmcp-method: tools/call\r\nmcp-name: {name}\r\n", oliviadb_server::mcp::PROTOCOL);
        let body_ok = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
            "_meta": {"io.modelcontextprotocol/protocolVersion": oliviadb_server::mcp::PROTOCOL},
            "name": "memory_remember", "arguments": {"text": "hello metric", "thread": "t1", "step_id": "s1"}
        }})
        .to_string();
        let (st, _) = http_req(addr, "POST", "/mcp", &mcp_hdrs("memory_remember"), &body_ok).await;
        assert_eq!(st, 200);

        let body_err = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {
            "_meta": {"io.modelcontextprotocol/protocolVersion": oliviadb_server::mcp::PROTOCOL},
            "name": "memory_recall", "arguments": {}
        }})
        .to_string();
        let (st, _) = http_req(addr, "POST", "/mcp", &mcp_hdrs("memory_recall"), &body_err).await;
        assert_eq!(st, 200);

        let body_unk = json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {
            "_meta": {"io.modelcontextprotocol/protocolVersion": oliviadb_server::mcp::PROTOCOL},
            "name": "client_invented_tool_xyz", "arguments": {}
        }})
        .to_string();
        let _ = http_req(addr, "POST", "/mcp", &mcp_hdrs("client_invented_tool_xyz"), &body_unk).await;

        let (st, before_reload) = http_req(addr, "GET", "/metrics", "", "").await;
        assert_eq!(st, 200);
        // Verify initial TLS leaf and chain expiry timestamps and initial backup ok result.
        assert!(before_reload.contains(&format!("oliviadb_tls_cert_expiry_timestamp_seconds {leaf1_exp}")), "{before_reload}");
        assert!(before_reload.contains(&format!("oliviadb_tls_chain_next_expiry_timestamp_seconds {ca1_exp}")), "{before_reload}");
        assert!(before_reload.contains("oliviadb_backup_last_result{result=\"ok\"} 1"), "{before_reload}");
        assert!(before_reload.contains("oliviadb_backup_last_result{result=\"failed\"} 0"), "{before_reload}");
        // The relative forms, for products whose queries have no "now": the seconds left until the
        // earliest certificate of the chain ends (the test sets both notAfter), and the age of the
        // last successful server-run backup.
        assert_expires_in(&before_reload, leaf1_exp.min(ca1_exp));
        assert!((0..300).contains(&gauge(&before_reload, "oliviadb_backup_last_success_age_seconds")), "{before_reload}");

        // Reload TLS certificate chain and trigger a failed backup attempt (409 retention already on).
        tls_reloader.reload(chain2.as_bytes(), key2.as_bytes()).unwrap();
        let base2 = pitr_tmp.path().join("pitr-base-2");
        let (st, _) = http_req(addr, "POST", "/v1/admin/pitr/begin", "", &json!({"out": base2.to_str().unwrap()}).to_string()).await;
        assert_eq!(st, 409);

        let (st, body) = http_req(addr, "GET", "/metrics", "", "").await;
        assert_eq!(st, 200);
        assert!(body.contains(&format!("oliviadb_tls_cert_expiry_timestamp_seconds {leaf2_exp}")), "{body}");
        assert!(body.contains(&format!("oliviadb_tls_chain_next_expiry_timestamp_seconds {ca2_exp}")), "{body}");
        assert!(body.contains("oliviadb_backup_last_result{result=\"ok\"} 0"), "{body}");
        assert!(body.contains("oliviadb_backup_last_result{result=\"failed\"} 1"), "{body}");
        assert_expires_in(&body, leaf2_exp.min(ca2_exp));
        // The failed attempt does not take away the age of the last successful one.
        assert!((0..300).contains(&gauge(&body, "oliviadb_backup_last_success_age_seconds")), "{body}");
        server.abort();
        body
    });

    otlp.flush().unwrap();
    let (_traces, otlp_metrics) = collector::collected(&rx);

    let prom_families = prometheus_sampled_families(&metrics_body);
    let otlp_names: BTreeSet<String> = otlp_metrics.iter().map(|m| m.name.clone()).collect();

    // Check every newly required metric family is present on /metrics.
    for required in [
        "oliviadb_http_request_duration_seconds",
        "oliviadb_disk_free_bytes",
        "oliviadb_disk_total_bytes",
        "process_resident_memory_bytes",
        "process_open_fds",
        "process_max_fds",
        "process_cpu_seconds_total",
        "oliviadb_backup_last_timestamp_seconds",
        "oliviadb_backup_last_duration_seconds",
        "oliviadb_backup_last_result",
        "oliviadb_tls_cert_expiry_timestamp_seconds",
        "oliviadb_tls_chain_next_expiry_timestamp_seconds",
        "oliviadb_tls_cert_expires_in_seconds",
        "oliviadb_backup_last_success_age_seconds",
        "oliviadb_recall_index_resident_bytes",
        "oliviadb_recall_index_budget_bytes",
        "oliviadb_sql_queries_total",
        "oliviadb_sql_errors_total",
        "oliviadb_sql_query_duration_seconds",
        "oliviadb_dli_calls_total",
        "oliviadb_dli_errors_total",
        "oliviadb_dli_call_duration_seconds",
        "oliviadb_mcp_tool_calls_total",
        "oliviadb_mcp_tool_errors_total",
    ] {
        // Windows reports no disk and process series (docs/observability.md).
        if cfg!(windows) && (required.starts_with("process_") || required.starts_with("oliviadb_disk_")) {
            assert!(!prom_families.contains(required), "docs say Windows has no `{required}`");
            continue;
        }
        assert!(prom_families.contains(required), "/metrics missing `{required}`; have: {prom_families:?}");
    }

    // Bounded labels: neither raw keys nor client-invented tool names may appear.
    assert!(!metrics_body.contains(SECRET_KEY), "raw record key leaked into /metrics");
    assert!(!metrics_body.contains("client_invented_tool_xyz"), "unknown MCP tool name leaked into /metrics");
    assert!(metrics_body.contains("oliviadb_http_request_duration_seconds_bucket{route=\"/v1/aggregates/{path}\",le=\"0.0001\"}"), "{metrics_body}");
    assert!(metrics_body.contains("oliviadb_mcp_tool_calls_total{tool=\"memory_remember\"} 1"), "{metrics_body}");
    assert!(metrics_body.contains("oliviadb_mcp_tool_errors_total{tool=\"unknown\"} 1"), "{metrics_body}");

    // OTLP must export the exact same set of metrics as /metrics.
    let only_prom: BTreeSet<_> = prom_families.difference(&otlp_names).collect();
    let only_otlp: BTreeSet<_> = otlp_names.difference(&prom_families).collect();
    assert!(only_prom.is_empty() && only_otlp.is_empty(), "OTLP vs /metrics mismatch:\n  only in /metrics: {only_prom:?}\n  only in OTLP: {only_otlp:?}");

    drop(app);
    drop(otlp);
    drop(rt);
}
