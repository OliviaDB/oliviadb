// SPDX-License-Identifier: Apache-2.0
//! `check`: a precondition on field values in a transaction. Expected values follow from the
//! schema and the requests: the status a failed precondition is answered with (412,
//! `docs/network-api.md`), the members it names, the totals of postings that all pass.

mod common;

use common::T;
use serde_json::{Value, json};

#[test]
fn a_check_refuses_on_a_value_not_on_a_change() {
    let t = T::new("check");
    t.account("A1");
    let check = |w: Value| json!([{"op": "check", "path": "Account/A1", "where": w}, {"op": "update", "path": "Account/A1", "add": {"balance": "1.00"}}]);
    // The status is open: the posting goes through.
    t.txn(check(json!({"status": "open"}))).unwrap();
    // Comparisons: balance is 1.00 now.
    t.txn(check(json!({"balance": {"ge": "1.00"}, "status": {"ne": "closed"}}))).unwrap();
    assert_eq!(t.ok("GET", "/v1/aggregates/Account/A1", Value::Null)["fields"]["balance"], "2.00");
    let e = t.txn(check(json!({"balance": {"gt": "2.00"}}))).unwrap_err();
    assert_eq!(e.status, 412, "{}", e.detail);
    assert_eq!(e.kind, "precondition-failed");
    let j = e.json();
    assert_eq!(
        (j["path"].clone(), j["field"].clone(), j["op"].clone(), j["expected"].clone()),
        (json!("Account/A1"), json!("balance"), json!("gt"), json!("2.00"))
    );
    // A closed account refuses; the add in the same request was not applied.
    t.ok("PATCH", "/v1/aggregates/Account/A1", json!({"fields": {"status": "closed"}}));
    let e = t.txn(check(json!({"status": "open"}))).unwrap_err();
    assert_eq!(e.status, 412);
    assert_eq!(e.json()["field"], "status");
    assert_eq!(t.ok("GET", "/v1/aggregates/Account/A1", Value::Null)["fields"]["balance"], "2.00");
    // Not a request that can be answered: a missing node, no such field, an order of an enum,
    // a masked field (its value would be told by the answer), an empty where.
    let one = |p: &str, w: Value| t.txn(json!([{"op": "check", "path": p, "where": w}])).unwrap_err().status;
    assert_eq!(one("Account/NOPE", json!({"status": "open"})), 404);
    assert_eq!(one("Account/A1", json!({"nope": 1})), 422);
    assert_eq!(one("Account/A1", json!({"status": {"gt": "A"}})), 422);
    assert_eq!(one("Account/A1", json!({"owner": "Ada Lovelace"})), 403);
    assert_eq!(one("Account/A1", json!({})), 422);
}

#[test]
fn a_check_does_not_fail_when_another_field_of_the_node_changes() {
    let t = T::new("checkhot");
    t.account("A1");
    // The precondition of issue 18: every posting changes the balance, the check is on the
    // status, which no one changes: no posting is refused.
    std::thread::scope(|s| {
        for _ in 0..8 {
            let t = &t;
            s.spawn(move || {
                for _ in 0..10 {
                    t.txn(json!([
                        {"op": "check", "path": "Account/A1", "where": {"status": "open"}},
                        {"op": "update", "path": "Account/A1", "add": {"balance": "1.00"}},
                    ]))
                    .unwrap_or_else(|e| panic!("{} {}", e.status, e.detail));
                }
            });
        }
    });
    assert_eq!(t.ok("GET", "/v1/aggregates/Account/A1", Value::Null)["fields"]["balance"], "80.00");
}
