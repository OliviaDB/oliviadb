// SPDX-License-Identifier: Apache-2.0
//! The web console on a server of native aggregates (issue 138): its first request, the catalog
//! (`GET /v1/data/catalog`), answered 404 `unknown path CATALOG` because the server has no
//! operational (DL/I or agent) data. The catalog now lists the aggregates the key's profile
//! reads, the listing and the node the console then shows are the native routes' answers, an
//! unknown path under `/console/` is 404, and API answers carry `x-content-type-options`.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const SCHEMA: &str = r#"schema shop version 1
aggregate Customer { key id: string(4)  1 name: string(20)  child Note ordered { 1 text: text } }
aggregate Secret { key id: string(4)  1 v: string(8) }
profile loader for service "loader" {
  insert Customer
  insert Customer/{id}/Note
}
profile reader for service "reader" {
  get Customer/{id}/**
  list Customer limit 100
  list Customer/{id}/Note
}
"#;

/// A key of `principal` with only the write scope.
fn write_only(k: &str, principal: &str) -> ApiKey {
    let mut key = key(k, principal);
    key.identity.profiles = vec![Profile::Memory];
    key
}

fn key(k: &str, principal: &str) -> ApiKey {
    ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(k.as_bytes()),
        identity: Identity { tenant: "acme".into(), principal: principal.into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        attrs: HashMap::new(),
        act_for: vec![],
    }
}

async fn call(a: std::net::SocketAddr, method: &str, path: &str, k: Option<&str>, body: Option<Value>) -> (u16, String, Value) {
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    let b = body.map(|v| v.to_string()).unwrap_or_default();
    let auth = k.map(|k| format!("authorization: Token {k}\r\n")).unwrap_or_default();
    let r = format!(
        "{method} {path} HTTP/1.1\r\nhost: test\r\nconnection: close\r\n{auth}content-type: application/json\r\ncontent-length: {}\r\n\r\n{b}",
        b.len()
    );
    s.write_all(r.as_bytes()).await.unwrap();
    let mut out = vec![];
    s.read_to_end(&mut out).await.unwrap();
    let text = String::from_utf8_lossy(&out).into_owned();
    let (head, rest) = text.split_once("\r\n\r\n").unwrap();
    let status: u16 = head.split(' ').nth(1).unwrap().parse().unwrap();
    (status, head.to_ascii_lowercase(), serde_json::from_str(rest).unwrap_or(Value::String(rest.to_string())))
}

#[tokio::test]
async fn the_catalog_lists_the_aggregates_the_profile_reads() {
    let d = std::env::temp_dir().join(format!("oliviadb-server-console-native-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-138"))).unwrap());
    let auth = AuthConfig { jwt: None, api_keys: vec![key("k-loader", "loader"), key("k-reader", "reader"), write_only("k-wo", "reader")] };
    let ap = AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap();
    let app = App::new(Core::new(mem), auth, Arc::new(MemoryOnly)).with_profiles(ap).with_native_data().unwrap();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));

    let (st, _, _) = call(a, "POST", "/v1/aggregates/Customer/C1", Some("k-loader"), Some(json!({"fields": {"name": "Ann"}}))).await;
    assert_eq!(st, 201);
    let (st, _, _) = call(a, "POST", "/v1/aggregates/Customer/C1/Note", Some("k-loader"), Some(json!({"fields": {"text": "hello"}}))).await;
    assert_eq!(st, 201);

    // A parameter the route does not take is refused by name (issue 173).
    for path in ["/v1/data/catalog?verbose=1", "/v1/path?p=Customer&q=1", "/v1/dli/X?limt=1", "/v1/admin/stats?x=1"] {
        let (st, _, e) = call(a, "GET", path, Some("k-reader"), None).await;
        let param = path.split(['?', '&']).next_back().unwrap().split('=').next().unwrap();
        assert_eq!(st, 400, "{path}: {e}");
        assert!(e["detail"].as_str().is_some_and(|d| d.contains("unknown query parameter") && d.contains(param)), "{path}: {e}");
    }
    // The catalog: not an error; Customer is listed with its types, Secret (no grant) is not.
    let (st, head, c) = call(a, "GET", "/v1/data/catalog", Some("k-reader"), None).await;
    assert_eq!(st, 200, "{c}");
    assert!(head.contains("x-content-type-options: nosniff"), "{head}");
    let aggs = c["aggregates"].as_array().unwrap();
    assert_eq!(aggs.len(), 1, "{c}");
    assert_eq!(aggs[0]["name"], "Customer");
    let types = aggs[0]["types"].as_array().unwrap();
    assert_eq!((types[0]["name"].clone(), types[0]["parent"].clone()), (json!("Customer"), json!(null)));
    assert_eq!((types[1]["name"].clone(), types[1]["parent"].clone()), (json!("Note"), json!("Customer")));
    // The schema served and each type's current layout id (#135: a client checks them at startup);
    // the id is one `GET /v1/layouts/{id}` knows.
    assert_eq!(c["schema"]["version"], 1, "{c}");
    assert!(c["schema"]["name"].as_str().is_some_and(|n| !n.is_empty()), "{c}");
    let lid = types[0]["layout"].as_str().unwrap();
    assert!(lid.starts_with("sha256:") && lid.len() == 7 + 64, "{c}");
    let (st, _, lay) = call(a, "GET", &format!("/v1/layouts/{lid}"), Some("k-reader"), None).await;
    assert_eq!(st, 200, "{lay}");
    assert_eq!(lay["node_type"], "Customer", "{lay}");
    assert_eq!(c["collections"], json!([]));
    // A key that only writes is told the types it writes, and no field it reads.
    let (st, _, c) = call(a, "GET", "/v1/data/catalog", Some("k-loader"), None).await;
    assert_eq!(st, 200, "{c}");
    assert_eq!(c["aggregates"][0]["name"], "Customer", "{c}");
    assert!(c["aggregates"][0]["types"].as_array().unwrap().iter().all(|t| t.get("fields").is_none()), "{c}");

    // The catalog is a read: a key without the read scope gets no type names or layout ids.
    let (st, _, c) = call(a, "GET", "/v1/data/catalog", Some("k-wo"), None).await;
    assert_eq!(st, 403, "{c}");

    // What the console then reads: the root listing, a node, and a child listing of it (the child types are the catalog's).
    let (st, _, l) = call(a, "GET", "/v1/aggregates/Customer?limit=50", Some("k-reader"), None).await;
    assert_eq!(st, 200, "{l}");
    assert_eq!(l["nodes"][0]["path"], "Customer/C1");
    let (st, _, n) = call(a, "GET", "/v1/aggregates/Customer/C1?limit=50", Some("k-reader"), None).await;
    assert_eq!(st, 200, "{n}");
    assert_eq!(n["fields"]["name"], "Ann");
    assert_eq!(n["type"], "Customer");
    let (st, _, notes) = call(a, "GET", "/v1/aggregates/Customer/C1/Note?limit=50", Some("k-reader"), None).await;
    assert_eq!(st, 200, "{notes}");
    assert_eq!(notes["nodes"][0]["fields"]["text"], "hello");

    // The console's own files: HEAD as GET, another path under it not found, neither needs a key.
    assert_eq!(call(a, "HEAD", "/console", None, None).await.0, 200);
    assert_eq!(call(a, "GET", "/console/nothing", None, None).await.0, 404);
    assert_eq!(call(a, "HEAD", "/console/nothing", None, None).await.0, 404);
    let _ = std::fs::remove_dir_all(&d);
}

#[tokio::test]
async fn a_refusal_of_a_change_stream_path_writes_a_wildcard_once_encoded_at_most() {
    // Issue 130: `/v1/changes` refusals printed the wildcard `**` as `Customer/Customer=%252A%252A`.
    let d = std::env::temp_dir().join(format!("oliviadb-server-changes-path-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-130"))).unwrap());
    let auth = AuthConfig { jwt: None, api_keys: vec![key("k-reader", "reader")] };
    let ap = AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap();
    let app = App::new(Core::new(mem), auth, Arc::new(MemoryOnly)).with_profiles(ap).with_native_data().unwrap();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));
    // `**` is a grant pattern, not a request selector: a change stream path with it is 422 before the
    // grant is looked at (docs/network-api.md, change streams); the refusal names the path as sent.
    let (st, _, v) = call(a, "GET", "/v1/changes?path=Customer/**&from=start", Some("k-reader"), None).await;
    assert_eq!(st, 422, "{v}");
    let detail = v["detail"].as_str().unwrap();
    assert!(detail.contains("\"Customer/**\"") && !detail.contains('%'), "{detail}");
    for (p, shown) in [("Customer/C1", "Customer/C1"), ("Customer/C1/Note/*", "Customer/C1/Note/*")] {
        let (st, _, v) = call(a, "GET", &format!("/v1/changes?path={p}&from=start"), Some("k-reader"), None).await;
        assert_eq!(st, 403, "{v}");
        let detail = v["detail"].as_str().unwrap();
        assert!(detail.ends_with(&format!("does not grant watch {shown}")), "{detail}");
        assert!(!detail.contains('%') && !detail.contains('='), "{detail}");
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// The catalog needs the read scope, and leaves out a rule that names a field the profile does
/// not show, saying that it did; a caller with the admin scope is given every rule.
#[tokio::test]
async fn the_catalog_needs_the_read_scope_and_names_no_hidden_field_in_a_rule() {
    const SCHEMA: &str = r#"schema r version 1
aggregate Customer {
  key id: string(4)
  1 name: string(20)
  2 salary: decimal(9,2)
  check pay: salary >= 0
  check named: name != ""
}
profile reader for service "reader" {
  get Customer/{id} except Customer.salary
}
"#;
    let d = std::env::temp_dir().join(format!("oliviadb-server-catalog-rules-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-2fh3"))).unwrap());
    let with = |k: &str, profiles: Vec<Profile>| {
        let mut x = key(k, "reader");
        x.identity.profiles = profiles;
        x
    };
    let keys = vec![with("k-read", vec![Profile::Read]), with("k-write", vec![Profile::Memory]), with("k-admin", vec![Profile::Read, Profile::Admin])];
    let auth = AuthConfig { jwt: None, api_keys: keys };
    let ap = AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap();
    let app = App::new(Core::new(mem), auth, Arc::new(MemoryOnly)).with_profiles(ap).with_native_data().unwrap();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));

    let (st, _, v) = call(a, "GET", "/v1/data/catalog", Some("k-write"), None).await;
    assert_eq!(st, 403, "{v}");
    assert!(!v.to_string().contains("Customer"), "{v}");
    let (st, _, v) = call(a, "GET", "/v1/data/catalog", Some("k-read"), None).await;
    assert_eq!(st, 200, "{v}");
    let ty = &v["aggregates"][0]["types"][0];
    assert_eq!(ty["rules_omitted"], true, "{v}");
    assert_eq!(ty["checks"].as_array().unwrap().iter().map(|c| c["name"].clone()).collect::<Vec<_>>(), [json!("named")], "{v}");
    assert!(!v.to_string().contains("salary"), "{v}");
    let (st, _, v) = call(a, "GET", "/v1/data/catalog", Some("k-admin"), None).await;
    assert_eq!(st, 200, "{v}");
    let ty = &v["aggregates"][0]["types"][0];
    assert_eq!(ty["checks"].as_array().unwrap().len(), 2, "{v}");
    assert!(ty.get("rules_omitted").is_none(), "{v}");
    let _ = std::fs::remove_dir_all(&d);
}
