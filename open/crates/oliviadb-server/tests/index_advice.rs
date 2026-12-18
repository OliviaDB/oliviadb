// SPDX-License-Identifier: Apache-2.0
//! The index advisor (`GET /v1/admin/index-advice`, docs/operations.md "Index advice"). Expected
//! values follow from the data written here: a listing with `where` examines every record of
//! the type (and the page limit is larger than the data), so `examined` is the record count and
//! `returned` the records that match; an index counts as read only by a lookup.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, Caller, sha256};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn schema(extra_index: &str) -> String {
    format!(
        r#"schema adv version 1
aggregate Customer {{
  key id: string(6)
  1 name: string(20)
  2 region: string(8)
  3 city: string(20)
  4 email: string(30)
}}
index customer_by_name on Customer(name)
index customer_by_region on Customer(region)
index customer_by_region_name on Customer(region, name)
index customer_by_email on Customer(email) unique
{extra_index}
profile svc for service "svc" {{
  get Customer/{{id}}
  insert Customer
  list Customer limit 50
  lookup customer_by_name -> Customer
}}
"#
    )
}

struct Server {
    app: Arc<App>,
    http: std::net::SocketAddr,
    writer: Caller,
}

async fn server(name: &str, extra_index: &str) -> Server {
    let d = std::env::temp_dir().join(format!("oliviadb-advice-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-5"))).unwrap());
    let key = |label: &str, profiles: Vec<Profile>| ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(label.as_bytes()),
        identity: Identity { tenant: "t".into(), principal: "svc".into(), teams: vec![], profiles },
        attrs: HashMap::new(),
        act_for: vec![],
    };
    let auth =
        AuthConfig { jwt: None, api_keys: vec![key("k-admin", vec![Profile::Read, Profile::Admin]), key("k-plain", vec![Profile::Read, Profile::Memory])] };
    let app = Arc::new(
        App::new(Core::new(mem), auth, Arc::new(MemoryOnly))
            .with_profiles(AccessProfiles::new(oliviadb_schema::load(&schema(extra_index)).unwrap(), false).unwrap())
            .with_native_data()
            .unwrap(),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(app.clone(), l, None));
    let writer = Caller {
        key_id: None,
        identity: Identity { tenant: "t".into(), principal: "svc".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        user: None,
        attrs: HashMap::new(),
        method: "api-key",
    };
    Server { app, http, writer }
}

impl Server {
    fn native(&self, m: &str, p: &str, q: &[(&str, &str)], body: Value) -> Value {
        let q: BTreeMap<String, String> = q.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
        let b = if body.is_null() { String::new() } else { body.to_string() };
        oliviadb_server::native::handle(&self.app, &self.writer, m, p, &q, b.as_bytes())
            .unwrap()
            .map(|(_, v)| v)
            .unwrap_or_else(|e| panic!("{m} {p}: {} {}", e.status, e.detail))
    }

    /// 20 customers: region R0..R3 by id, city Paris for every fourth, one name each.
    fn load(&self) {
        for i in 0..20 {
            self.native(
                "POST",
                &format!("/v1/aggregates/Customer/C{i:05}"),
                &[],
                json!({"fields": {"name": format!("N{i}"), "region": format!("R{}", i % 4), "city": if i % 4 == 0 { "Paris" } else { "Rome" }, "email": format!("e{i}@x")}}),
            );
        }
    }

    fn list_where(&self, w: &str) -> Value {
        self.native("GET", "/v1/aggregates/Customer", &[("where", w), ("limit", "50")], Value::Null)
    }

    async fn advice(&self, qs: &str, key: &str) -> (u16, Value) {
        let mut s = tokio::net::TcpStream::connect(self.http).await.unwrap();
        s.write_all(format!("GET /v1/admin/index-advice{qs} HTTP/1.1\r\nhost: t\r\nconnection: close\r\nauthorization: Token {key}\r\n\r\n").as_bytes())
            .await
            .unwrap();
        let mut out = vec![];
        s.read_to_end(&mut out).await.unwrap();
        let text = String::from_utf8_lossy(&out).into_owned();
        let (head, rest) = text.split_once("\r\n\r\n").unwrap();
        let mut body = String::new();
        let mut r = rest;
        if head.to_ascii_lowercase().contains("transfer-encoding: chunked") {
            while let Some((n, tail)) = r.split_once("\r\n") {
                let n = usize::from_str_radix(n.trim(), 16).unwrap_or(0);
                if n == 0 {
                    break;
                }
                body.push_str(&tail[..n]);
                r = &tail[n + 2..];
            }
        } else {
            body = rest.to_string();
        }
        (head.split(' ').nth(1).unwrap().parse().unwrap(), serde_json::from_str(&body).unwrap_or(Value::Null))
    }
}

fn names(v: &Value, key: &str, field: &str) -> Vec<String> {
    let mut n: Vec<String> = v[key].as_array().unwrap().iter().map(|r| r[field].as_str().unwrap().to_string()).collect();
    n.sort();
    n
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn advice_names_the_missing_the_unused_and_the_redundant_index() {
    let s = server("shapes", "").await;
    s.load();
    assert_eq!(s.advice("", "k-plain").await.0, 403);
    assert_eq!(s.advice("?x=1", "k-admin").await.0, 400);
    assert_eq!(s.advice("?min_examined=a", "k-admin").await.0, 400);
    // Nothing read yet: no shape, every non-unique index unused, and the one that
    // another begins with is redundant. A unique index is a constraint and is never reported unused.
    let (st, v) = s.advice("", "k-admin").await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["missing"].as_array().unwrap().len(), 0);
    assert_eq!(names(&v, "unused", "index"), ["customer_by_name", "customer_by_region", "customer_by_region_name"], "{v}");
    assert_eq!(names(&v, "redundant", "index"), ["customer_by_region"], "{v}");
    assert_eq!(v["redundant"][0]["covered_by"], "customer_by_region_name");
    // Three listings that test the city (5 of the 20 customers are in Paris), one on the name.
    for _ in 0..3 {
        let r = s.list_where(r#"{"city":"Paris"}"#);
        assert_eq!(r["nodes"].as_array().unwrap().len(), 5);
    }
    s.list_where(r#"{"name":"N3"}"#);
    let (_, v) = s.advice("?min_examined=1", "k-admin").await;
    let missing = v["missing"].as_array().unwrap();
    assert_eq!(missing.len(), 2, "{v}");
    // Most wasted work first: 3 calls x (20 examined - 5 returned) = 45, against 19.
    assert_eq!(missing[0]["suggestion"], "index customer_by_city on Customer(city)", "{v}");
    assert_eq!(
        (missing[0]["calls"].as_u64(), missing[0]["examined"].as_u64(), missing[0]["returned"].as_u64(), missing[0]["wasted"].as_u64()),
        (Some(3), Some(60), Some(15), Some(45))
    );
    assert_eq!(missing[0]["action"], "create_index");
    // The name has an index: the advice is to ask it with a lookup.
    assert_eq!((missing[1]["action"].as_str(), missing[1]["index"].as_str()), (Some("use_lookup"), Some("customer_by_name")), "{v}");
    // The default threshold (100 records examined) hides both: 60 and 20.
    let (_, v) = s.advice("", "k-admin").await;
    assert_eq!(v["missing"].as_array().unwrap().len(), 0, "{v}");
    // A lookup reads the index: it is no longer unused.
    s.native("GET", "/v1/lookup/customer_by_name", &[("key", "N3")], Value::Null);
    let (_, v) = s.advice("", "k-admin").await;
    assert_eq!(names(&v, "unused", "index"), ["customer_by_region", "customer_by_region_name"], "{v}");
    // No value is kept: the report holds field names only.
    assert!(!v.to_string().contains("Paris") && !v.to_string().contains("N3"), "{v}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_suggested_index_line_is_valid_and_turns_the_advice_into_a_lookup() {
    let s = server("before", "").await;
    s.load();
    s.list_where(r#"{"city":"Paris"}"#);
    let (_, v) = s.advice("?min_examined=1", "k-admin").await;
    let line = v["missing"][0]["suggestion"].as_str().unwrap().to_string();
    assert_eq!(v["missing"][0]["action"], "create_index");
    // The schema with the suggested line loads (the line is the schema language's), and the same
    // read is now advised as a lookup on that index.
    let s = server("after", &line).await;
    s.load();
    s.list_where(r#"{"city":"Paris"}"#);
    let (_, v) = s.advice("?min_examined=1", "k-admin").await;
    assert_eq!((v["missing"][0]["action"].as_str(), v["missing"][0]["index"].as_str()), (Some("use_lookup"), Some("customer_by_city")), "{v}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_shape_table_is_bounded() {
    let u = oliviadb_server::indexadvice::MAX_SHAPES;
    assert!(u >= 16);
    let s = server("bounded", "").await;
    s.load();
    // One shape for any number of calls and values.
    for i in 0..30 {
        s.list_where(&format!(r#"{{"city":"C{i}"}}"#));
    }
    let (_, v) = s.advice("?min_examined=1", "k-admin").await;
    assert_eq!((v["shapes_tracked"].as_u64(), v["shapes_dropped"].as_u64()), (Some(1), Some(0)), "{v}");
    assert_eq!(v["missing"][0]["calls"], 30);
}
