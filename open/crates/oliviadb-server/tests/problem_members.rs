// SPDX-License-Identifier: Apache-2.0
//! The 422 answers about one field carry `field`, and the ones about a limit carry `limit`
//! (issues 130 and 151; release notes 0.4.0: "problem documents carry `field`, `target`,
//! `limit`, ..."). Each row of the table in issue 151 is one request below; the members are
//! what the issue asks for, the texts stay the detail.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const SCHEMA: &str = r#"schema shop version 1
aggregate Customer {
  key id: string(4)
  1 name: string(8)
  2 tag: string(4)
  child Note ordered { 1 text: text }
}
profile w for service "w" {
  insert Customer
  insert Customer/{id}/Note
  update Customer/{id} fields(tag)
  get Customer/{id}/**
  watch Customer/**
}
"#;

async fn call(a: std::net::SocketAddr, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    let b = body.map(|v| v.to_string()).unwrap_or_default();
    let r = format!(
        "{method} {path} HTTP/1.1\r\nhost: test\r\nconnection: close\r\nauthorization: Token k\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{b}",
        b.len()
    );
    s.write_all(r.as_bytes()).await.unwrap();
    let mut out = vec![];
    s.read_to_end(&mut out).await.unwrap();
    let text = String::from_utf8_lossy(&out).into_owned();
    let (head, rest) = text.split_once("\r\n\r\n").unwrap();
    (head.split(' ').nth(1).unwrap().parse().unwrap(), serde_json::from_str(rest).unwrap_or(Value::String(rest.to_string())))
}

#[tokio::test]
async fn problems_about_a_field_name_it_and_problems_about_a_limit_carry_it() {
    let d = std::env::temp_dir().join(format!("oliviadb-server-problem-members-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-151"))).unwrap());
    let key = ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(b"k"),
        identity: Identity { tenant: "acme".into(), principal: "w".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        attrs: HashMap::new(),
        act_for: vec![],
    };
    let ap = AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap();
    let app = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![key] }, Arc::new(MemoryOnly)).with_profiles(ap).with_native_data().unwrap();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));

    // A string over its width: the field and the width.
    let (st, p) = call(a, "POST", "/v1/aggregates/Customer/C1", Some(json!({"fields": {"name": "much too long a name", "tag": "t"}}))).await;
    assert_eq!((st, &p["field"], &p["limit"]), (422, &json!("name"), &json!(8)), "{p}");
    // A field the insert lacks.
    let (st, p) = call(a, "POST", "/v1/aggregates/Customer/C1", Some(json!({"fields": {"name": "Ann"}}))).await;
    assert_eq!((st, &p["field"]), (422, &json!("tag")), "{p}");
    let (st, _) = call(a, "POST", "/v1/aggregates/Customer/C1", Some(json!({"fields": {"name": "Ann", "tag": "t"}}))).await;
    assert_eq!(st, 201);
    // An update that overflows the field it changes.
    let (st, p) = call(a, "PATCH", "/v1/aggregates/Customer/C1", Some(json!({"fields": {"tag": "far too long"}}))).await;
    assert_eq!((st, &p["field"], &p["limit"]), (422, &json!("tag"), &json!(4)), "{p}");
    // The change stream's page size.
    let (st, p) = call(a, "GET", "/v1/changes?path=Customer&limit=5000&from=start", None).await;
    assert_eq!((st, &p["limit"]), (422, &json!(1000)), "{p}");
    // A tree of more than 1000 nodes is not refused: it is cut and names the listing it cut
    // (issue 15; native_more.rs `a_tree_over_the_node_limit_is_cut_with_a_continuation_not_refused`).
    for i in 0..1001 {
        let (st, p) = call(a, "POST", "/v1/aggregates/Customer/C1/Note", Some(json!({"fields": {"text": format!("n{i}")}}))).await;
        assert_eq!(st, 201, "{p}");
    }
    let (st, p) = call(a, "GET", "/v1/aggregates/Customer/C1?tree=true", None).await;
    assert_eq!(st, 200, "{p}");
    assert_eq!(p["children"]["Note"].as_array().map(|n| n.len()), Some(1000), "{p}");
    assert!(p["next"].as_object().is_some_and(|n| n.contains_key("Customer/C1/Note")), "{p}");
    let _ = std::fs::remove_dir_all(&d);
}
