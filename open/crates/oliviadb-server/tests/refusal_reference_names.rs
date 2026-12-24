// SPDX-License-Identifier: Apache-2.0
//! The value of a reference field in a refusal (spec/schema.md 6): a caller learns it only
//! when it wrote the field or reads it in clear. The expected texts follow from the profiles.

mod common;

use common::T;
use oliviadb_server::Problem;
use serde_json::{Value, json};

const SCHEMA: &str = r#"schema refnames version 1
aggregate Old { key id: string(8)  1 name: string(8) }
aggregate Res {
  key id: string(4)
  1 cust: ref Old on delete keep
  2 note: string(8)
  3 box: ref Box on delete keep optional
}
aggregate Box {
  key id: string(4)
  1 name: string(64)
  child Item [no: string(8)] unique { 1 v: string(4) }
}
profile boss for service "svc" {
  insert Box
  insert Box/{id}/Item
  insert Old
  insert Res
  get Old/{id}
  delete Old/{id}
  delete Box/{id}
}
profile excepted for service "excepted" {
  get Res/{id} except Res.cust
  update Res/{id}
}
profile masked for service "masked" {
  get Old/{id}
  get Box/{id}
  get Res/{id}
  update Res/{id}
  mask Res.cust redact
  mask Res.box redact
}
profile copier for service "copier" {
  txn scope cross
  get Box/{id}
  insert Box
}
profile sees for service "sees" {
  get Res/{id}
  update Res/{id}
}
"#;

fn seeded(name: &str) -> T {
    let t = T::with_schema(name, SCHEMA);
    t.ok("POST", "/v1/aggregates/Old/SECROLD", json!({"fields": {"name": "a"}}));
    t.ok("POST", "/v1/aggregates/Res/R1", json!({"fields": {"cust": "SECROLD", "note": "x"}}));
    t.ok("DELETE", "/v1/aggregates/Old/SECROLD", Value::Null);
    t
}

fn refused(t: &mut T, who: &str, fields: Value) -> Problem {
    t.caller.identity.principal = who.into();
    let e = t.txn(json!([{"op": "update", "path": "Res/R1", "fields": fields}])).unwrap_err();
    assert_eq!(e.status, 422, "{}", e.detail);
    e
}

fn all(e: &Problem) -> String {
    format!("{} {:?}", e.detail, e.members)
}

#[test]
fn a_reference_the_caller_may_not_see_is_not_shown_when_its_target_is_gone() {
    let mut t = seeded("rf-hidden");
    for who in ["excepted", "masked"] {
        let e = refused(&mut t, who, json!({"note": "y"}));
        assert!(!all(&e).contains("SECROLD"), "{who}: {}", all(&e));
        assert!(!all(&e).contains("ref-field"), "{who}: {}", all(&e));
    }
}

#[test]
fn a_caller_who_reads_the_reference_is_still_told_its_target() {
    let mut t = seeded("rf-seen");
    let e = refused(&mut t, "sees", json!({"note": "y"}));
    assert_eq!(e.detail, "Res: cust refers to Old/SECROLD, which does not exist");
    assert!(e.members.iter().any(|(n, v)| *n == "target" && v == "Old/SECROLD"), "{:?}", e.members);
    assert!(!all(&e).contains("ref-field"), "{}", all(&e));
}

#[test]
fn a_target_the_request_wrote_is_still_named() {
    let mut t = seeded("rf-own");
    for who in ["masked", "sees"] {
        let e = refused(&mut t, who, json!({"cust": "MYOWN"}));
        assert!(e.detail.contains("refers to Old/MYOWN, which does not exist"), "{who}: {}", e.detail);
    }
}

/// Only the paths and reference values of a request count as named by it: a text of a field
/// does not confirm which of the guesses in it is stored.
#[test]
fn a_guess_in_a_field_is_not_confirmed() {
    let mut t = seeded("rf-guess");
    t.ok("POST", "/v1/aggregates/Box/B1", json!({"fields": {"name": "n"}}));
    t.ok("POST", "/v1/aggregates/Box/B1/Item/SECRIT", json!({"fields": {"v": "v"}}));
    t.caller.identity.principal = "copier".into();
    let guesses = "Box/B1/Item/SECRIT";
    let ops = json!([
        {"op": "copy", "path": "Box/B1", "to": "Box/B2"},
        {"op": "insert", "path": "Box/B3", "fields": {"name": guesses}},
    ]);
    let e = t.txn(ops).unwrap_err();
    assert_eq!(e.status, 403, "{}", e.detail);
    assert!(!all(&e).contains("SECRIT"), "{}", all(&e));
}

/// A `read` of a hidden node succeeds with null: guesses in reads are not named by them.
#[test]
fn a_guess_in_a_read_is_not_confirmed() {
    let mut t = seeded("rf-read");
    t.ok("POST", "/v1/aggregates/Box/B1", json!({"fields": {"name": "n"}}));
    t.ok("POST", "/v1/aggregates/Box/B1/Item/SECRIT", json!({"fields": {"v": "v"}}));
    t.caller.identity.principal = "copier".into();
    let ops = json!([
        {"op": "read", "path": "Box/B1/Item/GUESS"},
        {"op": "read", "path": "Box/B1/Item/SECRIT"},
        {"op": "copy", "path": "Box/B1", "to": "Box/B2"},
    ]);
    let e = t.txn(ops).unwrap_err();
    assert_eq!(e.status, 403, "{}", e.detail);
    assert!(!all(&e).contains("SECRIT"), "{}", all(&e));
}

/// A hidden value stays hidden when it reads as a node the caller may read with a point or
/// colon after it, or as the name of a child type.
#[test]
fn a_hidden_value_that_reads_as_something_else_is_not_shown() {
    let mut shown = vec![];
    for (name, target, value) in [("rf-point", "Old/V1.", "V1."), ("rf-colon", "Old/V1:", "V1:"), ("rf-type", "Box/Item", "Item")] {
        let mut t = seeded(name);
        t.ok("POST", "/v1/aggregates/Old/V1", json!({"fields": {"name": "a"}}));
        t.ok("POST", &format!("/v1/aggregates/{target}"), json!({"fields": {"name": "a"}}));
        let field = if target.starts_with("Box") { "box" } else { "cust" };
        t.ok("POST", "/v1/aggregates/Res/R2", json!({"fields": {"cust": "V1", field: value, "note": "x"}}));
        t.ok("DELETE", &format!("/v1/aggregates/{target}"), Value::Null);
        t.caller.identity.principal = "masked".into();
        let e = t.txn(json!([{"op": "update", "path": "Res/R2", "fields": {"note": "y"}}])).unwrap_err();
        assert_eq!(e.status, 422, "{}", e.detail);
        if all(&e).contains(target) {
            shown.push(target);
        }
    }
    assert!(shown.is_empty(), "{shown:?}");
}
