// SPDX-License-Identifier: Apache-2.0
//! Changing the key of a record together with the references to it (OliviaDB/oliviadb#460,
//! spec/native-protocol.md 4.9 `rewrite_refs`). Expected results follow from the rule the
//! issue states and the one of an `ON UPDATE CASCADE` foreign key (PostgreSQL 16 documentation,
//! 5.4.5 "Foreign Keys": the referencing rows take the new value of the key they refer to, in the
//! statement that changes it): after the change no reference names the old key, readers
//! of one snapshot see either the old state or the new one, and a refused change writes nothing.

mod common;

use common::T;
use serde_json::{Value, json};

const SCHEMA: &str = r#"schema ren version 1
aggregate Customer {
  key id: string(8)
  1 name: string(20)
  child Account [number: string(8)] unique { 1 label: string(20) }
  child Card [pan: string(8)] unique { 1 account: ref ../Account on delete restrict }
}
aggregate Payment {
  key id: string(8)
  1 account: ref Customer/Account on delete restrict
  2 payer: ref Customer on delete restrict
}
aggregate Item {
  key no: string(4)
  child Owner [customer: ref Customer on delete keep] unique { 1 note: string(10) }
}
index payment_by_account on Payment(account)
profile app for service "svc" {
  consistency strong, as_of allowed
  txn scope cross
  get Customer/{id}/**
  get Payment/{id}
  get Item/{no}/**
  list Customer limit 10
  list Payment limit 10
  insert Customer
  insert Customer/{id}/Account
  insert Customer/{id}/Card
  insert Payment
  insert Item
  insert Item/{no}/Owner
  update Payment/{id}
  delete Customer/{id}
  delete Customer/{id}/Account/{n}
  delete Customer/{id}/Card/{pan}
  delete Payment/{id}
  lookup payment_by_account -> Payment
}
profile readonly for service "ro" {
  get Customer/{id}/**
  get Payment/{id}
  insert Customer
  insert Customer/{id}/Account
  insert Payment
  delete Customer/{id}
  delete Customer/{id}/Account/{n}
}
"#;

fn put(t: &T, p: &str, f: Value) {
    t.ok("POST", &format!("/v1/aggregates/{p}"), json!({"fields": f}));
}

fn seed(t: &T) {
    put(t, "Customer/C1", json!({"name": "Ada"}));
    put(t, "Customer/C1/Account/A1", json!({"label": "main"}));
    put(t, "Customer/C1/Card/K1", json!({"account": "A1"}));
    put(t, "Customer/C2", json!({"name": "Bo"}));
    put(t, "Customer/C2/Account/B1", json!({"label": "other"}));
    for i in 1..=3 {
        put(t, &format!("Payment/P{i}"), json!({"account": "C1/A1", "payer": "C1"}));
    }
    put(t, "Payment/P9", json!({"account": "C2/B1", "payer": "C2"}));
}

fn field(t: &T, p: &str, f: &str) -> Value {
    t.ok("GET", &format!("/v1/aggregates/{p}"), Value::Null)["fields"][f].clone()
}

fn exists(t: &T, p: &str) -> bool {
    match t.run("GET", &format!("/v1/aggregates/{p}"), Value::Null) {
        Ok(_) => true,
        Err(e) if e.status == 404 => false,
        Err(e) => panic!("{p}: {} {}", e.status, e.detail),
    }
}

fn rename(t: &T, from: &str, to: &str) -> Result<Value, oliviadb_server::Problem> {
    t.txn(json!([{"op": "move", "path": from, "to": to, "rewrite_refs": true}]))
}

#[test]
fn a_move_without_the_option_still_refuses_a_node_that_is_referred_to() {
    let t = T::with_schema("ren-plain", SCHEMA);
    seed(&t);
    let e = t.txn(json!([{"op": "move", "path": "Customer/C1", "to": "Customer/C9"}])).unwrap_err();
    assert!(e.status == 409 || e.status == 422, "{} {}", e.status, e.detail);
    assert!(exists(&t, "Customer/C1") && !exists(&t, "Customer/C9"));
}

#[test]
fn the_references_follow_the_new_key_in_the_same_transaction() {
    let t = T::with_schema("ren-follow", SCHEMA);
    seed(&t);
    let r = rename(&t, "Customer/C1", "Customer/C9").unwrap();
    assert_eq!(r["results"][0]["to"], "Customer/C9", "{r}");
    assert!(!exists(&t, "Customer/C1") && !exists(&t, "Customer/C1/Account/A1"));
    assert_eq!(field(&t, "Customer/C9", "name"), "Ada");
    assert_eq!(field(&t, "Customer/C9/Account/A1", "label"), "main");
    for i in 1..=3 {
        assert_eq!(field(&t, &format!("Payment/P{i}"), "account"), "C9/A1");
        assert_eq!(field(&t, &format!("Payment/P{i}"), "payer"), "C9");
    }
    // What referred to another record is untouched.
    assert_eq!(field(&t, "Payment/P9", "account"), "C2/B1");
    // A reference inside the subtree to a node inside it stays what it was (it is relative).
    assert_eq!(field(&t, "Customer/C9/Card/K1", "account"), "A1");
    // The index on the reference field follows: the new value finds the payments, the old none.
    let l = t.ok("GET", "/v1/lookup/payment_by_account?key=C9/A1", Value::Null);
    assert_eq!(l["results"].as_array().unwrap().len(), 3, "{l}");
    let l = t.ok("GET", "/v1/lookup/payment_by_account?key=C1/A1", Value::Null);
    assert_eq!(l["results"].as_array().unwrap().len(), 0, "{l}");
}

#[test]
fn the_delete_rules_hold_for_the_new_key_and_nothing_stale_is_left_for_the_old_one() {
    let t = T::with_schema("ren-rules", SCHEMA);
    seed(&t);
    rename(&t, "Customer/C1", "Customer/C9").unwrap();
    // restrict: the payments refer to C9 now.
    let e = t.run("DELETE", "/v1/aggregates/Customer/C9", Value::Null).unwrap_err();
    assert_eq!(e.status, 409, "{}", e.detail);
    // The old key is free, and a record of that name is referred to by nobody.
    put(&t, "Customer/C1", json!({"name": "New"}));
    t.ok("DELETE", "/v1/aggregates/Customer/C1", Value::Null);
    // The account inside is referred to by the card and by the payments.
    let e = t.run("DELETE", "/v1/aggregates/Customer/C9/Account/A1", Value::Null).unwrap_err();
    assert_eq!(e.status, 409, "{}", e.detail);
}

#[test]
fn readers_see_the_old_state_or_the_new_one() {
    let t = T::with_schema("ren-snapshot", SCHEMA);
    seed(&t);
    let v0 = t.ok("GET", "/v1/aggregates/Payment/P1", Value::Null)["version"].as_str().unwrap().to_string();
    let r = rename(&t, "Customer/C1", "Customer/C9").unwrap();
    let v1 = r["version"].as_str().unwrap().to_string();
    // As of the rename: the payment names C9 and C9 exists.
    let p = t.ok("GET", &format!("/v1/aggregates/Payment/P1?as_of={v1}"), Value::Null);
    assert_eq!(p["fields"]["account"], "C9/A1", "{p}");
    assert!(t.run("GET", &format!("/v1/aggregates/Customer/C9/Account/A1?as_of={v1}"), Value::Null).is_ok());
    // Before it: the payment names C1 and C1 exists, C9 does not.
    let p = t.ok("GET", &format!("/v1/aggregates/Payment/P1?as_of={v0}"), Value::Null);
    assert_eq!(p["fields"]["account"], "C1/A1", "{p}");
    assert!(t.run("GET", &format!("/v1/aggregates/Customer/C1/Account/A1?as_of={v0}"), Value::Null).is_ok());
    assert_eq!(t.run("GET", &format!("/v1/aggregates/Customer/C9?as_of={v0}"), Value::Null).unwrap_err().status, 404);
}

#[test]
fn a_refusal_leaves_everything_as_it_was() {
    let t = T::with_schema("ren-refuse", SCHEMA);
    seed(&t);
    put(&t, "Customer/C5", json!({"name": "Taken"}));
    // The new key exists.
    let e = rename(&t, "Customer/C1", "Customer/C5").unwrap_err();
    assert_eq!(e.status, 409, "{}", e.detail);
    // A key part of another node is a reference to it: not rewritten, so refused by name.
    put(&t, "Item/I1", json!({}));
    put(&t, "Item/I1/Owner/C1", json!({"note": "x"}));
    let e = rename(&t, "Customer/C1", "Customer/C9").unwrap_err();
    assert_eq!(e.status, 409, "{}", e.detail);
    assert!(e.detail.contains("Item/I1/Owner/C1") && e.detail.contains("key part"), "{}", e.detail);
    // Nothing moved, nothing rewritten.
    assert!(exists(&t, "Customer/C1/Account/A1") && !exists(&t, "Customer/C9"));
    assert_eq!(field(&t, "Payment/P1", "account"), "C1/A1");
    // `rewrite_refs` is for a move.
    let e = t.txn(json!([{"op": "copy", "path": "Customer/C2", "to": "Customer/C7", "rewrite_refs": true}])).unwrap_err();
    assert_eq!(e.status, 422, "{}", e.detail);
}

#[test]
fn the_profile_must_allow_changing_the_referring_nodes() {
    let mut t = T::with_schema("ren-grants", SCHEMA);
    seed(&t);
    t.caller.identity.principal = "ro".into();
    let e = t.txn(json!([{"op": "move", "path": "Customer/C2", "to": "Customer/C8", "rewrite_refs": true}])).unwrap_err();
    assert_eq!(e.status, 403, "{} {}", e.status, e.detail);
    assert!(e.detail.contains("Payment/P9") && e.detail.contains("update"), "{}", e.detail);
    assert!(exists(&t, "Customer/C2") && !exists(&t, "Customer/C8"));
    assert_eq!(field(&t, "Payment/P9", "payer"), "C2");
}

const ORG: &str = r#"schema org version 1
aggregate Org {
  key id: string(4)
  child Team [id: string(4)] unique { 1 name: string(12) }
  child Link [id: string(4)] unique { 1 peer: ref ../Team on delete keep }
}
profile all for service "svc" {
  consistency strong
  txn scope cross
  get Org/{id}/**
  insert Org
  insert Org/{id}/Team
  insert Org/{id}/Link
  update Org/{id}/Link/{l}
  delete Org/{id}/Team/{t}
}
"#;

#[test]
fn a_relative_reference_from_a_sibling_follows_the_new_key() {
    let t = T::with_schema("ren-relative", ORG);
    put(&t, "Org/O1", json!({}));
    put(&t, "Org/O1/Team/T1", json!({"name": "North"}));
    put(&t, "Org/O1/Link/L1", json!({"peer": "T1"}));
    rename(&t, "Org/O1/Team/T1", "Org/O1/Team/T9").unwrap();
    assert_eq!(field(&t, "Org/O1/Link/L1", "peer"), "T9");
    assert_eq!(field(&t, "Org/O1/Team/T9", "name"), "North");
    // A rename keeps the parent.
    put(&t, "Org/O2", json!({}));
    let e = rename(&t, "Org/O1/Team/T9", "Org/O2/Team/T9").unwrap_err();
    assert_eq!(e.status, 422, "{}", e.detail);
    assert_eq!(field(&t, "Org/O1/Link/L1", "peer"), "T9");
}

#[test]
fn more_referring_records_than_a_transaction_may_write_are_refused_whole() {
    // The bound of the issue's example: a transaction writes at most 16 records by default
    // (spec/native-protocol.md 4.11, `txn_limits.max_records`), and every referring record of
    // another aggregate record counts.
    let t = T::with_schema("ren-bound", SCHEMA);
    put(&t, "Customer/C1", json!({"name": "Ada"}));
    put(&t, "Customer/C1/Account/A1", json!({"label": "main"}));
    for i in 0..20 {
        put(&t, &format!("Payment/Q{i:02}"), json!({"account": "C1/A1", "payer": "C1"}));
    }
    let e = rename(&t, "Customer/C1", "Customer/C9").unwrap_err();
    assert_eq!(e.status, 413, "{}", e.detail);
    assert!(exists(&t, "Customer/C1") && !exists(&t, "Customer/C9"));
    assert_eq!(field(&t, "Payment/Q00", "account"), "C1/A1");
}
