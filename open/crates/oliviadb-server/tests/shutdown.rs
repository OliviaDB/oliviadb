// SPDX-License-Identifier: Apache-2.0
//! Graceful shutdown (OliviaDB/oliviadb#173, `oliviadb_server::drain`): once the server drains,
//! a new request is refused with 503 `shutting-down` and `retryable: true` (it was not done, so it
//! may be sent again), the liveness probe still answers, readiness does not, and the drain waits
//! for a request that has started, a write past its deadline. The semantics are those of
//! `docs/network-api.md`, Errors: `retryable: true` means the request was not done.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::{App, MemoryOnly};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

async fn start(tag: &str) -> (Arc<App>, std::net::SocketAddr, std::path::PathBuf) {
    let d = std::env::temp_dir().join(format!("oliviadb-server-shutdown-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-3"))).unwrap());
    let key = ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(b"k"),
        identity: Identity { tenant: "acme".into(), principal: "agent".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        attrs: HashMap::new(),
        act_for: vec![],
    };
    let app = Arc::new(App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![key] }, Arc::new(MemoryOnly)));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(app.clone(), l, None));
    (app, addr, d)
}

/// (status, headers lowercased, JSON body) of one request on a new connection.
async fn call(addr: std::net::SocketAddr, method: &str, path: &str, body: &str) -> (u16, String, Value) {
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer k\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    s.write_all(req.as_bytes()).await.unwrap();
    let mut got = Vec::new();
    s.read_to_end(&mut got).await.unwrap();
    let text = String::from_utf8_lossy(&got).to_string();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    (status, head.to_lowercase(), serde_json::from_str(body.trim()).unwrap_or(Value::Null))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_draining_server_refuses_new_requests_as_retryable_and_keeps_the_liveness_probe() {
    let (app, addr, d) = start("refuse").await;
    let (st, _, _) = call(addr, "POST", "/v1/memory/recall", r#"{"query":"x"}"#).await;
    assert_eq!(st, 200, "served before the drain");
    assert_eq!(call(addr, "GET", "/readyz", "").await.0, 200);

    app.drain.begin();
    for (m, p, b) in [("POST", "/v1/memory/recall", r#"{"query":"x"}"#), ("POST", "/v1/memory/remember", r#"{"text":"t"}"#), ("GET", "/v1/path?p=x", "")] {
        let (st, head, v) = call(addr, m, p, b).await;
        assert_eq!(st, 503, "{m} {p}: {v}");
        assert_eq!(v["retryable"], true, "{v}");
        assert!(v["type"].as_str().unwrap().ends_with("/shutting-down"), "{v}");
        assert!(head.contains("retry-after: 1"), "{head}");
    }
    assert_eq!(call(addr, "GET", "/healthz", "").await.0, 200, "alive while it drains");
    assert_eq!(call(addr, "GET", "/readyz", "").await.0, 503, "not ready: a balancer stops sending");
    let _ = std::fs::remove_dir_all(d);
}

/// A request that started before the drain is not cut: the drain waits for it, a write past the
/// deadline too, and reads alone are cut at the deadline.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_drain_waits_for_a_write_in_work_past_its_deadline() {
    let (app, addr, d) = start("wait").await;
    let write = app.drain.enter(true).expect("in work");
    let read = app.drain.enter(false).expect("in work");
    app.drain.begin();
    assert_eq!(call(addr, "POST", "/v1/memory/recall", r#"{"query":"x"}"#).await.0, 503);
    let a = app.clone();
    let waiter = tokio::task::spawn_blocking(move || {
        let t0 = Instant::now();
        let left = a.drain.wait(Duration::from_millis(150), |_, _| {});
        (left, t0.elapsed())
    });
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!waiter.is_finished(), "the write is still in work: the drain does not end");
    drop(write);
    let (left, took) = waiter.await.unwrap();
    assert_eq!(left, 1, "the read the deadline cut");
    assert!(took >= Duration::from_millis(450), "{took:?}");
    drop(read);
    let _ = std::fs::remove_dir_all(d);
}

/// The Redis-protocol facade: a command that starts once the server drains is refused (TRYAGAIN,
/// the problem's 503: it was not done), one before the drain is answered.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_draining_server_refuses_a_redis_command_with_tryagain() {
    let (app, _, d) = start("resp").await;
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::resp::serve(app.clone(), l, None));
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    async fn cmd(s: &mut tokio::net::TcpStream, args: &[&str]) -> String {
        let mut b = format!("*{}\r\n", args.len());
        for a in args {
            b += &format!("${}\r\n{a}\r\n", a.len());
        }
        s.write_all(b.as_bytes()).await.unwrap();
        let mut buf = [0u8; 512];
        let n = s.read(&mut buf).await.unwrap();
        String::from_utf8_lossy(&buf[..n]).to_string()
    }
    assert!(cmd(&mut s, &["AUTH", "k"]).await.starts_with("+OK"));
    // No native data on this server: the command reaches the data plane and is answered "not found".
    let before = cmd(&mut s, &["GET", "Customer/1"]).await;
    assert!(!before.contains("TRYAGAIN"), "{before}");
    app.drain.begin();
    let after = cmd(&mut s, &["GET", "Customer/1"]).await;
    assert!(after.starts_with("-TRYAGAIN"), "{after}");
    let _ = std::fs::remove_dir_all(d);
}

/// A command in work is held by the drain, and its guard is released when it ends.
#[test]
fn an_owned_guard_counts_as_a_request_in_work_until_it_is_dropped() {
    let d = Arc::new(oliviadb_server::drain::Drain::default());
    let w = d.enter_owned(true).unwrap();
    assert_eq!(d.counts(), (1, 1));
    d.begin();
    assert!(d.enter_owned(false).is_none(), "refused once draining");
    drop(w);
    assert_eq!(d.counts(), (0, 0));
}

/// The listener of a high-availability node: once it drains, a request is refused as the
/// application's are, also before the node is primary; `/healthz` answers.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_draining_ha_listener_refuses_requests_and_waits_for_the_ones_in_work() {
    let (app, _, d) = start("ha").await;
    let ha = oliviadb_server::HaListener::new();
    ha.activate(app.clone());
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve_ha(ha.clone(), l, None));
    assert_eq!(call(addr, "POST", "/v1/memory/recall", r#"{"query":"x"}"#).await.0, 200);
    let write = app.drain.enter_owned(true).unwrap();
    let h2 = ha.clone();
    let waiter = tokio::task::spawn_blocking(move || h2.drain(Duration::from_millis(50), |_, _| {}));
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (st, _, v) = call(addr, "POST", "/v1/memory/recall", r#"{"query":"x"}"#).await;
    assert_eq!(st, 503, "{v}");
    assert!(v["type"].as_str().unwrap().ends_with("/shutting-down"), "{v}");
    assert_eq!(call(addr, "GET", "/healthz", "").await.0, 200);
    assert!(!waiter.is_finished(), "a write is in work: the drain waits");
    drop(write);
    assert_eq!(waiter.await.unwrap(), 0);
    let _ = std::fs::remove_dir_all(d);
}

/// A node that is primary and does not serve yet says why, on every request and on
/// `/readyz` (the HA guide, "What applications see"): retryable, naming no other primary.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_ha_listener_that_does_not_serve_yet_says_why() {
    let ha = oliviadb_server::HaListener::new();
    *ha.unready.write().unwrap() = Some("waiting for the standby".into());
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve_ha(ha.clone(), l, None));
    for (method, path, body) in [("POST", "/v1/memory/recall", r#"{"query":"x"}"#), ("GET", "/readyz", "")] {
        let (st, head, v) = call(addr, method, path, body).await;
        assert_eq!(st, 503, "{v}");
        assert_eq!(v["retryable"], true, "{v}");
        assert!(v["detail"].as_str().unwrap().contains("waiting for the standby"), "{v}");
        assert!(!head.contains("oliviadb-primary"), "{head}");
    }
}

/// The node's readiness check is asked at each `/readyz`, so that what lapsed by the clock
/// is seen at once; the answer gives the check's own words.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_ha_listener_asks_its_probe_at_each_readyz() {
    let (app, _, d) = start("probe").await;
    let ha = oliviadb_server::HaListener::new();
    ha.activate(app.clone());
    let lapsed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let l2 = lapsed.clone();
    *ha.probe.write().unwrap() =
        Some(std::sync::Arc::new(move || l2.load(std::sync::atomic::Ordering::SeqCst).then(|| "no lease from the witness".to_string())));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve_ha(ha.clone(), l, None));
    assert_eq!(call(addr, "GET", "/readyz", "").await.0, 200);
    lapsed.store(true, std::sync::atomic::Ordering::SeqCst);
    let (st, _, v) = call(addr, "GET", "/readyz", "").await;
    assert_eq!((st, v["detail"].as_str()), (503, Some("not ready: no lease from the witness")), "{v}");
    let _ = std::fs::remove_dir_all(d);
}

/// A node of a pair that may no longer answer (another may have taken over) lets no answer
/// out: a read was not done (503, the connection closed), anything else is of unknown outcome
/// (504). The liveness probe still answers, and the node answers again when it may.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_ha_listener_lets_no_answer_out_past_its_read_gate() {
    let (app, _, d) = start("gate").await;
    let ha = oliviadb_server::HaListener::new();
    ha.activate(app.clone());
    let closed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let c = closed.clone();
    *ha.read_gate.write().unwrap() = Some(std::sync::Arc::new(move || {
        let no = c.load(std::sync::atomic::Ordering::SeqCst).then(|| "no lease".to_string());
        Box::pin(async move { no })
    }));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve_ha(ha.clone(), l, None));
    let recall = r#"{"query":"x"}"#;
    assert_eq!(call(addr, "POST", "/v1/memory/recall", recall).await.0, 200);
    closed.store(true, std::sync::atomic::Ordering::SeqCst);
    let (st, head, v) = call(addr, "POST", "/v1/memory/recall", recall).await;
    assert_eq!((st, v["retryable"].as_bool()), (503, Some(true)), "{v}");
    assert!(head.to_ascii_lowercase().contains("connection: close"), "{head}");
    // A refusal is gated too: "not found" from a node that was replaced is an old answer.
    assert_eq!(call(addr, "GET", "/v1/path?p=nothing", "").await.0, 503);
    let (st, _, v) = call(addr, "POST", "/v1/state/put", r#"{"namespace":["n"],"key":"k","value":{}}"#).await;
    assert_eq!((st, v["retryable"].as_bool()), (504, Some(false)), "{v}");
    assert_eq!(call(addr, "GET", "/healthz", "").await.0, 200);
    closed.store(false, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(call(addr, "POST", "/v1/memory/recall", recall).await.0, 200);
    let _ = std::fs::remove_dir_all(d);
}

/// A standby `HaListener` with `tls` set exposes `oliviadb_tls_cert_expires_in_seconds` on
/// `/metrics` without needing an active `App` (OliviaDB/oliviadb-enterprise#34).
#[tokio::test]
async fn ha_standby_metrics_expose_tls_cert_expires_in_seconds() {
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    let (_, reloader) = oliviadb_server::tls_config_reloadable(cert.cert.pem().as_bytes(), cert.signing_key.serialize_pem().as_bytes()).unwrap();
    let ha = oliviadb_server::HaListener::new();
    *ha.gauges.write().unwrap() = Some(Arc::new(|| "# TYPE oliviadb_ha_primary gauge\noliviadb_ha_primary 0\n".into()));
    *ha.tls.write().unwrap() = Some(reloader);
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve_ha(ha, l, None));
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    s.write_all(b"GET /metrics HTTP/1.1\r\nhost: t\r\nconnection: close\r\n\r\n").await.unwrap();
    let mut buf = vec![];
    s.read_to_end(&mut buf).await.unwrap();
    let text = String::from_utf8_lossy(&buf);
    assert!(text.starts_with("HTTP/1.1 200"), "{text}");
    assert!(text.contains("oliviadb_ha_primary 0"), "{text}");
    assert!(text.contains("oliviadb_tls_cert_expires_in_seconds "), "{text}");
}
