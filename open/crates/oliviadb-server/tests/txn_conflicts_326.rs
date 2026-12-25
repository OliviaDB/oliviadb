// SPDX-License-Identifier: Apache-2.0
//! A 409 of a transaction lists every conflict it found (OliviaDB/oliviadb#326, spec/native-protocol.md 4.11,
//! "All conflicts of a transaction"). Expected values follow from the data written here: which keys exist and
//! which unique values are held.

mod common;

use common::T;
use serde_json::{Value, json};

const SCHEMA: &str = r#"schema probs version 1
aggregate Account {
  key id: string(4)
  1 ref: string(8)
  2 mail: string(16)
}
index account_ref on Account(ref) unique
index account_mail on Account(mail) unique
profile app for service "svc" {
  get Account/{id}
  insert Account
  update Account/{id}
}
"#;

fn member(p: &oliviadb_server::Problem, k: &str) -> Value {
    p.json()[k].clone()
}

fn setup(name: &str) -> T {
    let t = T::with_schema(name, SCHEMA);
    t.ok("POST", "/v1/aggregates/Account/A1", json!({"fields": {"ref": "r1", "mail": "a@x"}}));
    t.ok("POST", "/v1/aggregates/Account/A2", json!({"fields": {"ref": "r2", "mail": "b@x"}}));
    t
}

#[test]
fn every_conflict_of_the_transaction_is_listed_and_nothing_is_written() {
    let t = setup("c326-all");
    let e = t
        .txn(json!([
            {"op": "insert", "path": "Account/A3", "fields": {"ref": "r9", "mail": "c@x"}},
            {"op": "insert", "path": "Account/A4", "fields": {"ref": "r1", "mail": "b@x"}},
            {"op": "insert", "path": "Account/A1", "fields": {"ref": "r8", "mail": "d@x"}},
            {"op": "update", "path": "Account/A2", "fields": {"ref": "r9"}},
        ]))
        .unwrap_err();
    assert_eq!(e.status, 409, "{}", e.detail);
    // The problem's own members are those of the first conflict, as before.
    assert_eq!((member(&e, "op_index"), member(&e, "reason"), member(&e, "index")), (json!(1), json!("unique-index"), json!("account_ref")));
    assert_eq!(member(&e, "existing"), "Account/A1");
    assert_eq!(
        member(&e, "conflicts"),
        json!([
            {"op_index": 1, "reason": "unique-index", "path": "Account/A4", "index": "account_ref", "existing": "Account/A1"},
            {"op_index": 1, "reason": "unique-index", "path": "Account/A4", "index": "account_mail", "existing": "Account/A2"},
            {"op_index": 2, "reason": "exists", "path": "Account/A1", "existing": "Account/A1"},
            {"op_index": 3, "reason": "unique-index", "path": "Account/A2", "index": "account_ref", "existing": "Account/A3"},
        ])
    );
    assert_eq!(t.run("GET", "/v1/aggregates/Account/A3", Value::Null).unwrap_err().status, 404);
    assert_eq!(t.ok("GET", "/v1/aggregates/Account/A2", Value::Null)["fields"]["ref"], "r2");
}

#[test]
fn a_later_failure_of_another_kind_does_not_replace_the_conflict_and_the_list_is_bounded() {
    let t = setup("c326-later");
    let e = t
        .txn(json!([
            {"op": "insert", "path": "Account/A1", "fields": {"ref": "r7", "mail": "e@x"}},
            {"op": "update", "path": "Account/NOPE", "fields": {"ref": "x"}},
        ]))
        .unwrap_err();
    assert_eq!((e.status, member(&e, "op_index")), (409, json!(0)), "{}", e.detail);
    assert_eq!(member(&e, "conflicts").as_array().unwrap().len(), 1);
    let many: Vec<Value> =
        (0..40).map(|i| json!({"op": "insert", "path": "Account/A1", "fields": {"ref": format!("n{i}"), "mail": format!("n{i}")}})).collect();
    let e = t.txn(Value::Array(many)).unwrap_err();
    assert_eq!(member(&e, "conflicts").as_array().unwrap().len(), 32);
}
