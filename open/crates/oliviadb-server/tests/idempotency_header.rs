// SPDX-License-Identifier: Apache-2.0
//! The HTTP header `Idempotency-Key` on `POST /v1/txn` (OliviaDB/oliviadb#322) is the body's
//! `idempotency_key`: a repeat replays, and a header that disagrees with the body is refused.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const SCHEMA: &str = r#"schema ledger version 1
aggregate Account {
  key id: string(4)
  1 balance: decimal(9,2)
}
profile teller for service "svc" {
  idempotency keep 7d
  get Account/{id}
  insert Account
  update Account/{id} fields(balance)
}
"#;

async fn call(a: std::net::SocketAddr, method: &str, path: &str, extra: &str, body: Option<Value>) -> (u16, Value) {
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    let b = body.map(|v| v.to_string()).unwrap_or_default();
    let r = format!(
        "{method} {path} HTTP/1.1\r\nhost: test\r\nconnection: close\r\nauthorization: Token k\r\n{extra}content-type: application/json\r\ncontent-length: {}\r\n\r\n{b}",
        b.len()
    );
    s.write_all(r.as_bytes()).await.unwrap();
    let mut out = vec![];
    s.read_to_end(&mut out).await.unwrap();
    let text = String::from_utf8_lossy(&out).into_owned();
    let (head, rest) = text.split_once("\r\n\r\n").unwrap();
    (head.split(' ').nth(1).unwrap().parse().unwrap(), serde_json::from_str(rest).unwrap_or(Value::String(rest.into())))
}

#[tokio::test(flavor = "multi_thread")]
async fn the_header_is_the_idempotency_key() {
    let d = std::env::temp_dir().join(format!("oliviadb-server-idem-header-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-322"))).unwrap());
    let key = ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(b"k"),
        identity: Identity { tenant: "t".into(), principal: "svc".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        attrs: HashMap::new(),
        act_for: vec![],
    };
    let app = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![key] }, Arc::new(MemoryOnly))
        .with_profiles(AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap())
        .with_native_data()
        .unwrap();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));
    let (st, v) = call(a, "POST", "/v1/aggregates/Account/A1", "", Some(json!({"fields": {"balance": "0"}}))).await;
    assert_eq!(st, 201, "{v}");
    let body = json!({"ops": [{"op": "update", "path": "Account/A1", "add": {"balance": "5.00"}}]});
    let (st, first) = call(a, "POST", "/v1/txn", "idempotency-key: h1\r\n", Some(body.clone())).await;
    assert_eq!((st, &first["replayed"]), (200, &json!(false)), "{first}");
    let (st, again) = call(a, "POST", "/v1/txn", "idempotency-key: h1\r\n", Some(body.clone())).await;
    assert_eq!((st, &again["replayed"], &again["version"]), (200, &json!(true), &first["version"]), "{again}");
    let (_, acc) = call(a, "GET", "/v1/aggregates/Account/A1", "", None).await;
    assert_eq!(acc["fields"]["balance"], "5.00");
    // The header and the body name two keys: refused, nothing written.
    let mut b2 = body.clone();
    b2["idempotency_key"] = json!("other");
    let (st, v) = call(a, "POST", "/v1/txn", "idempotency-key: h1\r\n", Some(b2)).await;
    assert_eq!(st, 422, "{v}");
    // A single-node write takes the header as a transaction does, never silently ignores it.
    let patch = json!({"add": {"balance": "1.00"}});
    let (st, one) = call(a, "PATCH", "/v1/aggregates/Account/A1", "idempotency-key: h2\r\n", Some(patch.clone())).await;
    assert_eq!((st, &one["replayed"]), (200, &json!(false)), "{one}");
    let (st, two) = call(a, "PATCH", "/v1/aggregates/Account/A1", "idempotency-key: h2\r\n", Some(patch)).await;
    assert_eq!((st, &two["replayed"]), (200, &json!(true)), "{two}");
    let (_, acc) = call(a, "GET", "/v1/aggregates/Account/A1", "", None).await;
    assert_eq!(acc["fields"]["balance"], "6.00");
}
