// SPDX-License-Identifier: Apache-2.0
//! Regression tests for OliviaDB/oliviadb#950:
//! 1. pitr_archive.out / baseline containing server dir is refused.
//! 4. Write freeze 503 answers `retryable: false`.
//! 5. POST /v1/admin/reload refusal hides absolute directory path in HTTP detail (keeps basename & parse position).
//! 6. `oliviadb_jwks_reloads_total{result=...}` increments on jwks_file reloads (ok and refused).

use oliviadb_core::clock::ManualClock;
use oliviadb_core::sim::{Faults, SimVfs};
use oliviadb_core::vfs::Vfs;
use oliviadb_core::{Db, Options};
use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config as MemConfig, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, JwtConfig, sha256};
use oliviadb_server::config::Config;
use oliviadb_server::{App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const TOKEN: &str = "ops-950-admin-token";

async fn http_req(addr: std::net::SocketAddr, method: &str, path: &str, body: &str) -> (u16, String) {
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    let req = format!(
        "{method} {path} HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\nauthorization: Bearer {TOKEN}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    );
    s.write_all(req.as_bytes()).await.unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    let (head, body) = out.split_once("\r\n\r\n").unwrap();
    (head.split_whitespace().nth(1).unwrap().parse().unwrap(), body.to_string())
}

#[test]
fn pitr_archive_containing_server_dir_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    for (cfg_json, expect_field) in [
        (r#"{"dir": "/srv/real/data", "pitr_archive": {"baseline": "/srv/base", "out": "/srv/real"}}"#, "pitr_archive.out"),
        (r#"{"dir": "/srv/real/data", "pitr_archive": {"baseline": "/srv/real", "out": "/srv/arch"}}"#, "pitr_archive.baseline"),
    ] {
        let p = dir.path().join("cfg.json");
        std::fs::write(&p, cfg_json).unwrap();
        let err = Config::load(&p).err().unwrap_or_else(|| panic!("expected refusal for {cfg_json}"));
        assert!(err.contains(expect_field), "expected {expect_field} in error, got: {err}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn write_freeze_returns_503_with_retryable_false() {
    let dir = tempfile::tempdir().unwrap();
    let vfs = SimVfs::new(95);
    let v: Arc<dyn Vfs> = vfs.clone();
    let clock = Arc::new(ManualClock::new(1_700_000_000_000));
    let node = oliviadb_core::Node::new(1 << 20, 64, usize::MAX);
    let opts = Options { node: Some(node.clone()), ..Options::default() };
    let durable = Db::open(v.clone(), "durable", opts.clone(), clock.clone()).unwrap();
    let session = Db::open(v.clone(), "session", opts.clone(), clock.clone()).unwrap();
    let state = Db::open(v, "state", opts, clock.clone()).unwrap();
    let mut c = MemConfig::new(dir.path(), oliviadb_testkit::key("freeze-950"));
    c.clock = clock;
    let mem = Arc::new(Memory::open_with_state(c, durable, session, Some(state)).unwrap());

    let key = ApiKey {
        id: Some("admin".into()),
        expires_ms: None,
        sha256: sha256(TOKEN.as_bytes()),
        identity: Identity { tenant: "acme".into(), principal: "admin".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory, Profile::Admin] },
        attrs: HashMap::new(),
        act_for: vec![],
    };
    let app = Arc::new(App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![key] }, Arc::new(MemoryOnly)));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(oliviadb_server::serve(app.clone(), listener, None));

    // Trigger write freeze via simulated storage write failure.
    vfs.set_faults(Faults { write_error: (1, 1), sync_error: (1, 1), ..Faults::NONE });
    let _ = http_req(addr, "POST", "/v1/state/put", &json!({"namespace": ["n"], "key": "k1", "value": {"a": 1}}).to_string()).await;
    assert!(node.frozen().is_some(), "expected storage freeze");

    // Subsequent write during freeze must answer 503 with retryable: false.
    let (st, body) = http_req(addr, "POST", "/v1/state/put", &json!({"namespace": ["n"], "key": "k2", "value": {"a": 2}}).to_string()).await;
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(st, 503, "{body}");
    assert_eq!(v["retryable"], false, "write freeze 503 must have retryable=false, got: {body}");

    // Agent memory remember during freeze must also answer 503 with retryable: false.
    let (st, body) = http_req(addr, "POST", "/v1/memory/remember", &json!({"text": "frozen test", "thread": "t1", "step_id": "s1"}).to_string()).await;
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(st, 503, "{body}");
    assert_eq!(v["retryable"], false, "remember write freeze 503 must have retryable=false, got: {body}");

    server.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn reload_refusal_hides_directory_path_and_jwks_file_reload_emits_metric() {
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("my-server-config.json");
    let jwks_path = dir.path().join("jwks.json");
    std::fs::write(&cfg_path, "{ broken json\n").unwrap();
    std::fs::write(&jwks_path, r#"{"keys":[]}"#).unwrap();

    let mem = Arc::new(Memory::open(MemConfig::new(dir.path().join("mem"), oliviadb_testkit::key("reload-950"))).unwrap());
    let key = ApiKey {
        id: Some("admin".into()),
        expires_ms: None,
        sha256: sha256(TOKEN.as_bytes()),
        identity: Identity { tenant: "acme".into(), principal: "admin".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory, Profile::Admin] },
        attrs: HashMap::new(),
        act_for: vec![],
    };
    let jwt = JwtConfig {
        issuer: "https://iss.invalid".into(),
        audience: "https://api.invalid".into(),
        tenant_claim: "oliviadb_tenant".into(),
        teams_claim: "groups".into(),
        jwks: json!({"keys": []}),
        jwks_file: Some(jwks_path.clone()),
        ..Default::default()
    };
    let app = Arc::new(App::new(Core::new(mem), AuthConfig { jwt: Some(jwt), api_keys: vec![key] }, Arc::new(MemoryOnly)).with_config_path(cfg_path.clone()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(oliviadb_server::serve(app.clone(), listener, None));

    // 5. POST /v1/admin/reload refusal must NOT leak the full directory path, only the basename and position.
    let (st, body) = http_req(addr, "POST", "/v1/admin/reload", "").await;
    assert_eq!(st, 422, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    let detail = v["detail"].as_str().unwrap_or("");
    let parent_dir = dir.path().to_str().unwrap();
    assert!(!detail.contains(parent_dir), "reload refusal leaked full directory path {parent_dir:?}: {detail}");
    assert!(detail.contains("my-server-config.json"), "reload refusal should name the config file basename: {detail}");

    // 6. Trigger a good jwks_file reload, then corrupt jwks_file and trigger a refused reload after JWKS_REREAD.
    let fake_jwt = concat!("eyJhbGciOiJSUzI1NiIsImtpZCI6ImExIn0.eyJpc3MiOiJ", "odHRwczovL2lzcy5pbnZhbGlkIiwiYXVkIjoiaHR0cHM6Ly9hcGkuaW52YWxpZCJ9.AAAA");
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    let req = format!("GET /v1/admin/stats HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\nauthorization: Bearer {fake_jwt}\r\n\r\n");
    s.write_all(req.as_bytes()).await.unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();

    std::fs::write(&jwks_path, "{ broken jwks\n").unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    s.write_all(req.as_bytes()).await.unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();

    let (st, metrics) = http_req(addr, "GET", "/metrics", "").await;
    assert_eq!(st, 200);
    assert!(metrics.contains("oliviadb_jwks_reloads_total{result=\"ok\"} 1"), "missing ok jwks reload metric:\n{metrics}");
    assert!(metrics.contains("oliviadb_jwks_reloads_total{result=\"refused\"} 1"), "missing refused jwks reload metric:\n{metrics}");

    server.abort();
}
