// SPDX-License-Identifier: Apache-2.0
//! Native transactions: a value taken inside the transaction (`update` with `add` and `as`,
//! used as `$name` in a later path). Expected values follow from the schema and the requests:
//! sums of the numbers added, the keys they make, the status a request must be refused with
//! (`docs/network-api.md`).

mod common;

use common::T;
use oliviadb_server::Problem;
use serde_json::{Value, json};

/// A posting that needs a number: the next key of the account's entries is taken in the
/// transaction (issue 17).
fn post(t: &T, acct: &str, amount: &str, tag: &str) -> Result<Value, Problem> {
    t.txn(json!([
        {"op": "update", "path": format!("Account/{acct}"), "add": {"next_seq": 1, "balance": amount}, "as": {"s": "next_seq"}},
        {"op": "insert", "path": format!("Account/{acct}/Entry/$s"), "fields": {"amount": amount, "tag": tag}},
    ]))
}

#[test]
fn a_value_added_in_the_transaction_is_the_key_of_a_later_operation() {
    let t = T::new("seq");
    t.account("A1");
    let r = post(&t, "A1", "10.00", "t1").unwrap();
    // The new value of every field added to comes back (those the profile shows).
    assert_eq!(r["results"][0]["values"], json!({"next_seq": 1, "balance": "10.00"}));
    assert_eq!(r["results"][1]["path"], "Account/A1/Entry/1");
    post(&t, "A1", "5.50", "t2").unwrap();
    let e = t.ok("GET", "/v1/aggregates/Account/A1/Entry/2", Value::Null);
    assert_eq!(e["fields"]["amount"], "5.50");
    assert_eq!(t.ok("GET", "/v1/aggregates/Account/A1", Value::Null)["fields"]["balance"], "15.50");
    // One field added to: `as` may be a plain name.
    let r = t
        .txn(json!([
            {"op": "update", "path": "Account/A1", "add": {"next_seq": 1}, "as": "n"},
            {"op": "insert", "path": "Account/A1/Entry/$n", "fields": {"amount": "0.00", "tag": "t3"}},
        ]))
        .unwrap();
    assert_eq!(r["results"][1]["path"], "Account/A1/Entry/3");
}

#[test]
fn postings_on_one_account_at_once_get_distinct_numbers_and_none_is_refused() {
    let t = T::new("hot");
    t.account("A1");
    // 8 threads of 10 postings on one hot account: the transaction is retried by the
    // server on a conflict, so no client sees a 412 and the numbers are 1..=80.
    std::thread::scope(|s| {
        for th in 0..8 {
            let t = &t;
            s.spawn(move || {
                for i in 0..10 {
                    post(t, "A1", "1.00", &format!("{th}-{i}")).unwrap_or_else(|e| panic!("{} {}", e.status, e.detail));
                }
            });
        }
    });
    let a = t.ok("GET", "/v1/aggregates/Account/A1", Value::Null);
    assert_eq!((a["fields"]["next_seq"].clone(), a["fields"]["balance"].clone()), (json!(80), json!("80.00")));
    for n in [1, 40, 80] {
        t.ok("GET", &format!("/v1/aggregates/Account/A1/Entry/{n}"), Value::Null);
    }
    assert_eq!(t.run("GET", "/v1/aggregates/Account/A1/Entry/81", Value::Null).unwrap_err().status, 404);
}

#[test]
fn a_bound_name_is_checked_before_anything_is_done() {
    let t = T::new("bind");
    t.account("A1");
    let bad = |ops: Value| t.txn(ops).unwrap_err();
    // Used before it is bound, never bound, bound twice, several added fields and no field
    // named, a field not in add, a bound value the profile masks or does not let change.
    let e = bad(json!([{"op": "insert", "path": "Account/A1/Entry/$s", "fields": {"amount": "1.00", "tag": "x"}}]));
    assert_eq!(e.status, 422, "{}", e.detail);
    let upd = |as_: Value, add: Value| json!([{"op": "update", "path": "Account/A1", "add": add, "as": as_}]);
    assert_eq!(bad(upd(json!("s"), json!({"next_seq": 1, "balance": 1}))).status, 422);
    assert_eq!(bad(upd(json!({"s": "owner"}), json!({"next_seq": 1}))).status, 422);
    assert_eq!(bad(upd(json!("9bad"), json!({"next_seq": 1}))).status, 422);
    assert_eq!(bad(json!([{"op": "update", "path": "Account/A1", "fields": {"status": "closed"}, "as": "s"}])).status, 422);
    let twice = json!([
        {"op": "update", "path": "Account/A1", "add": {"next_seq": 1}, "as": "s"},
        {"op": "update", "path": "Account/A1", "add": {"balance": 1}, "as": "s"},
    ]);
    assert_eq!(bad(twice).status, 422);
    // Nothing of those was done.
    assert_eq!(t.ok("GET", "/v1/aggregates/Account/A1", Value::Null)["fields"]["next_seq"], 0);
}
