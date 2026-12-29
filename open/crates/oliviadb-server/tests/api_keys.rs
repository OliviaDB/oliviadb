// SPDX-License-Identifier: Apache-2.0
//! API keys with an id and an expiry (security review 2026-12-04, SEC-13; spec
//! server-limits.md 10): a rotation with an overlap is two keys of one identity, the old one
//! expiring; an expired key is refused (401) over HTTP; the audit log names the key by its id,
//! never by the key; a configuration that gives one id to two keys, or an expiry that is not
//! a timestamp, does not load.

use oliviadb_server::auth::sha256;
use oliviadb_server::{App, MemoryOnly};
use serde_json::{Value, json};
use std::io::Write;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn config(d: &std::path::Path, keys: Value) -> Result<oliviadb_server::config::Config, String> {
    std::fs::create_dir_all(d).unwrap();
    let p = d.join("server.json");
    std::fs::write(&p, json!({"dir": d.join("data"), "listen": "127.0.0.1:0", "api_keys": keys}).to_string()).unwrap();
    oliviadb_server::config::Config::load(&p)
}

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Write for Log {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

async fn status(a: std::net::SocketAddr, key: &str) -> (u16, String) {
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    let body = r#"{"query": "Ann"}"#;
    let r = format!(
        "POST /v1/memory/recall HTTP/1.1\r\nhost: t\r\nconnection: close\r\nauthorization: Bearer {key}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    );
    s.write_all(r.as_bytes()).await.unwrap();
    let mut out = vec![];
    s.read_to_end(&mut out).await.unwrap();
    let t = String::from_utf8_lossy(&out).into_owned();
    (t.split(' ').nth(1).unwrap().parse().unwrap(), t)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rotation_with_an_overlap_and_the_audit_log_naming_the_key() {
    let d = std::env::temp_dir().join(format!("oliviadb-api-keys-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let who = |id: &str, k: &str, exp: Option<&str>| {
        let mut v = json!({"id": id, "sha256": hex(&sha256(k.as_bytes())), "tenant": "acme", "principal": "app", "profiles": ["read", "memory"]});
        if let Some(e) = exp {
            v["expires"] = json!(e);
        }
        v
    };
    let cfg = config(&d, json!([who("2026-q3", "old-key", Some("2020-01-01T00:00:00Z")), who("2026-q4", "new-key", Some("2999-01-01T00:00:00Z"))])).unwrap();
    let mem = Arc::new(oliviadb_memory::Memory::open(oliviadb_memory::Config::new(d.join("data"), oliviadb_testkit::key("master-keys"))).unwrap());
    let log = Log::default();
    let app = App::new(oliviadb_mcp::Core::new(mem), cfg.auth.clone(), Arc::new(MemoryOnly)).with_audit(Box::new(log.clone()));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));
    let (st, body) = status(a, "old-key").await;
    assert_eq!(st, 401, "{body}");
    assert!(body.contains("API key 2026-q3 expired"), "{body}");
    let (st, body) = status(a, "new-key").await;
    assert_eq!(st, 200, "{body}");
    let text = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    let lines: Vec<Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert!(lines.iter().any(|l| l["key"] == json!("2026-q4") && l["status"] == json!(200)), "{text}");
    // A refused request names the expired key by its id (who still uses the old key), and
    // every line says its protocol.
    assert!(lines.iter().any(|l| l["key"] == json!("2026-q3") && l["status"] == json!(401) && l["protocol"] == json!("http")), "{text}");
    assert!(!text.contains("new-key") && !text.contains("old-key"), "keys never reach the log: {text}");
    // One id, two keys; an expiry that is not a timestamp.
    let e = config(&d, json!([who("k", "a", None), who("k", "b", None)])).err().unwrap();
    assert!(e.contains("id \"k\" is given to two keys"), "{e}");
    let e = config(&d, json!([who("k", "a", Some("tomorrow"))])).err().unwrap();
    assert!(e.contains("api_keys[0] (id \"k\").expires"), "{e}");
    let _ = std::fs::remove_dir_all(d);
}

/// A reload reads the keys only and says every other section that changed, so that an operator
/// does not take 200 for "in force" (spec server-limits.md 10; OliviaDB/oliviadb#1065).
#[tokio::test(flavor = "multi_thread")]
async fn a_reload_names_every_changed_section_read_at_start_only() {
    let d = std::env::temp_dir().join(format!("oliviadb-reload-sections-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let p = d.join("server.json");
    let write = |v: Value| std::fs::write(&p, v.to_string()).unwrap();
    let base = json!({"dir": d.join("data"), "listen": "127.0.0.1:0", "http_limits": {"max_connections": 10},
        "api_keys": [{"sha256": hex(&sha256(b"k")), "tenant": "acme", "principal": "app", "profiles": ["read"]}]});
    write(base.clone());
    let cfg = oliviadb_server::config::Config::load(&p).unwrap();
    let mem = Arc::new(oliviadb_memory::Memory::open(oliviadb_memory::Config::new(d.join("data"), oliviadb_testkit::key("master-keys"))).unwrap());
    let app = App::new(oliviadb_mcp::Core::new(mem), cfg.auth.clone(), Arc::new(MemoryOnly)).with_config_path(p.clone());
    let report = app.reload_api_keys("SIGHUP", None).unwrap();
    assert!(report.get("restart_needed").is_none(), "{report}");
    let mut changed = base.clone();
    changed["http_limits"]["max_connections"] = json!(11);
    changed["dli"] = json!({"views": {"batch": "view.psb"}});
    write(changed);
    let report = app.reload_api_keys("SIGHUP", None).unwrap();
    assert_eq!(report["restart_needed"], json!(["dli", "http_limits"]), "{report}");
    let _ = std::fs::remove_dir_all(&d);
}

/// A file that asks for the archive over plain http without allowing it is refused at a reload:
/// the server goes on with the keys it has.
#[test]
fn a_reload_refuses_a_plain_http_archive_endpoint() {
    let d = std::env::temp_dir().join(format!("oliviadb-reload-http-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let p = d.join("server.json");
    let key = |k: &str| json!({"sha256": hex(&sha256(k.as_bytes())), "tenant": "acme", "principal": "app", "profiles": ["read"]});
    let file = |k: &str, s3: Value| {
        let v = json!({"dir": d.join("data"), "api_keys": [key(k)], "pitr_archive": {"baseline": d.join("base"), "out": d.join("arch"), "s3": s3}});
        std::fs::write(&p, v.to_string()).unwrap();
    };
    file("old-key", json!({"url": "s3://bk", "endpoint": "https://minio:9000"}));
    let cfg = oliviadb_server::config::Config::load(&p).unwrap();
    let mem = Arc::new(oliviadb_memory::Memory::open(oliviadb_memory::Config::new(d.join("data"), oliviadb_testkit::key("master-keys"))).unwrap());
    let app = App::new(oliviadb_mcp::Core::new(mem), cfg.auth.clone(), Arc::new(MemoryOnly)).with_config_path(p.clone());
    file("new-key", json!({"url": "s3://bk", "endpoint": "http://minio:9000"}));
    let e = app.reload_api_keys("SIGHUP", None).unwrap_err();
    assert!(e.contains("pitr_archive.s3.allow_http"), "{e}");
    file("new-key", json!({"url": "s3://bk", "endpoint": "http://minio:9000", "allow_http": true}));
    let report = app.reload_api_keys("SIGHUP", None).unwrap();
    assert_eq!(report["restart_needed"], json!(["pitr_archive"]), "{report}");
    let _ = std::fs::remove_dir_all(&d);
}

/// An external SQL reload hook (used by `oliviadb-agent-server`) participates in
/// `reload_api_keys`: changing only `sql.users` does not report `sql` as needing a restart,
/// and changing `sql.listen` or `sql.tls` names the specific subkey instead of bare `sql`
/// (OliviaDB/oliviadb-enterprise#46 item 7).
#[test]
fn sql_users_reload_does_not_report_sql_as_start_only() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let d = std::env::temp_dir().join(format!("oliviadb-reload-sql-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let p = d.join("server.json");
    let write = |v: Value| std::fs::write(&p, v.to_string()).unwrap();
    let base = json!({
        "dir": d.join("data"),
        "listen": "127.0.0.1:0",
        "sql": {"listen": "127.0.0.1:5432", "users": [{"name": "a", "password_scram": "x"}]},
        "api_keys": [{"sha256": hex(&sha256(b"k")), "tenant": "acme", "principal": "app", "scopes": ["read"]}]
    });
    write(base.clone());
    let cfg = oliviadb_server::config::Config::load(&p).unwrap();
    let mem = Arc::new(oliviadb_memory::Memory::open(oliviadb_memory::Config::new(d.join("data"), oliviadb_testkit::key("master-sql"))).unwrap());
    let app = App::new(oliviadb_mcp::Core::new(mem), cfg.auth.clone(), Arc::new(MemoryOnly)).with_config_path(p.clone());
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_c = calls.clone();
    app.add_sql_reload(move |_section, _base| {
        let c = calls_c.clone();
        Ok(Box::new(move || {
            c.fetch_add(1, Ordering::SeqCst);
        }))
    });

    // Only sql.users changed: reloaded, no restart_needed.
    let mut only_users = base.clone();
    only_users["sql"]["users"] = json!([{"name": "b", "password_scram": "y"}]);
    write(only_users.clone());
    let report = app.reload_api_keys("SIGHUP", None).unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(report.get("restart_needed").is_none(), "only sql.users changed: {report}");

    // sql.listen changed: names `sql.listen`, not bare `sql`.
    let mut changed_listen = only_users;
    changed_listen["sql"]["listen"] = json!("127.0.0.1:5433");
    write(changed_listen);
    let report = app.reload_api_keys("SIGHUP", None).unwrap();
    assert_eq!(report["restart_needed"], json!(["sql.listen"]), "{report}");
    let _ = std::fs::remove_dir_all(&d);
}
