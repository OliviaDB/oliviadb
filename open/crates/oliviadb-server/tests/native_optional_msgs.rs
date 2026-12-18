// SPDX-License-Identifier: Apache-2.0
//! The messages of an optional field with no value (issue 280): `add` to it, and a `check` that it is
//! not null. Expected texts follow from the schema language's rule that an optional field may have no
//! value (spec/schema.md 3) and that `add` adds to a value (docs/network-api.md, `add`).

mod common;

use common::T;
use serde_json::{Value, json};

const SCHEMA: &str = r#"schema o version 1
aggregate Customer {
  key id: string(4)
  1 name: string(20)
  2 credit: int32 optional
  3 phone: string(12) optional
}
profile p for service "svc" {
  get Customer/{id}
  insert Customer
  update Customer/{id}
}
"#;

#[test]
fn add_to_an_absent_optional_field_says_the_field_has_no_value() {
    let t = T::with_schema("optmsg-add", SCHEMA);
    t.ok("POST", "/v1/aggregates/Customer/C1", json!({"fields": {"name": "n"}}));
    let e = t.txn(json!([{"op": "update", "path": "Customer/C1", "add": {"credit": 1}}])).unwrap_err();
    assert_eq!(e.status, 422);
    assert!(e.detail.contains("add credit: Customer/C1 has no value of it"), "{}", e.detail);
    // With a value it adds.
    t.txn(json!([{"op": "update", "path": "Customer/C1", "fields": {"credit": 5}}])).unwrap();
    t.txn(json!([{"op": "update", "path": "Customer/C1", "add": {"credit": 1}}])).unwrap();
    assert_eq!(t.ok("GET", "/v1/aggregates/Customer/C1", Value::Null)["fields"]["credit"], 6);
}

#[test]
fn a_failed_null_check_names_null_not_the_empty_text() {
    let t = T::with_schema("optmsg-check", SCHEMA);
    t.ok("POST", "/v1/aggregates/Customer/C1", json!({"fields": {"name": "n"}}));
    let e = t.txn(json!([{"op": "check", "path": "Customer/C1", "where": {"phone": {"ne": null}}}])).unwrap_err();
    assert_eq!(e.status, 412);
    assert!(e.detail.ends_with("phone is not ne null"), "{}", e.detail);
}
