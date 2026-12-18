// SPDX-License-Identifier: Apache-2.0
//! A required `ref` refuses the empty text, an optional one stores it as null
//! (OliviaDB/oliviadb#449). Expected results follow from docs/schema-language.md: a required field
//! must have a value, and the empty text names no target.

mod common;

use common::T;
use serde_json::{Value, json};

const SCHEMA: &str = r#"schema empref version 1
aggregate Boss {
  key id: string(12)
  1 name: string(40)
}
aggregate Emp {
  key id: string(12)
  1 name: string(40)
  2 manager: ref Boss on delete keep
  3 mentor: ref Emp on delete keep optional
}
profile app for service "svc" {
  insert Boss
  insert Emp
  update Emp/{id}
  get Emp/{id}
}
"#;

#[test]
fn a_required_ref_refuses_the_empty_text_and_an_optional_one_stores_null() {
    let t = T::with_schema("emptyref", SCHEMA);
    t.ok("POST", "/v1/aggregates/Boss/B1", json!({"fields": {"name": "Boss"}}));
    t.ok("POST", "/v1/aggregates/Emp/E1", json!({"fields": {"name": "Ann", "manager": "B1"}}));
    // Insert, update, put and a transaction: refused, naming the field.
    let e = t.run("POST", "/v1/aggregates/Emp/E2", json!({"fields": {"name": "Bob", "manager": ""}})).unwrap_err();
    assert_eq!(e.status, 422, "{}", e.detail);
    let e = t.run("PATCH", "/v1/aggregates/Emp/E1", json!({"fields": {"manager": ""}})).unwrap_err();
    assert_eq!(e.status, 422, "{}", e.detail);
    let e = t.txn(json!([{"op": "insert", "path": "Emp/E3", "fields": {"name": "Cy", "manager": ""}}])).unwrap_err();
    assert_eq!(e.status, 422, "{}", e.detail);
    assert!(e.detail.contains("manager"), "{}", e.detail);
    assert_eq!(t.ok("GET", "/v1/aggregates/Emp/E1", Value::Null)["fields"]["manager"], "B1");
    // An optional ref given "" is no reference: it reads as null.
    t.ok("POST", "/v1/aggregates/Emp/E4", json!({"fields": {"name": "Dee", "manager": "B1", "mentor": ""}}));
    assert_eq!(t.ok("GET", "/v1/aggregates/Emp/E4", Value::Null)["fields"]["mentor"], Value::Null);
}
