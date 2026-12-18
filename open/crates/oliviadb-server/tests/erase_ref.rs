// SPDX-License-Identifier: Apache-2.0
//! `on erase cascade` on a `ref` field (OliviaDB/oliviadb#331): erasing a data subject also erases
//! the records that refer to it through such a field, and the records that refer to those in turn,
//! whatever their `on delete` rule says (erasure is not stopped by a reference); a reference with
//! no `on erase` clause leaves the referring record where it is, as before. Expected results follow
//! from the rule as docs/schema-language.md states it, not from an earlier run.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const SCHEMA: &str = r#"schema bankx version 1
aggregate Customer {
  key id: string(12)
  subject id
  1 name: string(40)
}
aggregate Posting {
  key id: string(8)
  1 customer: ref Customer on delete restrict on erase cascade
  2 amount: decimal(9,2)
}
aggregate Detail {
  key id: string(8)
  1 posting: ref Posting on delete cascade on erase cascade
}
aggregate Note {
  key id: string(8)
  1 customer: ref Customer on delete keep
}
profile loader for service "loader" {
  insert Customer
  insert Posting
  insert Detail
  insert Note
  delete Customer/{id}
  get Customer/{id}
  get Posting/{id}
  get Detail/{id}
  get Note/{id}
}
"#;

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

async fn start(name: &str) -> std::net::SocketAddr {
    let d = std::env::temp_dir().join(format!("oliviadb-server-erase-ref-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-7"))).unwrap());
    let auth = AuthConfig {
        jwt: None,
        api_keys: vec![
            key("k-loader", "loader", vec![Profile::Read, Profile::Memory]),
            key("k-ops", "ops", vec![Profile::Read, Profile::Admin]),
            key("k-ops2", "ops2", vec![Profile::Read, Profile::Admin]),
        ],
    };
    let ap = AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap();
    let app = App::new(Core::new(mem), auth, Arc::new(MemoryOnly)).with_profiles(ap).with_native_data().unwrap();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));
    a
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

async fn put(a: std::net::SocketAddr, path: &str, fields: Value) {
    let (st, v) = call(a, "POST", &format!("/v1/aggregates/{path}"), "k-loader", Some(json!({"fields": fields}))).await;
    assert_eq!(st, 201, "{path}: {v}");
}

async fn status(a: std::net::SocketAddr, path: &str) -> u16 {
    call(a, "GET", &format!("/v1/aggregates/{path}"), "k-loader", None).await.0
}

async fn erase(a: std::net::SocketAddr, subject: &str) -> Value {
    let body = json!({"aggregate": "Customer", "subject": subject});
    let (st, v) = call(a, "POST", "/v1/admin/aggregates/erase", "k-ops", Some(body)).await;
    assert_eq!(st, 202, "{v}");
    let state = v["request_state"].as_str().unwrap().to_string();
    let (st, v) = call(a, "POST", &format!("/v1/admin/confirmations/{}", state.strip_prefix("ae_").unwrap()), "k-ops2", None).await;
    assert_eq!(st, 200, "{v}");
    let (st, v) =
        call(a, "POST", "/v1/admin/aggregates/erase", "k-ops", Some(json!({"aggregate": "Customer", "subject": subject, "request_state": state}))).await;
    assert_eq!(st, 200, "{v}");
    v
}

#[tokio::test(flavor = "multi_thread")]
async fn erasing_a_subject_erases_the_records_that_refer_to_it_on_erase_cascade() {
    let a = start("cascade").await;
    for c in ["C1", "C2"] {
        put(a, &format!("Customer/{c}"), json!({"name": "Ann"})).await;
        put(a, &format!("Posting/P-{c}"), json!({"customer": c, "amount": "5.00"})).await;
        put(a, &format!("Detail/D-{c}"), json!({"posting": format!("P-{c}")})).await;
        put(a, &format!("Note/N-{c}"), json!({"customer": c})).await;
    }
    // Before the erasure, `on delete restrict` stops an ordinary delete.
    let (st, v) = call(a, "DELETE", "/v1/aggregates/Customer/C1", "k-loader", None).await;
    assert_eq!(st, 409, "{v}");
    let v = erase(a, "C1").await;
    // Customer C1, its posting and the detail of that posting: three nodes.
    assert_eq!(v["nodes_deleted"], json!(3), "{v}");
    for gone in ["Customer/C1", "Posting/P-C1", "Detail/D-C1"] {
        assert_eq!(status(a, gone).await, 404, "{gone}");
    }
    // A note's reference says nothing on erase: it stays; the other customer's records stay.
    for kept in ["Note/N-C1", "Customer/C2", "Posting/P-C2", "Detail/D-C2", "Note/N-C2"] {
        assert_eq!(status(a, kept).await, 200, "{kept}");
    }
}
