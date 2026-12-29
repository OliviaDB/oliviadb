// SPDX-License-Identifier: Apache-2.0
//! Key lifecycle (security review 2026-12-04, SEC-13): API keys replaced and revoked without
//! a restart (`POST /v1/admin/reload`, audited by key id, never by key), expiry in the metrics,
//! keys held only as digests; the issuer's JWKS fetched from a URL (RFC 7517) with refresh
//! bounded by the response's Cache-Control (RFC 9111), kid-based rotation, a last good set that
//! serves for a bounded time and then fails closed; the health check (`--health`).

use oliviadb_memory::crypto::b64url;
use oliviadb_server::auth::{JwtConfig, RemoteJwks, sha256};
use oliviadb_server::{App, MemoryOnly};
use ring::signature::KeyPair;
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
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

async fn request(a: std::net::SocketAddr, method: &str, path: &str, key: &str) -> (u16, String) {
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    let body = if method == "POST" && path.starts_with("/v1/memory") { r#"{"query": "x"}"# } else { "" };
    let r = format!(
        "{method} {path} HTTP/1.1\r\nhost: t\r\nconnection: close\r\nauthorization: Bearer {key}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    );
    s.write_all(r.as_bytes()).await.unwrap();
    let mut out = vec![];
    s.read_to_end(&mut out).await.unwrap();
    let t = String::from_utf8_lossy(&out).into_owned();
    (t.split(' ').nth(1).unwrap().parse().unwrap(), t)
}

fn key_json(id: &str, k: &str, profiles: &[&str], expires: Option<&str>) -> Value {
    let mut v = json!({"id": id, "sha256": hex(&sha256(k.as_bytes())), "tenant": "acme", "principal": id, "profiles": profiles});
    if let Some(e) = expires {
        v["expires"] = json!(e);
    }
    v
}

#[tokio::test(flavor = "multi_thread")]
async fn api_keys_are_replaced_and_revoked_by_a_reload_without_a_restart() {
    let d = std::env::temp_dir().join(format!("oliviadb-key-lifecycle-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let cfg = d.join("server.json");
    let write = |keys: Value| std::fs::write(&cfg, json!({"dir": d.join("data"), "listen": "127.0.0.1:0", "api_keys": keys}).to_string()).unwrap();
    write(json!([
        key_json("ops", "ops-key", &["read", "admin"], None),
        key_json("old", "old-key", &["read", "memory"], Some("2999-01-01T00:00:00Z")),
        key_json("plain", "plain-key", &["read", "memory"], None)
    ]));
    let c = oliviadb_server::config::Config::load(&cfg).unwrap();
    let mem = Arc::new(oliviadb_memory::Memory::open(oliviadb_memory::Config::new(d.join("data"), oliviadb_testkit::key("master-keys"))).unwrap());
    let log = Log::default();
    let app = App::new(oliviadb_mcp::Core::new(mem), c.auth.clone(), Arc::new(MemoryOnly)).with_config_path(cfg.clone()).with_audit(Box::new(log.clone()));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));

    assert_eq!(request(a, "POST", "/v1/memory/recall", "old-key").await.0, 200);
    // The metrics: seconds left of the key with an expiry, by id.
    let (st, m) = request(a, "GET", "/metrics", "ops-key").await;
    assert_eq!(st, 200, "{m}");
    let line = m.lines().find(|l| l.starts_with("oliviadb_api_key_expires_in_seconds{key=\"old\"}")).unwrap_or_else(|| panic!("{m}"));
    let left: i64 = line.rsplit(' ').next().unwrap().parse().unwrap();
    assert!(left > 900 * 86400, "{line}");
    assert!(m.contains("oliviadb_api_keys 3"), "{m}");
    // The storage trees (#474): one series per tree, labelled by the tree's name only.
    for tree in ["durable", "session", "state"] {
        assert!(m.contains(&format!("oliviadb_tree_compaction_debt_bytes{{tree=\"{tree}\"}} ")), "{m}");
        assert!(m.contains(&format!("oliviadb_tree_wal_bytes{{tree=\"{tree}\"}} ")), "{m}");
        // What the tree runs with (#472): 4 KiB point-read blocks on every memory tree.
        assert!(m.contains(&format!("oliviadb_tree_block_size_bytes{{tree=\"{tree}\"}} 4096")), "{m}");
    }
    assert!(!m.contains("old-key") && !m.contains(&hex(&sha256(b"old-key"))), "no key or digest in the metrics: {m}");

    // Replace "old" by "new" and drop "plain"; a key without the admin profile cannot reload.
    write(json!([key_json("ops", "ops-key", &["read", "admin"], None), key_json("new", "new-key", &["read", "memory"], None)]));
    assert_eq!(request(a, "POST", "/v1/admin/reload", "old-key").await.0, 403);
    assert_eq!(request(a, "POST", "/v1/memory/recall", "new-key").await.0, 401, "the new key before the reload");
    let (st, body) = request(a, "POST", "/v1/admin/reload", "ops-key").await;
    assert_eq!(st, 200, "{body}");
    assert!(body.contains("\"added\":[\"new\"]") && body.contains("\"removed\":[\"old\",\"plain\"]"), "{body}");
    assert_eq!(request(a, "POST", "/v1/memory/recall", "new-key").await.0, 200);
    assert_eq!(request(a, "POST", "/v1/memory/recall", "old-key").await.0, 401, "the removed key still works");
    assert_eq!(request(a, "POST", "/v1/memory/recall", "plain-key").await.0, 401);

    // A file that does not load: refused (422), the keys stay.
    std::fs::write(&cfg, r#"{"dir": "x", "api_keys": [{"id": "dup", "sha256": "00"}]}"#).unwrap();
    let (st, body) = request(a, "POST", "/v1/admin/reload", "ops-key").await;
    assert_eq!(st, 422, "{body}");
    assert_eq!(request(a, "POST", "/v1/memory/recall", "new-key").await.0, 200);
    let (_, m) = request(a, "GET", "/metrics", "ops-key").await;
    // The lock-order check of the memory crate counts a breach it survived (release builds): 0 here.
    assert!(m.contains("oliviadb_lock_order_breaches_total 0"), "{m}");
    assert!(m.contains("oliviadb_api_key_reloads_total{result=\"ok\"} 1") && m.contains("oliviadb_api_key_reloads_total{result=\"refused\"} 1"), "{m}");

    // The audit log: who reloaded and which keys changed, by id; never a key or a digest.
    let text = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    let lines: Vec<Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let r = lines.iter().find(|l| l["method"] == json!("RELOAD") && l["status"] == json!(200)).unwrap_or_else(|| panic!("{text}"));
    assert_eq!(r["protocol"], json!("admin"));
    assert_eq!(r["key"], json!("ops"), "the reload names the key of the operator who asked");
    assert_eq!(r["added"], json!(["new"]));
    assert_eq!(r["removed"], json!(["old", "plain"]));
    assert!(lines.iter().any(|l| l["method"] == json!("RELOAD") && l["status"] == json!(422)), "{text}");
    for k in ["old-key", "new-key", "ops-key", "plain-key"] {
        assert!(!text.contains(k) && !text.contains(&hex(&sha256(k.as_bytes()))), "{k} or its digest reached the audit log: {text}");
    }
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn keys_are_configured_as_digests_and_compared_whole() {
    let d = std::env::temp_dir().join(format!("oliviadb-key-digest-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    let cfg = d.join("server.json");
    // A key written where the digest belongs is refused, not hashed or kept.
    std::fs::write(&cfg, r#"{"dir": "x", "api_keys": [{"sha256": "my-secret-key", "tenant": "t", "principal": "p"}]}"#).unwrap();
    let e = oliviadb_server::config::Config::load(&cfg).err().unwrap();
    assert!(!e.contains("my-secret-key") || e.contains("sha256"), "{e}");
    let a = sha256(b"k");
    let mut b = a;
    assert!(oliviadb_server::auth::digest_eq(&a, &b));
    for i in 0..32 {
        b[i] ^= 1;
        assert!(!oliviadb_server::auth::digest_eq(&a, &b), "a difference in byte {i}");
        b[i] ^= 1;
    }
    let _ = std::fs::remove_dir_all(d);
}

// ---- JWKS from a URL -------------------------------------------------------------------

/// What the stand-in issuer answers, and how often it was asked.
struct Issuer {
    url: String,
    answer: Arc<Mutex<(u16, String, String)>>,
    asked: Arc<AtomicUsize>,
}

fn issuer(jwks: &Value, cache_control: &str) -> Issuer {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/jwks.json", l.local_addr().unwrap());
    let answer = Arc::new(Mutex::new((200u16, cache_control.to_string(), jwks.to_string())));
    let asked = Arc::new(AtomicUsize::new(0));
    let (a, n) = (answer.clone(), asked.clone());
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
            let mut buf = [0u8; 2048];
            let _ = s.read(&mut buf);
            n.fetch_add(1, Ordering::SeqCst);
            let (st, cc, body) = a.lock().unwrap().clone();
            let cache = if cc.is_empty() { String::new() } else { format!("Cache-Control: {cc}\r\n") };
            let _ = write!(s, "HTTP/1.1 {st} X\r\nContent-Type: application/json\r\n{cache}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        }
    });
    Issuer { url, answer, asked }
}

struct Signer {
    kp: ring::signature::Ed25519KeyPair,
    kid: &'static str,
}

fn signer(kid: &'static str) -> Signer {
    let pk = ring::signature::Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new()).unwrap();
    Signer { kp: ring::signature::Ed25519KeyPair::from_pkcs8(pk.as_ref()).unwrap(), kid }
}

impl Signer {
    fn jwk(&self) -> Value {
        json!({"kty": "OKP", "crv": "Ed25519", "kid": self.kid, "x": b64url(self.kp.public_key().as_ref())})
    }
    fn token(&self) -> String {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        let h = b64url(json!({"alg": "EdDSA", "kid": self.kid, "typ": "JWT"}).to_string().as_bytes());
        let c = b64url(json!({"iss": "https://iss.test", "aud": "https://api.test", "exp": now + 600, "sub": "u", "client_id": "agent", "oliviadb_tenant": "acme", "scope": "oliviadb.read"}).to_string().as_bytes());
        format!("{h}.{c}.{}", b64url(self.kp.sign(format!("{h}.{c}").as_bytes()).as_ref()))
    }
}

fn jwt_for(url: &str, refresh: u64, min: u64, max: u64, stale: u64) -> JwtConfig {
    JwtConfig {
        issuer: "https://iss.test".into(),
        audience: "https://api.test".into(),
        tenant_claim: "oliviadb_tenant".into(),
        teams_claim: "groups".into(),
        jwks_remote: Some(Arc::new(RemoteJwks::new(
            url.into(),
            None,
            Duration::from_secs(refresh),
            Duration::from_secs(min),
            Duration::from_secs(max),
            Duration::from_secs(stale),
        ))),
        ..Default::default()
    }
}

fn until(what: &str, secs: u64, mut f: impl FnMut() -> bool) {
    let t0 = Instant::now();
    while !f() {
        assert!(t0.elapsed() < Duration::from_secs(secs), "{what}: not within {secs} s");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn a_jwks_url_serves_tokens_and_follows_a_rotation_by_kid() {
    let (k1, k2) = (signer("k1"), signer("k2"));
    let iss = issuer(&json!({"keys": [k1.jwk()]}), "max-age=3600");
    let j = jwt_for(&iss.url, 3600, 1, 3600, 3600);
    assert!(j.validate(&k1.token()).is_ok());
    assert_eq!(iss.asked.load(Ordering::SeqCst), 1);
    // The issuer rotates: k2 signs, the set holds k2 (RFC 7517 section 4.5: kid selects the key).
    *iss.answer.lock().unwrap() = (200, "max-age=3600".into(), json!({"keys": [k1.jwk(), k2.jwk()]}).to_string());
    // The first token with the new kid is refused and asks for a fetch (not before min_refresh
    // after the last one); then it is accepted, with no restart and long before max-age ran out.
    assert!(j.validate(&k2.token()).is_err());
    until("the rotated key accepted", 6, || j.validate(&k2.token()).is_ok());
    assert!(j.validate(&k1.token()).is_ok(), "the old key is still in the set");
    // A key the issuer dropped is refused after the next fetch.
    *iss.answer.lock().unwrap() = (200, "max-age=3600".into(), json!({"keys": [k2.jwk()]}).to_string());
    let bogus = signer("k3");
    assert!(j.validate(&bogus.token()).is_err());
    until("the dropped key refused", 6, || j.validate(&k1.token()).is_err());
    assert!(j.validate(&k2.token()).is_ok());
}

#[test]
fn a_made_up_kid_does_not_make_the_server_fetch_in_a_loop() {
    let k1 = signer("k1");
    let iss = issuer(&json!({"keys": [k1.jwk()]}), "max-age=3600");
    let j = jwt_for(&iss.url, 3600, 30, 3600, 3600);
    assert!(j.validate(&k1.token()).is_ok());
    let bogus = signer("nope");
    for _ in 0..50 {
        assert!(j.validate(&bogus.token()).is_err());
    }
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(iss.asked.load(Ordering::SeqCst), 1, "unknown kids fetched more than once inside min_refresh");
}

#[test]
fn the_fetch_interval_follows_cache_control_within_the_bounds() {
    let k1 = signer("k1");
    // max-age far above the bound: fetched at the upper bound (2 s).
    let iss = issuer(&json!({"keys": [k1.jwk()]}), "public, max-age=100000");
    let j = jwt_for(&iss.url, 3600, 1, 2, 3600);
    assert!(j.validate(&k1.token()).is_ok());
    until("a second fetch at max_refresh", 6, || iss.asked.load(Ordering::SeqCst) >= 2);
    // no-store: not faster than the lower bound (2 s), however often it is asked for.
    let iss = issuer(&json!({"keys": [k1.jwk()]}), "no-store");
    let j = jwt_for(&iss.url, 3600, 2, 100, 3600);
    assert!(j.validate(&k1.token()).is_ok());
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(iss.asked.load(Ordering::SeqCst), 1, "fetched again before min_refresh");
    until("a second fetch after min_refresh", 6, || iss.asked.load(Ordering::SeqCst) >= 2);
}

#[test]
fn the_last_good_set_serves_for_a_bounded_time_and_then_the_server_fails_closed() {
    let k1 = signer("k1");
    let iss = issuer(&json!({"keys": [k1.jwk()]}), "max-age=1");
    let j = jwt_for(&iss.url, 2, 1, 2, 3);
    assert!(j.validate(&k1.token()).is_ok());
    *iss.answer.lock().unwrap() = (500, String::new(), "down".into());
    // Fetches fail from now on: the last good set still serves ...
    std::thread::sleep(Duration::from_millis(1500));
    assert!(j.validate(&k1.token()).is_ok(), "the last good set is dropped too early");
    // ... until max_stale after the last good fetch; then every token is refused.
    until("failing closed", 8, || j.validate(&k1.token()).is_err());
    let e = j.validate(&k1.token()).unwrap_err().0;
    assert!(e.contains("could not be refreshed"), "{e}");
    let r = j.jwks_remote.as_ref().unwrap();
    assert!(r.status().expired && r.status().failures >= 1);
    // The issuer is back: tokens are accepted again without a restart.
    *iss.answer.lock().unwrap() = (200, "max-age=60".into(), json!({"keys": [k1.jwk()]}).to_string());
    until("recovery", 10, || j.validate(&k1.token()).is_ok());
    assert!(!r.status().expired);
}

#[test]
fn a_set_that_was_never_fetched_refuses_every_token() {
    let k1 = signer("k1");
    // A port nobody listens on.
    let url = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://{}/jwks.json", l.local_addr().unwrap())
    };
    let j = jwt_for(&url, 60, 1, 60, 60);
    let e = j.validate(&k1.token()).unwrap_err().0;
    assert!(e.contains("has not been fetched"), "{e}");
    // An answer that is not a key set (an empty one would revoke every key) is no set either.
    let iss = issuer(&json!({"keys": []}), "");
    let j = jwt_for(&iss.url, 60, 1, 60, 60);
    assert!(j.validate(&k1.token()).unwrap_err().0.contains("has not been fetched"));
}

#[test]
fn a_jwks_url_must_be_https_unless_it_is_loopback_and_excludes_a_file() {
    let d = std::env::temp_dir().join(format!("oliviadb-jwks-config-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    let cfg = d.join("server.json");
    let load = |jwt: Value| {
        std::fs::write(&cfg, json!({"dir": "x", "jwt": jwt}).to_string()).unwrap();
        oliviadb_server::config::Config::load(&cfg).map(|_| ())
    };
    let base = |extra: Value| {
        let mut v = json!({"issuer": "https://i", "audience": "https://a"});
        for (k, x) in extra.as_object().unwrap() {
            v[k] = x.clone();
        }
        v
    };
    assert!(load(base(json!({"jwks_url": "https://login.example/jwks.json"}))).is_ok());
    assert!(load(base(json!({"jwks_url": "http://127.0.0.1:9/jwks.json"}))).is_ok());
    assert!(load(base(json!({"jwks_url": "http://login.example/jwks.json"}))).unwrap_err().contains("https://"));
    assert!(load(base(json!({"jwks_url": "https://l/j", "jwks_file": "j.json"}))).unwrap_err().contains("not both"));
    assert!(load(base(json!({"jwks_url": "https://l/j", "jwks_min_refresh_s": 10, "jwks_max_refresh_s": 5}))).unwrap_err().contains("jwks_min_refresh_s"));
    assert!(load(base(json!({"jwks_url": "https://l/j", "jwks_max_stale_s": 0}))).unwrap_err().contains("jwks_max_stale_s"));
    // A key file that is not there is named by its setting and its path: the path alone
    // (in a mounted Secret, say) does not tell which setting asks for it.
    let e = load(base(json!({"jwks_file": "no-such-jwks.json"}))).unwrap_err();
    assert!(e.contains("jwt.jwks_file") && e.contains("no-such-jwks.json"), "{e}");
    std::fs::write(d.join("bad.json"), "not json").unwrap();
    let e = load(base(json!({"jwks_file": "bad.json"}))).unwrap_err();
    assert!(e.contains("jwt.jwks_file") && e.contains("bad.json"), "{e}");
    let _ = std::fs::remove_dir_all(d);
}

// ---- The health check ------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn the_health_probe_asks_readyz_over_tls_or_plain_and_only_on_loopback() {
    let d = std::env::temp_dir().join(format!("oliviadb-health-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(oliviadb_memory::Memory::open(oliviadb_memory::Config::new(&d, oliviadb_testkit::key("master-health"))).unwrap());
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    let tls = oliviadb_server::tls_config(cert.cert.pem().as_bytes(), cert.signing_key.serialize_pem().as_bytes()).unwrap();
    let app = Arc::new(App::new(oliviadb_mcp::Core::new(mem), Default::default(), Arc::new(MemoryOnly)));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let tls_addr = l.local_addr().unwrap().to_string();
    tokio::spawn(oliviadb_server::serve(app.clone(), l, Some(tls)));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let plain_addr = l.local_addr().unwrap().to_string();
    tokio::spawn(oliviadb_server::serve(app, l, None));
    let (t, p) = (tls_addr.clone(), plain_addr.clone());
    let r = tokio::task::spawn_blocking(move || {
        // The self-signed certificate is accepted (loopback only); plain HTTP answers plain.
        oliviadb_server::health::probe(&t, false, Some(&p), false).unwrap();
        oliviadb_server::health::probe(&p, true, None, false).unwrap();
        // A TLS probe of a plain listener, and a closed port, are unhealthy.
        assert!(oliviadb_server::health::probe(&p, false, None, false).is_err());
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().to_string();
        assert!(oliviadb_server::health::probe(&closed, false, None, false).is_err());
        assert!(oliviadb_server::health::probe(&t, false, Some(&closed), false).is_err());
        // Another host is not asked.
        let e = oliviadb_server::health::probe("192.0.2.1:8443", false, None, false).unwrap_err();
        assert!(e.contains("loopback"), "{e}");
    })
    .await;
    r.unwrap();
    let _ = std::fs::remove_dir_all(d);
}

fn jwt_server(name: &str, jwt: JwtConfig) -> (App, std::path::PathBuf) {
    let d = std::env::temp_dir().join(format!("oliviadb-jwks-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(oliviadb_memory::Memory::open(oliviadb_memory::Config::new(d.clone(), oliviadb_testkit::key("master-keys"))).unwrap());
    let auth = oliviadb_server::auth::AuthConfig { jwt: Some(jwt), api_keys: vec![] };
    (App::new(oliviadb_mcp::Core::new(mem), auth, Arc::new(MemoryOnly)), d)
}

/// OliviaDB/oliviadb-enterprise#23: the set is fetched when the server starts, not when the
/// first token arrives, so an issuer that stops afterwards does not stop the server.
#[test]
fn the_key_set_is_fetched_at_start() {
    let k1 = signer("k1");
    let iss = issuer(&json!({"keys": [k1.jwk()]}), "max-age=3600");
    let j = jwt_for(&iss.url, 3600, 1, 3600, 3600);
    let probe = j.clone();
    let (app, d) = jwt_server("at-start", j);
    until("a fetch with no token", 5, || probe.jwks_remote.as_ref().unwrap().status().keys == 1);
    *iss.answer.lock().unwrap() = (500, String::new(), "down".into());
    assert!(app.authenticate(Some(&format!("Bearer {}", k1.token()))).is_ok());
    drop(app);
    let _ = std::fs::remove_dir_all(d);
}

/// A server started before its issuer: a token is not judged (503, retryable), not refused
/// (401), and is accepted once the issuer is there.
#[tokio::test(flavor = "multi_thread")]
async fn without_a_key_set_yet_a_token_is_answered_503() {
    let k1 = signer("k1");
    let iss = issuer(&json!({"keys": [k1.jwk()]}), "max-age=3600");
    *iss.answer.lock().unwrap() = (500, String::new(), "not yet".into());
    let (app, d) = jwt_server("503", jwt_for(&iss.url, 1, 1, 1, 3600));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));
    let token = k1.token();
    let (st, body) = request(a, "POST", "/v1/memory/recall", &token).await;
    assert_eq!(st, 503, "{body}");
    assert!(body.contains("\"retryable\":true") && body.contains("retry-after") && body.contains("has not been fetched"), "{body}");
    // What is not a token stays 401: it needs no key set to be refused.
    assert_eq!(request(a, "POST", "/v1/memory/recall", "no-token").await.0, 401);
    *iss.answer.lock().unwrap() = (200, "max-age=60".into(), json!({"keys": [k1.jwk()]}).to_string());
    let end = Instant::now() + Duration::from_secs(10);
    while request(a, "POST", "/v1/memory/recall", &token).await.0 != 200 {
        assert!(Instant::now() < end, "not accepted after the issuer came up");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let _ = std::fs::remove_dir_all(d);
}

/// An issuer that accepts and never answers is reported as a time-out, not as the system's
/// "resource temporarily unavailable".
#[test]
fn a_silent_issuer_is_reported_as_timed_out() {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/jwks.json", l.local_addr().unwrap());
    let e = oliviadb_server::models_external::http_get(&url, None, Duration::from_millis(300), 1024).err().unwrap();
    assert!(e.contains("timed out"), "{e}");
}

/// OliviaDB/oliviadb#1151, OliviaDB/oliviadb-enterprise#24: a file with a `jwt` block and no
/// `api_keys` reloads as an empty list, and a `jwt` block changed since the process started is
/// reported, also by an application built after the change (a takeover).
#[test]
fn a_reload_of_a_file_with_only_jwt_is_accepted_and_names_the_restart() {
    let d = std::env::temp_dir().join(format!("oliviadb-jwt-only-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let (cfg, auth) = (d.join("server.json"), d.join("auth.json"));
    std::fs::write(&cfg, json!({"dir": d.join("data"), "listen": "127.0.0.1:0", "identities_file": "auth.json"}).to_string()).unwrap();
    let write = |claim: &str| {
        let jwt = json!({"issuer": "https://iss.test", "audience": "https://api.test", "tenant_claim": claim, "jwks_url": "http://127.0.0.1:9/jwks.json"});
        std::fs::write(&auth, json!({ "jwt": jwt }).to_string()).unwrap();
    };
    write("org");
    let c = oliviadb_server::config::Config::load(&cfg).unwrap();
    let at_start = oliviadb_server::config::FileAsRead::read(&cfg);
    let mem = Arc::new(oliviadb_memory::Memory::open(oliviadb_memory::Config::new(d.join("data"), oliviadb_testkit::key("master-keys"))).unwrap());
    let app = App::new(oliviadb_mcp::Core::new(mem.clone()), c.auth.clone(), Arc::new(MemoryOnly)).with_config_path(cfg.clone());
    let r = app.reload_api_keys("SIGHUP", None).unwrap();
    assert_eq!(r["api_keys"], json!(0), "{r}");
    assert!(r.get("restart_needed").is_none(), "{r}");
    write("tenant2");
    assert_eq!(app.reload_api_keys("SIGHUP", None).unwrap()["restart_needed"], json!(["jwt"]));
    // Built after the change from what was read at the start: the takeover says it too.
    let later = App::new(oliviadb_mcp::Core::new(mem), c.auth.clone(), Arc::new(MemoryOnly)).with_config_read(cfg.clone(), &at_start);
    assert_eq!(later.reload_api_keys("promotion", None).unwrap()["restart_needed"], json!(["jwt"]));
    let _ = std::fs::remove_dir_all(d);
}

/// Issue 1178, what docs/operations.md says of revoking with `jwks_url`: an empty set is not
/// applied, not by a reload's fetch either; a set with other keys, or a restart, revokes.
#[test]
fn an_empty_key_set_revokes_nothing_until_a_restart_or_a_set_with_other_keys() {
    let (k1, k2) = (signer("k1"), signer("k2"));
    let iss = issuer(&json!({"keys": [k1.jwk()]}), "max-age=3600");
    let j = jwt_for(&iss.url, 3600, 1, 3600, 3600);
    assert!(j.validate(&k1.token()).is_ok());
    let publish = |keys: Value| *iss.answer.lock().unwrap() = (200, "max-age=3600".into(), json!({"keys": keys}).to_string());
    let remote = j.jwks_remote.as_ref().unwrap();
    publish(json!([]));
    remote.refresh_now();
    until("the empty set fetched", 6, || remote.status().failures >= 1);
    assert!(j.validate(&k1.token()).is_ok(), "an empty set was applied");
    // A restart has no earlier set to fall back on.
    let restarted = jwt_for(&iss.url, 3600, 1, 3600, 3600);
    assert!(restarted.validate(&k1.token()).unwrap_err().0.contains("has not been fetched"));
    // A set with other keys is applied, and what it dropped is refused.
    publish(json!([k2.jwk()]));
    remote.refresh_now();
    until("the dropped key refused", 6, || j.validate(&k1.token()).is_err());
    assert!(j.validate(&k2.token()).is_ok());
}
