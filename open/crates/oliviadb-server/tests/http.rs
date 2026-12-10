// SPDX-License-Identifier: Apache-2.0
//! The network API over real sockets: authentication (API keys, JWTs with token exchange,
//! refusals), profiles, the same results as the tools called directly, problem documents,
//! server-sent watch events, the erasure confirmation, TLS 1.3, plain HTTP only on
//! loopback.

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
    // The exchanged token acts as the agent: its memory is the agent's (the API key of
    // agent-a sees it).
    let (st, _, r) = call(a, "POST", "/v1/memory/recall", Some("Token key-a"), Some(&json!({"query": "Bob city", "budget": 300}))).await;
    assert!(st == 200 && r["text"].as_str().unwrap().contains("Oslo"), "{r}");
    let caller = f.auth.jwt.as_ref().unwrap().validate(&ok).unwrap();
    assert_eq!(
        (caller.identity.principal.as_str(), caller.user.as_deref(), caller.attrs.get("branch").map(|s| s.as_str())),
        ("agent-a", Some("user-1"), Some("NORTH"))
    );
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
    let (st, _, c) = call(a, "GET", "/v1/admin/check", adm, None).await;
    assert_eq!(st, 200, "{c}");
    assert_eq!((c["result"].as_str(), c["exit_code"].as_i64(), c["findings"].as_array().map(|x| x.len())), (Some("clean"), Some(0), Some(0)), "{c}");
    assert_eq!(c["stores"].as_array().unwrap().iter().map(|s| s["path"].as_str().unwrap()).collect::<Vec<_>>(), ["durable", "session", "state"]);
    assert!(c["stores"][0]["entries"].as_u64().unwrap() > 0, "{c}");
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
    assert_eq!(call(a, "GET", &format!("/v1/watches/{id}/events"), ka, None).await.0, 429);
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
