// SPDX-License-Identifier: Apache-2.0
//! Optional fields (`spec/schema.md` 3, 4.1; issue 148): a field that may have no value, shown
//! as `null` by HTTP JSON and MCP, as `null` by the native protocol's rows (descriptor
//! `presence`), and as SQL NULL by the projection. Expected answers follow from the rules of the
//! specification and from PostgreSQL's: `IS NULL` is true only for NULL, an empty string is not
//! NULL, and "By default, null values sort as if larger than any non-null value; that is,
//! NULLS FIRST is the default for DESC order, and NULLS LAST otherwise" (PostgreSQL 16, "Sorting
//! Rows", https://www.postgresql.org/docs/16/queries-order.html).

use http_body_util::BodyExt;
use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, Caller, sha256};
use oliviadb_server::sql::{NativeProvider, SqlUser};
use oliviadb_server::wire::{self, Limits, op, route};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use oliviadb_sql::data::Provider;
use oliviadb_sql::exec::{Limits as SqlLimits, Session};
use oliviadb_sql::wire::Verifier;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const SCHEMA: &str = r#"schema shop version 1
aggregate Customer {
  key id: string(4)
  1 name: string(20)
  2 phone: string(12) optional
  3 note: text optional
  4 credit: int32 optional
  5 since: date optional
  6 tier: enum { gold = "G", basic = "B" } optional
  7 tag: string(6)
}
profile svc for service "svc" {
  get Customer/{id}/**
  list Customer limit 100
  insert Customer
  update Customer/{id}
}
profile lite for service "lite" {
  get Customer/{id} fields(name, phone)
  list Customer limit 100 fields(name, phone)
}
"#;

fn app(name: &str) -> Arc<App> {
    let d = std::env::temp_dir().join(format!("oliviadb-server-optional-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    app_at(&d, SCHEMA)
}

/// The application over the data in `d` under `schema` (opened again after a deploy).
fn app_at(d: &std::path::Path, schema: &str) -> Arc<App> {
    let mem = Arc::new(Memory::open(Config::new(d, oliviadb_testkit::key("master-opt"))).unwrap());
    let key = |label: &str, principal: &str| ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(label.as_bytes()),
        identity: Identity { tenant: "t".into(), principal: principal.into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        attrs: HashMap::new(),
        act_for: vec![],
    };
    let auth = AuthConfig { jwt: None, api_keys: vec![key("k-svc", "svc"), key("k-lite", "lite")] };
    Arc::new(
        App::new(Core::new(mem), auth, Arc::new(MemoryOnly))
            .with_profiles(AccessProfiles::new(oliviadb_schema::load(schema).unwrap(), false).unwrap())
            .with_native_data()
            .unwrap(),
    )
}

fn caller(principal: &str) -> Caller {
    Caller {
        key_id: None,
        identity: Identity { tenant: "t".into(), principal: principal.into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        user: None,
        attrs: HashMap::new(),
        method: "api-key",
    }
}

fn call(app: &App, method: &str, path: &str, body: Value) -> Result<(u16, Value), (u16, String)> {
    let b = if body.is_null() { String::new() } else { body.to_string() };
    oliviadb_server::native::handle(app, &caller("svc"), method, path, &BTreeMap::new(), b.as_bytes()).unwrap().map_err(|e| (e.status, e.detail.clone()))
}

fn post(app: &App, id: &str, fields: Value) {
    call(app, "POST", &format!("/v1/aggregates/Customer/{id}"), json!({ "fields": fields })).unwrap_or_else(|e| panic!("{id}: {e:?}"));
}

fn load(app: &App) {
    post(app, "C1", json!({"name": "Ann", "phone": "555", "note": "n1", "credit": 10, "since": "2020-01-02", "tier": "gold", "tag": "a"}));
    post(app, "C2", json!({"name": "Bob", "phone": "", "note": "", "credit": 0, "tag": "b"}));
    post(app, "C3", json!({"name": "Cy", "tag": "c"}));
    post(app, "C4", json!({"name": "Di", "phone": null, "credit": 5, "tag": "d"}));
    post(app, "C5", json!({"name": "Ed", "phone": "777", "tag": "e"}));
}

fn fields_of(app: &App, id: &str) -> Value {
    call(app, "GET", &format!("/v1/aggregates/Customer/{id}"), Value::Null).unwrap().1["fields"].clone()
}

#[test]
fn http_json_shows_null_and_writes_clear_it() {
    let app = app("http");
    load(&app);
    // Absent is null; the empty string and zero are values.
    assert_eq!(fields_of(&app, "C3"), json!({"name": "Cy", "phone": null, "note": null, "credit": null, "since": null, "tier": null, "tag": "c"}));
    let c2 = fields_of(&app, "C2");
    assert_eq!((&c2["phone"], &c2["note"], &c2["credit"]), (&json!(""), &json!(""), &json!(0)));
    // An update that does not name a field keeps it; null clears it.
    call(&app, "PATCH", "/v1/aggregates/Customer/C1", json!({"fields": {"name": "Anna"}})).unwrap();
    assert_eq!(fields_of(&app, "C1")["phone"], "555");
    call(&app, "PATCH", "/v1/aggregates/Customer/C1", json!({"fields": {"phone": null, "note": null, "tier": null}})).unwrap();
    let c1 = fields_of(&app, "C1");
    assert_eq!((&c1["phone"], &c1["note"], &c1["tier"], &c1["credit"]), (&Value::Null, &Value::Null, &Value::Null, &json!(10)));
    // A required field refuses null; a value that does not fit is refused as before.
    let e = call(&app, "PATCH", "/v1/aggregates/Customer/C1", json!({"fields": {"tag": null}})).unwrap_err();
    assert!(e.0 == 422 && e.1.contains("required"), "{e:?}");
    // A precondition: null holds for an absent field only, `ne null` for a present one.
    let txn = |cond: Value| call(&app, "POST", "/v1/txn", json!({"ops": [{"op": "check", "path": "Customer/C3", "where": cond}]}));
    txn(json!({"phone": null})).unwrap();
    assert_eq!(txn(json!({"phone": {"ne": null}})).unwrap_err().0, 412);
    assert_eq!(txn(json!({"phone": ""})).unwrap_err().0, 412);
    // A listing filter.
    let list = |w: &str| -> Vec<String> {
        let q: BTreeMap<String, String> = [("where".to_string(), w.to_string())].into();
        let v = oliviadb_server::native::handle(&app, &caller("svc"), "GET", "/v1/aggregates/Customer", &q, &[]).unwrap().unwrap().1;
        v["nodes"].as_array().unwrap().iter().map(|n| n["key"]["id"].as_str().unwrap().to_string()).collect()
    };
    assert_eq!(list(r#"{"phone": null}"#), ["C1", "C3", "C4"]);
    assert_eq!(list(r#"{"phone": {"ne": null}}"#), ["C2", "C5"]);
    assert_eq!(list(r#"{"credit": {"gt": 3}}"#), ["C1", "C4"]);
}

fn session(app: &Arc<App>) -> Session {
    let mut users = HashMap::new();
    users.insert(
        "u".to_string(),
        SqlUser {
            verifier: Verifier::from_password("x", b"0123456789abcdef", 4096),
            tenant: "t".into(),
            principal: "svc".into(),
            attrs: HashMap::new(),
            limits: SqlLimits { scan_rows: None, timeout_ms: Some(10_000) },
            profile: true,
        },
    );
    let p = NativeProvider { app: app.clone(), users };
    let (limits, (tables, data)) = (p.user("u").unwrap().1, p.open("u", [0; 32], None).unwrap());
    Session::with_data(tables, data, limits)
}

fn col(s: &mut Session, q: &str) -> Vec<String> {
    oliviadb_sql::server::text_rows(&s.query(q).unwrap_or_else(|e| panic!("{q}: {e}")))
        .into_iter()
        .map(|r| r[0].clone().unwrap_or_else(|| "NULL".into()))
        .collect()
}

#[test]
fn sql_is_null_finds_absent_values_issue_148() {
    let app = app("sql");
    load(&app);
    let mut s = session(&app);
    // The issue's case: `phone IS NULL` finds the customers without a phone (two), not the one
    // whose phone is the empty string.
    assert_eq!(col(&mut s, "SELECT id FROM customer.customer WHERE phone IS NULL ORDER BY id"), ["C3", "C4"]);
    assert_eq!(col(&mut s, "SELECT id FROM customer.customer WHERE phone = '' ORDER BY id"), ["C2"]);
    assert_eq!(col(&mut s, "SELECT id FROM customer.customer WHERE phone IS NOT NULL ORDER BY id"), ["C1", "C2", "C5"]);
    // NULL is neither equal nor unequal to a value (PostgreSQL, "Comparison Functions and Operators").
    assert_eq!(col(&mut s, "SELECT id FROM customer.customer WHERE phone <> '555' ORDER BY id"), ["C2", "C5"]);
    assert_eq!(col(&mut s, "SELECT coalesce(phone, '-') FROM customer.customer ORDER BY id"), ["555", "", "-", "-", "777"]);
    assert_eq!(col(&mut s, "SELECT count(phone) FROM customer.customer"), ["3"]);
    // The enum shows the stored code, or NULL.
    assert_eq!(col(&mut s, "SELECT tier FROM customer.customer ORDER BY id"), ["G", "NULL", "NULL", "NULL", "NULL"]);
    // Ordering: NULLs last ascending, first descending, unless the query says.
    assert_eq!(col(&mut s, "SELECT id FROM customer.customer ORDER BY credit, id"), ["C2", "C4", "C1", "C3", "C5"]);
    assert_eq!(col(&mut s, "SELECT id FROM customer.customer ORDER BY credit DESC, id"), ["C3", "C5", "C1", "C4", "C2"]);
    assert_eq!(col(&mut s, "SELECT id FROM customer.customer ORDER BY credit NULLS FIRST, id"), ["C3", "C5", "C2", "C4", "C1"]);
    assert_eq!(col(&mut s, "SELECT id FROM customer.customer ORDER BY credit DESC NULLS LAST, id"), ["C1", "C4", "C2", "C3", "C5"]);
    // Describe: required fields and keys are NOT NULL, optional ones nullable.
    assert_eq!(
        col(
            &mut s,
            "SELECT column_name || ':' || is_nullable FROM information_schema.columns WHERE table_schema = 'customer' AND table_name = 'customer' ORDER BY ordinal_position"
        ),
        ["id:NO", "name:NO", "phone:YES", "note:YES", "credit:YES", "since:YES", "tier:YES", "tag:NO"]
    );
}

const PROTOCOL: &str = oliviadb_server::mcp::PROTOCOL;

async fn tool(app: &Arc<App>, c: &Caller, name: &str, args: Value) -> Value {
    let mut h = hyper::HeaderMap::new();
    h.insert("mcp-protocol-version", PROTOCOL.parse().unwrap());
    h.insert("mcp-method", "tools/call".parse().unwrap());
    h.insert("mcp-name", name.parse().unwrap());
    let msg = json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {"name": name, "arguments": args,
        "_meta": {"io.modelcontextprotocol/protocolVersion": PROTOCOL}}});
    let r = oliviadb_server::mcp::post(app, c, &h, msg.to_string().as_bytes());
    let v: Value = serde_json::from_slice(&r.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert!(v.get("error").is_none(), "{v}");
    v["result"]["structuredContent"].clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_carries_null_both_ways() {
    let app = app("mcp");
    let c = caller("svc");
    let w = tool(
        &app,
        &c,
        "aggregate_txn",
        json!({"ops": [{"op": "insert", "path": "Customer/M1", "fields": {"name": "Mo", "phone": null, "credit": 3, "tag": "m"}}]}),
    )
    .await;
    assert!(w.get("version").is_some(), "{w}");
    let r = tool(&app, &c, "aggregate_read", json!({"path": "Customer/M1"})).await;
    assert_eq!(r["fields"], json!({"name": "Mo", "phone": null, "note": null, "credit": 3, "since": null, "tier": null, "tag": "m"}));
    tool(&app, &c, "aggregate_txn", json!({"ops": [{"op": "update", "path": "Customer/M1", "fields": {"credit": null, "phone": "1"}}]})).await;
    let r = tool(&app, &c, "aggregate_read", json!({"path": "Customer/M1"})).await;
    assert_eq!((&r["fields"]["credit"], &r["fields"]["phone"]), (&Value::Null, &json!("1")));
    let e = tool(&app, &c, "aggregate_txn", json!({"ops": [{"op": "update", "path": "Customer/M1", "fields": {"tag": null}}]})).await;
    assert_eq!(e["status"], 422, "{e}");
}

struct Client {
    s: tokio::net::TcpStream,
    buf: Vec<u8>,
}

impl Client {
    async fn send(&mut self, op: u8, stream: u32, body: &[u8]) {
        self.s.write_all(&wire::frame(op, stream, body)).await.unwrap();
    }
    async fn recv(&mut self) -> wire::Frame {
        loop {
            if let Some((f, n)) = wire::parse(&self.buf, 1 << 24).unwrap() {
                self.buf.drain(..n);
                return f;
            }
            let mut c = [0u8; 8192];
            let n = self.s.read(&mut c).await.unwrap();
            assert!(n > 0);
            self.buf.extend_from_slice(&c[..n]);
        }
    }
    async fn ready(a: std::net::SocketAddr, key: &str) -> Client {
        let mut c = Client { s: tokio::net::TcpStream::connect(a).await.unwrap(), buf: vec![] };
        let mut b = 1u16.to_be_bytes().to_vec();
        b.extend_from_slice(&1u16.to_be_bytes());
        wire::put_map(&mut b, &BTreeMap::new());
        c.send(op::HELLO, 1, &b).await;
        assert_eq!(c.recv().await.op, op::READY);
        let mut b = vec![];
        wire::put_lp(&mut b, b"token");
        wire::put_lp(&mut b, key.as_bytes());
        c.send(op::AUTH, 1, &b).await;
        assert_eq!(c.recv().await.op, op::AUTH_OK);
        c
    }
    async fn get(&mut self, path: &str, q: &[(&str, &str)]) -> Vec<u8> {
        let mut b = vec![route::GET];
        wire::put_lp(&mut b, path.as_bytes());
        wire::put_map(&mut b, &q.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect());
        wire::put_lp(&mut b, b"");
        self.send(op::REQUEST, 3, &b).await;
        let mut out = vec![];
        loop {
            let f = self.recv().await;
            wire::encode(&mut out, f.op, f.flags, f.stream, &f.body);
            if matches!(f.op, op::ERROR | op::END) || (f.op == op::ROWS && f.flags & wire::F_MORE == 0) {
                return out;
            }
        }
    }
}

/// Rows over the native protocol: the layout bytes carry presence bits and the descriptor says
/// where; the reference decoder (written from native-protocol.md 5 to 7) shows `null`, and the
/// result equals the HTTP answer. A profile that hides a field clears its presence bit (the
/// decoder asserts it).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rows_carry_absent_fields() {
    let app = app("wire");
    load(&app);
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(wire::serve(app.clone(), l, None, Limits::default(), false));
    for (key, who) in [("k-svc", "svc"), ("k-lite", "lite")] {
        let mut c = Client::ready(a, key).await;
        let mut held = HashMap::new();
        for (path, listing) in [("Customer/C1", false), ("Customer/C3", false), ("Customer", true)] {
            let frames = c.get(path, &[]).await;
            let got = oliviadb_server::native::rows::decode::answer(&frames, &mut held, listing);
            let q = BTreeMap::new();
            let want = oliviadb_server::native::handle(&app, &caller(who), "GET", &format!("/v1/aggregates/{path}"), &q, &[]).unwrap().unwrap().1;
            assert_eq!(got, want, "{who} {path}");
        }
    }
    // The svc answer really holds nulls (not defaults), and the descriptor listed the optional fields.
    let mut c = Client::ready(a, "k-svc").await;
    let frames = c.get("Customer/C3", &[]).await;
    let mut held = HashMap::new();
    let got = oliviadb_server::native::rows::decode::answer(&frames, &mut held, false);
    assert_eq!(got["fields"]["phone"], Value::Null);
    assert_eq!(held.values().next().unwrap().fields.iter().filter(|f| f.presence.is_some()).count(), 5);
}

/// An optional field that is required now with a `backfill` (spec/schema.md 9): the deploy is
/// accepted by the plan, and a version written while the field was optional reads the backfill
/// where it has no value, by HTTP and by the native rows, while a value (also 0) stays. The
/// expected values are the schema's own text: `backfill "7"`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_backfill_is_what_old_versions_without_a_value_read_issue_148() {
    let d = std::env::temp_dir().join(format!("oliviadb-server-optional-backfill-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let v2 = SCHEMA.replace("version 1", "version 2").replace("4 credit: int32 optional", "4 credit: int32 backfill \"7\"");
    assert_ne!(v2, SCHEMA);
    let plan = oliviadb_schema::plan::plan(&oliviadb_schema::load(SCHEMA).unwrap(), &oliviadb_schema::load(&v2).unwrap());
    assert!(!plan.breaking(), "{}", plan.to_text());
    {
        let app = app_at(&d, SCHEMA);
        load(&app);
    }
    let app = app_at(&d, &v2);
    let credit = |id: &str| fields_of(&app, id)["credit"].clone();
    // C1 holds 10, C2 holds 0 (a value), C3 and C5 held none, C4 holds 5.
    assert_eq!([credit("C1"), credit("C2"), credit("C3"), credit("C4"), credit("C5")], [json!(10), json!(0), json!(7), json!(5), json!(7)]);
    // A write of another field keeps the filled value, in the new layout.
    call(&app, "PATCH", "/v1/aggregates/Customer/C3", json!({"fields": {"name": "Cyrus"}})).unwrap();
    assert_eq!((credit("C3"), fields_of(&app, "C3")["name"].clone()), (json!(7), json!("Cyrus")));
    // A precondition sees the backfill value, and a required field refuses null from now on.
    call(&app, "POST", "/v1/txn", json!({"ops": [{"op": "check", "path": "Customer/C5", "where": {"credit": 7}}]})).unwrap();
    let e = call(&app, "PATCH", "/v1/aggregates/Customer/C1", json!({"fields": {"credit": null}})).unwrap_err();
    assert!(e.0 == 422 && e.1.contains("required"), "{e:?}");
    // The native rows: the decoder shows what HTTP shows.
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(wire::serve(app.clone(), l, None, Limits::default(), false));
    let mut c = Client::ready(a, "k-svc").await;
    let mut held = HashMap::new();
    for (path, listing) in [("Customer/C5", false), ("Customer/C1", false), ("Customer", true)] {
        let frames = c.get(path, &[]).await;
        let got = oliviadb_server::native::rows::decode::answer(&frames, &mut held, listing);
        let want = oliviadb_server::native::handle(&app, &caller("svc"), "GET", &format!("/v1/aggregates/{path}"), &BTreeMap::new(), &[]).unwrap().unwrap().1;
        assert_eq!(got, want, "{path}");
    }
}

/// The same for versions older than the fields, and beside an enum that was widened meanwhile, so
/// that the backfill does not fit the layout the version was written with (spec/schema.md 4.5):
/// the native rows then carry the node in the deployed layout. They show what HTTP shows, a masked
/// field too, and so do MCP and the text and vector searches.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_version_older_than_the_field_reads_the_backfill_in_rows_mcp_and_searches() {
    let d = tempfile::tempdir().unwrap();
    let base = r#"schema shop version 1
aggregate Customer {
  key id: string(4)
  1 name: string(20)
}
index words text on Customer(name)
index near vector on Customer(name) using lexical
profile svc for service "svc" {
  get Customer/{id}/**
  list Customer limit 100
  insert Customer
  update Customer/{id}
  search Customer by text budget 100000 tokens
}
profile lite for service "lite" {
  get Customer/{id}
  list Customer limit 100
}
"#;
    let with = |version: &str, fields: &str| {
        base.replace("version 1", version)
            .replace("  1 name: string(20)\n", &format!("  1 name: string(20)\n{fields}"))
            .replace("profile lite for service \"lite\" {", "profile lite for service \"lite\" {\n  mask Customer.phone partial(3)")
    };
    let v2 = with("version 2", "  2 phone: string(20) optional\n  3 tier: enum { basic = \"B\" } optional\n  4 since: timestamp optional\n");
    let v3 = with(
        "version 3",
        "  2 phone: string(20) backfill \"unlisted subscriber\"\n  3 tier: enum { basic = \"B\", platinum = \"PL\" } backfill \"platinum\"\n  4 since: timestamp backfill \"2020-02-29T12:00:00Z\"\n",
    )
    .replace("Customer(name)\n", "Customer(name, phone)\n")
    .replace("Customer(name) using", "Customer(phone) using");
    post(&app_at(d.path(), base), "OLD", json!({"name": "Ann"}));
    {
        let app = app_at(d.path(), &v2);
        post(&app, "MID", json!({"name": "Bob"}));
        post(&app, "SET", json!({"name": "Cy", "phone": "555", "tier": "basic", "since": "2021-01-01T00:00:00Z"}));
    }
    let app = app_at(d.path(), &v3);
    while app.native.as_ref().unwrap().maintain().unwrap().index_ops > 0 {}
    for (id, name) in [("OLD", "Ann"), ("MID", "Bob")] {
        let want = json!({"name": name, "phone": "unlisted subscriber", "tier": "platinum", "since": "2020-02-29T12:00:00.000000Z"});
        assert_eq!(fields_of(&app, id), want, "{id}");
    }
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(wire::serve(app.clone(), l, None, Limits::default(), false));
    for who in ["svc", "lite"] {
        let mut c = Client::ready(a, &format!("k-{who}")).await;
        let mut held = HashMap::new();
        for (path, listing) in [("Customer/OLD", false), ("Customer/MID", false), ("Customer/SET", false), ("Customer", true)] {
            let frames = c.get(path, &[]).await;
            let mut got = oliviadb_server::native::rows::decode::answer(&frames, &mut held, listing);
            let mut want =
                oliviadb_server::native::handle(&app, &caller(who), "GET", &format!("/v1/aggregates/{path}"), &BTreeMap::new(), &[]).unwrap().unwrap().1;
            for v in [&mut got, &mut want] {
                for n in if listing { v["nodes"].as_array_mut().unwrap().iter_mut().collect() } else { vec![v] } {
                    n.as_object_mut().unwrap().remove("layout").unwrap();
                }
            }
            assert_eq!(got, want, "{who} {path}");
            if who == "lite" && !listing && path != "Customer/SET" {
                assert_eq!(got["fields"]["phone"], "****************ber", "{path}");
            }
        }
    }
    let protocol = oliviadb_server::mcp::PROTOCOL;
    let msg = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
        "name": "aggregate_read", "arguments": {"path": "Customer/OLD"},
        "_meta": {"io.modelcontextprotocol/protocolVersion": protocol}}});
    let mut h = hyper::HeaderMap::new();
    for (k, v) in [("mcp-protocol-version", protocol), ("mcp-method", "tools/call"), ("mcp-name", "aggregate_read")] {
        h.insert(k, v.parse().unwrap());
    }
    let r = oliviadb_server::mcp::post(&app, &caller("svc"), &h, msg.to_string().as_bytes());
    let v: Value = serde_json::from_slice(&r.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(v["result"]["structuredContent"]["fields"], fields_of(&app, "OLD"), "{v}");
    for path in ["/v1/search/Customer", "/v1/text-search/words", "/v1/vector-search/near"] {
        let (_, v) = call(&app, "POST", path, json!({"query": "unlisted subscriber"})).unwrap_or_else(|e| panic!("{path}: {e:?}"));
        let mut paths: Vec<&str> = v["results"].as_array().unwrap().iter().map(|r| r["path"].as_str().unwrap()).collect();
        if path.contains("vector") {
            // The nearest first: the two with the text of the query, then the other.
            assert_eq!(paths.len(), 3, "{v}");
            paths.truncate(2);
        }
        paths.sort();
        assert_eq!(paths, ["Customer/MID", "Customer/OLD"], "{path}: {v}");
    }
}
