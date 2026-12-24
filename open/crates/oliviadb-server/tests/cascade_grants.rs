// SPDX-License-Identifier: Apache-2.0
//! `on delete cascade` runs under the grants of the profile (issue 127). Spec/schema.md 6.2:
//! "a cross-record transaction writes nothing a single write of the profile could not", and
//! "a cascade" is one of the ways a transaction writes a second record. A delete whose cascade
//! reaches a node the profile has no `delete` grant on is refused with 403 naming it, and
//! nothing is deleted; with the grant it goes through. The expected statuses follow from the
//! profiles below and that text.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::{AccessProfiles, App, MemoryOnly, TxnLimits};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const SCHEMA: &str = r#"schema pets version 1
aggregate Owner { key id: string(4)  1 name: string(8) }
aggregate Pet   { key id: string(4)  1 owner: ref Owner on delete cascade }
profile loader for service "loader" {
  insert Owner
  insert Pet
  get Owner/{id}
  get Pet/{id}
}
profile agg for service "agg" {
  txn scope cross on (Owner, Pet)
  get Owner/{id}
  delete Owner/{id}
}
profile sees for service "sees" {
  txn scope cross on (Owner, Pet)
  get Owner/{id}
  get Pet/{id}
  delete Owner/{id}
}
profile full for service "full" {
  txn scope cross on (Owner, Pet)
  get Owner/{id}
  delete Owner/{id}
  delete Pet/{id}
}
"#;

fn key(k: &str, principal: &str, attrs: &[(&str, &str)], profiles: Vec<Profile>) -> ApiKey {
    ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(k.as_bytes()),
        identity: Identity { tenant: "acme".into(), principal: principal.into(), teams: vec![], profiles },
        attrs: attrs.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<HashMap<_, _>>(),
        act_for: vec![],
    }
}

async fn call(a: std::net::SocketAddr, method: &str, path: &str, k: &str, body: Option<Value>) -> (u16, Value) {
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    let b = body.map(|v| v.to_string()).unwrap_or_default();
    let r = format!(
        "{method} {path} HTTP/1.1\r\nhost: test\r\nconnection: close\r\nauthorization: Token {k}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{b}",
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

async fn start(name: &str) -> std::net::SocketAddr {
    let d = std::env::temp_dir().join(format!("oliviadb-server-cascade-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-127"))).unwrap());
    let rw = || vec![Profile::Read, Profile::Memory];
    let auth = AuthConfig {
        jwt: None,
        api_keys: vec![
            key("k-loader", "loader", &[], rw()),
            key("k-agg", "agg", &[], rw()),
            key("k-sees", "sees", &[], rw()),
            key("k-full", "full", &[], rw()),
        ],
    };
    let ap = AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap().with_txn(TxnLimits::default(), true).unwrap();
    let app = App::new(Core::new(mem), auth, Arc::new(MemoryOnly)).with_profiles(ap).with_native_data().unwrap();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));
    a
}

async fn load(a: std::net::SocketAddr) {
    for (p, f) in [("Owner/O1", json!({"name": "ann"})), ("Pet/P1", json!({"owner": "O1"}))] {
        let (st, v) = call(a, "POST", &format!("/v1/aggregates/{p}"), "k-loader", Some(json!({"fields": f}))).await;
        assert_eq!(st, 201, "{v}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cascade_into_records_the_profile_cannot_delete_is_refused() {
    let a = start("refused").await;
    load(a).await;
    let (st, v) = call(a, "DELETE", "/v1/aggregates/Owner/O1", "k-agg", None).await;
    // Without a `get` grant on Pet the record is not named (spec/schema.md 6.2).
    assert_eq!(st, 403, "{v}");
    assert!(v.get("target").is_none() && !v.to_string().contains("P1"), "{v}");
    assert!(v["detail"].as_str().unwrap().contains("cascades into a node you may not read"), "{v}");
    let (st, v) = call(a, "DELETE", "/v1/aggregates/Owner/O1", "k-sees", None).await;
    assert_eq!(st, 403, "{v}");
    let d = v["detail"].as_str().unwrap();
    assert!(d.contains("cascades into Pet/P1") && d.contains("delete"), "{d}");
    assert_eq!(v["target"], json!("Pet/P1"), "{v}");
    // Nothing was deleted: the owner and its pet are still there.
    for p in ["Owner/O1", "Pet/P1"] {
        let (st, v) = call(a, "GET", &format!("/v1/aggregates/{p}"), "k-loader", None).await;
        assert_eq!(st, 200, "{p}: {v}");
    }
    // The same in a transaction.
    let (st, v) = call(a, "POST", "/v1/txn", "k-agg", Some(json!({"ops": [{"op": "delete", "path": "Owner/O1"}]}))).await;
    assert_eq!(st, 403, "{v}");
    // With the delete grant on Pet the cascade runs, and takes the pet.
    let (st, v) = call(a, "DELETE", "/v1/aggregates/Owner/O1", "k-full", None).await;
    assert_eq!(st, 200, "{v}");
    let (st, _) = call(a, "GET", "/v1/aggregates/Pet/P1", "k-loader", None).await;
    assert_eq!(st, 404);
}
