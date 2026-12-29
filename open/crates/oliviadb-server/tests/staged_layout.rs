// SPDX-License-Identifier: Apache-2.0
//! A layout number is returned when the transaction that registered it aborts: nothing read in
//! that transaction is remembered under the number.
mod common;
use common::T;
use serde_json::json;

const SCHEMA: &str = r#"schema two version 1
aggregate Note {
 key id: string(4)
 1 text: string(8)
 2 more: string(8)
}
aggregate Count {
 key id: string(4)
 1 total: int64
 2 name: string(20)
 3 flag: bool
}
aggregate Pair {
 key id: string(4)
 1 debit: int64 optional
 2 credit: int64 optional
}
aggregate Turned {
 key id: string(4)
 3 paid: int64 optional
 4 due: int64 optional
}
aggregate Other {
 key id: string(4)
 1 a: int64
}
profile p for service "svc" {
 get Pair/{id}
 insert Pair
 update Pair/{id}
 get Turned/{id}
 insert Turned
 update Turned/{id}
 insert Other
 get Note/{id}
 insert Note
 update Note/{id}
 get Count/{id}
 insert Count
 update Count/{id}
 txn scope cross
}
"#;

#[test]
fn the_next_layout_under_the_number_of_an_aborted_one_is_read_as_itself() {
    let t = T::with_schema("staged-layout", SCHEMA);
    let aborted = t.txn(json!([
        {"op": "insert", "path": "Note/n1", "fields": {"text": "a", "more": "b"}},
        {"op": "update", "path": "Note/n1", "fields": {"text": "c"}},
        {"op": "update", "path": "Note/none", "fields": {"text": "c"}},
    ]));
    assert_eq!(aborted.unwrap_err().status, 404);
    let fields = json!({"total": 7, "name": "seven", "flag": true});
    let done = t.txn(json!([
        {"op": "insert", "path": "Count/k1", "fields": fields},
        {"op": "update", "path": "Count/k1", "fields": {"flag": false}},
    ]));
    let out = done.map(|_| t.ok("GET", "/v1/aggregates/Count/k1", serde_json::Value::Null)["fields"].clone());
    assert_eq!(out.map_err(|p| p.detail), Ok(json!({"total": 7, "name": "seven", "flag": false})));
}

/// The same with two types whose fields have the same value types under other numbers: the bytes
/// decode, so nothing fails, and an update would write back without what it did not read.
#[test]
fn a_type_with_alike_fields_loses_nothing_after_an_aborted_one() {
    let d = tempfile::tempdir().unwrap();
    let t = T::open(d.path(), SCHEMA, "master-9");
    let aborted = t.txn(json!([
        {"op": "insert", "path": "Count/k0", "fields": {"total": 1, "name": "x", "flag": true}},
        {"op": "insert", "path": "Pair/p0", "fields": {"debit": 1, "credit": 2}},
        {"op": "update", "path": "Pair/p0", "fields": {"debit": 3}},
        {"op": "update", "path": "Note/none", "fields": {"text": "c"}},
    ]));
    assert_eq!(aborted.unwrap_err().status, 404);
    // `Turned` takes the number `Count` would have had, then `Other` the one of `Pair`.
    t.ok("POST", "/v1/aggregates/Other/o1", json!({"fields": {"a": 1}}));
    t.txn(json!([
        {"op": "insert", "path": "Turned/t1", "fields": {"paid": 100, "due": 7}},
        {"op": "update", "path": "Turned/t1", "fields": {"paid": 101}},
    ]))
    .map_err(|p| p.detail)
    .unwrap();
    let out = t.ok("GET", "/v1/aggregates/Turned/t1", serde_json::Value::Null)["fields"].clone();
    assert_eq!(out, json!({"paid": 101, "due": 7}));
    // What was written, as a server that has cached nothing reads it.
    drop(t);
    let t = T::open(d.path(), SCHEMA, "master-9");
    assert_eq!(t.ok("GET", "/v1/aggregates/Turned/t1", serde_json::Value::Null)["fields"], out);
}

/// The staged record is read by a `read` operation of the aborted transaction, not by a write.
#[test]
fn a_read_in_the_aborted_transaction_leaves_nothing_behind() {
    let d = tempfile::tempdir().unwrap();
    let t = T::open(d.path(), SCHEMA, "master-9");
    let aborted = t.txn(json!([
        {"op": "insert", "path": "Count/k0", "fields": {"total": 1, "name": "x", "flag": true}},
        {"op": "insert", "path": "Pair/p0", "fields": {"debit": 1, "credit": 2}},
        {"op": "read", "path": "Pair/p0"},
        {"op": "update", "path": "Note/none", "fields": {"text": "c"}},
    ]));
    assert_eq!(aborted.unwrap_err().status, 404);
    t.ok("POST", "/v1/aggregates/Other/o1", json!({"fields": {"a": 1}}));
    t.txn(json!([
        {"op": "insert", "path": "Turned/t1", "fields": {"paid": 100, "due": 7}},
        {"op": "update", "path": "Turned/t1", "fields": {"paid": 101}},
    ]))
    .map_err(|p| p.detail)
    .unwrap();
    let out = t.ok("GET", "/v1/aggregates/Turned/t1", serde_json::Value::Null)["fields"].clone();
    assert_eq!(out, json!({"paid": 101, "due": 7}));
}
