// SPDX-License-Identifier: Apache-2.0
//! A reference with the wrong number of levels is refused naming the type it points to
//! (OliviaDB/oliviadb#567: `ref ../Account` said "a reference to Customer", the type of the
//! aggregate). Behaviour per docs/schema-language.md "References": a reference holds the key levels
//! below where it starts, `ref ../Account` the key of an Account of the same customer.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const SCHEMA: &str = r#"schema levels version 1
aggregate Customer { key id: string(4)
  child Account [number: string(4)] unique { 1 currency: string(3) }
  child Card [pan: string(8)] unique { 1 account: ref ../Account }
}
profile loader for service "loader" {
  insert Customer
  get Customer/{id}
  insert Customer/{id}/Account
  insert Customer/{id}/Card
  get Customer/{id}/Card/{pan}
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
    let d = std::env::temp_dir().join(format!("oliviadb-server-ref-levels-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-8"))).unwrap());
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

#[tokio::test(flavor = "multi_thread")]
async fn a_relative_reference_with_too_many_levels_names_its_target_type() {
    let a = start("one").await;
    let post = |p: &'static str, f: Value| async move { call(a, "POST", &format!("/v1/aggregates/{p}"), "k-loader", Some(json!({"fields": f}))).await };
    assert_eq!(post("Customer/C1", json!({})).await.0, 201);
    assert_eq!(post("Customer/C1/Account/A1", json!({"currency": "EUR"})).await.0, 201);
    let (st, v) = post("Customer/C1/Card/4110", json!({"account": "C1/A1"})).await;
    assert_eq!(st, 422, "{v}");
    let text = v.to_string();
    assert!(text.contains("a reference to Account names 1 level(s)") && text.contains("2 given"), "{text}");
    // The text of the sibling's own key is accepted.
    assert_eq!(post("Customer/C1/Card/4111", json!({"account": "A1"})).await.0, 201);
}
