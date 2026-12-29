// SPDX-License-Identifier: Apache-2.0
//! A service acts for its end users on one connection (OliviaDB/oliviadb#332): the request
//! carries the end user's token in `OliviaDB-On-Behalf-Of`, and the user's profile and
//! attributes (`rows ... where branch = $user.branch`) apply. Expected results follow from the
//! schema's `rows` rule and the grant `act_for` of the service key, not from earlier answers.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::crypto::b64url;
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, JwtConfig, sha256};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use ring::signature::KeyPair;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const ISS: &str = "https://issuer.test";
const AUD: &str = "https://oliviadb.test/api";

const SCHEMA: &str = r#"schema bank version 1
aggregate Customer {
  key id: string(12)
  1 branch: string(4)
  2 name: string(20)
}
profile loader for service "loader" {
  insert Customer
  get Customer/{id}
}
profile teller for service "teller" {
  rows Customer where branch = $user.branch
  get Customer/{id}
}
profile svc for service "svc" {
  get Customer/{id}
}
"#;

fn key(k: &str, id: &str, principal: &str, act_for: &[&str]) -> ApiKey {
    ApiKey {
        id: Some(id.into()),
        expires_ms: None,
        sha256: sha256(k.as_bytes()),
        identity: Identity { tenant: "acme".into(), principal: principal.into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        attrs: HashMap::new(),
        act_for: act_for.iter().map(|s| s.to_string()).collect(),
    }
}

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Log {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct Env {
    addr: std::net::SocketAddr,
    signer: ring::signature::Ed25519KeyPair,
    log: Log,
}

impl Env {
    fn token(&self, azp: &str, branch: &str, tenant: &str) -> String {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        let claims =
            json!({"iss": ISS, "aud": AUD, "exp": now + 600, "sub": "u1", "azp": azp, "branch": branch, "oliviadb_tenant": tenant, "scope": "oliviadb.read"});
        let h = b64url(json!({"alg": "EdDSA", "kid": "k1", "typ": "JWT"}).to_string().as_bytes());
        let c = b64url(claims.to_string().as_bytes());
        let sig = self.signer.sign(format!("{h}.{c}").as_bytes());
        format!("{h}.{c}.{}", b64url(sig.as_ref()))
    }

    async fn call(&self, method: &str, path: &str, k: &str, behalf: Option<&str>, body: Option<Value>) -> (u16, Value) {
        let mut s = tokio::net::TcpStream::connect(self.addr).await.unwrap();
        let b = body.map(|v| v.to_string()).unwrap_or_default();
        let scheme = if k.contains('.') { "Bearer" } else { "Token" };
        let extra = behalf.map(|t| format!("oliviadb-on-behalf-of: {t}\r\n")).unwrap_or_default();
        let r = format!(
            "{method} {path} HTTP/1.1\r\nhost: test\r\nconnection: close\r\nauthorization: {scheme} {k}\r\n{extra}content-type: application/json\r\ncontent-length: {}\r\n\r\n{b}",
            b.len()
        );
        s.write_all(r.as_bytes()).await.unwrap();
        let mut out = vec![];
        s.read_to_end(&mut out).await.unwrap();
        let text = String::from_utf8_lossy(&out).into_owned();
        let (head, rest) = text.split_once("\r\n\r\n").unwrap();
        let status: u16 = head.split(' ').nth(1).unwrap().parse().unwrap();
        (status, serde_json::from_str(rest).unwrap_or(Value::String(rest.to_string())))
    }
}

async fn start(name: &str) -> Env {
    let d = std::env::temp_dir().join(format!("oliviadb-server-behalf-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-332"))).unwrap());
    let rng = ring::rand::SystemRandom::new();
    let pk = ring::signature::Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
    let signer = ring::signature::Ed25519KeyPair::from_pkcs8(pk.as_ref()).unwrap();
    let jwks = json!({"keys": [{"kty": "OKP", "crv": "Ed25519", "kid": "k1", "x": b64url(signer.public_key().as_ref())}]});
    let jwt = JwtConfig {
        issuer: ISS.into(),
        audience: AUD.into(),
        jwks,
        tenant_claim: "oliviadb_tenant".into(),
        attr_claims: HashMap::from([("branch".to_string(), "branch".to_string())]),
        ..Default::default()
    };
    let auth = AuthConfig {
        jwt: Some(jwt),
        api_keys: vec![key("k-loader", "loader-key", "loader", &[]), key("k-svc", "svc-key", "svc", &["teller"]), key("k-plain", "plain-key", "svc", &[])],
    };
    let log = Log::default();
    let ap = AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap();
    let app = App::new(Core::new(mem), auth, Arc::new(MemoryOnly)).with_audit(Box::new(log.clone())).with_profiles(ap).with_native_data().unwrap();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));
    let e = Env { addr, signer, log };
    for (id, branch) in [("C1", "B1"), ("C3", "B2")] {
        let (st, v) =
            e.call("POST", &format!("/v1/aggregates/Customer/{id}"), "k-loader", None, Some(json!({"fields": {"branch": branch, "name": "n"}}))).await;
        assert_eq!(st, 201, "{v}");
    }
    e
}

#[tokio::test(flavor = "multi_thread")]
async fn a_service_reads_as_the_teller_whose_token_it_sends() {
    let e = start("rows").await;
    let b1 = e.token("teller", "B1", "acme");
    let b2 = e.token("teller", "B2", "acme");
    // The teller of branch B1 sees C1 (branch B1) and not C3 (branch B2), over the one service key.
    let (st, v) = e.call("GET", "/v1/aggregates/Customer/C1", "k-svc", Some(&format!("Bearer {b1}")), None).await;
    assert_eq!(st, 200, "{v}");
    let (st, _) = e.call("GET", "/v1/aggregates/Customer/C3", "k-svc", Some(&format!("Bearer {b1}")), None).await;
    assert_ne!(st, 200);
    // The teller of B2 is the other way round; a bare token is accepted too.
    let (st, v) = e.call("GET", "/v1/aggregates/Customer/C3", "k-svc", Some(&b2), None).await;
    assert_eq!(st, 200, "{v}");
    let (st, _) = e.call("GET", "/v1/aggregates/Customer/C1", "k-svc", Some(&b2), None).await;
    assert_ne!(st, 200);
    // Without the header the request is the service's own, under the service's profile.
    let (st, v) = e.call("GET", "/v1/aggregates/Customer/C3", "k-svc", None, None).await;
    assert_eq!(st, 200, "{v}");
}

#[tokio::test(flavor = "multi_thread")]
async fn acting_for_needs_the_grant_a_valid_token_and_the_same_tenant() {
    let e = start("refusals").await;
    let t = e.token("teller", "B1", "acme");
    // A key without act_for: 403.
    let (st, v) = e.call("GET", "/v1/aggregates/Customer/C1", "k-plain", Some(&t), None).await;
    assert_eq!(st, 403, "{v}");
    // A principal the key may not act for (loader): 403.
    let (st, v) = e.call("GET", "/v1/aggregates/Customer/C1", "k-svc", Some(&e.token("loader", "B1", "acme")), None).await;
    assert_eq!(st, 403, "{v}");
    // Another tenant: 403.
    let (st, v) = e.call("GET", "/v1/aggregates/Customer/C1", "k-svc", Some(&e.token("teller", "B1", "other")), None).await;
    assert_eq!(st, 403, "{v}");
    // A token that does not validate: 401, and the service key is not an excuse.
    let (st, v) = e.call("GET", "/v1/aggregates/Customer/C1", "k-svc", Some(&format!("{t}x")), None).await;
    assert_eq!(st, 401, "{v}");
    let (st, v) = e.call("GET", "/v1/aggregates/Customer/C1", "k-svc", Some("not-a-token"), None).await;
    assert_eq!(st, 401, "{v}");
    // The end user's token cannot itself name another user: only an API key acts for others.
    let (st, v) = e.call("GET", "/v1/aggregates/Customer/C1", &t, Some(&t), None).await;
    assert_eq!(st, 403, "{v}");
}

/// docs/network-api.md, "On behalf of an end user": a token that does not validate is a 401. The
/// service itself may read C3, so a 200 here would be the service's answer given to the user.
#[tokio::test(flavor = "multi_thread")]
async fn a_header_that_is_no_single_token_is_never_the_service_itself() {
    let e = start("header").await;
    let t = e.token("teller", "B1", "acme");
    let twice = format!("{t}\r\noliviadb-on-behalf-of: {t}");
    let odd = format!("{t}\u{e9}");
    for (what, h) in
        [("empty", ""), ("a blank", " "), ("the scheme alone", "Bearer "), ("not ASCII", "\u{e9}"), ("a token and more", &odd), ("sent twice", &twice)]
    {
        let (st, v) = e.call("GET", "/v1/aggregates/Customer/C3", "k-svc", Some(h), None).await;
        assert_eq!(st, 401, "{what}: {v}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_audit_log_names_the_service_and_the_end_user() {
    let e = start("audit").await;
    let t = e.token("teller", "B1", "acme");
    let (st, _) = e.call("GET", "/v1/aggregates/Customer/C1", "k-svc", Some(&t), None).await;
    assert_eq!(st, 200);
    let text = String::from_utf8(e.log.0.lock().unwrap().clone()).unwrap();
    let lines: Vec<Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let l = lines.iter().find(|l| l["path"] == "/v1/aggregates/Customer/C1" && l["key"] == "svc-key").expect("a line of the service key");
    assert_eq!((&l["principal"], &l["user"], &l["auth"]), (&json!("teller"), &json!("u1"), &json!("on-behalf-of")));
}

#[test]
fn an_act_for_key_has_an_id() {
    let k = |extra: Value| {
        let mut o = json!({"sha256": "00".repeat(32), "tenant": "acme", "principal": "svc", "profiles": ["read"], "act_for": ["teller"]});
        o.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        json!([o])
    };
    assert!(oliviadb_server::config::parse_api_keys(&k(json!({}))).unwrap_err().contains("act_for needs an id"));
    let keys = oliviadb_server::config::parse_api_keys(&k(json!({"id": "svc-key"}))).unwrap();
    assert_eq!(keys[0].act_for, ["teller"]);
}
