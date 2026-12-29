// SPDX-License-Identifier: Apache-2.0
//! Transaction handles (spec/native-protocol.md 4.15) over a store that keeps receipts. The
//! store here is the server's own with a table of receipts beside it: enough to see what the
//! server asks of a store and what it answers. A balance changes once per handle.

mod common;

use common::{SCHEMA, T};
use oliviadb_core::otx::TxReport;
use oliviadb_memory::{Config, Memory};
use oliviadb_server::native::store::{Body, Named, NamedBody, ReadBody, Receipt, Refused, Store};
use oliviadb_server::{AccessProfiles, App, MemoryOnly, Problem};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// `None` under a name: closed.
struct Receipts {
    mem: Arc<Memory>,
    kept: Mutex<HashMap<String, Option<Receipt>>>,
}

impl Store for Receipts {
    fn confirm(&self) -> Result<(), Problem> {
        Store::confirm(&self.mem.state)
    }
    fn read(&self, body: &mut ReadBody<'_>) -> Result<(), Problem> {
        Store::read(&self.mem.state, body)
    }
    fn transact(&self, body: &mut Body<'_>) -> Result<TxReport, Problem> {
        Store::transact(&self.mem.state, body)
    }
    fn names_transactions(&self) -> bool {
        true
    }
    fn transact_named(&self, name: &str, _home: &[u8], hash: &str, body: &mut NamedBody<'_>, refused: &Refused<'_>) -> Result<Named, Problem> {
        let mut kept = self.kept.lock().unwrap();
        match kept.get(name) {
            Some(Some(r)) => return Ok(Named::Found(r.clone())),
            Some(None) => return Ok(Named::Closed),
            None => {}
        }
        let mut data = vec![];
        let done = Store::transact(&self.mem.state, &mut |tx| {
            data = body(tx)?;
            Ok(())
        });
        let receipt = |data, version| Some(Receipt { hash: hash.into(), data, version });
        match done {
            Ok(report) => {
                kept.insert(name.into(), receipt(data, report.version));
                Ok(Named::Committed(report))
            }
            Err(p) => match refused(&p) {
                Some(data) => {
                    kept.insert(name.into(), receipt(data, 0));
                    Ok(Named::Refused)
                }
                None => Err(p),
            },
        }
    }
    fn receipt(&self, name: &str, _home: &[u8]) -> Result<Option<Receipt>, Problem> {
        Ok(self.kept.lock().unwrap().get(name).cloned().flatten())
    }
    fn outcome(&self, name: &str, _home: &[u8]) -> Result<Option<Receipt>, Problem> {
        Ok(self.kept.lock().unwrap().entry(name.into()).or_insert(None).clone())
    }
}

fn server(name: &str) -> T {
    let t = serving(name, SCHEMA);
    t.account("A1");
    t
}

fn serving(name: &str, schema: &str) -> T {
    let d = std::env::temp_dir().join(format!("oliviadb-handles-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(d, oliviadb_testkit::key("master-9"))).unwrap());
    let store = Arc::new(Receipts { mem: mem.clone(), kept: Default::default() });
    let app = App::new(oliviadb_mcp::Core::new(mem), oliviadb_server::auth::AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly))
        .with_profiles(AccessProfiles::new(oliviadb_schema::load(schema).unwrap(), false).unwrap())
        .with_native_store(store)
        .unwrap();
    T { app, caller: T::new(&format!("handles-{name}-caller")).caller }
}

/// base64url of `0x01`, sixteen bytes `n` and the route, written by hand from RFC 4648.
fn handle(n: u8, route: &str) -> String {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut bytes = vec![1u8];
    bytes.extend([n; 16]);
    bytes.extend_from_slice(route.as_bytes());
    let bits: Vec<u8> = bytes.iter().flat_map(|b| (0..8).rev().map(move |i| b >> i & 1)).collect();
    bits.chunks(6).map(|c| A[c.iter().enumerate().fold(0, |v, (i, b)| v | usize::from(*b) << (5 - i))] as char).collect()
}

fn add(id: &str, amount: &str) -> Value {
    json!({"txn_id": id, "ops": [{"op": "update", "path": "Account/A1", "add": {"balance": amount}}]})
}

fn lookup(t: &T, id: &str) -> Result<Value, Problem> {
    t.run("POST", "/v1/txn", json!({"txn_id": id, "lookup": true}))
}

fn balance(t: &T) -> String {
    t.ok("GET", "/v1/aggregates/Account/A1", Value::Null)["fields"]["balance"].as_str().unwrap().to_string()
}

#[test]
fn a_write_is_applied_once_and_asked_by_its_handle() {
    let t = server("once");
    let id = handle(7, "/Account/A1");
    let first = t.ok("POST", "/v1/txn", add(&id, "5.00"));
    assert_eq!(first["txn_id"], id.as_str());
    let again = t.ok("POST", "/v1/txn", add(&id, "5.00"));
    assert_eq!((&again["replayed"], &again["results"], &again["version"]), (&json!(true), &first["results"], &first["version"]));
    let found = lookup(&t, &id).unwrap();
    assert_eq!((&found["state"], &found["results"], &found["version"]), (&json!("committed"), &first["results"], &first["version"]));
    let e = t.run("POST", "/v1/txn", add(&id, "6.00")).unwrap_err();
    assert_eq!((e.status, e.kind, e.retryable), (409, "txn-id-conflict", false), "{}", e.detail);
    assert_eq!(balance(&t), "5.00");
}

#[test]
fn never_closes_the_handle() {
    let t = server("never");
    let id = handle(8, "/Account/A1");
    assert_eq!(lookup(&t, &id).unwrap(), json!({"txn_id": id, "state": "never"}));
    let e = t.run("POST", "/v1/txn", add(&id, "5.00")).unwrap_err();
    assert_eq!((e.status, e.kind, e.retryable), (409, "txn-id-closed", false), "{}", e.detail);
    assert_eq!(balance(&t), "0.00");
}

#[test]
fn a_final_refusal_is_recorded_and_answered_again() {
    let t = server("refused");
    let id = handle(9, "");
    let exists = json!({"txn_id": id, "ops": [{"op": "insert", "path": "Account/A1", "fields": {"balance": "1.00", "next_seq": 0, "status": "open", "owner": "x", "peer": ""}}]});
    let first = t.run("POST", "/v1/txn", exists.clone()).unwrap_err();
    assert_eq!((first.status, first.kind), (409, "conflict"), "{}", first.detail);
    let again = t.run("POST", "/v1/txn", exists).unwrap_err();
    assert_eq!((again.status, again.kind, &again.detail), (first.status, first.kind, &first.detail));
    assert_eq!(again.json()["replayed"], true);
    assert_eq!(again.json()["reason"], first.json()["reason"]);
    let found = lookup(&t, &id).unwrap();
    assert_eq!((&found["state"], &found["problem"]["status"]), (&json!("refused"), &json!(409)));
}

#[test]
fn a_write_without_a_handle_gets_one_that_can_be_asked() {
    let t = server("made");
    let r = t.ok("PATCH", "/v1/aggregates/Account/A1", json!({"add": {"balance": "2.00"}}));
    let id = r["txn_id"].as_str().expect("the answer names the handle").to_string();
    // The route is the root written: after the version and 16 random bytes.
    assert_eq!(id.len(), handle(0, "/Account/A1").len(), "{id}");
    assert_eq!(&id[23..], &handle(0, "/Account/A1")[23..]);
    assert_eq!(lookup(&t, &id).unwrap()["state"], "committed");
    assert_eq!(balance(&t), "2.00");
}

#[test]
fn a_single_write_takes_a_handle_as_a_parameter() {
    let t = server("single");
    let p = format!("/v1/aggregates/Account/A1?txn-id={}", handle(3, "/Account/A1"));
    let body = json!({"add": {"balance": "2.00"}});
    t.ok("PATCH", &p, body.clone());
    assert_eq!(t.ok("PATCH", &p, body)["replayed"], true);
    assert_eq!(balance(&t), "2.00");
}

#[test]
fn what_is_refused_records_nothing() {
    let t = server("form");
    let id = handle(4, "/Account/A1");
    for (bad, why) in [
        ("abc".to_string(), "short"),
        (format!("{id}="), "padding"),
        (handle(4, "Account/A1"), "no leading slash"),
        (handle(4, "/Account/A1/Entry/1"), "not a root"),
        (handle(4, "/Nothing/1"), "no such aggregate"),
    ] {
        let e = t.run("POST", "/v1/txn", add(&bad, "1.00")).unwrap_err();
        assert_eq!((e.status, e.kind), (422, "invalid-request"), "{why}: {}", e.detail);
    }
    let mut both = add(&id, "1.00");
    both["idempotency_key"] = json!("k");
    assert_eq!(t.run("POST", "/v1/txn", both).unwrap_err().status, 422);
    assert_eq!(balance(&t), "0.00");
    // The handle was not used by any of these.
    assert_eq!(lookup(&t, &id).unwrap()["state"], "never");
}

#[test]
fn a_server_without_receipts_refuses_a_handle() {
    let t = T::new("handles-none");
    t.account("A1");
    let e = t.run("POST", "/v1/txn", add(&handle(5, "/Account/A1"), "1.00")).unwrap_err();
    assert_eq!((e.status, e.kind), (422, "invalid-request"), "{}", e.detail);
    assert!(!t.app.features().contains(&"txn.id"));
    assert!(server("features").app.features().contains(&"txn.id"));
}

/// Native protocol 4.12: READY lists what `GET /v1/capabilities` lists, so a native client
/// needs no request to learn that handles are taken.
#[tokio::test]
async fn ready_names_the_capability() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let t = server("ready");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = Arc::new(t.app);
    tokio::spawn(oliviadb_server::wire::serve(app.clone(), listener, None, Default::default(), false));
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    // HELLO on stream 1: one version, 1; no options (section 3).
    s.write_all(&oliviadb_server::wire::frame(1, 1, &[0, 1, 0, 1, 0])).await.unwrap();
    let mut len = [0; 4];
    s.read_exact(&mut len).await.unwrap();
    let mut ready = vec![0; u32::from_be_bytes(len) as usize];
    s.read_exact(&mut ready).await.unwrap();
    assert_eq!(ready[0], 2, "READY");
    let text = String::from_utf8_lossy(&ready);
    for name in app.features() {
        assert!(text.contains(name), "READY lacks {name}: {text}");
    }
    assert!(app.features().contains(&"txn.id"));
}

/// A receipt holds a write's results and is not sealed, so a server over a store that keeps
/// receipts takes no schema with data subjects: nothing in a receipt is ever to be erased.
#[test]
fn a_store_with_receipts_takes_no_data_subjects() {
    const PEOPLE: &str = r#"schema people version 1
aggregate Customer {
  key id: string(8)
  subject id
  1 name: string(40) pii(name)
}
profile teller for service "svc" {
  insert Customer
}
"#;
    let d = std::env::temp_dir().join(format!("oliviadb-handles-subjects-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(d, oliviadb_testkit::key("master-9"))).unwrap());
    let store = Arc::new(Receipts { mem: mem.clone(), kept: Default::default() });
    let refused = App::new(oliviadb_mcp::Core::new(mem), oliviadb_server::auth::AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly))
        .with_profiles(AccessProfiles::new(oliviadb_schema::load(PEOPLE).unwrap(), false).unwrap())
        .with_native_store(store)
        .err()
        .expect("a schema with data subjects is refused");
    assert!(refused.contains("data subjects"), "{refused}");
}

const HIDING: &str = r#"schema bank version 1
aggregate Old { key id: string(8)  1 name: string(8) }
aggregate Res { key id: string(8)  1 n: int32  2 k: ref Old on delete keep optional  3 code: string(8) }
aggregate Card { key id: string(8)  1 code: string(8) }
index card_code on Card(code) unique
aggregate Num { key id: string(8)  1 v: int32 }
profile boss for service "boss" { insert Old delete Old/{x} insert Res get Res/{x} insert Card insert Num }
profile low for service "low" {
  get Res/{x} except Res.k, Res.n
  insert Res
  insert Card
  update Res/{x}
  update Num/{x}
}
"#;

/// A refusal is answered first, on a repeat and on a lookup with the same words: none names
/// a node or quotes a value that who asks may not read, and no internal member goes out.
#[test]
fn a_refusal_is_filtered_at_every_answer() {
    let mut t = serving("hiding", HIDING);
    t.caller.identity.principal = "boss".into();
    t.ok("POST", "/v1/aggregates/Old/SECROLD", json!({"fields": {"name": "x"}}));
    t.ok("POST", "/v1/aggregates/Res/r1", json!({"fields": {"n": 471147, "k": "SECROLD", "code": "c1"}}));
    t.ok("POST", "/v1/aggregates/Card/SECRCARD", json!({"fields": {"code": "c1"}}));
    t.ok("POST", "/v1/aggregates/Num/a", json!({"fields": {"v": 471147}}));
    t.ok("DELETE", "/v1/aggregates/Old/SECROLD", Value::Null);
    t.caller.identity.principal = "low".into();
    let cases = [
        (21, json!({"op": "update", "path": "Res/r1", "fields": {"code": "c9"}}), "SECROLD"),
        (22, json!({"op": "insert", "path": "Card/mine", "fields": {"code": "c1"}}), "SECRCARD"),
        (23, json!({"op": "update", "path": "Num/a", "add": {"v": 2147483647}}), "2147954794"),
    ];
    for (n, op, secret) in cases {
        let id = handle(n, "");
        let body = json!({"txn_id": id, "ops": [op]});
        let answers = [
            t.run("POST", "/v1/txn", body.clone()).unwrap_err().json(),
            t.run("POST", "/v1/txn", body).unwrap_err().json(),
            lookup(&t, &id).unwrap()["problem"].clone(),
        ];
        for mut a in answers {
            let said = a.to_string();
            assert!(!said.contains(secret) && !said.contains("ref-field") && !said.contains("quoted-value") && !said.contains("request-names"), "{said}");
            a.as_object_mut().unwrap().remove("replayed");
            assert_eq!(a["detail"], lookup(&t, &id).unwrap()["problem"]["detail"], "{said}");
        }
        // Another principal learns of the handle what it learns of an unknown one.
        t.caller.identity.principal = "boss".into();
        assert_eq!(lookup(&t, &id).unwrap(), json!({"txn_id": id, "state": "never"}));
        t.caller.identity.principal = "low".into();
    }
}

/// A receipt is a stored answer: a key without the read scope is told the operations of a lookup,
/// and of a repeat only what its request gave.
#[test]
fn a_receipt_holds_nothing_the_asking_key_may_not_read() {
    let mut t = server("scope");
    let id = handle(10, "/Account/A1");
    let body = json!({"txn_id": id, "ops": [{"op": "read", "path": "Account/A1"},
        {"op": "update", "path": "Account/A1", "add": {"balance": "5.00"}, "returning": true}]});
    t.ok("POST", "/v1/txn", body.clone());
    assert_eq!(lookup(&t, &id).unwrap()["results"][0]["value"]["fields"]["balance"], "0.00");
    t.caller.identity.profiles.retain(|p| *p != oliviadb_mcp::Profile::Read);
    assert_eq!(lookup(&t, &id).unwrap()["results"], json!([{"op": "read"}, {"op": "update", "values": {}}]));
    // The repeat holds a read, which the key may not ask for.
    assert_eq!(t.run("POST", "/v1/txn", body).unwrap_err().status, 403);
    let add_id = handle(11, "/Account/A1");
    let mut added = add(&add_id, "1.00");
    added["ops"][0]["returning"] = json!(true);
    t.ok("POST", "/v1/txn", added.clone());
    let again = t.ok("POST", "/v1/txn", added);
    assert_eq!((&again["replayed"], &again["results"][0]["values"]), (&json!(true), &json!({})), "{again}");
}
