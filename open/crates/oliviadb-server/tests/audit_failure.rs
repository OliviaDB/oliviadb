// SPDX-License-Identifier: Apache-2.0
//! An audit sink that fails: the failures are counted (`/v1/admin/stats`, `/metrics`), and under
//! `audit_fail: "closed"` requests are refused (503) until the sink can be written again.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::{App, MemoryOnly};
use serde_json::Value;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const TOKEN: &str = "fixture-not-a-secret";

/// A sink that fails while `broken` is set (a full disk, a closed pipe), else keeps the lines.
#[derive(Clone)]
struct Sink {
    broken: Arc<AtomicBool>,
    lines: Arc<std::sync::Mutex<Vec<u8>>>,
    /// While broken: the next write takes its first bytes before the volume is full.
    cut: Arc<AtomicBool>,
}
impl std::io::Write for Sink {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        if self.broken.load(Ordering::SeqCst) {
            // A full volume takes part of a line first (the bytes that still fit), then refuses.
            if self.cut.swap(false, Ordering::SeqCst) {
                let n = b.len().min(20);
                self.lines.lock().unwrap().extend_from_slice(&b[..n]);
                return Ok(n);
            }
            return Err(std::io::Error::other("No space left on device (injected)"));
        }
        self.lines.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        if self.broken.load(Ordering::SeqCst) { Err(std::io::Error::other("injected")) } else { Ok(()) }
    }
}

fn app_of(dir: &std::path::Path, sink: Sink, closed: bool) -> Arc<App> {
    let mem = Arc::new(Memory::open(Config::new(dir, oliviadb_testkit::key("audit failure fixture"))).unwrap());
    let identity =
        Identity { tenant: "fixture".into(), principal: "fixture".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory, Profile::Admin] };
    let key = ApiKey { id: None, expires_ms: None, sha256: sha256(TOKEN.as_bytes()), identity, attrs: Default::default(), act_for: vec![] };
    let auth = AuthConfig { jwt: None, api_keys: vec![key] };
    Arc::new(App::new(Core::new(mem), auth, Arc::new(MemoryOnly)).with_audit(Box::new(sink)).with_audit_fail_closed(closed))
}

/// The same server writing its audit log to `dir/audit.log`.
fn app_on_file(dir: &std::path::Path, closed: bool) -> (Arc<App>, std::path::PathBuf) {
    let log = dir.join("audit.log");
    let sink = Sink { broken: Default::default(), lines: Default::default(), cut: Default::default() };
    let app = Arc::into_inner(app_of(&dir.join("data"), sink, closed)).unwrap();
    (Arc::new(app.with_audit_file(&log).unwrap()), log)
}

/// Longer than the interval at which the path is compared with the open file.
const PAST_THE_INTERVAL: std::time::Duration = std::time::Duration::from_millis(1100);

// docs/operations.md, "The audit log": a file that is gone is a write failure
// (OliviaDB/oliviadb#1073).
#[tokio::test]
async fn closed_mode_refuses_when_the_path_no_longer_names_the_open_file() {
    for rename in [false, true] {
        let dir = Dir::new();
        let (app, log) = app_on_file(&dir.0, true);
        let at = serve(&app).await;
        assert_eq!(get(at, "/v1/admin/check").await.0, 200);
        if rename {
            std::fs::rename(&log, dir.0.join("audit.log.1")).unwrap();
        } else {
            std::fs::remove_file(&log).unwrap();
        }
        tokio::time::sleep(PAST_THE_INTERVAL).await;
        // No line was written since: readiness and the gate see it by themselves.
        let (st, body) = get(at, "/readyz").await;
        assert_eq!(st, 503, "rename {rename}: {body}");
        assert_eq!(get(at, "/v1/admin/check").await.0, 503);
        assert!(app.audit_health.errors() >= 1);
        app.reopen_audit();
        assert_eq!(get(at, "/v1/admin/check").await.0, 200, "rename {rename}: served again after the reopen");
        assert_eq!(get(at, "/readyz").await.0, 200);
        assert!(std::fs::read_to_string(&log).unwrap().contains("/v1/admin/check"));
    }
}

#[tokio::test]
async fn open_mode_counts_a_deleted_file_and_a_truncated_one_is_no_failure() {
    let dir = Dir::new();
    let (app, log) = app_on_file(&dir.0, false);
    let at = serve(&app).await;
    assert_eq!(get(at, "/v1/admin/check").await.0, 200);
    // logrotate `copytruncate`: the same file, emptied.
    std::fs::OpenOptions::new().write(true).truncate(true).open(&log).unwrap();
    tokio::time::sleep(PAST_THE_INTERVAL).await;
    assert_eq!(get(at, "/v1/admin/check").await.0, 200);
    assert_eq!(app.audit_health.errors(), 0);
    assert!(std::fs::read_to_string(&log).unwrap().contains("/v1/admin/check"));
    std::fs::remove_file(&log).unwrap();
    tokio::time::sleep(PAST_THE_INTERVAL).await;
    assert_eq!(get(at, "/v1/admin/check").await.0, 200, "open mode serves on");
    assert!(app.audit_health.errors() >= 1);
    let (_, body) = get(at, "/v1/admin/stats").await;
    let stats: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(stats["audit"]["failing"], true, "{stats}");
}

/// A fresh directory, removed at the end.
struct Dir(std::path::PathBuf);
impl Dir {
    fn new() -> Dir {
        static N: AtomicU64 = AtomicU64::new(0);
        let d = std::env::temp_dir().join(format!("olv-audit-fail-{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
        std::fs::create_dir(&d).unwrap();
        Dir(d)
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn get(at: std::net::SocketAddr, path: &str) -> (u16, String) {
    let mut conn = tokio::net::TcpStream::connect(at).await.unwrap();
    let request = format!("GET {path} HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\nauthorization: Token {TOKEN}\r\n\r\n");
    conn.write_all(request.as_bytes()).await.unwrap();
    let mut data = String::new();
    conn.read_to_string(&mut data).await.unwrap();
    let (head, body) = data.split_once("\r\n\r\n").unwrap();
    (head.split_whitespace().nth(1).unwrap().parse().unwrap(), body.to_string())
}

async fn serve(app: &Arc<App>) -> std::net::SocketAddr {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(app.clone(), l, None));
    at
}

#[tokio::test]
async fn open_mode_counts_the_failures_and_serves_on() {
    let dir = Dir::new();
    let sink = Sink { broken: Arc::new(AtomicBool::new(true)), lines: Default::default(), cut: Default::default() };
    let app = app_of(&dir.0, sink.clone(), false);
    let at = serve(&app).await;
    assert_eq!(get(at, "/v1/admin/check").await.0, 200, "open mode serves with a broken audit log");
    assert_eq!(get(at, "/v1/admin/check").await.0, 200);
    assert!(app.audit_health.errors() >= 2);
    let (st, body) = get(at, "/v1/admin/stats").await;
    assert_eq!(st, 200);
    let stats: Value = serde_json::from_str(&body).unwrap();
    assert!(stats["audit"]["write_errors"].as_u64().unwrap() >= 2, "{stats}");
    assert_eq!(stats["audit"]["failing"], true);
    assert_eq!(stats["audit"]["fail_closed"], false);
    let (_, metrics) = get(at, "/metrics").await;
    assert!(metrics.contains("oliviadb_audit_write_errors_total"), "{metrics}");
}

#[tokio::test]
async fn closed_mode_refuses_while_the_log_cannot_be_written_and_recovers() {
    let dir = Dir::new();
    let sink = Sink { broken: Arc::new(AtomicBool::new(false)), lines: Default::default(), cut: Default::default() };
    let app = app_of(&dir.0, sink.clone(), true);
    let at = serve(&app).await;
    assert_eq!(get(at, "/v1/admin/check").await.0, 200);
    sink.broken.store(true, Ordering::SeqCst);
    // The request that meets the broken log is itself served (its line is lost and counted) ...
    assert_eq!(get(at, "/v1/admin/check").await.0, 200);
    // ... the next ones are refused, 503 and retryable; the operator's views stay readable.
    let (st, body) = get(at, "/v1/admin/check").await;
    assert_eq!(st, 503, "{body}");
    assert!(body.contains("audit-unavailable"), "{body}");
    let (st, body) = get(at, "/v1/admin/stats").await;
    assert_eq!(st, 200);
    let stats: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(stats["audit"]["fail_closed"], true);
    assert_eq!(stats["audit"]["failing"], true);
    // The log is writable again: a probe line within a second lets requests through.
    sink.broken.store(false, Ordering::SeqCst);
    let mut ok = false;
    for _ in 0..30 {
        if get(at, "/v1/admin/check").await.0 == 200 {
            ok = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(ok, "the server did not serve again after the log recovered");
    assert!(String::from_utf8(sink.lines.lock().unwrap().clone()).unwrap().contains("\"PROBE\""));
}

/// The Redis facade refuses commands as HTTP refuses requests.
#[tokio::test]
async fn closed_mode_holds_for_the_redis_facade() {
    let dir = Dir::new();
    let sink = Sink { broken: Arc::new(AtomicBool::new(false)), lines: Default::default(), cut: Default::default() };
    let app = app_of(&dir.0, sink.clone(), true);
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::resp::serve(app.clone(), l, None));
    let mut c = tokio::net::TcpStream::connect(at).await.unwrap();
    async fn send(c: &mut tokio::net::TcpStream, line: &str) -> String {
        c.write_all(format!("{line}\r\n").as_bytes()).await.unwrap();
        let mut b = [0u8; 512];
        let n = c.read(&mut b).await.unwrap();
        String::from_utf8_lossy(&b[..n]).into_owned()
    }
    assert_eq!(send(&mut c, &format!("AUTH {TOKEN}")).await, "+OK\r\n");
    sink.broken.store(true, Ordering::SeqCst);
    // The command whose line is lost is answered; the next one is refused.
    send(&mut c, "GET Account/A1").await;
    assert!(app.audit_health.errors() >= 1);
    let r = send(&mut c, "GET Account/A1").await;
    assert!(r.starts_with("-TRYAGAIN the audit log cannot be written"), "{r}");
}

/// Issue 282: the line of an entry is handed over whole, and after a failed write the next entry
/// starts on a new line: a line cut by a full volume is one unparsable fragment, never glued to
/// the entry after it.
#[tokio::test]
async fn a_torn_line_is_not_glued_to_the_next_entry() {
    let dir = Dir::new();
    let sink = Sink { broken: Arc::new(AtomicBool::new(false)), lines: Default::default(), cut: Default::default() };
    let app = app_of(&dir.0, sink.clone(), false);
    let at = serve(&app).await;
    assert_eq!(get(at, "/v1/admin/check").await.0, 200);
    sink.cut.store(true, Ordering::SeqCst);
    sink.broken.store(true, Ordering::SeqCst);
    assert_eq!(get(at, "/v1/admin/check").await.0, 200);
    sink.broken.store(false, Ordering::SeqCst);
    assert_eq!(get(at, "/v1/admin/check").await.0, 200);
    let text = String::from_utf8(sink.lines.lock().unwrap().clone()).unwrap();
    let lines: Vec<&str> = text.lines().filter(|l| !l.is_empty()).collect();
    let bad: Vec<&&str> = lines.iter().filter(|l| serde_json::from_str::<Value>(l).is_err()).collect();
    assert_eq!(bad.len(), 1, "exactly the cut line is unparsable: {text}");
    assert!(lines.last().is_some_and(|l| serde_json::from_str::<Value>(l).is_ok()), "{text}");
    assert!(lines.len() >= 3, "{text}");
}

/// Issue 282: under `audit_fail: closed`, `/readyz` is 503 (retryable) while the log cannot be
/// written, as every request is refused then; it is 200 again when the log recovers. In open mode
/// requests are served, so `/readyz` stays 200.
#[tokio::test]
async fn readyz_follows_the_audit_gate_in_closed_mode() {
    let dir = Dir::new();
    let sink = Sink { broken: Arc::new(AtomicBool::new(false)), lines: Default::default(), cut: Default::default() };
    let app = app_of(&dir.0, sink.clone(), true);
    let at = serve(&app).await;
    assert_eq!(get(at, "/readyz").await.0, 200);
    sink.broken.store(true, Ordering::SeqCst);
    let _ = get(at, "/v1/admin/check").await;
    let (st, body) = get(at, "/readyz").await;
    assert_eq!(st, 503, "{body}");
    assert!(body.contains("audit-unavailable"), "{body}");
    sink.broken.store(false, Ordering::SeqCst);
    let mut ok = false;
    for _ in 0..30 {
        if get(at, "/readyz").await.0 == 200 {
            ok = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(ok, "/readyz did not recover with the log");
    let dir2 = Dir::new();
    let open_sink = Sink { broken: Arc::new(AtomicBool::new(true)), lines: Default::default(), cut: Default::default() };
    let open_app = app_of(&dir2.0, open_sink, false);
    let at2 = serve(&open_app).await;
    let _ = get(at2, "/v1/admin/check").await;
    assert_eq!(get(at2, "/readyz").await.0, 200, "open mode serves, so it is ready");
}
