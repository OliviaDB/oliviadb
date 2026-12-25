// SPDX-License-Identifier: Apache-2.0
//! OliviaDB/oliviadb#259: one rule for the status of a refused request, on every route family. Expected
//! statuses are from RFC 9110: 15.5.1 (400: the request cannot be processed because of a client error such
//! as malformed syntax) and 15.5.21 (422: the content type and syntax are understood but the instructions
//! it contains cannot be processed); the problem document is RFC 9457 (`type`, `status`, `detail`). The
//! rule of docs/network-api.md, "Conventions": 400 for syntax (malformed JSON, a query parameter the route
//! does not take), 422 for semantics (a value out of range, a body member the route does not take).

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::Value;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const SCHEMA: &str = r#"schema bank version 1
aggregate Customer {
  key id: string(8)
  1 name: string(20)
}
profile admin for service "svc-admin" {
  consistency strong
  get Customer/{id}/**
  list Customer limit 100
  insert Customer
}
"#;

fn key(k: &str, principal: &str) -> ApiKey {
    ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(k.as_bytes()),
        identity: Identity { tenant: "acme".into(), principal: principal.into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        attrs: Default::default(),
        act_for: vec![],
    }
}

async fn start(name: &str) -> (std::net::SocketAddr, Arc<App>) {
    let d = std::env::temp_dir().join(format!("oliviadb-server-conv259-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-3"))).unwrap());
    let auth = AuthConfig { jwt: None, api_keys: vec![key("k-admin", "svc-admin")] };
    let app = App::new(Core::new(mem), auth, Arc::new(MemoryOnly))
        .with_profiles(AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap())
        .with_native_data()
        .unwrap();
    let mut app = app;
    app.http.rate_per_address = oliviadb_server::limits::Rate { per_second: 0, burst: 0 };
    app.http.rate_per_caller = oliviadb_server::limits::Rate { per_second: 0, burst: 0 };
    let app = Arc::new(app);
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(app.clone(), l, None));
    (a, app)
}

async fn status(a: std::net::SocketAddr, method: &str, path: &str, body: Option<&str>) -> (u16, Value) {
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    let b = body.unwrap_or_default();
    let r = format!(
        "{method} {path} HTTP/1.1\r\nhost: test\r\nconnection: close\r\nauthorization: Token k-admin\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{b}",
        b.len()
    );
    s.write_all(r.as_bytes()).await.unwrap();
    let mut out = vec![];
    s.read_to_end(&mut out).await.unwrap();
    let text = String::from_utf8_lossy(&out).into_owned();
    let (head, rest) = text.split_once("\r\n\r\n").unwrap();
    (head.split(' ').nth(1).unwrap().parse().unwrap(), serde_json::from_str(rest).unwrap_or(Value::Null))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_request_has_the_same_status_on_every_route_family() {
    let (a, _app) = start("rule").await;
    // 422: a value out of range, the same on a node listing, a state listing and a memory listing (`limit` 0).
    for (m, p, b) in [
        ("GET", "/v1/aggregates/Customer?limit=0", None),
        ("POST", "/v1/state/list", Some(r#"{"namespace":["a"],"limit":0}"#)),
        ("POST", "/v1/memory/facts/list", Some(r#"{"limit":0}"#)),
    ] {
        let (st, v) = status(a, m, p, b).await;
        assert_eq!(st, 422, "{m} {p}: {v}");
        assert_eq!(v["status"], 422);
        assert_eq!(v["type"], "https://olivia-db.com/problems/invalid-request", "{v}");
    }
    // 422: a body member the route does not take, named, on a node write, a state route and a memory route.
    for (p, b, member) in [
        ("/v1/aggregates/Customer/C1", r#"{"fields":{"name":"Ann"},"postion":"first"}"#, "postion"),
        ("/v1/state/get", r#"{"namespace":["a"],"key":"k","kee":1}"#, "kee"),
        ("/v1/memory/facts/list", r#"{"limt":3}"#, "limt"),
    ] {
        let (st, v) = status(a, "POST", p, Some(b)).await;
        assert_eq!(st, 422, "{p}: {v}");
        assert!(v["detail"].as_str().unwrap().contains(member), "{p}: {v}");
    }
    // 400: syntax. Malformed JSON, and a query parameter the route does not take (named in the problem).
    let (st, v) = status(a, "POST", "/v1/state/get", Some(r#"{"namespace":"#)).await;
    assert_eq!((st, v["type"].as_str()), (400, Some("https://olivia-db.com/problems/malformed-json")), "{v}");
    let (st, v) = status(a, "GET", "/v1/aggregates/Customer?limt_=3", None).await;
    assert_eq!((st, v["parameter"].as_str()), (400, Some("limt_")), "{v}");
}
