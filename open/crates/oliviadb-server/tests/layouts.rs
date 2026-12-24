// SPDX-License-Identifier: Apache-2.0
//! The layout registries, read only (spec/schema.md 4.2, docs/layouts.md): `GET
//! /v1/admin/layouts` lists the layouts of the native aggregates and of the served DL/I
//! databases with their sources; `GET /v1/admin/layouts/{id}` gives one with its source
//! texts. Expected values come from the requests made here: the layout id a node answer
//! names (docs/network-api.md, "Native aggregates"), the schema text the server was
//! configured with, the copybook text registered below, and SHA-256 (FIPS 180-4) of those
//! texts; never from an earlier answer of the listing.

use oliviadb_core::Options;
use oliviadb_core::layout::text_digest;
use oliviadb_core::vfs::OsVfs;
use oliviadb_dli::{Runtime, System};
use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, Caller, sha256};
use oliviadb_server::dli::{Dli, DliConfig};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const SCHEMA: &str = r#"schema shop version 3
aggregate Customer {
  key id: string(8)
  1 name: string(20)
  child Order [no: int32] unique {
    1 total: decimal(9,2)
  }
}
profile admin for service "svc-admin" {
  get Customer/{id}/**
  insert Customer
  insert Customer/{id}/Order
}
"#;

fn key(k: &str, profiles: Vec<Profile>) -> ApiKey {
    ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(k.as_bytes()),
        identity: Identity { tenant: "acme".into(), principal: "svc-admin".into(), teams: vec![], profiles },
        attrs: Default::default(),
        act_for: vec![],
    }
}

async fn start(name: &str) -> std::net::SocketAddr {
    let d = std::env::temp_dir().join(format!("oliviadb-server-layouts-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-9"))).unwrap());
    let auth = AuthConfig {
        jwt: None,
        api_keys: vec![key("k-admin", vec![Profile::Read, Profile::Memory, Profile::Admin]), key("k-writer", vec![Profile::Read, Profile::Memory])],
    };
    let app = App::new(Core::new(mem), auth, Arc::new(MemoryOnly))
        .with_profiles(AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap())
        .with_native_data()
        .unwrap();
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

/// Native aggregates: a layout is registered by the first write that uses it, with the
/// aggregate's declaration as its source text; the listing names it with the id the node
/// answer gives, and the text read back is the declaration (it loads as a schema whose one
/// aggregate is the configured one).
#[tokio::test(flavor = "multi_thread")]
async fn native_layouts_with_their_schema_text() {
    let a = start("native").await;
    let (st, v) = call(a, "GET", "/v1/admin/layouts", "k-admin", None).await;
    assert_eq!((st, &v), (200, &json!({"layouts": []})), "nothing written, nothing registered");
    let (st, v) = call(a, "POST", "/v1/aggregates/Customer/C1", "k-admin", Some(json!({"fields": {"name": "Ada"}}))).await;
    assert_eq!(st, 201, "{v}");
    let (st, node) = call(a, "GET", "/v1/aggregates/Customer/C1", "k-admin", None).await;
    assert_eq!(st, 200, "{node}");
    let id = node["layout"].as_str().unwrap().to_string();

    let (st, v) = call(a, "GET", "/v1/admin/layouts", "k-admin", None).await;
    assert_eq!(st, 200, "{v}");
    let ls = v["layouts"].as_array().unwrap();
    assert_eq!(ls.len(), 1, "only the type written: {v}");
    assert_eq!(ls[0]["id"], json!(id));
    assert_eq!(ls[0]["node_type"], json!("Customer"));
    assert_eq!(ls[0]["registry"], json!({"kind": "native"}));
    assert_eq!(ls[0]["number"], json!(1));
    let src = &ls[0]["sources"][0];
    assert_eq!(src["kind"], json!("dsl"));
    assert!(src.get("text").is_none(), "the listing names texts by digest");

    let (st, one) = call(a, "GET", &format!("/v1/admin/layouts/{id}"), "k-admin", None).await;
    assert_eq!(st, 200, "{one}");
    assert_eq!(one["layout"]["node_type"], json!("Customer"));
    let text = one["sources"][0]["text"].as_str().unwrap();
    assert_eq!(one["sources"][0]["digest"], json!(text_digest(text)));
    let back = oliviadb_schema::load(text).unwrap();
    let configured = oliviadb_schema::load(SCHEMA).unwrap();
    assert_eq!(back.aggregates.len(), 1);
    assert_eq!(back.aggregates[0].name, "Customer");
    assert_eq!((back.name.as_str(), back.version), ("shop", 3));
    assert_eq!(back.aggregates[0].root.fields, configured.aggregates[0].root.fields);
    assert!(back.profiles.is_empty(), "profiles are not a layout's source");

    // Read only, under the admin profile; unknown ids are not found.
    let (st, _) = call(a, "GET", "/v1/admin/layouts", "k-writer", None).await;
    assert_eq!(st, 403);
    let (st, _) = call(a, "POST", "/v1/admin/layouts", "k-admin", Some(json!({}))).await;
    assert_eq!(st, 405);
    let (st, _) = call(a, "GET", &format!("/v1/admin/layouts/sha256:{}", "0".repeat(64)), "k-admin", None).await;
    assert_eq!(st, 404);
    let (st, _) = call(a, "GET", "/v1/admin/layouts/nonsense", "k-admin", None).await;
    assert_eq!(st, 404);
}

const DBD: &str = "         DBD   NAME=CUSTDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=CUST,PARENT=0,BYTES=10
         FIELD NAME=(CNO,SEQ,U),BYTES=4,START=1,TYPE=C
         DBDGEN
         FINISH
         END
";

/// A copybook written for this test.
const CUSTREC: &str = "       01 CUST-REC.\n           05 CNO    PIC X(4).\n           05 CNAME  PIC X(6).\n";

const LAYOUT: &str = "{\"fields\":[{\"encoding\":\"char(37)\",\"length\":4,\"name\":\"CNO\",\"number\":1,\"offset\":0},\
{\"encoding\":\"char(37)\",\"length\":6,\"name\":\"CNAME\",\"number\":2,\"offset\":4}],\
\"ims\":{\"dbd\":\"CUSTDB\"},\"length\":10,\"node_type\":\"CUST\",\"variants\":[]}";

/// DL/I databases: a layout registered with its copybook's text (as the semantic catalog
/// and the client libraries register) is listed with the DL/I registry it is in, and read
/// back with the text as registered.
#[test]
fn dli_layouts_with_their_copybook_text() {
    let d = std::env::temp_dir().join(format!("oliviadb-server-layouts-dli-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let lib = d.join("library");
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::write(lib.join("CUSTDB.dbd"), DBD).unwrap();
    let with_text =
        LAYOUT.replacen("\"length\":10", &format!("\"length\":10,\"source\":{}", json!({"kind": "copybook", "name": "CUSTREC", "text": CUSTREC})), 1);
    let id = {
        let mut sys = System::open(OsVfs::arc(), d.join("system").to_str().unwrap(), Options::default()).unwrap();
        sys.load_library(&lib).unwrap();
        sys.register_layout("CUSTDB", &with_text).unwrap().id()
    };
    let cfg = DliConfig {
        store: d.join("system"),
        store_name: "system".into(),
        library: lib,
        databases: vec![],
        runtime: Runtime::EBCDIC,
        tenant_views: vec![],
        views: vec![],
        randomizers: vec![],
        mapping: None,
        programs: None,
    };
    let mem = Arc::new(Memory::open(Config::new(d.join("mem"), oliviadb_testkit::key("master-9"))).unwrap());
    let mut app = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly));
    app.dli = Some(Arc::new(Dli::open(&cfg).unwrap()));
    let admin = Caller {
        key_id: None,
        identity: Identity { tenant: "t".into(), principal: "ops".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Admin] },
        user: None,
        attrs: Default::default(),
        method: "api-key",
    };
    let get = |path: &str| oliviadb_server::layouts::handle(&app, &admin, "GET", path).unwrap().map_err(|p| (p.status, p.detail));
    let (st, v) = get("/v1/admin/layouts").unwrap();
    assert_eq!(st, 200);
    assert_eq!(
        v["layouts"],
        json!([{"registry": {"kind": "dli", "store": 0}, "number": 1, "id": id, "node_type": "CUST", "dbd": "CUSTDB", "length": 10,
            "sources": [{"kind": "copybook", "name": "CUSTREC", "digest": text_digest(CUSTREC)}]}])
    );
    let (_, one) = get(&format!("/v1/admin/layouts/{id}")).unwrap();
    assert_eq!(one["sources"], json!([{"kind": "copybook", "name": "CUSTREC", "digest": text_digest(CUSTREC), "text": CUSTREC}]));
    assert_eq!(one["layout"], serde_json::from_str::<Value>(LAYOUT).unwrap());
    assert_eq!(one["registries"], json!([{"registry": {"kind": "dli", "store": 0}, "number": 1}]));
    // Without the admin profile: refused.
    let mut reader = admin.clone();
    reader.identity.profiles = vec![Profile::Read];
    let r = oliviadb_server::layouts::handle(&app, &reader, "GET", "/v1/admin/layouts").unwrap();
    assert_eq!(r.err().map(|p| p.status), Some(403));
}
