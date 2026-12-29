// SPDX-License-Identifier: Apache-2.0
//! The network API over real sockets: authentication (API keys, JWTs with token exchange,
//! refusals), profiles, the same results as the tools called directly, problem documents,
//! server-sent watch events, the erasure confirmation, TLS 1.3, plain HTTP only on
//! loopback.

// rustls 0.23.48 deprecates the ring provider constructor (no post-quantum key exchange); the
// ring provider is chosen on purpose, so the warning is allowed in this file.
#![allow(deprecated)]

use oliviadb_mcp::{Core, Identity, Profile, Server};
use oliviadb_memory::crypto::b64url;
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, JwtConfig, sha256};
use oliviadb_server::{App, MemoryOnly};
use ring::signature::KeyPair;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

const ISS: &str = "https://issuer.test";
const AUD: &str = "https://oliviadb.test/api";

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

struct Fixture {
    core: Arc<Core>,
    signer: ring::signature::Ed25519KeyPair,
    auth: AuthConfig,
    _dir: std::path::PathBuf,
}

fn fixture(name: &str) -> Fixture {
    let d = std::env::temp_dir().join(format!("oliviadb-server-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-9"))).unwrap());
    let rng = ring::rand::SystemRandom::new();
    let pk = ring::signature::Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
    let signer = ring::signature::Ed25519KeyPair::from_pkcs8(pk.as_ref()).unwrap();
    let jwks = json!({"keys": [{"kty": "OKP", "crv": "Ed25519", "kid": "k1", "x": b64url(signer.public_key().as_ref())}]});
    let auth = AuthConfig {
        jwt: Some(JwtConfig {
            issuer: ISS.into(),
            audience: AUD.into(),
            jwks,
            tenant_claim: "oliviadb_tenant".into(),
            default_tenant: None,
            teams_claim: "groups".into(),
            attr_claims: [("branch".to_string(), "branch".to_string())].into(),
            ..Default::default()
        }),
        api_keys: vec![
            key("key-a", "agent-a", vec![Profile::Read, Profile::Memory]),
            key("key-ro", "agent-ro", vec![Profile::Read]),
            key("key-wo", "agent-a", vec![Profile::Memory]),
            key("key-admin", "admin", vec![Profile::Read, Profile::Memory, Profile::Admin]),
            key("key-operator", "operator", vec![Profile::Admin]),
        ],
    };
    Fixture { core: Core::new(mem), signer, auth, _dir: d }
}

fn jwt(signer: &ring::signature::Ed25519KeyPair, claims: Value) -> String {
    let h = b64url(json!({"alg": "EdDSA", "kid": "k1", "typ": "JWT"}).to_string().as_bytes());
    let c = b64url(claims.to_string().as_bytes());
    let sig = signer.sign(format!("{h}.{c}").as_bytes());
    format!("{h}.{c}.{}", b64url(sig.as_ref()))
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64
}

async fn start(f: &Fixture) -> std::net::SocketAddr {
    let mut app = App::new(f.core.clone(), f.auth.clone(), Arc::new(MemoryOnly));
    app.watch_interval = std::time::Duration::from_millis(50);
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));
    a
}

/// A minimal HTTP/1.1 exchange (Connection: close), the body de-chunked.
async fn exchange<S: AsyncRead + AsyncWrite + Unpin>(mut s: S, method: &str, path: &str, auth: Option<&str>, body: Option<&Value>) -> (u16, String, Value) {
    let b = body.map(|v| v.to_string()).unwrap_or_default();
    let mut r = format!("{method} {path} HTTP/1.1\r\nhost: test\r\nconnection: close\r\ncontent-length: {}\r\n", b.len());
    if let Some(a) = auth {
        r.push_str(&format!("authorization: {a}\r\n"));
    }
    if body.is_some() {
        r.push_str("content-type: application/json\r\n");
    }
    r.push_str("\r\n");
    r.push_str(&b);
    s.write_all(r.as_bytes()).await.unwrap();
    let mut out = vec![];
    s.read_to_end(&mut out).await.unwrap();
    let text = String::from_utf8_lossy(&out).into_owned();
    let (head, rest) = text.split_once("\r\n\r\n").unwrap();
    let status: u16 = head.split(' ').nth(1).unwrap().parse().unwrap();
    let body = if head.to_ascii_lowercase().contains("transfer-encoding: chunked") {
        let mut o = String::new();
        let mut r = rest;
        while let Some((n, tail)) = r.split_once("\r\n") {
            let n = usize::from_str_radix(n.trim(), 16).unwrap_or(0);
            if n == 0 {
                break;
            }
            o.push_str(&tail[..n]);
            r = &tail[n + 2..];
        }
        o
    } else {
        rest.to_string()
    };
    (status, head.to_string(), serde_json::from_str(&body).unwrap_or(Value::String(body)))
}

async fn call(a: std::net::SocketAddr, method: &str, path: &str, auth: Option<&str>, body: Option<&Value>) -> (u16, String, Value) {
    exchange(tokio::net::TcpStream::connect(a).await.unwrap(), method, path, auth, body).await
}

/// A storage error freezes the node's writes (a full disk): the single server must say so on its
/// health, readiness and check routes, with the cause (OliviaDB/oliviadb#157).
#[tokio::test(flavor = "multi_thread")]
async fn a_write_frozen_server_is_not_ready_and_the_check_says_why() {
    let f = fixture("frozen-health");
    let a = start(&f).await;
    let adm = Some("Token key-admin");
    assert_eq!(call(a, "GET", "/readyz", None, None).await.0, 200);
    assert_eq!(call(a, "GET", "/healthz", None, None).await.2["status"], "ok");
    let metrics = |a| async move { call(a, "GET", "/metrics", Some("Token key-admin"), None).await.2.as_str().unwrap_or_default().to_string() };
    assert!(metrics(a).await.lines().any(|l| l == "oliviadb_storage_frozen 0"), "the gauge is 0 while writes work");
    f.core
        .memory()
        .state
        .with_tree(|d| d.node().freeze(oliviadb_core::FreezeKind::Write, "/data/state: log append: i/o error: No space left on device (os error 28)"));
    // The gauge of /metrics (OliviaDB/oliviadb#296).
    assert!(metrics(a).await.lines().any(|l| l == "oliviadb_storage_frozen 1"), "the gauge is 1 while frozen");
    // Alive, with the cause; not ready for write traffic.
    let (st, _, h) = call(a, "GET", "/healthz", None, None).await;
    assert_eq!((st, h["status"].as_str()), (200, Some("frozen")), "{h}");
    // No key is asked here: the fact, the reason and the store's role, no path.
    let said = h["detail"].as_str().unwrap();
    assert!(said.starts_with("writes are frozen: disk full (No space left on device) in the aggregates and state store"), "{h}");
    assert!(!said.contains("/data/state"), "{h}");
    let (st, _, r) = call(a, "GET", "/readyz", None, None).await;
    assert_eq!((st, r["retryable"].as_bool()), (503, Some(true)), "{r}");
    // A 503, and /readyz takes no key: the cause without the path of the store.
    let said = r["detail"].as_str().unwrap();
    assert!(said.contains("No space left on device") && !said.contains("/data/state"), "{r}");
    // The check reports the freeze as a warning, as the DL/I layer's does.
    let (st, _, c) = call(a, "GET", "/v1/admin/check", adm, None).await;
    assert_eq!(st, 200, "{c}");
    assert_eq!((c["result"].as_str(), c["exit_code"].as_i64()), (Some("warning"), Some(1)), "{c}");
    assert!(c["findings"].as_array().unwrap().iter().any(|x| x["code"] == "frozen" && x["severity"] == "warning"), "{c}");
}

/// Writes while the node is frozen: agent-memory writes answer 503 retryable (not 422), and a
/// native write answers 503 retryable too (OliviaDB/oliviadb#157).
/// Only an operator ends a freeze, so the answer does not ask the client to repeat the write
/// (OliviaDB/oliviadb#950).
#[tokio::test(flavor = "multi_thread")]
async fn writes_during_a_freeze_answer_503_not_retryable() {
    let f = fixture("frozen-writes");
    let a = start(&f).await;
    let ka = Some("Token key-a");
    f.core
        .memory()
        .with_tree(true, |d| d.node().freeze(oliviadb_core::FreezeKind::Write, "/data/durable: log append: i/o error: No space left on device (os error 28)"));
    let rem = json!({"step_id": "s1", "thread": "t", "text": "Ann works at Acme.", "entities": ["Ann"], "facts": [{"entity": "Ann", "attr": "employer", "value": "Acme"}]});
    let (st, _, r) = call(a, "POST", "/v1/memory/remember", ka, Some(&rem)).await;
    assert_eq!((st, r["retryable"].as_bool()), (503, Some(false)), "{r}");
    // Every other write route of agent memory says the same.
    for (path, key, body) in [
        ("/v1/memory/facts", ka, json!({"entity": "Ann", "attr": "city", "value": "Lyon", "evidence": "said so"})),
        ("/v1/memory/attributes", Some("Token key-admin"), json!({"attr": "spoken language", "cardinality": "many"})),
    ] {
        let (st, _, r) = call(a, "POST", path, key, Some(&body)).await;
        assert_eq!((st, r["retryable"].as_bool()), (503, Some(false)), "{path}: {r}");
    }
    // Reads go on.
    let (st, _, r) = call(a, "POST", "/v1/memory/recall", ka, Some(&json!({"query": "Ann", "budget": 100}))).await;
    assert_eq!(st, 200, "{r}");
}

/// A full disk under the key directory (OliviaDB/oliviadb#1235): a write that needs a new data
/// key answers 503 naming the full disk and no path of the server; `/healthz`, `/readyz`, the
/// gauge of `/metrics` and the check say that writes fail; a write to a thread that has its key
/// goes on; the first write that works again ends it, with no restart.
#[tokio::test(flavor = "multi_thread")]
async fn a_full_key_directory_shows_in_health_metrics_and_check() {
    let f = fixture("key-disk-full");
    let a = start(&f).await;
    let (ka, adm) = (Some("Token key-a"), Some("Token key-admin"));
    let rem = |thread: &str, step: &str| json!({"step_id": step, "thread": thread, "text": "Ann works at Acme.", "entities": ["Ann"]});
    let metrics = |a| async move { call(a, "GET", "/metrics", adm, None).await.2.as_str().unwrap_or_default().to_string() };
    let (st, _, r) = call(a, "POST", "/v1/memory/remember", ka, Some(&rem("old", "s1"))).await;
    assert_eq!(st, 200, "{r}");
    assert_eq!(call(a, "GET", "/healthz", None, None).await.2["status"], "ok");
    // ENOSPC on Unix, the error the issue shows; ERROR_DISK_FULL on Windows.
    let (code, cause) = if cfg!(windows) { (112, "(os error 112)") } else { (28, "No space left on device") };
    f.core.memory().keys.inject_write_error(code);
    let (st, _, r) = call(a, "POST", "/v1/memory/remember", ka, Some(&rem("new1", "s2"))).await;
    assert_eq!((st, r["retryable"].as_bool()), (503, Some(true)), "{r}");
    let said = r["detail"].as_str().unwrap();
    let dir = f._dir.to_string_lossy().to_string();
    assert!(said.contains("disk is full") && !said.contains(&dir) && !said.contains(".tmp") && !said.contains("keys/"), "{r}");
    // Alive and not ready, as for a write freeze, and no path in what the probes say.
    let (st, _, h) = call(a, "GET", "/healthz", None, None).await;
    assert_eq!((st, h["status"].as_str()), (200, Some("frozen")), "{h}");
    let said = h["detail"].as_str().unwrap();
    assert!(said.contains("the disk is full") && !said.contains(&dir), "{h}");
    let (st, _, r) = call(a, "GET", "/readyz", None, None).await;
    assert_eq!((st, r["retryable"].as_bool()), (503, Some(true)), "{r}");
    assert!(!r["detail"].as_str().unwrap().contains(&dir), "{r}");
    assert!(metrics(a).await.lines().any(|l| l == "oliviadb_storage_frozen 1"));
    // The operator's check names the file and the cause.
    let (_, _, c) = call(a, "GET", "/v1/admin/check", adm, None).await;
    let finding = c["findings"].as_array().unwrap().iter().find(|x| x["code"] == "key-write-failing").unwrap_or_else(|| panic!("{c}"));
    assert!(finding["message"].as_str().unwrap().contains(cause), "{c}");
    // A thread that has its key is written as before.
    let (st, _, r) = call(a, "POST", "/v1/memory/remember", ka, Some(&rem("old", "s3"))).await;
    assert_eq!(st, 200, "{r}");
    // Space is back: the next write that needs a key works, and the signals end with it.
    f.core.memory().keys.inject_write_error(0);
    let (st, _, r) = call(a, "POST", "/v1/memory/remember", ka, Some(&rem("new1", "s4"))).await;
    assert_eq!(st, 200, "{r}");
    assert_eq!(call(a, "GET", "/healthz", None, None).await.2["status"], "ok");
    assert_eq!(call(a, "GET", "/readyz", None, None).await.0, 200);
    assert!(metrics(a).await.lines().any(|l| l == "oliviadb_storage_frozen 0"));
}

#[test]
fn issue_170_attr_claims_requires_a_string_map() {
    use oliviadb_server::config::Config;

    let f = fixture("attr-claims");
    let file = f._dir.join("config.json");
    std::fs::write(f._dir.join("jwks.json"), r#"{"keys":[]}"#).unwrap();
    let mut config = json!({"dir": "data", "jwt": {"issuer": ISS, "audience": AUD, "jwks_file": "jwks.json"}});
    for bad in [json!(["branch"]), json!({"branch": 1}), Value::Null] {
        config["jwt"]["attr_claims"] = bad;
        std::fs::write(&file, config.to_string()).unwrap();
        let err = Config::load(&file).err().expect("bad jwt.attr_claims must stop startup");
        assert!(err.contains("jwt.attr_claims"), "{err}");
    }
    config["jwt"]["attr_claims"] = json!({"department": "branch"});
    std::fs::write(&file, config.to_string()).unwrap();
    assert_eq!(Config::load(&file).unwrap().auth.jwt.unwrap().attr_claims["department"], "branch");
}

#[tokio::test]
async fn issue_170_empty_tenant_is_not_authenticated() {
    let f = fixture("empty-tenant");
    let a = start(&f).await;
    let mut claims = json!({"iss": ISS, "aud": AUD, "sub": "svc", "scope": "oliviadb.read", "exp": now() + 60});
    let body = json!({"query": "Ann", "budget": 100});
    for tenant in [None, Some("")] {
        if let Some(tenant) = tenant {
            claims["oliviadb_tenant"] = json!(tenant);
        }
        let auth = format!("Bearer {}", jwt(&f.signer, claims.clone()));
        let (st, _, r) = call(a, "POST", "/v1/memory/recall", Some(&auth), Some(&body)).await;
        assert_eq!(st, 401, "{r}");
    }
}

#[tokio::test]
async fn issue_170_declaring_a_multi_valued_attribute_requires_admin() {
    let f = fixture("attr-admin");
    let a = start(&f).await;
    let body = json!({"attr": "city", "cardinality": "many"});
    let (st, _, r) = call(a, "POST", "/v1/memory/attributes", Some("Token key-a"), Some(&body)).await;
    assert_eq!(st, 403, "{r}");
}

#[tokio::test(flavor = "multi_thread")]
async fn memory_over_http() {
    let f = fixture("mem");
    let a = start(&f).await;
    // Unauthenticated: 401, a problem document.
    let (st, head, p) = call(a, "POST", "/v1/memory/recall", None, Some(&json!({"query": "x", "budget": 100}))).await;
    assert_eq!(st, 401);
    assert!(head.contains("application/problem+json") && p["retryable"] == false && p["status"] == 401, "{head} {p}");
    // Remember with the step id from Idempotency-Key, recall, expand.
    let ka = Some("Token key-a");
    let rem = json!({"thread": "t", "text": "Ann works at Acme.", "entities": ["Ann"], "facts": [{"entity": "Ann", "attr": "employer", "value": "Acme"}]});
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    let b = rem.to_string();
    s.write_all(format!("POST /v1/memory/remember HTTP/1.1\r\nhost: t\r\nconnection: close\r\nauthorization: Token key-a\r\nidempotency-key: step-1\r\ncontent-length: {}\r\n\r\n{b}", b.len()).as_bytes()).await.unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    assert!(out.starts_with("HTTP/1.1 200"), "{out}");
    let (st, _, r) = call(a, "POST", "/v1/memory/recall", ka, Some(&json!({"query": "Ann employer", "budget": 300}))).await;
    assert_eq!(st, 200, "{r}");
    assert!(r["text"].as_str().unwrap().contains("Acme"));
    // The same as the tool called directly for the same identity.
    let direct = Server::session(
        f.core.clone(),
        Identity { tenant: "acme".into(), principal: "agent-a".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
    )
    .call_tool("memory_recall", &json!({"query": "Ann employer", "budget": 300}))
    .unwrap();
    assert_eq!((&r["text"], &r["items"], &r["tokens"]), (&direct["text"], &direct["items"], &direct["tokens"]));
    let m = r["items"][0]["ref"].as_str().unwrap();
    let (st, _, e) = call(a, "POST", "/v1/memory/expand", ka, Some(&json!({"pack": r["pack"], "ref": m}))).await;
    assert_eq!(st, 200, "{e}");
    // Another principal cannot use the pack (its handle does not open for them).
    let (st, _, _) = call(a, "POST", "/v1/memory/expand", Some("Bearer key-admin"), Some(&json!({"pack": r["pack"], "ref": m}))).await;
    assert_eq!(st, 422);
    // A read-only key may not write: 403.
    let (st, _, p) = call(a, "POST", "/v1/memory/remember", Some("Token key-ro"), Some(&rem)).await;
    assert_eq!((st, p["type"].as_str().unwrap().ends_with("forbidden")), (403, true));
    // Malformed JSON, unknown route, unknown key.
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    s.write_all(b"POST /v1/memory/recall HTTP/1.1\r\nhost: t\r\nconnection: close\r\nauthorization: Token key-a\r\ncontent-length: 3\r\n\r\n{x}")
        .await
        .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    assert!(out.starts_with("HTTP/1.1 400"), "{out}");
    assert_eq!(call(a, "GET", "/v1/nothing", ka, None).await.0, 404);
    assert_eq!(call(a, "GET", "/healthz", None, None).await.0, 200);
    assert_eq!(call(a, "GET", "/v1/path?p=ENTITY", Some("Token nope"), None).await.0, 401);
    // Paths of the path language.
    let (st, _, p) = call(a, "GET", "/v1/path?p=ENTITY%3DAnn", ka, None).await;
    assert_eq!((st, &p["facts"][0]["value"]), (200, &json!("Acme")), "{p}");
    // The metrics are an operator's: refused without credentials (401) and to a caller
    // without the admin profile (403).
    assert_eq!(call(a, "GET", "/metrics", None, None).await.0, 401);
    assert_eq!(call(a, "GET", "/metrics", ka, None).await.0, 403);
    let (st, _, m) = call(a, "GET", "/metrics", Some("Token key-admin"), None).await;
    assert_eq!(st, 200);
    assert!(m.as_str().unwrap().contains("route=\"/v1/memory/recall\",status=\"200\""));
    let (st, _, o) = call(a, "GET", "/v1/openapi.json", None, None).await;
    assert_eq!((st, &o["openapi"]), (200, &json!("3.1.0")));
}

#[tokio::test(flavor = "multi_thread")]
async fn tokens() {
    let f = fixture("jwt");
    let a = start(&f).await;
    let base = json!({"iss": ISS, "aud": AUD, "exp": now() + 300, "oliviadb_tenant": "acme", "sub": "user-1", "act": {"sub": "agent-a"}, "scope": "oliviadb.read oliviadb.memory", "branch": "NORTH"});
    let ok = jwt(&f.signer, base.clone());
    let rem = json!({"step_id": "j1", "thread": "t", "text": "Bob lives in Oslo.", "entities": ["Bob"], "facts": [{"entity": "Bob", "attr": "city", "value": "Oslo"}]});
    let (st, _, r) = call(a, "POST", "/v1/memory/remember", Some(&format!("Bearer {ok}")), Some(&rem)).await;
    assert_eq!(st, 200, "{r}");
    // Issue 257: `oliviadb.write` is the name of the scope `oliviadb.memory` (the deprecated alias).
    let mut renamed = base.clone();
    renamed["scope"] = json!("oliviadb.read oliviadb.write");
    let (st, _, r) = call(a, "POST", "/v1/memory/remember", Some(&format!("Bearer {}", jwt(&f.signer, renamed))), Some(&rem)).await;
    assert_eq!(st, 200, "{r}");
    // OliviaDB/oliviadb#1183: a token with no scope of this server is accepted as before, and a
    // refusal says the form the scopes have.
    let mut bare = base.clone();
    bare["scope"] = json!("read write");
    let bare = format!("Bearer {}", jwt(&f.signer, bare));
    let (st, _, r) = call(a, "POST", "/v1/memory/remember", Some(&bare), Some(&rem)).await;
    assert!(st == 403 && r["detail"].as_str().unwrap().contains("oliviadb.read, oliviadb.write or oliviadb.admin"), "{st} {r}");
    // The exchanged token acts as the agent: its memory is the agent's (the API key of
    // agent-a sees it).
    let (st, _, r) = call(a, "POST", "/v1/memory/recall", Some("Token key-a"), Some(&json!({"query": "Bob city", "budget": 300}))).await;
    assert!(st == 200 && r["text"].as_str().unwrap().contains("Oslo"), "{r}");
    let caller = f.auth.jwt.as_ref().unwrap().validate(&ok).unwrap();
    assert_eq!(
        (caller.identity.principal.as_str(), caller.user.as_deref(), caller.attrs.get("branch").map(|s| s.as_str())),
        ("agent-a", Some("user-1"), Some("NORTH"))
    );
    // A user who signed in through an application (no `act`): the principal is `azp` or
    // `client_id` (RFC 9068, 2.2; OpenID Connect Core 2), and the user is the `sub` when it is
    // another name. A `sub` that is the principal names no other user (docs/operations.md, "The audit log").
    for (extra, principal, user) in [
        (json!({"sub": "u1", "azp": "ro"}), "ro", Some("u1")),
        (json!({"sub": "u1", "client_id": "ro"}), "ro", Some("u1")),
        (json!({"sub": "ro", "client_id": "ro"}), "ro", None),
        (json!({"sub": "u1"}), "u1", None),
        (json!({"azp": "ro"}), "ro", None),
    ] {
        let mut c = json!({"iss": ISS, "aud": AUD, "exp": now() + 300, "oliviadb_tenant": "acme"});
        c.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let caller = f.auth.jwt.as_ref().unwrap().validate(&jwt(&f.signer, c)).unwrap();
        assert_eq!((caller.identity.principal.as_str(), caller.user.as_deref()), (principal, user), "{extra}");
    }
    // A claim of a wrong type refuses the token; it is not treated as absent
    // (RFC 7519, 2 and 4.1: NumericDate is a JSON number, `sub` a string).
    let jwt_cfg = f.auth.jwt.as_ref().unwrap();
    let later = now() + 3600;
    let mut wrong = vec![];
    for (k, v) in [
        ("nbf", json!(later as f64 + 0.5)),
        ("nbf", json!(later.to_string())),
        ("nbf", Value::Null),
        ("exp", json!((now() + 300).to_string())),
        ("act", json!({})),
        ("act", json!({"client_id": "robot"})),
        ("act", json!({"sub": ""})),
        ("act", json!({"sub": 7})),
        ("act", json!("robot")),
        ("act", Value::Null),
        ("sub", json!(7)),
        ("client_id", json!(["ro"])),
        ("azp", json!(7)),
        ("scope", json!(["oliviadb.read"])),
        ("scope", json!(7)),
        ("scp", json!(7)),
        ("scp", json!(["oliviadb.read", 7])),
        ("groups", json!(7)),
        ("groups", json!(["team-x", 7])),
        ("branch", json!(["NORTH"])),
        ("aud", json!([AUD, 7])),
    ] {
        let mut c = base.clone();
        if k == "client_id" || k == "azp" {
            c.as_object_mut().unwrap().remove("act");
        }
        c[k] = v.clone();
        if jwt_cfg.validate(&jwt(&f.signer, c)).is_ok() {
            wrong.push(format!("{k}={v}"));
        }
    }
    assert!(wrong.is_empty(), "accepted: {wrong:?}");
    // Any JSON number is a time; one teams value may be a string; `scp` may be one string.
    let mut c = base.clone();
    c["exp"] = json!(now() as f64 + 300.5);
    c["nbf"] = json!(now() as f64 - 0.5);
    c["groups"] = json!("team-x");
    c.as_object_mut().unwrap().remove("scope");
    c["scp"] = json!("oliviadb.read oliviadb.write");
    let caller = jwt_cfg.validate(&jwt(&f.signer, c)).unwrap();
    assert_eq!(caller.identity.teams, ["team-x"]);
    assert_eq!(caller.identity.profiles, f.auth.jwt.as_ref().unwrap().validate(&ok).unwrap().identity.profiles);
    // Times at the ends of the range are compared, not wrapped by the leeway.
    for (k, v, valid) in [("exp", i64::MAX, true), ("nbf", i64::MIN, true), ("nbf", i64::MAX, false), ("exp", i64::MIN, false)] {
        let mut c = base.clone();
        c[k] = json!(v);
        assert_eq!(f.auth.jwt.as_ref().unwrap().validate(&jwt(&f.signer, c)).is_ok(), valid, "{k}={v}");
    }
    // Refusals: expired, wrong audience, wrong issuer, no tenant, tampered, unsigned.
    let mut bad = vec![];
    for (k, v) in [("exp", json!(now() - 3600)), ("aud", json!("https://other")), ("iss", json!("https://evil"))] {
        let mut c = base.clone();
        c[k] = v;
        bad.push(jwt(&f.signer, c));
    }
    let mut c = base.clone();
    c.as_object_mut().unwrap().remove("oliviadb_tenant");
    bad.push(jwt(&f.signer, c));
    let parts: Vec<&str> = ok.split('.').collect();
    let mut c = base.clone();
    c["act"]["sub"] = json!("admin");
    bad.push(format!("{}.{}.{}", parts[0], b64url(c.to_string().as_bytes()), parts[2]));
    bad.push(format!("{}.{}.", b64url(br#"{"alg":"none"}"#), parts[1]));
    for t in bad {
        let (st, _, p) = call(a, "POST", "/v1/memory/recall", Some(&format!("Bearer {t}")), Some(&json!({"query": "Bob", "budget": 100}))).await;
        assert_eq!(st, 401, "{p}");
    }
    // A read scope only: writing is forbidden.
    let mut c = base.clone();
    c["scope"] = json!("oliviadb.read");
    let (st, _, _) = call(a, "POST", "/v1/memory/remember", Some(&format!("Bearer {}", jwt(&f.signer, c))), Some(&rem)).await;
    assert_eq!(st, 403);
}

/// Valid time and transaction time of facts (the two axes of a bitemporal store: when a
/// fact held in the world, and when memory recorded it; Snodgrass, "Developing
/// Time-Oriented Database Applications in SQL", 1999, chapters 2 and 10; SQL:2011 system-
/// versioned and application-time tables). Ann lived in Lyon, then moved to Paris; later
/// the agent learns she lived in Nice from 2020.
#[tokio::test(flavor = "multi_thread")]
async fn facts_have_valid_and_transaction_time() {
    let f = fixture("bitemporal");
    let a = start(&f).await;
    let ka = Some("Token key-a");
    let remember = |step: &str, text: &str, value: &str, valid_from: Option<u64>| {
        let mut fact = json!({"entity": "Ann", "attr": "city", "value": value});
        if let Some(v) = valid_from {
            fact["valid_from"] = json!(v);
        }
        json!({"step_id": step, "thread": "t", "text": text, "entities": ["Ann"], "facts": [fact]})
    };
    let recall = |extra: Value| {
        let mut q = json!({"query": "Ann city", "budget": 400});
        q.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        q
    };
    let cities = |r: &Value| -> Vec<String> {
        let t = r["text"].as_str().unwrap();
        ["Lyon", "Paris", "Nice"].iter().filter(|c| t.contains(&format!(": {c}"))).map(|c| c.to_string()).collect()
    };
    let (st, _, w1) = call(a, "POST", "/v1/memory/remember", ka, Some(&remember("s1", "Ann lives in Lyon.", "Lyon", None))).await;
    assert_eq!(st, 200, "{w1}");
    let wts = |w: &Value| -> u64 { w["wts"].as_str().map(|x| x.parse().unwrap()).or(w["wts"].as_u64()).unwrap_or_else(|| panic!("{w}")) };
    let t1 = wts(&w1);
    // Paris is recorded in a later millisecond than Lyon: wait for it on observable state
    // (the transaction times of writes), not for a fixed time.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    for i in 0.. {
        assert!(std::time::Instant::now() < deadline, "the clock did not advance");
        let (st, _, w) = call(a, "POST", "/v1/memory/remember", ka, Some(&json!({"step_id": format!("n{i}"), "thread": "t", "text": "noise"}))).await;
        assert_eq!(st, 200, "{w}");
        if wts(&w) >> 16 > t1 >> 16 {
            break;
        }
    }
    let (st, _, w2) = call(a, "POST", "/v1/memory/remember", ka, Some(&remember("s2", "Ann moved to Paris.", "Paris", None))).await;
    assert_eq!(st, 200, "{w2}");
    let t2 = wts(&w2);
    let (_, _, now) = call(a, "POST", "/v1/memory/recall", ka, Some(&recall(json!({})))).await;
    assert_eq!(cities(&now), ["Paris"], "{now}");
    // As known at any moment in [T1, T2): Lyon, and nothing recorded later.
    for k in [t1, t2 - 1] {
        let (st, _, r) = call(a, "POST", "/v1/memory/recall", ka, Some(&recall(json!({"known_at": k})))).await;
        assert_eq!(st, 200, "{r}");
        assert_eq!(cities(&r), ["Lyon"], "known_at {k}: {r}");
        assert!(!r["text"].as_str().unwrap().contains("Paris"), "an episode recorded after known_at: {r}");
    }
    // Valid time as known now: Lyon held before the move. Lyon is valid from the moment it
    // was told (by T1's millisecond), Paris from a millisecond after T1's.
    let (lyon_ms, moved_ms) = (t1 >> 16, t2 >> 16);
    let (_, _, r) = call(a, "POST", "/v1/memory/recall", ka, Some(&recall(json!({"valid_at": lyon_ms})))).await;
    assert_eq!(cities(&r), ["Lyon"], "{r}");
    // An older fact: Nice from 2020 (1577836800000 ms). Paris stays current; Nice holds
    // from 2020 until Lyon's valid_from.
    let y2020 = 1_577_836_800_000u64;
    let (st, _, w3) = call(a, "POST", "/v1/memory/remember", ka, Some(&remember("s3", "Ann lived in Nice from 2020.", "Nice", Some(y2020)))).await;
    assert_eq!(st, 200, "{w3}");
    let t3 = wts(&w3);
    let (_, _, r) = call(a, "POST", "/v1/memory/recall", ka, Some(&recall(json!({})))).await;
    assert_eq!(cities(&r), ["Paris"], "{r}");
    let (_, _, r) = call(a, "POST", "/v1/memory/recall", ka, Some(&recall(json!({"valid_at": y2020 + 86_400_000})))).await;
    assert_eq!(cities(&r), ["Nice"], "{r}");
    let (_, _, r) = call(a, "POST", "/v1/memory/recall", ka, Some(&recall(json!({"valid_at": lyon_ms})))).await;
    assert_eq!(cities(&r), ["Lyon"], "{r}");
    let (_, _, r) = call(a, "POST", "/v1/memory/recall", ka, Some(&recall(json!({"valid_at": moved_ms})))).await;
    assert_eq!(cities(&r), ["Paris"], "{r}");
    // Before Nice was recorded, memory knew nothing of 2020.
    let (_, _, r) = call(a, "POST", "/v1/memory/recall", ka, Some(&recall(json!({"valid_at": y2020 + 86_400_000, "known_at": t3 - 1})))).await;
    assert!(cities(&r).is_empty(), "{r}");
    // A `known_at` in ms (the millisecond of the first write) is that moment's transaction time
    // on recall, search and query, never compared raw (OliviaDB/oliviadb#926).
    let ms = t1 >> 16;
    let (_, _, r) = call(a, "POST", "/v1/memory/recall", ka, Some(&recall(json!({"known_at": ms})))).await;
    assert_eq!(cities(&r), ["Lyon"], "{r}");
    let (st, _, r) = call(a, "POST", "/v1/memory/search", ka, Some(&json!({"query": "Ann city", "kind": "facts", "known_at": ms}))).await;
    assert_eq!(st, 200, "{r}");
    assert_eq!(r["hits"].as_array().unwrap().len(), 1, "{r}");
    assert!(r["hits"][0]["snippet"].as_str().unwrap().contains("Lyon"), "{r}");
    let query = json!({"sql": "SELECT value FROM memory.facts WHERE entity = 'Ann'", "known_at": ms});
    let (st, _, r) = call(a, "POST", "/v1/memory/query", ka, Some(&query)).await;
    assert_eq!((st, &r["rows"]), (200, &json!([["Lyon"]])), "{r}");
    // What is not a time is 422 on each of them, not the present answer.
    for path in ["/v1/memory/recall", "/v1/memory/search", "/v1/memory/query"] {
        for member in ["known_at", "valid_at"] {
            // A time of day without `Z` or an offset is no RFC 3339 time (OliviaDB/oliviadb#1001).
            for text in ["last July", "2024-07-03T00:00:00"] {
                let mut body = if path.ends_with("query") { json!({"sql": "SELECT 1"}) } else { json!({"query": "Ann"}) };
                body[member] = json!(text);
                let (st, _, r) = call(a, "POST", path, ka, Some(&body)).await;
                assert_eq!(st, 422, "{path} {member} {text}: {r}");
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn watch_events_and_erasure() {
    let f = fixture("watch");
    let a = start(&f).await;
    // What oliviadb-server does with its public_url (here the listen address).
    f.core.set_confirm_base(&format!("http://{a}/v1/admin/confirmations/"));
    let ka = Some("Token key-a");
    let (st, _, w) = call(a, "POST", "/v1/watches", ka, Some(&json!({"entities": ["Eve"]}))).await;
    assert_eq!(st, 201, "{w}");
    let id = w["id"].as_str().unwrap().to_string();
    // Another principal does not see the watch.
    assert_eq!(call(a, "GET", &format!("/v1/watches/{id}/events"), Some("Token key-admin"), None).await.0, 404);
    assert_eq!(call(a, "GET", "/v1/data/catalog", Some("Token key-wo"), None).await.0, 403);
    // A key without the read scope could never read a watch: it does not make one either
    // (OliviaDB/oliviadb#1147), over the route and over the tool.
    // OliviaDB/oliviadb#1183: watching data paths needs what this build does not have, and says so.
    let (st, _, p) = call(a, "POST", "/v1/watches", ka, Some(&json!({"paths": ["MEMORY"]}))).await;
    assert!(st == 403 && p["detail"].as_str().unwrap().contains("agent view of an IMS replica"), "{st} {p}");
    let (st, _, p) = call(a, "POST", "/v1/watches", Some("Token key-wo"), Some(&json!({"entities": ["Eve"]}))).await;
    assert_eq!(st, 403, "{p}");
    assert_eq!(p["detail"], json!("a watch needs the read scope (oliviadb.read)"), "{p}");
    let tool = Server::session(f.core.clone(), Identity { tenant: "acme".into(), principal: "agent-a".into(), teams: vec![], profiles: vec![Profile::Memory] })
        .call_tool("memory_watch", &json!({"entities": ["Eve"]}));
    assert!(tool.as_ref().is_err_and(|e| e.as_deref().is_some_and(|e| e.contains("a watch needs the read scope"))), "{tool:?}");
    // A watch and its events are reads: a key of the same principal without the read scope gets neither.
    for path in [format!("/v1/watches/{id}"), format!("/v1/watches/{id}/events")] {
        let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
        s.write_all(format!("GET {path} HTTP/1.1\r\nhost: t\r\nauthorization: Token key-wo\r\n\r\n").as_bytes()).await.unwrap();
        let mut buf = [0u8; 4096];
        let n = s.read(&mut buf).await.unwrap();
        let head = String::from_utf8_lossy(&buf[..n]).into_owned();
        assert!(head.starts_with("HTTP/1.1 403"), "{path}: {head}");
    }
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    s.write_all(format!("GET /v1/watches/{id}/events HTTP/1.1\r\nhost: t\r\nauthorization: Token key-a\r\n\r\n").as_bytes()).await.unwrap();
    let rem = json!({"step_id": "w1", "thread": "t", "text": "Eve moved to Rome.", "entities": ["Eve"], "facts": [{"entity": "Eve", "attr": "city", "value": "Rome"}]});
    let (st, _, b) = call(a, "POST", "/v1/memory/remember", ka, Some(&rem)).await;
    assert_eq!(st, 200, "{b}");
    let mut got = String::new();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    while !got.contains("event: change") && tokio::time::Instant::now() < deadline {
        let mut buf = [0u8; 4096];
        if let Ok(Ok(n)) = tokio::time::timeout(std::time::Duration::from_millis(500), s.read(&mut buf)).await {
            got.push_str(&String::from_utf8_lossy(&buf[..n]));
        }
    }
    assert!(got.contains("text/event-stream") && got.contains("event: change") && got.contains("id: 0"), "{got}");
    // Erasure: confirmation required (202), approved out of band, then done.
    let (st, _, r) = call(a, "POST", "/v1/admin/subjects/erase", Some("Token key-admin"), Some(&json!({"entity": "Eve"}))).await;
    assert_eq!(st, 202, "{r}");
    let url = r["input_required"]["confirm"]["params"]["url"].as_str().unwrap();
    let rs = r["request_state"].as_str().unwrap().to_string();
    let (st, _, p) = call(a, "POST", "/v1/admin/subjects/erase", Some("Token key-admin"), Some(&json!({"entity": "Eve", "request_state": rs}))).await;
    assert_eq!(st, 403, "{p}");
    // The link is this server's confirmation route; another operator completes it there.
    let base = format!("http://{a}/v1/admin/confirmations/");
    let route = url.strip_prefix(&format!("http://{a}")).unwrap_or_else(|| panic!("{url} is not under {base}"));
    let (st, _, p) = call(a, "GET", route, Some("Token key-operator"), None).await;
    assert_eq!(st, 200, "{p}");
    assert_eq!(
        (&p["entity"], &p["requested_by"], &p["action"], &p["confirmed"]),
        (&json!("Eve"), &json!("admin"), &json!("memory_erase_subject"), &json!(false))
    );
    // Not by a caller without the admin profile, not by the principal that asked.
    assert_eq!(call(a, "POST", route, ka, None).await.0, 403);
    let (st, _, p) = call(a, "POST", route, Some("Token key-admin"), None).await;
    assert_eq!(st, 403, "{p}");
    assert_eq!(call(a, "POST", "/v1/admin/confirmations/unknown", Some("Token key-operator"), None).await.0, 404);
    let (st, _, p) = call(a, "POST", route, Some("Token key-operator"), None).await;
    assert_eq!((st, &p["confirmed_by"]), (200, &json!("operator")), "{p}");
    let (st, _, p) = call(a, "POST", "/v1/admin/subjects/erase", Some("Token key-admin"), Some(&json!({"entity": "Eve", "request_state": rs}))).await;
    assert_eq!(st, 200, "{p}");
    // Erased: memory no longer recalls Eve's city; the confirmation is used up.
    let (_, _, r) = call(a, "POST", "/v1/memory/recall", ka, Some(&json!({"query": "Eve city", "budget": 300}))).await;
    assert!(!r["text"].as_str().unwrap().contains("Rome"), "{r}");
    assert_eq!(call(a, "GET", route, Some("Token key-operator"), None).await.0, 404);
    // Only the admin profile may erase.
    assert_eq!(call(a, "POST", "/v1/admin/subjects/erase", ka, Some(&json!({"entity": "Ann"}))).await.0, 403);
}

#[tokio::test(flavor = "multi_thread")]
async fn tls_and_loopback_rule() {
    let f = fixture("tls");
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    let tls = oliviadb_server::tls_config(cert.cert.pem().as_bytes(), cert.signing_key.serialize_pem().as_bytes()).unwrap();
    let app = Arc::new(App::new(f.core.clone(), f.auth.clone(), Arc::new(MemoryOnly)));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(app.clone(), l, Some(tls)));
    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert.cert.der().clone()).unwrap();
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let cc = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_root_certificates(roots.clone())
        .with_no_client_auth();
    let conn = tokio_rustls::TlsConnector::from(Arc::new(cc));
    let s = conn.connect("localhost".try_into().unwrap(), tokio::net::TcpStream::connect(a).await.unwrap()).await.unwrap();
    assert_eq!(s.get_ref().1.protocol_version(), Some(rustls::ProtocolVersion::TLSv1_3));
    let (st, _, _) = exchange(s, "GET", "/healthz", None, None).await;
    assert_eq!(st, 200);
    // A TLS 1.2 client is refused.
    let c12 = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS12])
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let conn = tokio_rustls::TlsConnector::from(Arc::new(c12));
    assert!(conn.connect("localhost".try_into().unwrap(), tokio::net::TcpStream::connect(a).await.unwrap()).await.is_err());
    // Plain HTTP on a non-loopback address is refused.
    let l = tokio::net::TcpListener::bind("0.0.0.0:0").await.unwrap();
    assert!(oliviadb_server::serve(app, l, None).await.is_err());
}

/// The change stream of agent memory over `GET /v1/changes?path=MEMORY`. Expected, by
/// the documented REMEMBER: a durable episode and its claims are one commit, so one
/// version holds the claim and then the episode (claim keys sort before episode keys).
#[tokio::test(flavor = "multi_thread")]
async fn memory_change_stream_over_http() {
    let f = fixture("memcdc");
    let a = start(&f).await;
    let ka = Some("Token key-a");
    let rem = json!({"step_id": "s1", "thread": "t", "text": "Ann works at Acme.", "entities": ["Ann"], "facts": [{"entity": "Ann", "attr": "employer", "value": "Acme"}]});
    let (st, _, r) = call(a, "POST", "/v1/memory/remember", ka, Some(&rem)).await;
    assert_eq!(st, 200, "{r}");
    let (st, _, c) = call(a, "GET", "/v1/changes?path=MEMORY&from=start", ka, None).await;
    assert_eq!(st, 200, "{c}");
    let ch = c["changes"].as_array().unwrap();
    let got: Vec<(&str, &str, &str)> = ch.iter().map(|r| (r["kind"].as_str().unwrap(), r["op"].as_str().unwrap(), r["text"].as_str().unwrap_or(""))).collect();
    assert_eq!(got, vec![("claim", "insert", "Acme"), ("episode", "insert", "Ann works at Acme.")], "{c}");
    assert_eq!((&ch[0]["attr"], &ch[0]["status"]), (&json!("employer"), &json!("active")));
    assert_eq!(ch[0]["version"], ch[1]["version"]);
    // Nothing after the position reached; MEMORY is asked for alone.
    let pos = c["position"].as_str().unwrap();
    let (st, _, c2) = call(a, "GET", &format!("/v1/changes?path=MEMORY&from={pos}"), ka, None).await;
    assert_eq!((st, c2["changes"].as_array().unwrap().len()), (200, 0), "{c2}");
    let (st, _, _) = call(a, "GET", "/v1/changes?path=MEMORY&path=X&from=start", ka, None).await;
    assert_ne!(st, 200);
}

/// Issue 14: a `limit` the stream cannot honour (above 1000, zero, not a number) is refused
/// with the maximum named, never answered with a smaller batch; 1000 itself is served.
/// The bound is docs/network-api.md, "Change stream".
#[tokio::test(flavor = "multi_thread")]
async fn change_stream_limit_above_the_maximum_is_refused() {
    let f = fixture("cdclimit");
    let a = start(&f).await;
    let ka = Some("Token key-a");
    for bad in ["5000", "0", "abc", "1001"] {
        let (st, _, c) = call(a, "GET", &format!("/v1/changes?path=MEMORY&from=start&limit={bad}"), ka, None).await;
        assert_eq!(st, 422, "limit={bad}: {c}");
        assert!(c["detail"].as_str().unwrap().contains("1 to 1000"), "{c}");
    }
    let (st, _, c) = call(a, "GET", "/v1/changes?path=MEMORY&from=start&limit=1000", ka, None).await;
    assert_eq!(st, 200, "{c}");
}

/// The operator reports of the open server over its own storage (docs/network-api.md,
/// "Routes"): admin only; `check` the storage check of each tree in the shape of
/// `oliviadb check --json`, `stats` each tree's counters. A write commits to the durable
/// tree, so its commit counter and last version move.
#[tokio::test(flavor = "multi_thread")]
async fn storage_reports() {
    let f = fixture("reports");
    let a = start(&f).await;
    let (st, _, _) = call(a, "GET", "/v1/admin/stats", Some("Token key-a"), None).await;
    assert_eq!(st, 403);
    let adm = Some("Token key-admin");
    let (st, _, s0) = call(a, "GET", "/v1/admin/stats", adm, None).await;
    assert_eq!(st, 200, "{s0}");
    let trees: Vec<&str> = s0["trees"].as_array().unwrap().iter().map(|t| t["tree"].as_str().unwrap()).collect();
    assert_eq!(trees, ["durable", "session", "state"]);
    let commits0 = s0["trees"][0]["commits"].as_u64().unwrap();
    let rem = json!({"thread": "t", "step_id": "rep-1", "text": "Ann works at Acme.", "entities": ["Ann"], "facts": [{"entity": "Ann", "attr": "employer", "value": "Acme"}]});
    let (st, _, w) = call(a, "POST", "/v1/memory/remember", Some("Token key-a"), Some(&rem)).await;
    assert_eq!(st, 200, "{w}");
    let (_, _, s1) = call(a, "GET", "/v1/admin/stats", adm, None).await;
    assert!(s1["trees"][0]["commits"].as_u64().unwrap() > commits0, "{s0} {s1}");
    assert_eq!(s1["frozen"], false);
    // The server's counters of where a DL/I call's time goes (oliviadb_core::srvcount): sums
    // since the process started, so they never go down.
    let (c0, c1) = (&s0["dli_server"], &s1["dli_server"]);
    for k in [
        "calls",
        "engine_ns",
        "lock_wait_ns",
        "system_wait_ns",
        "queue_ns",
        "queued",
        "inline",
        "inline_ns",
        "read_bytes",
        "reads",
        "read_ns",
        "commits",
        "commit_ns",
        "commit_settle_ns",
        "commit_lock_ns",
        "commit_log_ns",
        "commit_wait_ns",
        "ahead_results",
        "ahead_ns",
    ] {
        assert!(c1[k].as_u64().unwrap() >= c0[k].as_u64().unwrap(), "{k}: {c0} {c1}");
    }
    let (st, _, c) = call(a, "GET", "/v1/admin/check", adm, None).await;
    assert_eq!(st, 200, "{c}");
    assert_eq!((c["result"].as_str(), c["exit_code"].as_i64(), c["findings"].as_array().map(|x| x.len())), (Some("clean"), Some(0), Some(0)), "{c}");
    assert_eq!(c["stores"].as_array().unwrap().iter().map(|s| s["path"].as_str().unwrap()).collect::<Vec<_>>(), ["durable", "session", "state"]);
    assert!(c["stores"][0]["entries"].as_u64().unwrap() > 0, "{c}");
}

#[tokio::test(flavor = "multi_thread")]
async fn reorg_status_and_start_use_the_operator_profile() {
    let f = fixture("http-reorg");
    let a = start(&f).await;
    let base = "/v1/admin/reorg";
    let admin = Some("Token key-admin");
    assert_eq!(call(a, "POST", base, Some("Token key-a"), None).await.0, 403);
    assert_eq!(call(a, "GET", base, admin, None).await.0, 404);
    assert_eq!(call(a, "POST", base, admin, Some(&json!({"directory": "unexpected"}))).await.0, 400);
    let (st, _, job) = call(a, "POST", base, admin, Some(&json!({}))).await;
    assert_eq!(st, 202, "{job}");
    let status_path = format!("{base}?id={}", job["id"].as_str().unwrap());
    let report = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        loop {
            let (st, _, status) = call(a, "GET", &status_path, admin, None).await;
            assert_eq!(st, 200, "{status}");
            if status["state"] != "running" {
                break status;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("reorg finished");
    assert_eq!(report["state"], "complete", "{report}");
    assert_eq!(report["trees"].as_array().unwrap().len(), 3);
    assert_eq!(call(a, "GET", "/v1/admin/reorg?id=1000", admin, None).await.0, 404);
}

/// Issue 293: an operator seals a recovery cut on the running server. Every tree reports the WAL
/// segment that holds the cut; the cut is at or after every version issued so far, and a write made
/// afterwards is at a later version (read back as the change stream's position order).
#[tokio::test(flavor = "multi_thread")]
async fn a_recovery_cut_is_sealed_on_the_running_server() {
    let f = fixture("http-pitr-seal");
    let a = start(&f).await;
    let path = "/v1/admin/pitr/seal";
    let admin = Some("Token key-admin");
    assert_eq!(call(a, "POST", path, Some("Token key-a"), None).await.0, 403);
    assert_eq!(call(a, "GET", path, admin, None).await.0, 405);
    assert_eq!(call(a, "POST", path, admin, Some(&json!({"x": 1}))).await.0, 400);
    let (st, _, first) = call(a, "POST", path, admin, None).await;
    assert_eq!(st, 200, "{first}");
    let v1: u64 = first["version"].as_str().unwrap().parse().unwrap();
    let names: Vec<_> = first["trees"].as_array().unwrap().iter().map(|t| t["tree"].as_str().unwrap()).collect();
    assert_eq!(names, ["memory/durable", "memory/session", "memory/state"]);
    assert!(first["trees"].as_array().unwrap().iter().all(|t| t["wal_sequence"].as_str().is_some()), "{first}");
    // A second cut is at or after the first, never before it.
    let (_, _, second) = call(a, "POST", path, admin, None).await;
    let v2: u64 = second["version"].as_str().unwrap().parse().unwrap();
    assert!(v2 >= v1, "{first} {second}");
}

/// W0: a client reads what the server can do before it sends an option the server would refuse or
/// ignore; the names are the ones spec/native-protocol.md 4.12 lists.
#[tokio::test(flavor = "multi_thread")]
async fn capabilities_are_listed_before_an_option_is_used() {
    let f = fixture("http-capabilities");
    let a = start(&f).await;
    assert_eq!(call(a, "GET", "/v1/capabilities", None, None).await.0, 401);
    let (st, _, body) = call(a, "GET", "/v1/capabilities", Some("Token key-a"), None).await;
    assert_eq!(st, 200, "{body}");
    let names: Vec<&str> = body["features"].as_array().unwrap().iter().map(|x| x.as_str().unwrap()).collect();
    for want in [
        "txn.conditions",
        "txn.idempotency",
        "txn.returning",
        "keys.auto",
        "txn.aggregate-version",
        "errors.provenance",
        "versions.string",
        "watch.start-ack",
        "watch.caught-up",
        "list.from",
        "list.desc",
        "asof.time",
    ] {
        assert!(names.contains(&want), "{want} in {names:?}");
    }
    assert_eq!(names, oliviadb_server::FEATURES);
    assert!(body["limits"].is_object(), "{body}");
}

/// Hostile use of watches and event streams (spec server-limits.md): a principal that creates
/// watches without end, a watch whose events nobody reads, watches nobody reads again, and
/// streams opened without end are each bounded.
#[tokio::test(flavor = "multi_thread")]
async fn watch_and_stream_limits() {
    let f = fixture("watch-limits");
    f.core.set_watch_limits(oliviadb_mcp::WatchLimits {
        max_per_principal: 2,
        max_total: 100,
        max_events: 3,
        max_targets: 2,
        // Test expiry separately so scheduler or disk stalls in the earlier assertions
        // cannot expire the watch those assertions are exercising.
        idle: std::time::Duration::from_secs(60),
    });
    let mut app = App::new(f.core.clone(), f.auth.clone(), Arc::new(MemoryOnly));
    app.watch_interval = std::time::Duration::from_millis(50);
    app.streams = oliviadb_server::StreamLimits { max_total: 100, max_per_principal: 1 };
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));
    let ka = Some("Token key-a");
    // Too many entities in one watch.
    let (st, _, b) = call(a, "POST", "/v1/watches", ka, Some(&json!({"entities": ["A", "B", "C"]}))).await;
    assert_ne!(st, 201, "{b}");
    // Two watches, then 429.
    let (st, _, w) = call(a, "POST", "/v1/watches", ka, Some(&json!({"entities": ["Eve"]}))).await;
    assert_eq!(st, 201, "{w}");
    let id = w["id"].as_str().unwrap().to_string();
    assert_eq!(call(a, "POST", "/v1/watches", ka, Some(&json!({"entities": ["Bob"]}))).await.0, 201);
    let (st, _, b) = call(a, "POST", "/v1/watches", ka, Some(&json!({"entities": ["Ann"]}))).await;
    assert_eq!(st, 429, "{b}");
    // Five changes: the watch keeps the latest three, and says where they start.
    for i in 0..5 {
        let rem = json!({"step_id": format!("e{i}"), "thread": "t", "text": format!("Eve fact {i}."), "entities": ["Eve"], "facts": [{"entity": "Eve", "attr": format!("a{i}"), "value": "x"}]});
        assert_eq!(call(a, "POST", "/v1/memory/remember", ka, Some(&rem)).await.0, 200);
        let (st, _, v) = call(a, "GET", &format!("/v1/watches/{id}"), ka, None).await;
        assert_eq!(st, 200, "{v}");
        assert!(v["events"].as_array().unwrap().len() <= 3, "{v}");
    }
    let (_, _, v) = call(a, "GET", &format!("/v1/watches/{id}"), ka, None).await;
    assert_eq!(v["events"].as_array().unwrap().len(), 3, "{v}");
    assert_eq!(v["first"].as_u64(), Some(2), "{v}");
    // One stream per principal here: a second one is 429.
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    s.write_all(format!("GET /v1/watches/{id}/events HTTP/1.1\r\nhost: t\r\nauthorization: Token key-a\r\n\r\n").as_bytes()).await.unwrap();
    let mut got = String::new();
    while !got.contains("id: 4") {
        let mut buf = [0u8; 4096];
        let n = tokio::time::timeout(std::time::Duration::from_secs(10), s.read(&mut buf)).await.expect("events").unwrap();
        assert!(n > 0, "{got}");
        got.push_str(&String::from_utf8_lossy(&buf[..n]));
    }
    // The ids are positions among every event: the stream starts at the oldest kept (2).
    assert!(got.contains("id: 2") && !got.contains("id: 1\n"), "{got}");
    // Refused as a condition that passes (spec server-limits.md section 2): retryable, with Retry-After.
    let (st, head, b) = call(a, "GET", &format!("/v1/watches/{id}/events"), ka, None).await;
    assert_eq!((st, &b["retryable"]), (429, &json!(true)), "{b}");
    assert!(head.to_ascii_lowercase().contains("retry-after: 1"), "{head}");
    drop(s);
    // Watches nobody reads expire, and their places are free again.
    f.core.set_watch_limits(oliviadb_mcp::WatchLimits { idle: std::time::Duration::from_millis(400), ..f.core.watch_limits() });
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let (st, _, _) = call(a, "POST", "/v1/watches", ka, Some(&json!({"entities": ["Ann"]}))).await;
        if st == 201 {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "watches did not expire");
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

/// The HTTP/2 limit of docs/limits.md: the server's SETTINGS announce 200 streams at once on a
/// connection (RFC 9113 6.5.2, SETTINGS_MAX_CONCURRENT_STREAMS is identifier 3).
#[tokio::test(flavor = "multi_thread")]
async fn an_http2_connection_announces_its_stream_limit() {
    let f = fixture("h2-settings");
    let app = App::new(f.core.clone(), f.auth.clone(), Arc::new(MemoryOnly));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    s.write_all(b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n\x00\x00\x00\x04\x00\x00\x00\x00\x00").await.unwrap();
    let mut head = [0u8; 9];
    tokio::time::timeout(std::time::Duration::from_secs(10), s.read_exact(&mut head)).await.expect("SETTINGS").unwrap();
    assert_eq!(head[3], 4, "a SETTINGS frame first");
    let mut body = vec![0u8; usize::from(head[1]) * 256 + usize::from(head[2])];
    s.read_exact(&mut body).await.unwrap();
    let max = body.chunks(6).find(|c| c[..2] == [0, 3]).map(|c| u32::from_be_bytes(c[2..6].try_into().unwrap()));
    assert_eq!(max, Some(200), "{body:?}");
}

/// A signing key removed from the issuer's JWKS file (revoked or rotated out) stops being
/// accepted without a restart, and a key added to it is accepted.
#[test]
fn a_key_removed_from_the_jwks_file_is_refused() {
    let d = std::env::temp_dir().join(format!("oliviadb-server-jwks-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let rng = ring::rand::SystemRandom::new();
    let mk = || ring::signature::Ed25519KeyPair::from_pkcs8(ring::signature::Ed25519KeyPair::generate_pkcs8(&rng).unwrap().as_ref()).unwrap();
    let (old, new) = (mk(), mk());
    let jwk = |k: &ring::signature::Ed25519KeyPair, kid: &str| json!({"kty": "OKP", "crv": "Ed25519", "kid": kid, "x": b64url(k.public_key().as_ref())});
    let sign = |k: &ring::signature::Ed25519KeyPair, kid: &str| {
        let h = b64url(json!({"alg": "EdDSA", "kid": kid, "typ": "JWT"}).to_string().as_bytes());
        let c = b64url(json!({"iss": ISS, "aud": AUD, "exp": now() + 3600, "oliviadb_tenant": "acme", "sub": "u"}).to_string().as_bytes());
        let sig = k.sign(format!("{h}.{c}").as_bytes());
        format!("{h}.{c}.{}", b64url(sig.as_ref()))
    };
    let file = d.join("jwks.json");
    std::fs::write(&file, json!({"keys": [jwk(&old, "k1")]}).to_string()).unwrap();
    let cfg =
        serde_json::json!({"dir": d.join("data"), "listen": "127.0.0.1:0", "jwt": {"issuer": ISS, "audience": AUD, "jwks_file": "jwks.json"}, "api_keys": []});
    std::fs::write(d.join("config.json"), cfg.to_string()).unwrap();
    let c = oliviadb_server::config::Config::load(&d.join("config.json")).unwrap();
    let jwt = c.auth.jwt.clone().unwrap();
    let (t_old, t_new) = (sign(&old, "k1"), sign(&new, "k2"));
    assert!(jwt.validate(&t_old).is_ok());
    assert!(jwt.validate(&t_new).is_err());
    // The issuer rotates: k1 out, k2 in.
    std::fs::write(&file, json!({"keys": [jwk(&new, "k2")]}).to_string()).unwrap();
    let t0 = std::time::Instant::now();
    while jwt.validate(&t_old).is_ok() {
        assert!(t0.elapsed() < std::time::Duration::from_secs(10), "the removed key is still accepted");
        std::thread::yield_now();
    }
    assert!(jwt.validate(&t_new).is_ok());
    // A broken file leaves the keys as they were.
    std::fs::write(&file, "{not json").unwrap();
    std::thread::sleep(oliviadb_server::auth::JWKS_REREAD);
    assert!(jwt.validate(&t_new).is_ok() && jwt.validate(&t_old).is_err());
    let _ = std::fs::remove_dir_all(&d);
}

/// Security review SEC-06: every open event stream polled its watch every `watch_interval` on
/// its own. Now one notifier looks at the memory's latest transaction time and wakes the
/// streams when it moved: open streams with nothing happening cost no polls past their first,
/// and a change still reaches each of them.
#[tokio::test(flavor = "multi_thread")]
async fn idle_streams_do_not_poll_and_a_change_reaches_each() {
    let f = fixture("notifier");
    let mut app = App::new(f.core.clone(), f.auth.clone(), Arc::new(MemoryOnly));
    app.watch_interval = std::time::Duration::from_millis(20);
    let app = Arc::new(app);
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(app.clone(), l, None));
    let ka = Some("Token key-a");
    let mut streams = vec![];
    for _ in 0..3 {
        let (st, _, w) = call(a, "POST", "/v1/watches", ka, Some(&json!({"entities": ["Eve"]}))).await;
        assert_eq!(st, 201, "{w}");
        let id = w["id"].as_str().unwrap().to_string();
        let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
        s.write_all(format!("GET /v1/watches/{id}/events HTTP/1.1\r\nhost: t\r\nauthorization: Token key-a\r\n\r\n").as_bytes()).await.unwrap();
        let mut buf = [0u8; 4096];
        let n = tokio::time::timeout(std::time::Duration::from_secs(10), s.read(&mut buf)).await.unwrap().unwrap();
        assert!(String::from_utf8_lossy(&buf[..n]).contains("text/event-stream"));
        streams.push(s);
    }
    // Wait on the notifier, not on the clock: the setup wrote (the watches), so it may wake
    // the streams a few times; it has seen the last of that once two of its looks woke
    // nothing, and each stream has made its first look.
    let t0 = std::time::Instant::now();
    let settled = loop {
        assert!(t0.elapsed() < std::time::Duration::from_secs(30), "the notifier does not settle: {:?}", app.notifier_counts());
        let (looks, wakes) = app.notifier_counts();
        let polls = app.stream_polls();
        while app.notifier_counts().0 < looks + 2 {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        if app.notifier_counts().1 == wakes && app.stream_polls() == polls && polls >= 3 {
            break wakes;
        }
    };
    // 40 looks with nothing written wake no stream ...
    let looks = app.notifier_counts().0;
    while app.notifier_counts().0 < looks + 40 {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    assert_eq!(app.notifier_counts().1, settled, "the notifier woke idle streams");
    // ... and a stream looks only when it opens and when it is woken (the keep-alive is 15 s
    // away): never more than once per stream per wake-up.
    let (polls, wakes) = (app.stream_polls(), app.notifier_counts().1);
    assert!(polls <= 3 * (1 + wakes), "{polls} polls of 3 streams for {wakes} wake-ups");
    let rem = json!({"step_id": "n1", "thread": "t", "text": "Eve moved to Oslo.", "entities": ["Eve"], "facts": [{"entity": "Eve", "attr": "city", "value": "Oslo"}]});
    assert_eq!(call(a, "POST", "/v1/memory/remember", ka, Some(&rem)).await.0, 200);
    for s in &mut streams {
        let mut got = String::new();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        while !got.contains("event: change") && tokio::time::Instant::now() < deadline {
            let mut buf = [0u8; 4096];
            if let Ok(Ok(n)) = tokio::time::timeout(std::time::Duration::from_millis(500), s.read(&mut buf)).await {
                got.push_str(&String::from_utf8_lossy(&buf[..n]));
            }
        }
        assert!(got.contains("event: change"), "{got}");
    }
}

/// The admin key declares an attribute many and the assistant adds values and recalls the set
/// (docs/mcp.md, "Several values for one attribute"): every call is 200 and the recall shows the
/// set. Recalling a set once answered 500 with a lock-order panic (the durable tree was read
/// again while the set's keys were being walked), and the assistant's own key is refused the
/// declaration (403).
#[tokio::test(flavor = "multi_thread")]
async fn a_multi_valued_attribute_is_declared_by_an_admin_and_recalled_as_a_set() {
    let f = fixture("attr-many");
    let a = start(&f).await;
    let (ka, adm) = (Some("Token key-a"), Some("Token key-admin"));
    let body = json!({"attr": "spoken language", "cardinality": "many"});
    let (st, _, r) = call(a, "POST", "/v1/memory/attributes", ka, Some(&body)).await;
    assert_eq!(st, 403, "{r}");
    let (st, _, r) = call(a, "POST", "/v1/memory/attributes", adm, Some(&body)).await;
    assert_eq!((st, r["cardinality"].as_str()), (200, Some("many")), "{r}");
    for l in ["French", "German", "Spanish"] {
        let fact = json!({"entity": "Quill Team", "attr": "spoken language", "value": l, "evidence": "docs example", "visibility": "tenant"});
        let (st, _, r) = call(a, "POST", "/v1/memory/facts", ka, Some(&fact)).await;
        assert_eq!(st, 200, "{r}");
    }
    let (st, _, r) = call(a, "POST", "/v1/memory/recall", ka, Some(&json!({"query": "which languages does Quill Team speak", "budget": 300}))).await;
    assert_eq!(st, 200, "{r}");
    let text = r["text"].as_str().unwrap_or_default();
    assert!(text.contains("several values") && ["French", "German", "Spanish"].iter().all(|l| text.contains(l)), "{r}");
}

/// A body that announces itself over the limit (1 MiB, spec server-limits.md) is answered 413 at
/// once, without the `100 Continue` that would have the client send it (OliviaDB/oliviadb#175).
#[tokio::test]
async fn an_announced_oversize_body_is_refused_before_it_is_sent() {
    let f = fixture("big413");
    let a = start(&f).await;
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    s.write_all(b"POST /v1/memory/remember HTTP/1.1\r\nhost: t\r\nconnection: close\r\nauthorization: Token key-a\r\nexpect: 100-continue\r\ncontent-length: 5000000\r\n\r\n")
        .await
        .unwrap();
    let mut out = String::new();
    tokio::time::timeout(std::time::Duration::from_secs(10), s.read_to_string(&mut out)).await.expect("an answer, not a wait for the body").unwrap();
    assert!(out.starts_with("HTTP/1.1 413"), "{out}");
}

/// The 413 of an unread body says the connection ends (RFC 9110, 9.6 "Connection"): a client that
/// kept the connection would send its next request into a closed socket and see a reset
/// (OliviaDB/oliviadb#175; the JavaScript client's live test sends several in a row).
#[tokio::test]
async fn a_413_tells_the_client_the_connection_ends() {
    let f = fixture("big413close");
    let a = start(&f).await;
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    // Keep-alive request (HTTP/1.1 default): the answer must still carry `connection: close`.
    s.write_all(b"POST /v1/memory/remember HTTP/1.1\r\nhost: t\r\nauthorization: Token key-a\r\nexpect: 100-continue\r\ncontent-length: 5000000\r\n\r\n")
        .await
        .unwrap();
    let mut out = String::new();
    tokio::time::timeout(std::time::Duration::from_secs(10), s.read_to_string(&mut out)).await.expect("the connection ends after the 413").unwrap();
    assert!(out.starts_with("HTTP/1.1 413"), "{out}");
    assert!(out.to_ascii_lowercase().contains("\r\nconnection: close\r\n"), "{out}");
}

/// OliviaDB/oliviadb#599: the erasure confirmation says that a name is another name of an entity,
/// and an admin takes a wrong join back.
#[tokio::test(flavor = "multi_thread")]
async fn erasure_names_the_entity_and_a_join_is_undone() {
    let f = fixture("alias-undo");
    let a = start(&f).await;
    f.core.set_confirm_base(&format!("http://{a}/v1/admin/confirmations/"));
    let (ka, adm) = (Some("Token key-a"), Some("Token key-admin"));
    for (step, text, name, city) in [("j1", "John Smyth lives in Lyon.", "John Smyth", "Lyon"), ("j2", "J. Smyth lives in Paris.", "J. Smyth", "Paris")] {
        let rem = json!({"step_id": step, "thread": "t", "text": text, "entities": [name], "facts": [{"entity": name, "attr": "city", "value": city}]});
        assert_eq!(call(a, "POST", "/v1/memory/remember", ka, Some(&rem)).await.0, 200);
    }
    let (st, _, r) = call(a, "POST", "/v1/admin/subjects/erase", adm, Some(&json!({"entity": "J. Smyth"}))).await;
    assert_eq!(st, 202, "{r}");
    let msg = r["input_required"]["confirm"]["params"]["message"].as_str().unwrap();
    assert!(msg.contains("another name of the entity John Smyth"), "{msg}");
    let body = json!({"entity": "John Smyth", "alias": "J. Smyth"});
    assert_eq!(call(a, "POST", "/v1/admin/memory/aliases/remove", ka, Some(&body)).await.0, 403);
    let (st, _, r) = call(a, "POST", "/v1/admin/memory/aliases/remove", adm, Some(&body)).await;
    assert_eq!(st, 200, "{r}");
    // The removed name is an entity of its own now (#694: the claim written under it, Paris, moved to it), so erasing it
    // asks for confirmation as any entity, and no longer says it is another name of John Smyth; John Smyth is still there.
    let (st, _, r) = call(a, "POST", "/v1/admin/subjects/erase", adm, Some(&json!({"entity": "J. Smyth"}))).await;
    assert_eq!(st, 202, "{r}");
    let msg = r["input_required"]["confirm"]["params"]["message"].as_str().unwrap();
    assert!(msg.contains("J. Smyth") && !msg.contains("another name of the entity"), "{msg}");
    let (st, _, r) = call(a, "POST", "/v1/admin/subjects/erase", adm, Some(&json!({"entity": "John Smyth"}))).await;
    assert_eq!(st, 202, "{r}");
}

/// OliviaDB/oliviadb#258: a server started with a deployed schema whose profile has an undeclared
/// scanning grant (such as `list Book` without a limit, accepted by 0.6.5) starts, serves the
/// listing as before, and reports a `schema` warning finding on `GET /v1/admin/check`.
#[tokio::test(flavor = "multi_thread")]
async fn deployed_schema_with_undeclared_scan_serves_and_warns_in_admin_check() {
    let f = fixture("schema-start-warn");
    let src = "schema lib version 1\naggregate Book {\n  key id: string(8)\n  1 title: string(40)\n}\nprofile reader for service \"agent-a\" {\n  insert Book\n  list Book\n}\n";
    let sc = oliviadb_schema::load(src).unwrap();
    let ap = oliviadb_server::AccessProfiles::new(sc, false).unwrap();
    let app = App::new(f.core.clone(), f.auth.clone(), Arc::new(MemoryOnly)).with_profiles(ap).with_native_data().unwrap();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));

    let (ka, adm) = (Some("Token key-a"), Some("Token key-admin"));
    let (st, _, ins) = call(a, "POST", "/v1/aggregates/Book/b1", ka, Some(&json!({"fields": {"title": "Dune"}}))).await;
    assert_eq!(st, 201, "{ins}");
    let (st, _, listed) = call(a, "GET", "/v1/aggregates/Book", ka, None).await;
    assert_eq!(st, 200, "{listed}");
    let items = listed["nodes"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{listed}");
    assert_eq!(items[0]["fields"]["title"], "Dune");

    let (st, _, chk) = call(a, "GET", "/v1/admin/check", adm, None).await;
    assert_eq!(st, 200, "{chk}");
    assert_eq!((chk["result"].as_str(), chk["exit_code"].as_i64()), (Some("warning"), Some(1)), "{chk}");
    assert!(
        chk["findings"].as_array().unwrap().iter().any(|x| {
            x["code"] == "schema"
                && x["severity"] == "warning"
                && x["message"].as_str().is_some_and(|m| m.contains("profile reader") && m.contains("list Book") && m.contains("declare `scan`"))
        }),
        "{chk}"
    );
}
