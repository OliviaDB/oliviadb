// SPDX-License-Identifier: Apache-2.0
//! A condition may name a field of another node, `{"field", "of"}` (OliviaDB/oliviadb#321,
//! spec/native-protocol.md 4.11). Expected values follow from the data written here and from SQL's
//! three-valued logic, which 4.6 states: a comparison with an absent value is not true.

mod common;

use common::T;
use serde_json::{Value, json};

const SCHEMA: &str = r#"schema bank version 1
aggregate Account {
  key id: string(4)
  1 currency: string(3)
  2 balance: decimal(9,2)
  3 secret: string(8) optional
  4 limit: decimal(9,2) optional
}
profile app for service "svc" {
  get Account/{id} except Account.secret
  insert Account
  update Account/{id}
  txn scope cross
}
"#;

fn member(p: &oliviadb_server::Problem, k: &str) -> Value {
    p.json()[k].clone()
}

fn setup(name: &str) -> T {
    let t = T::with_schema(name, SCHEMA);
    for (id, c) in [("A1", "USD"), ("A2", "USD"), ("A3", "EUR")] {
        t.ok("POST", &format!("/v1/aggregates/Account/{id}"), json!({"fields": {"currency": c, "balance": "10.00"}}));
    }
    t
}

fn pay(t: &T, of: &str) -> Result<Value, oliviadb_server::Problem> {
    t.txn(json!([
        {"op": "update", "path": "Account/A1", "add": {"balance": "-1.00"},
         "where": [{"name": "currency", "cond": {"currency": {"eq": {"field": "currency", "of": of}}}}]},
    ]))
}

fn balance(t: &T, id: &str) -> Value {
    t.ok("GET", &format!("/v1/aggregates/Account/{id}"), Value::Null)["fields"]["balance"].clone()
}

#[test]
fn a_field_of_another_node_is_compared_in_the_same_request() {
    let t = setup("c321-of");
    pay(&t, "Account/A2").unwrap();
    assert_eq!(balance(&t, "A1"), "9.00");
    let e = pay(&t, "Account/A3").unwrap_err();
    assert_eq!((e.status, e.kind), (412, "condition-failed"), "{}", e.detail);
    assert_eq!((member(&e, "condition_name"), member(&e, "expected")), (json!("currency"), json!("EUR")));
    assert_eq!(balance(&t, "A1"), "9.00");
}

#[test]
fn the_other_node_is_as_the_earlier_operations_left_it_and_arithmetic_applies() {
    let t = setup("c321-of-after");
    let ops = |amount: &str| {
        json!([
            {"op": "update", "path": "Account/A2", "add": {"balance": amount}},
            {"op": "update", "path": "Account/A1", "add": {"balance": "-10.00"},
             "after": {"balance": {"ge": {"minus": ["10.00", {"field": "balance", "of": "Account/A2"}]}}}},
        ])
    };
    // A2 becomes 9.00: A1 may not go below 10.00 - 9.00 = 1.00, and would reach 0.00.
    let e = t.txn(ops("-1.00")).unwrap_err();
    assert_eq!((member(&e, "phase"), member(&e, "op_index")), (json!("after"), json!(1)), "{}", e.detail);
    // A2 becomes 20.00: the bound is -10.00.
    t.txn(ops("10.00")).unwrap();
    assert_eq!(balance(&t, "A1"), "0.00");
}

#[test]
fn what_cannot_be_read_is_refused_by_name() {
    let t = setup("c321-of-bad");
    let e = pay(&t, "Account/NO").unwrap_err();
    assert_eq!((e.status, member(&e, "reason"), member(&e, "path")), (404, json!("node-missing"), json!("Account/NO")), "{}", e.detail);
    let with = |operand: Value| t.txn(json!([{"op": "update", "path": "Account/A1", "add": {"balance": "-1.00"}, "where": {"currency": {"eq": operand}}}]));
    assert_eq!(with(json!({"field": "secret", "of": "Account/A2"})).unwrap_err().status, 403);
    let e = with(json!({"field": "nothing", "of": "Account/A2"})).unwrap_err();
    assert!(e.status == 422 && e.detail.contains("nothing"), "{}", e.detail);
    // An absent value is unknown, which is not true, and `not` of it is not true either.
    let absent = json!({"field": "limit", "of": "Account/A2"});
    // Not the test of absence that `eq null` is: `limit` of this node is absent too, and the answer is still unknown.
    let own_absent = [json!({"limit": {"eq": absent}}), json!({"limit": {"ne": absent}})];
    for cond in [json!({"balance": {"ge": absent}}), json!({"not": {"balance": {"ge": absent}}})].into_iter().chain(own_absent) {
        let e = t.txn(json!([{"op": "update", "path": "Account/A1", "add": {"balance": "-1.00"}, "where": cond}])).unwrap_err();
        assert_eq!(e.status, 412, "{}", e.detail);
    }
    assert_eq!(balance(&t, "A1"), "10.00");
}

const HIDING: &str = r#"schema bank version 1
aggregate Account {
  key id: string(4)
  1 currency: string(3)
  2 balance: decimal(9,2)
  3 region: string(2)
  4 next: int64
}
aggregate Slot { key n: int64  1 currency: string(3) }
profile admin for service "admin" { insert Account insert Slot }
profile rows for service "svc" {
  rows Account where region = "EU"
  get Account/{id}
  update Account/{id}
  txn scope cross
}
profile masked for service "masked" {
  get Account/{id} except Account.next
  get Slot/{n}
  update Account/{id}
  txn scope cross
}
"#;

fn hiding(name: &str) -> T {
    let mut t = T::with_schema(name, HIDING);
    t.caller.identity.principal = "admin".into();
    for (id, region) in [("A1", "EU"), ("A2", "US"), ("A3", "EU")] {
        let fields = json!({"currency": "USD", "balance": "10.00", "region": region, "next": 4240});
        t.ok("POST", &format!("/v1/aggregates/Account/{id}"), json!({"fields": fields}));
    }
    t
}

#[test]
fn a_hidden_other_node_reads_as_a_missing_one() {
    let mut t = hiding("c321-of-hidden");
    t.caller.identity.principal = "svc".into();
    let said = |of: &str| {
        let e = pay(&t, of).unwrap_err();
        (e.status, format!("{} {}", e.detail, e.json()).replace(of, "PATH"))
    };
    let (hidden, missing) = (said("Account/A2"), said("Account/NO"));
    assert_eq!(hidden, missing);
    assert!(hidden.0 == 404 && hidden.1.contains("PATH"), "{hidden:?}");
}

/// The request names `Slot/$s`; the number behind `$s` is a field the profile does not show.
#[test]
fn a_path_made_from_a_hidden_value_is_not_named() {
    let mut t = hiding("c321-of-bound");
    t.caller.identity.principal = "masked".into();
    let e = t
        .txn(json!([
            {"op": "update", "path": "Account/A1", "add": {"next": 1}, "as": "s"},
            {"op": "update", "path": "Account/A3", "add": {"balance": "-1.00"},
             "where": {"currency": {"eq": {"field": "currency", "of": "Slot/$s"}}}},
        ]))
        .unwrap_err();
    let said = format!("{} {}", e.detail, e.json());
    assert!(!said.contains("4241"), "{} {said}", e.status);
}
