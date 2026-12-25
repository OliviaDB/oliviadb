// SPDX-License-Identifier: Apache-2.0
//! Conditions declared in the schema and asked for by name (OliviaDB/oliviadb#321, spec/schema.md
//! 4.21). Expected values: the declaration's own text; a condition holds only when true (unknown is
//! not true), and a refused write changes nothing.

mod common;

use common::{SCHEMA, T};
use serde_json::{Value, json};

fn t(name: &str) -> T {
    let s = SCHEMA
        .replace(
            "  child Entry",
            "  condition open: status = open\n  condition funds: after balance >= -peer_limit\n  condition owned: owner = \"Ada Lovelace\"\n  condition funded: after balance >= 0\n  condition empty: balance = 0\n  child Entry",
        )
        .replace("balance >= -peer_limit", "balance >= -coalesce(next_seq, 0)")
        .replace("  insert Account\n", "  insert Account\n  delete Account/{id}\n");
    let t = T::with_schema(name, &s);
    t.account("A1");
    t
}

fn update(t: &T, add: &str, require: Value) -> Result<Value, oliviadb_server::Problem> {
    t.txn(json!([{"op": "update", "path": "Account/A1", "add": {"balance": add}, "require": require}]))
}

fn balance(t: &T) -> String {
    t.ok("GET", "/v1/aggregates/Account/A1", Value::Null)["fields"]["balance"].as_str().unwrap().to_string()
}

fn member(p: &oliviadb_server::Problem, name: &str) -> Value {
    p.json()[name].clone()
}

#[test]
fn a_write_is_done_when_every_condition_asked_for_holds() {
    let t = t("c321-holds");
    update(&t, "5.00", json!(["open", "funds"])).unwrap();
    assert_eq!(balance(&t), "5.00");
}

#[test]
fn the_refusal_names_the_condition_and_its_phase() {
    let t = t("c321-refused");
    let e = update(&t, "-1.00", json!(["open", "funds"])).unwrap_err();
    assert_eq!((e.status, e.kind), (412, "condition-failed"), "{}", e.detail);
    assert_eq!(member(&e, "condition_name"), "funds");
    assert_eq!(member(&e, "phase"), "after");
    assert_eq!(member(&e, "condition"), 1);
    assert_eq!(member(&e, "declared"), true);
    assert_eq!(member(&e, "op_index"), 0);
    assert_eq!(member(&e, "path"), "Account/A1");
    assert_eq!(balance(&t), "0.00");
    // Before the change: the condition is about the node as it is.
    update(&t, "1.00", json!(["empty"])).unwrap();
    let e = update(&t, "-1.00", json!(["empty"])).unwrap_err();
    assert_eq!((member(&e, "condition_name"), member(&e, "phase")), (json!("empty"), json!("where")));
    // Without asking, nothing is enforced.
    t.txn(json!([{"op": "update", "path": "Account/A1", "add": {"balance": "-9.00"}}])).unwrap();
}

#[test]
fn delete_and_single_node_writes_take_require() {
    let t = t("c321-delete");
    update(&t, "2.00", json!([])).unwrap_err();
    t.ok("PATCH", "/v1/aggregates/Account/A1", json!({"add": {"balance": "2.00"}, "require": ["open"]}));
    let e = t.run("DELETE", "/v1/aggregates/Account/A1", json!({"require": ["empty"]})).unwrap_err();
    assert_eq!(member(&e, "condition_name"), "empty");
    assert_eq!(balance(&t), "2.00");
}

#[test]
fn a_request_that_names_no_declared_condition_is_an_error() {
    let t = t("c321-unknown");
    for (ops, what) in [
        (json!([{"op": "update", "path": "Account/A1", "add": {"balance": "1.00"}, "require": ["closed"]}]), "closed"),
        (json!([{"op": "update", "path": "Account/A1", "add": {"balance": "1.00"}, "require": ["open", "open"]}]), "twice"),
        (json!([{"op": "delete", "path": "Account/A1", "require": ["funds"]}]), "after"),
        (json!([{"op": "insert", "path": "Account/A2", "fields": {}, "require": ["open"]}]), "require"),
    ] {
        let e = t.txn(ops).unwrap_err();
        assert_eq!(e.status, 422, "{what}: {}", e.detail);
        assert!(e.detail.contains(what), "{what}: {}", e.detail);
    }
    assert_eq!(balance(&t), "0.00");
}

#[test]
fn a_put_that_would_create_the_node_fails_a_condition_on_it() {
    let t = t("c321-put");
    let fields = json!({"balance": "0.00", "next_seq": 0, "status": "open", "owner": "x", "peer": ""});
    let e = t.txn(json!([{"op": "put", "path": "Account/A9", "fields": fields, "require": ["open"]}])).unwrap_err();
    assert_eq!((e.status, member(&e, "condition_name"), member(&e, "reason")), (412, json!("open"), json!("node-missing")), "{}", e.detail);
}

#[test]
fn a_condition_over_a_masked_field_is_refused_as_where_is() {
    let t = t("c321-masked");
    let e = update(&t, "1.00", json!(["owned"])).unwrap_err();
    assert_eq!(e.status, 403, "{}", e.detail);
    assert_eq!(balance(&t), "0.00");
}
