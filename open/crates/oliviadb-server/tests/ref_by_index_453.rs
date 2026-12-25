// SPDX-License-Identifier: Apache-2.0
//! A `ref` that goes by a unique index (OliviaDB/oliviadb#453, spec/schema.md 4.16): the field
//! holds the value of the index, the write checks it through the index, and the reference does
//! not depend on where the target is. Expected results follow from the issue and from the rules
//! of a foreign key to a unique column (PostgreSQL 16 documentation, 5.4.5 "Foreign Keys": a
//! referencing column must name an existing value of a unique column; `RESTRICT` refuses the delete,
//! `CASCADE` deletes the referencing rows, a row referring to a value that is gone is not
//! re-attached to a row that gets the value later).

mod common;

use common::T;
use serde_json::{Value, json};

const SCHEMA: &str = r#"schema bank version 1
aggregate Customer {
  key id: string(8)
  1 name: string(20)
  child Account [number: string(8)] unique {
    1 iban: string(20)
    2 label: string(20) optional
  }
}
index account_by_iban on Customer/Account(iban) unique
aggregate Payment {
  key id: string(8)
  1 account: ref Customer/Account by account_by_iban on delete restrict
}
aggregate Memo {
  key id: string(8)
  1 account: ref Customer/Account by account_by_iban on delete cascade
}
aggregate Note {
  key id: string(8)
  1 account: ref Customer/Account by account_by_iban on delete keep
}
profile app for service "svc" {
  consistency strong
  txn scope cross
  get Customer/{id}/**
  get Payment/{id}
  get Memo/{id}
  get Note/{id}
  list Customer limit 10
  insert Customer
  insert Customer/{id}/Account
  insert Payment
  insert Memo
  insert Note
  update Customer/{id}/Account/{n}
  update Payment/{id}
  delete Customer/{id}
  delete Customer/{id}/Account/{n}
  delete Payment/{id}
  delete Memo/{id}
  delete Note/{id}
  lookup account_by_iban -> Customer
}
"#;

fn put(t: &T, p: &str, f: Value) {
    t.ok("POST", &format!("/v1/aggregates/{p}"), json!({"fields": f}));
}

fn seed(t: &T) {
    put(t, "Customer/C1", json!({"name": "Ada"}));
    put(t, "Customer/C1/Account/A1", json!({"iban": "DE01"}));
    put(t, "Customer/C1/Account/A2", json!({"iban": "DE02"}));
    put(t, "Customer/C2", json!({"name": "Bo"}));
}

fn exists(t: &T, p: &str) -> bool {
    match t.run("GET", &format!("/v1/aggregates/{p}"), Value::Null) {
        Ok(_) => true,
        Err(e) if e.status == 404 => false,
        Err(e) => panic!("{p}: {} {}", e.status, e.detail),
    }
}

#[test]
fn the_value_is_checked_through_the_index_and_stored_as_given() {
    let t = T::with_schema("rbi-write", SCHEMA);
    seed(&t);
    put(&t, "Payment/P1", json!({"account": "DE01"}));
    assert_eq!(t.ok("GET", "/v1/aggregates/Payment/P1", Value::Null)["fields"]["account"], "DE01");
    let e = t.run("POST", "/v1/aggregates/Payment/P2", json!({"fields": {"account": "XX99"}})).unwrap_err();
    assert_eq!(e.status, 422, "{}", e.detail);
    assert!(e.detail.contains("account_by_iban") && e.detail.contains("XX99"), "{}", e.detail);
    // A transaction is refused whole.
    let e = t
        .txn(json!([
            {"op": "insert", "path": "Payment/P3", "fields": {"account": "DE02"}},
            {"op": "insert", "path": "Payment/P4", "fields": {"account": "NOPE"}}
        ]))
        .unwrap_err();
    assert_eq!(e.status, 422, "{}", e.detail);
    assert!(!exists(&t, "Payment/P3"));
    // An update that names another value points the reference at the other node.
    t.ok("PATCH", "/v1/aggregates/Payment/P1", json!({"fields": {"account": "DE02"}}));
    t.ok("DELETE", "/v1/aggregates/Customer/C1/Account/A1", Value::Null);
    let e = t.run("DELETE", "/v1/aggregates/Customer/C1/Account/A2", Value::Null).unwrap_err();
    assert_eq!(e.status, 409, "{}", e.detail);
}

#[test]
fn restrict_cascade_and_keep_apply_to_the_node_the_value_names() {
    let t = T::with_schema("rbi-rules", SCHEMA);
    seed(&t);
    put(&t, "Payment/P1", json!({"account": "DE01"}));
    put(&t, "Memo/M1", json!({"account": "DE01"}));
    put(&t, "Note/N1", json!({"account": "DE01"}));
    // restrict: the payment names the account, so neither it nor its customer goes.
    let e = t.run("DELETE", "/v1/aggregates/Customer/C1/Account/A1", Value::Null).unwrap_err();
    assert_eq!(e.status, 409, "{}", e.detail);
    assert!(e.detail.contains("Payment/P1"), "{}", e.detail);
    let e = t.run("DELETE", "/v1/aggregates/Customer/C1", Value::Null).unwrap_err();
    assert_eq!(e.status, 409, "{}", e.detail);
    assert!(exists(&t, "Memo/M1") && exists(&t, "Customer/C1/Account/A1"));
    t.ok("DELETE", "/v1/aggregates/Payment/P1", Value::Null);
    // cascade: the memo goes with the account; keep: the note stays, its value names nothing.
    t.ok("DELETE", "/v1/aggregates/Customer/C1/Account/A1", Value::Null);
    assert!(!exists(&t, "Memo/M1"));
    assert_eq!(t.ok("GET", "/v1/aggregates/Note/N1", Value::Null)["fields"]["account"], "DE01");
    // A new account with the value does not take the note's reference over: deleting it is free.
    put(&t, "Customer/C2/Account/A9", json!({"iban": "DE01"}));
    t.ok("DELETE", "/v1/aggregates/Customer/C2/Account/A9", Value::Null);
}

#[test]
fn the_reference_stays_valid_when_the_target_moves() {
    let t = T::with_schema("rbi-move", SCHEMA);
    seed(&t);
    put(&t, "Payment/P1", json!({"account": "DE01"}));
    // The account moves to another customer: the stored value is not a path, so it is untouched.
    t.txn(json!([{"op": "move", "path": "Customer/C1/Account/A1", "to": "Customer/C2/Account/A1"}])).unwrap();
    assert_eq!(t.ok("GET", "/v1/aggregates/Payment/P1", Value::Null)["fields"]["account"], "DE01");
    assert!(exists(&t, "Customer/C2/Account/A1") && !exists(&t, "Customer/C1/Account/A1"));
    let l = t.ok("GET", "/v1/lookup/account_by_iban?key=DE01", Value::Null);
    assert_eq!(l["results"][0]["path"], "Customer/C2/Account/A1", "{l}");
    // The delete rule follows the node to its new place.
    let e = t.run("DELETE", "/v1/aggregates/Customer/C2/Account/A1", Value::Null).unwrap_err();
    assert_eq!(e.status, 409, "{}", e.detail);
    let e = t.run("DELETE", "/v1/aggregates/Customer/C2", Value::Null).unwrap_err();
    assert_eq!(e.status, 409, "{}", e.detail);
    // Nothing is left at the old place: C1 (without A1 now) is deleted freely, and a new C1 account
    // is not referred to by the payment.
    put(&t, "Customer/C1/Account/A1", json!({"iban": "DE77"}));
    t.ok("DELETE", "/v1/aggregates/Customer/C1", Value::Null);
    // A whole customer moves (a rename): the payment still names its account.
    t.txn(json!([{"op": "move", "path": "Customer/C2", "to": "Customer/C9"}])).unwrap();
    assert_eq!(t.ok("GET", "/v1/aggregates/Payment/P1", Value::Null)["fields"]["account"], "DE01");
    let e = t.run("DELETE", "/v1/aggregates/Customer/C9", Value::Null).unwrap_err();
    assert_eq!(e.status, 409, "{}", e.detail);
    t.ok("DELETE", "/v1/aggregates/Payment/P1", Value::Null);
    t.ok("DELETE", "/v1/aggregates/Customer/C9", Value::Null);
}

#[test]
fn the_value_of_the_index_does_not_change_while_a_reference_exists() {
    let t = T::with_schema("rbi-change", SCHEMA);
    seed(&t);
    put(&t, "Payment/P1", json!({"account": "DE01"}));
    let e = t.run("PATCH", "/v1/aggregates/Customer/C1/Account/A1", json!({"fields": {"iban": "DE11"}})).unwrap_err();
    assert_eq!(e.status, 409, "{}", e.detail);
    assert!(e.detail.contains("account_by_iban") && e.detail.contains("Payment/P1"), "{}", e.detail);
    assert_eq!(t.ok("GET", "/v1/aggregates/Customer/C1/Account/A1", Value::Null)["fields"]["iban"], "DE01");
    // Other fields of the account change freely; an account nobody refers to may change its value.
    t.ok("PATCH", "/v1/aggregates/Customer/C1/Account/A1", json!({"fields": {"label": "main"}}));
    t.ok("PATCH", "/v1/aggregates/Customer/C1/Account/A2", json!({"fields": {"iban": "DE22"}}));
    // Once the reference is gone, so is the restriction.
    t.ok("DELETE", "/v1/aggregates/Payment/P1", Value::Null);
    t.ok("PATCH", "/v1/aggregates/Customer/C1/Account/A1", json!({"fields": {"iban": "DE11"}}));
}
