// SPDX-License-Identifier: Apache-2.0
//! A partial index (issue 217): a node has an entry only when the index's `where` condition is
//! true of it, and a write that moves the node into or out of the condition adds or removes the
//! entry. Uniqueness holds among the nodes that have an entry. The rules are spec/schema.md 3
//! ("Partial index"); the relational equivalent is PostgreSQL's partial index (PostgreSQL 16
//! documentation, 11.8 "Partial Indexes"), where a row whose predicate is not true has no entry.

mod common;

use common::T;
use serde_json::{Value, json};

const SCHEMA: &str = r#"schema o version 1
aggregate Account {
  key id: string(4)
  1 owner: string(20)
  2 status: enum { open = "O", closed = "C", frozen = "F" }
  3 note: string(10) optional
}
index open_by_owner on Account(owner) where status = open unique
index live_by_owner on Account(owner) where status in (open, frozen)
index not_closed on Account(owner) where status != closed
index noted on Account(owner) where note is present
profile p for service "svc" {
  get Account/{id}
  insert Account
  update Account/{id}
  delete Account/{id}
  lookup open_by_owner -> Account
  lookup live_by_owner -> Account
  lookup not_closed -> Account
  lookup noted -> Account
}
"#;

fn hits(t: &T, ix: &str, owner: &str) -> Vec<String> {
    let v = t.ok("GET", &format!("/v1/lookup/{ix}?key={owner}"), Value::Null);
    let mut r: Vec<String> = v["results"].as_array().unwrap().iter().map(|r| r["record"].as_str().unwrap().to_string()).collect();
    r.sort();
    r
}

fn put(t: &T, id: &str, owner: &str, status: &str, note: Option<&str>) {
    let mut f = json!({"owner": owner, "status": status});
    if let Some(n) = note {
        f["note"] = json!(n);
    }
    t.ok("POST", &format!("/v1/aggregates/Account/{id}"), json!({"fields": f}));
}

#[test]
fn a_node_outside_the_condition_has_no_entry() {
    let t = T::with_schema("partialidx", SCHEMA);
    put(&t, "A1", "ann", "open", None);
    put(&t, "A2", "ann", "closed", Some("x"));
    put(&t, "A3", "ann", "frozen", None);
    assert_eq!(hits(&t, "open_by_owner", "ann"), ["Account/A1"]);
    assert_eq!(hits(&t, "live_by_owner", "ann"), ["Account/A1", "Account/A3"]);
    assert_eq!(hits(&t, "not_closed", "ann"), ["Account/A1", "Account/A3"]);
    assert_eq!(hits(&t, "noted", "ann"), ["Account/A2"]);
}

#[test]
fn uniqueness_holds_among_the_nodes_in_the_condition() {
    let t = T::with_schema("partialuniq", SCHEMA);
    put(&t, "A1", "bob", "open", None);
    // A closed account of the same owner is outside the condition: no conflict.
    put(&t, "A2", "bob", "closed", None);
    put(&t, "A3", "bob", "frozen", None);
    let e = t.run("POST", "/v1/aggregates/Account/A4", json!({"fields": {"owner": "bob", "status": "open"}})).unwrap_err();
    assert_eq!(e.status, 409, "{}", e.detail);
    // Moving a closed one into the condition is refused while the open one exists.
    let e = t.txn(json!([{"op": "update", "path": "Account/A2", "fields": {"status": "open"}}])).unwrap_err();
    assert_eq!(e.status, 409, "{}", e.detail);
    // Once the open one closes, another may open.
    t.txn(json!([{"op": "update", "path": "Account/A1", "fields": {"status": "closed"}}])).unwrap();
    assert!(hits(&t, "open_by_owner", "bob").is_empty());
    t.txn(json!([{"op": "update", "path": "Account/A2", "fields": {"status": "open"}}])).unwrap();
    assert_eq!(hits(&t, "open_by_owner", "bob"), ["Account/A2"]);
}

#[test]
fn a_record_that_changes_status_moves_in_and_out() {
    let t = T::with_schema("partialmove", SCHEMA);
    put(&t, "A1", "cy", "closed", None);
    assert!(hits(&t, "live_by_owner", "cy").is_empty());
    t.txn(json!([{"op": "update", "path": "Account/A1", "fields": {"status": "frozen", "note": "n"}}])).unwrap();
    assert_eq!(hits(&t, "live_by_owner", "cy"), ["Account/A1"]);
    assert_eq!(hits(&t, "noted", "cy"), ["Account/A1"]);
    t.txn(json!([{"op": "update", "path": "Account/A1", "fields": {"status": "closed", "note": null}}])).unwrap();
    assert!(hits(&t, "live_by_owner", "cy").is_empty());
    assert!(hits(&t, "noted", "cy").is_empty());
    t.txn(json!([{"op": "update", "path": "Account/A1", "fields": {"status": "open"}}])).unwrap();
    t.txn(json!([{"op": "delete", "path": "Account/A1"}])).unwrap();
    assert!(hits(&t, "open_by_owner", "cy").is_empty());
}
