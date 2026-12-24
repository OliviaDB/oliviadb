// SPDX-License-Identifier: Apache-2.0
//! A delete under a profile with row rules (spec/schema.md 6.2): a node below the deleted one,
//! or one an `on delete cascade` rule takes, that the rules hide refuses the delete as a whole
//! (403, naming nothing); nothing is written. A profile without row rules is not affected. The expected answers follow from
//! that text and the profiles below.

mod common;

use common::T;
use http_body_util::BodyExt;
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
  get Customer/{id}/**
  delete Customer/{id}
  delete Note/{id}
  delete Box/{id}/Slip/{s}
  delete Posting/{id}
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
