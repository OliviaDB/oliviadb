// SPDX-License-Identifier: Apache-2.0
//! What a login that fails gets, and who may still log in after a reload.
//!
//! Expected values: the pause of a failed authentication is 100 ms, doubling per further
//! failure (spec native-protocol.md section 3, docs/sql.md "Connecting"); the salt and the
//! iteration count of SCRAM are the `s=` and `i=` of the server-first-message (RFC 5802
//! section 7), the same at every attempt of a name as a user's own is; a failed login is one
//! line of the audit log (docs/runbooks/hardening.md); the SQL listener accepts TLS 1.2 and 1.3,
//! and 1.3 only with `sql.require_tls13` (docs/sql.md, "TLS"); a reload reads `sql.users` again, and `POST /v1/admin/reload` reads what `SIGHUP` reads, the
//! certificate included (docs/operations.md, "Rotate keys and certificates").

#![allow(deprecated)]

use oliviadb_mcp::Core;
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{AuthConfig, sha256};
use oliviadb_server::sql::SqlConfig;
use oliviadb_server::wire::{self, op};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const SCHEMA: &str = r#"schema bank version 1
aggregate Customer {
  key id: string(8)
  1 name: string(20)
}
profile teller for service "teller-ui" {
  get Customer/{id}
}
"#;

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

impl Log {
    fn lines(&self) -> Vec<Value> {
        String::from_utf8_lossy(&self.0.lock().unwrap()).lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// The verifier's salt as base64 (`MDEyMzQ1Njc4OWFiY2RlZg==` is "0123456789abcdef").
const SALT: &str = "MDEyMzQ1Njc4OWFiY2RlZg==";

fn verifier() -> String {
    oliviadb_sql::wire::Verifier::from_password("change-me", b"0123456789abcdef", 4096).text()
}

fn config(users: &[&str]) -> Value {
    let users: Vec<Value> = users.iter().map(|n| json!({"name": n, "password": verifier(), "tenant": "acme", "principal": "teller-ui"})).collect();
    json!({"listen": "127.0.0.1:0", "users": users})
}

fn file(sql: Value) -> Value {
    json!({"listen": "127.0.0.1:0", "dir": "data", "sql": sql,
        "api_keys": [{"sha256": hex(&sha256(b"good")), "tenant": "acme", "principal": "teller-ui", "profiles": ["read"]},
            {"sha256": hex(&sha256(b"ops")), "tenant": "acme", "principal": "ops", "profiles": ["admin"]}]})
}

struct Server {
    app: Arc<App>,
    log: Log,
    dir: PathBuf,
}

fn server(name: &str) -> Server {
    let dir = std::env::temp_dir().join(format!("oliviadb-login-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("server.json");
    std::fs::write(&path, file(config(&["ana", "bo"])).to_string()).unwrap();
    let cfg = oliviadb_server::config::Config::load(&path).unwrap();
    let mem = Arc::new(Memory::open(Config::new(dir.join("data"), oliviadb_testkit::key("master-3"))).unwrap());
    let log = Log::default();
    let app = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: cfg.auth.api_keys.clone() }, Arc::new(MemoryOnly))
        .with_profiles(AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap())
        .with_native_data()
        .unwrap()
        .with_audit(Box::new(log.clone()))
        .with_config_path(path);
    Server { app: Arc::new(app), log, dir }
}

fn message(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut m = vec![tag];
    m.extend(((body.len() + 4) as i32).to_be_bytes());
    m.extend(body);
    m
}

fn read(c: &mut TcpStream) -> (u8, Vec<u8>) {
    let mut h = [0u8; 5];
    c.read_exact(&mut h).unwrap();
    let mut b = vec![0; i32::from_be_bytes([h[1], h[2], h[3], h[4]]) as usize - 4];
    c.read_exact(&mut b).unwrap();
    (h[0], b)
}

/// Sends the startup and the client-first message: the connection and the server-first.
fn challenge(at: std::net::SocketAddr, user: &str) -> (TcpStream, String) {
    let mut c = TcpStream::connect(at).unwrap();
    let mut body = 196608i32.to_be_bytes().to_vec();
    for p in ["user", user, ""] {
        body.extend(p.as_bytes());
        body.push(0);
    }
    let mut m = ((body.len() + 4) as i32).to_be_bytes().to_vec();
    m.extend(body);
    c.write_all(&m).unwrap();
    assert_eq!(read(&mut c).0, b'R');
    let first = "n,,n=,r=abcdefgh";
    let mut b = b"SCRAM-SHA-256\0".to_vec();
    b.extend((first.len() as i32).to_be_bytes());
    b.extend(first.as_bytes());
    c.write_all(&message(b'p', &b)).unwrap();
    let (t, body) = read(&mut c);
    assert_eq!(t, b'R');
    (c, String::from_utf8(body[4..].to_vec()).unwrap())
}

/// `s=` and `i=` of a server-first-message.
fn salt_of(server_first: &str) -> (String, String) {
    let of = |k: &str| server_first.split(',').find_map(|p| p.strip_prefix(k)).unwrap().to_string();
    (of("s="), of("i="))
}

/// A proof no password gives; returns the answer and how long it took.
fn wrong_password(at: std::net::SocketAddr, user: &str) -> (Vec<u8>, u128) {
    let (mut c, first) = challenge(at, user);
    let nonce = first.split(',').next().unwrap().to_string();
    let proof = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
    let t = Instant::now();
    c.write_all(&message(b'p', format!("c=biws,{nonce},p={proof}").as_bytes())).unwrap();
    let (tag, body) = read(&mut c);
    let ms = t.elapsed().as_millis();
    assert_eq!(tag, b'E');
    (body, ms)
}

#[test]
fn wrong_sql_passwords_take_growing_time_and_a_name_keeps_its_salt() {
    let s = server("pause");
    let at = oliviadb_server::sql::start(s.app.clone(), &SqlConfig::from_json(&config(&["ana", "bo"])).unwrap(), None).unwrap();
    // A user's own salt, and two attempts of one unknown name: one salt each, and another name
    // another.
    assert_eq!(salt_of(&challenge(at, "ana").1), (SALT.to_string(), "4096".to_string()));
    let (a, b) = (salt_of(&challenge(at, "nobody").1), salt_of(&challenge(at, "nobody").1));
    assert_eq!(a, b);
    assert_ne!(a, salt_of(&challenge(at, "nobody2").1));
    assert_eq!(a.1, "4096");
    assert_eq!(a.0.len(), SALT.len());
    // 100, 200, 400 ms.
    for (n, least) in [100, 200, 400].into_iter().enumerate() {
        let (body, ms) = wrong_password(at, "ana");
        assert!(body.windows(5).any(|w| w == b"28P01"), "{n}");
        assert!(ms >= least, "failure {n}: answered after {ms} ms");
    }
    let failed: Vec<Value> = s.log.lines().into_iter().filter(|l| l["protocol"] == "sql" && l["status"] == 401).collect();
    assert_eq!(failed.len(), 3, "{failed:?}");
    let _ = std::fs::remove_dir_all(s.dir);
}

#[test]
fn a_sql_user_removed_from_the_file_is_read_again_by_a_reload() {
    let s = server("reload");
    let at = oliviadb_server::sql::start(s.app.clone(), &SqlConfig::from_json(&config(&["ana", "bo"])).unwrap(), None).unwrap();
    assert_eq!(salt_of(&challenge(at, "bo").1).0, SALT);
    let path = s.dir.join("server.json");
    // A file that does not load changes nothing.
    std::fs::write(&path, file(json!({"listen": "127.0.0.1:0", "users": [{"name": "ana"}]})).to_string()).unwrap();
    assert!(s.app.reload_api_keys("SIGHUP", None).is_err());
    assert_eq!(salt_of(&challenge(at, "bo").1).0, SALT);
    std::fs::write(&path, file(config(&["ana"])).to_string()).unwrap();
    let report = s.app.reload_api_keys("SIGHUP", None).unwrap();
    // The users were read: nothing waits for a restart.
    assert!(report.get("restart_needed").is_none(), "{report}");
    assert_eq!(salt_of(&challenge(at, "ana").1).0, SALT);
    // bo is now a name the server does not know.
    assert_ne!(salt_of(&challenge(at, "bo").1).0, SALT);
    // Without any user nobody logs in.
    std::fs::write(&path, file(config(&[])).to_string()).unwrap();
    s.app.reload_api_keys("SIGHUP", None).unwrap();
    assert_ne!(salt_of(&challenge(at, "ana").1).0, SALT);
    let _ = std::fs::remove_dir_all(s.dir);
}

#[test]
fn the_sql_listener_takes_tls_1_2_unless_1_3_is_required() {
    tls_versions("tls", false);
    tls_versions("tls13", true);
}

fn tls_versions(name: &str, require_tls13: bool) {
    let s = server(name);
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    let (pem, key) = (cert.cert.pem(), cert.signing_key.serialize_pem());
    let mut section = config(&["ana"]);
    section["require_tls13"] = json!(require_tls13);
    let at = oliviadb_server::sql::start(s.app.clone(), &SqlConfig::from_json(&section).unwrap(), Some((pem.as_bytes(), key.as_bytes()))).unwrap();
    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert.cert.der().clone()).unwrap();
    let handshake = |version: &'static rustls::SupportedProtocolVersion| -> Result<(), String> {
        let cfg = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_protocol_versions(&[version])
            .unwrap()
            .with_root_certificates(roots.clone())
            .with_no_client_auth();
        let mut c = TcpStream::connect(at).unwrap();
        // SSLRequest (PostgreSQL 16 documentation, 55.7 "Message Formats").
        c.write_all(&[0, 0, 0, 8, 4, 210, 22, 47]).unwrap();
        let mut yes = [0];
        c.read_exact(&mut yes).unwrap();
        assert_eq!(yes[0], b'S');
        let mut tls = rustls::ClientConnection::new(Arc::new(cfg), "localhost".try_into().unwrap()).unwrap();
        while tls.is_handshaking() {
            tls.complete_io(&mut c).map_err(|e| e.to_string())?;
        }
        Ok(())
    };
    handshake(&rustls::version::TLS13).unwrap();
    assert_eq!(handshake(&rustls::version::TLS12).is_ok(), !require_tls13);
    let _ = std::fs::remove_dir_all(s.dir);
}

/// HELLO and a wrong AUTH; returns READY's `server` and how long the refusal took.
async fn native_wrong_key<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(mut c: S) -> (String, u128) {
    let mut hello = vec![0, 1, 0, 1];
    wire::put_map(&mut hello, &BTreeMap::new());
    c.write_all(&wire::frame(op::HELLO, 1, &hello)).await.unwrap();
    let mut auth = Vec::new();
    wire::put_lp(&mut auth, b"token");
    wire::put_lp(&mut auth, b"not-a-key");
    let mut got = vec![];
    let mut b = [0u8; 4096];
    let ready = loop {
        if let Ok(Some((f, used))) = wire::parse(&got, 1 << 20) {
            got.drain(..used);
            break f;
        }
        let n = c.read(&mut b).await.unwrap();
        assert!(n > 0);
        got.extend(&b[..n]);
    };
    assert_eq!(ready.op, op::READY);
    // version u16, then `server: str` (spec native-protocol.md section 3).
    let mut r = wire::Rd::new(&ready.body);
    r.u16().unwrap();
    let server = r.str().unwrap().to_string();
    let t = Instant::now();
    c.write_all(&wire::frame(op::AUTH, 1, &auth)).await.unwrap();
    while !matches!(wire::parse(&got, 1 << 20), Ok(Some(_))) {
        let n = c.read(&mut b).await.unwrap();
        assert!(n > 0);
        got.extend(&b[..n]);
    }
    (server, t.elapsed().as_millis())
}

fn native_failures(log: &Log) -> Vec<Value> {
    log.lines().into_iter().filter(|l| l["protocol"] == "native" && l["method"] == "AUTH").collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_native_login_is_one_audit_line_and_says_no_version_before() {
    let s = server("native");
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = l.local_addr().unwrap();
    tokio::spawn(wire::serve(s.app.clone(), l, None, wire::Limits::default(), false));
    let (server, _) = native_wrong_key(tokio::net::TcpStream::connect(at).await.unwrap()).await;
    assert_eq!(server, "oliviadb-server");
    let lines = native_failures(&s.log);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!((lines[0]["status"].clone(), lines[0]["principal"].clone(), lines[0]["peer"].clone()), (json!(401), Value::Null, json!("127.0.0.1")));
    assert!(!lines[0].to_string().contains("not-a-key"), "{lines:?}");
    let _ = std::fs::remove_dir_all(&s.dir);
}

/// The peers of a Unix socket have no address: their failures are counted by user id.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn failures_on_the_unix_socket_take_growing_time() {
    let s = server("unix");
    // A short path: a Unix socket's is limited to about 100 bytes.
    let path = std::env::temp_dir().join(format!("odb-login-{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let l = tokio::net::UnixListener::bind(&path).unwrap();
    tokio::spawn(wire::serve_unix(s.app.clone(), l, wire::Limits::default()));
    for (n, least) in [100, 200, 400].into_iter().enumerate() {
        let (_, ms) = native_wrong_key(tokio::net::UnixStream::connect(&path).await.unwrap()).await;
        assert!(ms >= least, "failure {n}: answered after {ms} ms");
    }
    assert_eq!(native_failures(&s.log).len(), 3);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_dir_all(&s.dir);
}

/// One HTTPS request: the certificate the server presented, the status and the body.
fn https(at: std::net::SocketAddr, roots: &rustls::RootCertStore, method: &str, path: &str, key: &str) -> (Vec<u8>, u16, Value) {
    let cfg = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_root_certificates(roots.clone())
        .with_no_client_auth();
    let conn = rustls::ClientConnection::new(Arc::new(cfg), "localhost".try_into().unwrap()).unwrap();
    let mut s = rustls::StreamOwned::new(conn, TcpStream::connect(at).unwrap());
    let r = format!("{method} {path} HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\nauthorization: Token {key}\r\ncontent-length: 0\r\n\r\n");
    s.write_all(r.as_bytes()).unwrap();
    let mut out = vec![];
    // A server that closes without close_notify has still sent the whole answer.
    let _ = s.read_to_end(&mut out);
    let cert = s.conn.peer_certificates().unwrap()[0].to_vec();
    let text = String::from_utf8_lossy(&out).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    (cert, head.split(' ').nth(1).unwrap().parse().unwrap(), serde_json::from_str(body).unwrap_or(Value::Null))
}

#[tokio::test(flavor = "multi_thread")]
async fn the_admin_reload_reads_the_certificate_as_sighup_does() {
    let s = server("cert");
    let (first, second) = (
        rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap(),
        rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap(),
    );
    let (cert_file, key_file) = (s.dir.join("server.crt"), s.dir.join("server.key"));
    std::fs::write(&cert_file, first.cert.pem()).unwrap();
    std::fs::write(&key_file, first.signing_key.serialize_pem()).unwrap();
    let (tls, reloader) = oliviadb_server::tls_config_reloadable(first.cert.pem().as_bytes(), first.signing_key.serialize_pem().as_bytes()).unwrap();
    s.app.set_tls(&reloader);
    s.app.set_tls_files(cert_file.clone(), key_file.clone());
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(s.app.clone(), l, Some(tls)));
    let mut roots = rustls::RootCertStore::empty();
    roots.add(first.cert.der().clone()).unwrap();
    roots.add(second.cert.der().clone()).unwrap();
    let dir = s.dir.clone();
    tokio::task::spawn_blocking(move || {
        let reload = || https(at, &roots, "POST", "/v1/admin/reload", "ops");
        let served = || https(at, &roots, "GET", "/v1/capabilities", "good");
        std::fs::write(&cert_file, second.cert.pem()).unwrap();
        std::fs::write(&key_file, second.signing_key.serialize_pem()).unwrap();
        let (_, st, v) = reload();
        assert_eq!(st, 200, "{v}");
        assert_eq!(v["reloaded"], json!(["api_keys", "tls_certificate"]), "{v}");
        let (cert, st, _) = served();
        assert_eq!((cert, st), (second.cert.der().to_vec(), 200));
        // A key that does not match, and a file of keys that would remove "good": nothing is
        // applied.
        std::fs::write(&key_file, first.signing_key.serialize_pem()).unwrap();
        let mut changed = file(config(&["ana"]));
        changed["api_keys"].as_array_mut().unwrap().remove(0);
        std::fs::write(dir.join("server.json"), changed.to_string()).unwrap();
        let (_, st, v) = reload();
        assert_eq!(st, 422, "{v}");
        let detail = v["detail"].as_str().unwrap();
        assert!(detail.contains("TLS certificate") && !detail.contains(&dir.display().to_string()), "{detail}");
        let (cert, st, _) = served();
        assert_eq!((cert, st), (second.cert.der().to_vec(), 200));
        // A certificate file that is gone.
        std::fs::remove_file(&cert_file).unwrap();
        let (_, st, v) = reload();
        assert_eq!(st, 422, "{v}");
        assert!(!v["detail"].as_str().unwrap().contains(&dir.display().to_string()), "{v}");
        assert_eq!(served().1, 200);
    })
    .await
    .unwrap();
    let _ = std::fs::remove_dir_all(&s.dir);
}
