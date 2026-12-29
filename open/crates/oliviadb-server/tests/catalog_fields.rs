// SPDX-License-Identifier: Apache-2.0
//! What `GET /v1/data/catalog` says a key's profile does with each node type
//! (`spec/native-protocol.md` 5, "The data catalog"): the fields it reads (`fields`), those it
//! reads as a mask (`masked`) or not by every grant (`partial`), those it writes (`writable`),
//! the types under row rules (`rows`), and that a type no grant covers is not named.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::wire::{self, Frame, Limits, Rd, op, route};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const SCHEMA: &str = r#"schema bank version 1
aggregate Customer {
  key id: string(4)
  1 name: string(20)
  2 ssn: string(11) optional
  3 phone: string(16) optional
  4 region: string(4) optional
  child Account [no: string(4)] unique { 1 balance: decimal(12,2) 2 owner: string(20) optional }
  child Audit ordered { 1 what: text }
  child Card [pan: string(4)] unique { 1 pin: string(4) }
}
aggregate Vault { key id: string(4) 1 v: string(8) }

profile loader for service "loader" {
  insert Customer
  insert Customer/{id}/Account
  update Customer/{id}/Card/{pan} fields(pin)
}
profile teller for service "teller" {
  get Customer/{id} except Customer.ssn
  get Customer/{id}/Account/{no}
  list Customer limit 100 fields(name, region)
  list Customer/{id}/Account limit 100
  mask Customer.phone partial(4)
  update Customer/{id} fields(phone, name)
  idempotency keep 1d
}
profile regional for service "regional" {
  rows Customer where region = "eu"
  get Customer/{id}
}
profile clerk for service "clerk" {
  get Customer/{id}/Account/{no} fields(balance)
}
"#;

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

/// The catalog of a server with `SCHEMA`, as the key of each principal reads it.
async fn server(tag: &str) -> std::net::SocketAddr {
    server_of(tag, SCHEMA, &["loader", "teller", "regional", "clerk", "nobody"]).await
}

async fn server_of(tag: &str, schema: &str, principals: &[&str]) -> std::net::SocketAddr {
    listen(app(tag, schema, principals)).await
}

async fn listen(app: Arc<App>) -> std::net::SocketAddr {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(app, l, None));
    a
}

/// The application of a server with `schema` and one API key per principal, named as it.
fn app(tag: &str, schema: &str, principals: &[&str]) -> Arc<App> {
    let d = std::env::temp_dir().join(format!("oliviadb-server-catalog-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("catalog-fields"))).unwrap());
    let keys = principals.iter().map(|p| key(p, p)).collect();
    let auth = AuthConfig { jwt: None, api_keys: keys };
    let ap = AccessProfiles::new(oliviadb_schema::load(schema).unwrap(), false).unwrap();
    Arc::new(App::new(Core::new(mem), auth, Arc::new(MemoryOnly)).with_profiles(ap).with_native_data().unwrap())
}

async fn catalog(a: std::net::SocketAddr, who: &str) -> Value {
    let (st, _, c) = call(a, "GET", "/v1/data/catalog", Some(who), None).await;
    assert_eq!(st, 200, "{who}: {c}");
    c
}

/// The type `name` of the aggregate Customer.
fn node_type<'a>(c: &'a Value, name: &str) -> &'a Value {
    let aggs = c["aggregates"].as_array().unwrap();
    let agg = aggs.iter().find(|a| a["name"] == "Customer").unwrap_or_else(|| panic!("no Customer: {c}"));
    agg["types"].as_array().unwrap().iter().find(|t| t["name"] == name).unwrap_or_else(|| panic!("no type {name}: {c}"))
}

/// The names of a member, sorted: the member is a set.
fn set(t: &Value, member: &str) -> Vec<String> {
    let mut v: Vec<String> = t[member].as_array().unwrap_or_else(|| panic!("no {member}: {t}")).iter().map(|n| n.as_str().unwrap().to_string()).collect();
    v.sort();
    v
}

fn type_names(c: &Value) -> Vec<String> {
    let mut v: Vec<String> =
        c["aggregates"].as_array().unwrap().iter().flat_map(|a| a["types"].as_array().unwrap()).map(|t| t["name"].as_str().unwrap().to_string()).collect();
    v.sort();
    v
}

/// A field no reading grant shows has no name, count or place in the answer, so a client
/// cannot tell it from a field the schema does not have.
#[tokio::test]
async fn a_hidden_field_is_not_named_and_a_masked_one_is_marked() {
    let a = server("hidden").await;
    let c = catalog(a, "teller").await;
    let t = node_type(&c, "Customer");
    assert_eq!(set(t, "fields"), ["id", "name", "phone", "region"], "{c}");
    assert_eq!(set(t, "masked"), ["phone"], "{c}");
    assert!(!c.to_string().contains("ssn"), "the hidden field is named: {c}");
    let (st, _, v) = call(a, "GET", "/v1/capabilities", Some("teller"), None).await;
    assert_eq!(st, 200, "{v}");
    assert!(v["features"].as_array().unwrap().contains(&json!("catalog.fields")), "{v}");
}

/// In an answer a field the profile does not show has no member, while an optional field
/// that is absent is `null` (`spec/schema.md` 4.1): a client that knows its class can tell.
#[tokio::test]
async fn a_hidden_field_is_left_out_of_an_answer_where_an_absent_one_is_null() {
    let a = server("null").await;
    let (st, _, e) = call(a, "POST", "/v1/aggregates/Customer/C1", Some("loader"), Some(json!({"fields": {"name": "Ann"}}))).await;
    assert_eq!(st, 201, "{e}");
    for path in ["/v1/aggregates/Customer/C1", "/v1/aggregates/Customer"] {
        let (st, _, v) = call(a, "GET", path, Some("teller"), None).await;
        assert_eq!(st, 200, "{v}");
        let f = if v["nodes"].is_array() { &v["nodes"][0]["fields"] } else { &v["fields"] };
        let f = f.as_object().unwrap_or_else(|| panic!("{v}"));
        assert_eq!(f.get("region"), Some(&Value::Null), "{path}: {v}");
        assert!(!f.contains_key("ssn"), "{path}: {v}");
    }
}

/// Shown by a keyed read and left out of a listing: absent is then no certain answer.
/// The same for a node that row rules may hide.
#[tokio::test]
async fn a_field_that_some_read_leaves_out_is_partial_and_row_rules_are_told() {
    let a = server("partial").await;
    let c = catalog(a, "teller").await;
    let t = node_type(&c, "Customer");
    assert_eq!(set(t, "partial"), ["phone"], "{c}");
    assert!(t.get("rows").is_none(), "{c}");
    let acct = node_type(&c, "Account");
    assert_eq!(set(acct, "fields"), ["balance", "no", "owner"], "{c}");
    assert!(acct.get("partial").is_none() && acct.get("masked").is_none(), "{c}");
    let c = catalog(a, "regional").await;
    assert_eq!(node_type(&c, "Customer")["rows"], true, "{c}");
}

/// A profile that only writes still finds its types and the names it has to send.
#[tokio::test]
async fn a_type_that_is_only_written_is_named_with_its_writable_fields() {
    let a = server("write").await;
    let c = catalog(a, "loader").await;
    let t = node_type(&c, "Customer");
    assert!(t.get("fields").is_none(), "{c}");
    assert_eq!(set(t, "writable"), ["id", "name", "phone", "region", "ssn"], "an insert gives every field: {c}");
    let card = node_type(&c, "Card");
    assert_eq!(set(card, "writable"), ["pin"], "an update only those its grant names: {c}");
    assert!(card.get("fields").is_none(), "{c}");
    // What the profile may write, it may: the members say what the server does.
    let (st, _, e) = call(a, "POST", "/v1/aggregates/Customer/C1", Some("loader"), Some(json!({"fields": {"name": "Ann", "ssn": "1"}}))).await;
    assert_eq!(st, 201, "{e}");
    // The teller's update grant names two fields.
    let c = catalog(a, "teller").await;
    assert_eq!(set(node_type(&c, "Customer"), "writable"), ["name", "phone"], "{c}");
    assert!(node_type(&c, "Account").get("writable").is_none(), "{c}");
}

/// A type no grant covers is not named; one above a covered type is, being in its paths.
#[tokio::test]
async fn a_type_no_grant_covers_is_not_named() {
    let a = server("types").await;
    assert_eq!(type_names(&catalog(a, "loader").await), ["Account", "Card", "Customer"]);
    assert_eq!(type_names(&catalog(a, "teller").await), ["Account", "Customer"]);
    let c = catalog(a, "clerk").await;
    assert_eq!(type_names(&c), ["Account", "Customer"]);
    let parent = node_type(&c, "Customer");
    assert!(parent.get("fields").is_none() && parent.get("writable").is_none(), "{c}");
    assert_eq!(set(node_type(&c, "Account"), "fields"), ["balance", "no"], "{c}");
    assert_eq!(catalog(a, "nobody").await["aggregates"], json!([]));
}

/// The catalog says whether the profile keeps results for idempotency keys.
#[tokio::test]
async fn the_catalog_says_whether_idempotency_keys_are_kept() {
    let a = server("idem").await;
    assert_eq!(catalog(a, "teller").await["idempotency_keep"], "1d");
    assert!(catalog(a, "loader").await.get("idempotency_keep").is_none());
}

/// The `catalog` of every case of `spec/conformance/model-open.json`, which the clients use as
/// the server's answer, is what this server answers for that profile.
#[tokio::test]
async fn the_server_answers_what_the_conformance_cases_say() {
    let file = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../spec/conformance/model-open.json")).unwrap();
    let file: Value = serde_json::from_str(&file).unwrap();
    assert_eq!(file["version"], 1);
    let a = server_of("conformance", file["schema"].as_str().unwrap(), &["loader", "teller", "regional"]).await;
    let cases = file["cases"].as_array().unwrap();
    for case in cases.iter().filter(|c| c["server"] != json!(false)) {
        let name = case["name"].as_str().unwrap();
        let c = catalog(a, case["principal"].as_str().unwrap()).await;
        let t = node_type(&c, case["class"]["type"].as_str().unwrap());
        for (member, want) in case["catalog"].as_object().unwrap() {
            match (member.as_str(), want.as_array()) {
                ("absent", Some(gone)) => {
                    for m in gone {
                        assert!(t.get(m.as_str().unwrap()).is_none(), "{name}: {m} is there: {t}");
                    }
                }
                (_, Some(names)) => {
                    let mut names: Vec<&str> = names.iter().map(|n| n.as_str().unwrap()).collect();
                    names.sort();
                    assert_eq!(set(t, member), names, "{name}: {member}: {t}");
                }
                _ => assert_eq!(&t[member], want, "{name}: {member}: {t}"),
            }
        }
        for hidden in case["not_listed"].as_array().into_iter().flatten() {
            assert!(!type_names(&c).iter().any(|n| hidden == n.as_str()), "{name}: {hidden} is listed: {c}");
        }
    }
}

const ROADS: &str = r#"schema roads version 1
aggregate Customer {
  key id: string(4)
  1 name: string(20)
  2 ssn: string(11) optional
  3 region: string(4) optional
}
index customer_by_name on Customer(name) unique
profile teller for service "teller" {
  get Customer/{id} except Customer.ssn
  list Customer limit 100
  watch Customer/**
  lookup customer_by_name -> Customer
  insert Customer
}
"#;

/// A node as `teller` is given it: `region`, absent from the node, is `null`; `ssn`, which
/// the profile does not show, has no member.
#[track_caller]
fn absent_is_null_and_hidden_is_no_member(road: &str, fields: &Value) {
    let f = fields.as_object().unwrap_or_else(|| panic!("{road}: no fields: {fields}"));
    assert_eq!(f.get("name"), Some(&json!("Ann")), "{road}: {fields}");
    assert_eq!(f.get("region"), Some(&Value::Null), "{road}: {fields}");
    assert!(!f.contains_key("ssn"), "{road}: {fields}");
}

/// The same on every HTTP road a client reads a node by.
#[tokio::test]
async fn every_http_read_tells_a_hidden_field_from_an_absent_one() {
    let a = server_of("roads", ROADS, &["teller"]).await;
    let insert = json!({"ops": [{"op": "insert", "path": "Customer/C1", "fields": {"name": "Ann", "ssn": "1"}, "returning": true}]});
    let (st, _, v) = call(a, "POST", "/v1/txn", Some("teller"), Some(insert)).await;
    assert_eq!(st, 200, "{v}");
    absent_is_null_and_hidden_is_no_member("returning", &v["results"][0]["values"]);
    let ok = |road: &'static str, method: &'static str, path: &'static str, body: Option<Value>| async move {
        let (st, _, v) = call(a, method, path, Some("teller"), body).await;
        assert_eq!(st, 200, "{road}: {v}");
        v
    };
    absent_is_null_and_hidden_is_no_member("get", &ok("get", "GET", "/v1/aggregates/Customer/C1", None).await["fields"]);
    absent_is_null_and_hidden_is_no_member("tree", &ok("tree", "GET", "/v1/aggregates/Customer/C1?tree=true", None).await["fields"]);
    absent_is_null_and_hidden_is_no_member("listing", &ok("listing", "GET", "/v1/aggregates/Customer", None).await["nodes"][0]["fields"]);
    let v = ok("batchGet", "POST", "/v1/aggregates:batchGet", Some(json!({"paths": ["Customer/C1"]}))).await;
    absent_is_null_and_hidden_is_no_member("batchGet", &v["results"][0]["node"]["fields"]);
    let v = ok("find", "GET", "/v1/find/Customer?by=name&key=Ann&shape=v2", None).await;
    absent_is_null_and_hidden_is_no_member("find", &v["items"][0]["node"]["fields"]);
    let v = ok("lookup", "GET", "/v1/lookup/customer_by_name?key=Ann&shape=v2", None).await;
    absent_is_null_and_hidden_is_no_member("lookup", &v["items"][0]["node"]["fields"]);
    let v = ok("txn read", "POST", "/v1/txn", Some(json!({"ops": [{"op": "read", "path": "Customer/C1"}]}))).await;
    absent_is_null_and_hidden_is_no_member("txn read", &v["results"][0]["value"]["fields"]);
    let v = ok("changes", "GET", "/v1/changes?path=Customer/*&from=start", None).await;
    absent_is_null_and_hidden_is_no_member("changes", &v["changes"][0]["after"]);
}

/// A connection of the native protocol, authenticated with the key of one principal.
struct Native {
    s: tokio::net::TcpStream,
    buf: Vec<u8>,
    /// The `features` option of READY.
    features: String,
    stream: u32,
}

impl Native {
    async fn connect(a: std::net::SocketAddr, who: &str) -> Native {
        let mut c = Native { s: tokio::net::TcpStream::connect(a).await.unwrap(), buf: vec![], features: String::new(), stream: 1 };
        let mut b = 1u16.to_be_bytes().to_vec();
        b.extend_from_slice(&1u16.to_be_bytes());
        wire::put_map(&mut b, &Default::default());
        c.send(op::HELLO, &b).await;
        let ready = c.recv().await;
        assert_eq!(ready.op, op::READY);
        let mut r = Rd::new(&ready.body);
        r.u16().unwrap();
        r.str().unwrap();
        r.u32().unwrap();
        c.features = r.map().unwrap().remove("features").unwrap();
        let mut b = vec![];
        wire::put_lp(&mut b, b"token");
        wire::put_lp(&mut b, who.as_bytes());
        c.send(op::AUTH, &b).await;
        assert_eq!(c.recv().await.op, op::AUTH_OK);
        c
    }

    async fn send(&mut self, frame_op: u8, body: &[u8]) {
        self.s.write_all(&wire::frame(frame_op, self.stream, body)).await.unwrap();
    }

    async fn recv(&mut self) -> Frame {
        loop {
            if let Some((f, used)) = wire::parse(&self.buf, 1 << 20).unwrap() {
                self.buf.drain(..used);
                return f;
            }
            let mut tmp = [0u8; 4096];
            let n = self.s.read(&mut tmp).await.unwrap();
            assert!(n > 0, "the server closed the connection");
            self.buf.extend_from_slice(&tmp[..n]);
        }
    }

    /// One REQUEST: the status and the body of its JSON or ERROR frame.
    async fn request(&mut self, rt: u8, path: &str, params: &[(&str, &str)], body: &[u8]) -> (u16, Value) {
        let mut b = vec![rt];
        wire::put_lp(&mut b, path.as_bytes());
        wire::put_map(&mut b, &params.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect());
        wire::put_lp(&mut b, body);
        self.stream += 1;
        self.send(op::REQUEST, &b).await;
        let f = self.recv().await;
        assert!(matches!(f.op, op::JSON | op::ERROR), "frame {}", f.op);
        let mut r = Rd::new(&f.body);
        let st = r.u16().unwrap();
        (st, serde_json::from_slice(r.lp().unwrap()).unwrap())
    }
}

/// The route CATALOG (`spec/native-protocol.md` 4) is `GET /v1/data/catalog`: every profile
/// of this file, and one whose key lacks the read scope, is answered the same by both.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_native_catalog_is_what_the_http_route_answers() {
    for (tag, schema, principals) in [("native", SCHEMA, &["loader", "teller", "regional", "clerk", "nobody"][..]), ("native-roads", ROADS, &["teller"][..])] {
        let app = app(tag, schema, principals);
        let http = listen(app.clone()).await;
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let native = l.local_addr().unwrap();
        tokio::spawn(wire::serve(app, l, None, Limits::default(), false));
        for who in principals {
            let mut c = Native::connect(native, who).await;
            assert!(c.features.split(',').any(|f| f == "catalog.native"), "{}", c.features);
            let got = c.request(route::CATALOG, "", &[], b"").await;
            assert_eq!(got, (200, catalog(http, who).await), "{who}");
        }
        // The route takes no path and no body, and only the parameters of the HTTP route;
        // the connection stays after a refusal.
        let mut c = Native::connect(native, "teller").await;
        for (path, body) in [("Customer", &b""[..]), ("", &b"{}"[..])] {
            let (st, e) = c.request(route::CATALOG, path, &[], body).await;
            assert_eq!((st, &e["code"]), (400, &json!("P04")), "{e}");
        }
        let (st, e) = c.request(route::CATALOG, "", &[("verbose", "1")], b"").await;
        let (hst, _, he) = call(http, "GET", "/v1/data/catalog?verbose=1", Some("teller"), None).await;
        assert_eq!((st, &e["detail"]), (hst, &he["detail"]), "{e}");
        assert_eq!(st, 400, "{e}");
        // What a server without the route answers it (0.7.0: every route it does not know):
        // ERROR P04 on the stream, and the connection stays.
        let (st, e) = c.request(0x7f, "", &[], b"").await;
        assert_eq!((st, &e["code"]), (400, &json!("P04")), "{e}");
        assert_eq!(c.request(route::CATALOG, "", &[], b"").await.0, 200);
    }
}

/// A key without the read scope is refused the catalog by both front ends alike.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_native_catalog_needs_the_read_scope() {
    let d = std::env::temp_dir().join(format!("oliviadb-server-catalog-scope-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("catalog-fields"))).unwrap());
    let mut k = key("teller", "teller");
    k.identity.profiles = vec![Profile::Memory];
    let ap = AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap();
    let auth = AuthConfig { jwt: None, api_keys: vec![k] };
    let app = Arc::new(App::new(Core::new(mem), auth, Arc::new(MemoryOnly)).with_profiles(ap).with_native_data().unwrap());
    let http = listen(app.clone()).await;
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let native = l.local_addr().unwrap();
    tokio::spawn(wire::serve(app, l, None, Limits::default(), false));
    let (st, e) = Native::connect(native, "teller").await.request(route::CATALOG, "", &[], b"").await;
    let (hst, _, he) = call(http, "GET", "/v1/data/catalog", Some("teller"), None).await;
    assert_eq!((st, hst), (403, 403), "{e} {he}");
    assert_eq!((&e["type"], &e["detail"]), (&he["type"], &he["detail"]), "{e} {he}");
}
