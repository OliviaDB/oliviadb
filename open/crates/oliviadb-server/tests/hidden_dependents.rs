// SPDX-License-Identifier: Apache-2.0
//! A delete under a profile with row rules (spec/schema.md 6.2): a node below the deleted one,
//! or one an `on delete cascade` rule takes, that the rules hide refuses the delete as a whole
//! (403, naming nothing); nothing is written. A profile without row rules is not affected, and
//! the engine's own removal of an expired node is not either. The expected answers follow from
//! that text and the profiles below.

mod common;

use common::T;
use http_body_util::BodyExt;
use oliviadb_mcp::Core;
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::AuthConfig;
use oliviadb_server::{AccessProfiles, App, MemoryOnly, TxnLimits};
use serde_json::{Value, json};
use std::sync::Arc;

const SCHEMA: &str = r#"schema d version 1
aggregate Customer {
  key id: string(4)
  1 branch: string(4)
  child Account [id: string(4)] unique { 1 branch: string(4) }
}
aggregate Note {
  key id: string(4)
  1 customer: ref Customer on delete cascade
  2 branch: string(4)
}
aggregate Box {
  key id: string(4)
  1 branch: string(4)
  child Slip [id: string(4)] unique { 1 customer: ref Customer on delete cascade }
}
aggregate Posting {
  key id: string(4)
  1 customer: ref Customer on delete cascade
}
aggregate Session {
  key id: string(4)
  1 branch: string(4)
  2 valid_until: timestamp optional
  expires at valid_until
  child Event [id: string(4)] unique { 1 branch: string(4) }
}
aggregate Pointer {
  key id: string(4)
  1 session: ref Session on delete cascade
  2 branch: string(4)
}
profile loader for service "loader" {
  txn scope cross
  get Customer/{id}/**
  get Note/{id}
  get Box/{id}/**
  get Posting/{id}
  insert Customer
  insert Customer/{id}/Account
  insert Note
  insert Box
  insert Box/{id}/Slip
  insert Posting
  insert Session
  insert Session/{id}/Event
  insert Pointer
  delete Customer/{id}
  delete Note/{id}
  delete Box/{id}/Slip/{s}
  delete Posting/{id}
}
profile low for service "svc" {
  txn scope cross
  rows Customer where branch = $user.branch
  rows Customer/Account where branch = $user.branch
  rows Note where branch = $user.branch
  rows Box where branch = $user.branch
  rows Posting via customer
  rows Session where branch = $user.branch
  rows Session/Event where branch = $user.branch
  rows Pointer where branch = $user.branch
  get Customer/{id}/**
  delete Customer/{id}
  delete Note/{id}
  delete Box/{id}/Slip/{s}
  delete Posting/{id}
  insert Session
  delete Pointer/{id}
}
"#;

const REFUSED: &str = "the record has dependents this profile may not delete";

fn low(t: &mut T) {
    t.caller.identity.principal = "svc".into();
    t.caller.attrs.insert("branch".into(), "B1".into());
}

fn loader(t: &mut T) {
    t.caller.identity.principal = "loader".into();
}

fn put(t: &T, p: &str, fields: Value) {
    t.ok("POST", &format!("/v1/aggregates/{p}"), json!({"fields": fields}));
}

fn there(t: &mut T, p: &str) -> bool {
    loader(t);
    let r = t.run("GET", &format!("/v1/aggregates/{p}"), Value::Null);
    low(t);
    r.is_ok()
}

/// C1 has a hidden child, C2 a hidden referrer, C3 a referrer under a hidden record; all that
/// hangs on C4 is visible.
fn setup(name: &str) -> T {
    let mut t = T::with_schema(name, SCHEMA);
    loader(&mut t);
    for c in ["C1", "C2", "C3", "C4"] {
        put(&t, &format!("Customer/{c}"), json!({"branch": "B1"}));
    }
    put(&t, "Customer/C1/Account/A1", json!({"branch": "B1"}));
    put(&t, "Customer/C1/Account/HID1", json!({"branch": "B2"}));
    put(&t, "Note/HID2", json!({"customer": "C2", "branch": "B2"}));
    put(&t, "Box/HID3", json!({"branch": "B2"}));
    put(&t, "Box/HID3/Slip/S1", json!({"customer": "C3"}));
    put(&t, "Customer/C4/Account/A4", json!({"branch": "B1"}));
    put(&t, "Note/N4", json!({"customer": "C4", "branch": "B1"}));
    put(&t, "Posting/P4", json!({"customer": "C4"}));
    low(&mut t);
    t
}

const CASES: [(&str, [&str; 2]); 3] =
    [("C1", ["Customer/C1/Account/HID1", "Customer/C1/Account/A1"]), ("C2", ["Note/HID2", "Customer/C2"]), ("C3", ["Box/HID3/Slip/S1", "Customer/C3"])];

fn assert_refused(status: u16, body: &str) {
    assert_eq!(status, 403, "{body}");
    assert!(body.contains(REFUSED), "{body}");
    // The stable word a client branches on (spec/native-protocol.md 4.11).
    assert!(body.contains("dependents-hidden"), "{body}");
    for hidden in ["HID", "Account", "Note", "Box", "Slip"] {
        assert!(!body.contains(hidden), "{hidden} is named: {body}");
    }
}

#[test]
fn a_delete_that_would_take_a_hidden_node_is_refused_whole() {
    let mut t = setup("hidden-routes");
    for (c, kept) in CASES {
        let path = format!("Customer/{c}");
        let e = t.run("DELETE", &format!("/v1/aggregates/{path}"), Value::Null).unwrap_err();
        assert_refused(e.status, &format!("{} {:?}", e.detail, e.members));
        // Nor with other writes of the same transaction before it.
        let e = t.txn(json!([{"op": "delete", "path": "Note/N4"}, {"op": "delete", "path": path}])).unwrap_err();
        assert_refused(e.status, &format!("{} {:?}", e.detail, e.members));
        for k in kept {
            assert!(there(&mut t, k), "{k}");
        }
        assert!(there(&mut t, &path) && there(&mut t, "Note/N4"));
    }
    // Everything on C4 is visible, the posting through the customer that is being deleted.
    let v = t.ok("DELETE", "/v1/aggregates/Customer/C4", Value::Null);
    assert_eq!(v["deleted"], 4, "{v}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_same_over_mcp() {
    let t = setup("hidden-mcp");
    let T { app, mut caller } = t;
    let app = Arc::new(app);
    let protocol = oliviadb_server::mcp::PROTOCOL;
    for (c, _) in CASES {
        let msg = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
            "name": "aggregate_txn", "arguments": {"ops": [{"op": "delete", "path": format!("Customer/{c}")}]},
            "_meta": {"io.modelcontextprotocol/protocolVersion": protocol}}});
        let mut h = hyper::HeaderMap::new();
        h.insert("mcp-protocol-version", protocol.parse().unwrap());
        h.insert("mcp-method", "tools/call".parse().unwrap());
        h.insert("mcp-name", "aggregate_txn".parse().unwrap());
        let r = oliviadb_server::mcp::post(&app, &caller, &h, msg.to_string().as_bytes());
        let v: Value = serde_json::from_slice(&r.into_body().collect().await.unwrap().to_bytes()).unwrap();
        assert_eq!(v["result"]["isError"], true, "{v}");
        let s = &v["result"]["structuredContent"];
        assert_refused(s["status"].as_u64().unwrap() as u16, &s.to_string());
    }
    caller.identity.principal = "loader".into();
    let mut t = T { app: Arc::into_inner(app).unwrap(), caller };
    for (_, kept) in CASES {
        for k in kept {
            loader(&mut t);
            t.ok("GET", &format!("/v1/aggregates/{k}"), Value::Null);
        }
    }
}

#[test]
fn a_profile_without_rows_deletes_as_before() {
    let mut t = setup("hidden-plain");
    loader(&mut t);
    for c in ["C1", "C2", "C3"] {
        t.ok("DELETE", &format!("/v1/aggregates/Customer/{c}"), Value::Null);
    }
    assert!(t.run("GET", "/v1/aggregates/Note/HID2", Value::Null).is_err());
}

/// spec/schema.md 4.12: an insert over an expired node replaces it. What goes with it is the
/// server's own removal, whatever the rows of the caller hide.
#[test]
fn an_insert_over_an_expired_node_is_not_refused() {
    let mut t = T::with_schema("hidden-expired", SCHEMA);
    let at = |s: &str| oliviadb_schema::codec::parse_timestamp(s).unwrap();
    let clock = |t: &T, s: &str| t.app.native.as_ref().unwrap().set_expiry_clock_us(at(s));
    loader(&mut t);
    clock(&t, "2030-01-01T00:00:00.000000Z");
    put(&t, "Session/S1", json!({"branch": "B1", "valid_until": "2030-01-01T00:00:01.000000Z"}));
    put(&t, "Session/S1/Event/HID", json!({"branch": "B2"}));
    put(&t, "Pointer/HID", json!({"session": "S1", "branch": "B2"}));
    clock(&t, "2030-01-01T00:00:10.000000Z");
    low(&mut t);
    put(&t, "Session/S1", json!({"branch": "B1"}));
}

/// The rows check has no limit of its own: what bounds a delete is the bytes one transaction
/// writes (`txn_limits.max_bytes`, server-limits.md 7), whoever asks for it.
#[test]
fn a_large_delete_is_bounded_by_the_bytes_of_a_transaction_only() {
    let d = std::env::temp_dir().join(format!("oliviadb-server-hidden-large-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-9"))).unwrap());
    let mut t = T::serve(mem.clone(), SCHEMA).unwrap();
    loader(&mut t);
    put(&t, "Customer/C1", json!({"branch": "B1"}));
    let ids: Vec<usize> = (0..15_000).collect();
    for part in ids.chunks(500) {
        let ops: Vec<Value> =
            part.iter().map(|i| json!({"op": "insert", "path": format!("Customer/C1/Account/{i:04x}"), "fields": {"branch": "B1"}})).collect();
        t.txn(Value::Array(ops)).unwrap();
    }
    low(&mut t);
    // The server over the same store with another `txn_limits.max_bytes`.
    let limited = |max_bytes: usize| {
        let limits = TxnLimits { max_bytes, ..TxnLimits::default() };
        let ap = AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap().with_txn(limits, true).unwrap();
        let app = App::new(Core::new(mem.clone()), AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly));
        let mut t = T { app: app.with_profiles(ap).with_native_data().unwrap(), caller: T::serve(mem.clone(), SCHEMA).unwrap().caller };
        low(&mut t);
        t
    };
    let refused = |max_bytes: usize| {
        let t = limited(max_bytes);
        let e = t.run("DELETE", "/v1/aggregates/Customer/C1", Value::Null).unwrap_err();
        assert_eq!((e.status, e.kind), (413, "txn-too-large"), "{}", e.detail);
        assert!(e.detail.ends_with("delete in parts, the records below a node before the node"), "{}", e.detail);
        e.detail
    };
    // Far over the limit the walk stops early, near it all of it runs: the same words, with no
    // count, which would tell what the deleted records hold.
    let said = |max: usize| {
        format!(
            "one transaction writes more than {max} bytes; this server's txn_limits.max_bytes is {max}; delete in parts, the records below a node before the node"
        )
    };
    assert_eq!(refused(1), said(1));
    assert_eq!(refused(256 << 10), said(256 << 10));
    let v = limited(TxnLimits::default().max_bytes).ok("DELETE", "/v1/aggregates/Customer/C1", Value::Null);
    assert_eq!(v["deleted"], 15_001, "{v}");
}

const RENAME: &str = r#"schema m version 1
aggregate Customer { key id: string(4)  1 name: string(8) }
aggregate Payment {
  key id: string(4)
  1 payer: ref Customer
  2 branch: string(4)
}
profile all for service "svc" {
  txn scope cross
  rows Payment where branch = $user.branch
  get Customer/{id}
  get Payment/{id}
  insert Customer
  insert Payment
  delete Customer/{id}
  update Payment/{id}
}
"#;

/// `rewrite_refs` writes the records that refer to the moved node: one the rows hide refuses
/// the whole move.
#[test]
fn a_rename_that_would_rewrite_a_hidden_record_is_refused_whole() {
    let mut t = T::with_schema("hidden-rename", RENAME);
    low(&mut t);
    put(&t, "Customer/C1", json!({"name": "ann"}));
    put(&t, "Customer/C2", json!({"name": "bob"}));
    put(&t, "Payment/P1", json!({"payer": "C1", "branch": "B1"}));
    put(&t, "Payment/P2", json!({"payer": "C2", "branch": "B1"}));
    t.caller.attrs.insert("branch".into(), "B2".into());
    put(&t, "Payment/HID", json!({"payer": "C1", "branch": "B2"}));
    low(&mut t);
    let rename = |from: &str, to: &str| json!([{"op": "move", "path": from, "to": to, "rewrite_refs": true}]);
    let e = t.txn(rename("Customer/C1", "Customer/C8")).unwrap_err();
    assert_eq!(e.status, 403, "{}", e.detail);
    let all = format!("{} {:?}", e.detail, e.members);
    assert!(all.contains("dependents this profile may not change") && !all.contains("HID") && !all.contains("Payment"), "{all}");
    let payer = |t: &T, p: &str| t.ok("GET", &format!("/v1/aggregates/Payment/{p}"), Value::Null)["fields"]["payer"].clone();
    assert_eq!(payer(&t, "P1"), "C1");
    t.ok("GET", "/v1/aggregates/Customer/C1", Value::Null);
    t.txn(rename("Customer/C2", "Customer/C9")).unwrap();
    assert_eq!(payer(&t, "P2"), "C9");
}

/// A record the profile sees only through the record being deleted does not refuse the delete:
/// the rules are asked before anything is removed.
#[test]
fn a_dependent_seen_only_through_the_deleted_record_does_not_refuse() {
    let mut t = T::with_schema("hidden-via", SCHEMA);
    loader(&mut t);
    put(&t, "Customer/C5", json!({"branch": "B1"}));
    put(&t, "Posting/P5", json!({"customer": "C5"}));
    low(&mut t);
    let v = t.ok("DELETE", "/v1/aggregates/Customer/C5", Value::Null);
    assert_eq!(v["deleted"], 2, "{v}");
    assert!(!there(&mut t, "Posting/P5"));
}

const MASKED: &str = r#"schema h version 1
aggregate Card { key id: string(4)  1 name: string(8)  2 secret: string(4000) optional }
profile all for service "loader" {
  txn scope cross
  get Card/{id}
  insert Card
}
profile low for service "svc" {
  txn scope cross
  get Card/{id} except Card.secret
  update Card/{id} fields(name)
}
"#;

/// The 413 of a transaction over `max_bytes` has no count of bytes: a record written holds its
/// stored fields, those the caller may not see too, so a count would tell their length. The
/// same words whether the hidden field holds much or nothing.
#[test]
fn the_413_is_the_same_with_and_without_a_hidden_field() {
    let d = std::env::temp_dir().join(format!("oliviadb-server-hidden-413-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-9"))).unwrap());
    let mut t = T::serve(mem.clone(), MASKED).unwrap();
    loader(&mut t);
    put(&t, "Card/C1", json!({"name": "ann", "secret": "s".repeat(3000)}));
    put(&t, "Card/C2", json!({"name": "bob"}));
    let limits = TxnLimits { max_bytes: 16, ..TxnLimits::default() };
    let ap = AccessProfiles::new(oliviadb_schema::load(MASKED).unwrap(), false).unwrap().with_txn(limits, true).unwrap();
    let app = App::new(Core::new(mem.clone()), AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly));
    let mut t = T { app: app.with_profiles(ap).with_native_data().unwrap(), caller: T::serve(mem.clone(), MASKED).unwrap().caller };
    low(&mut t);
    let refused = |id: &str| {
        let body = json!({"ops": [{"op": "update", "path": format!("Card/{id}"), "fields": {"name": "eve"}}]});
        let e = t.run("POST", "/v1/txn", body).unwrap_err();
        assert_eq!(e.status, 413, "{}", e.detail);
        (e.detail.clone(), e.members.clone())
    };
    assert_eq!(refused("C1"), refused("C2"));
}
