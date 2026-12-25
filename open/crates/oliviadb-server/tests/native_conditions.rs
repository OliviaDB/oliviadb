// SPDX-License-Identifier: Apache-2.0
//! Conditions on a write: `where` (before), `after` (on the new value), `if_version` with `scope`
//! (the node, or its subtree), operands that are fields or arithmetic, `returning`, and the place of a
//! refusal in the request (`op_index`, `condition`, `condition_name`). Expected values follow from the
//! schema and the requests (spec/native-protocol.md 4.11): a balance of 10.00 with an overdraft of 5.00
//! allows a debit to -5.00 and not to -5.01; SQL's three-valued logic (PostgreSQL, "Comparison Functions
//! and Operators") makes a comparison with an absent value not true.

mod common;

use common::T;
use serde_json::{Value, json};

const SCHEMA: &str = r#"schema cond version 1
aggregate Account {
  key id: string(4)
  1 balance: decimal(9,2)
  2 overdraft: decimal(9,2) optional
  3 status: enum { open = "O", closed = "C" }
  4 owner: string(20)
  5 hits: int64
  child Entry [seq: int64] unique {
    1 amount: decimal(9,2)
  }
}
profile teller for service "svc" {
  get Account/{id}
  get Account/{id}/Entry/{seq}
  insert Account
  update Account/{id}
  delete Account/{id}
  insert Account/{id}/Entry
  update Account/{id}/Entry/{seq}
  delete Account/{id}/Entry/{seq}
  mask Account.owner partial(2)
}
"#;

fn setup(name: &str) -> T {
    let t = T::with_schema(name, SCHEMA);
    t.ok(
        "POST",
        "/v1/aggregates/Account/A1",
        json!({"fields": {"balance": "10.00", "overdraft": "5.00", "status": "open", "owner": "Ada Lovelace", "hits": 0}}),
    );
    t
}

fn debit(amount: &str) -> Value {
    json!([{
        "op": "update", "path": "Account/A1", "add": {"balance": amount},
        "where": [{"name": "open", "cond": {"status": "open"}}],
        "after": [{"name": "funds", "cond": {"balance": {"ge": {"neg": {"coalesce": [{"field": "overdraft"}, "0.00"]}}}}}],
    }])
}

fn balance(t: &T) -> Value {
    t.ok("GET", "/v1/aggregates/Account/A1", Value::Null)["fields"]["balance"].clone()
}

#[test]
fn an_after_condition_compares_the_new_value_with_a_field_of_the_node() {
    let t = setup("cond-after");
    // 10.00 - 15.00 = -5.00 >= -5.00: allowed. One cent more is refused and nothing is written.
    t.txn(debit("-15.00")).unwrap();
    assert_eq!(balance(&t), "-5.00");
    let e = t.txn(debit("-0.01")).unwrap_err();
    assert_eq!((e.status, e.kind), (412, "condition-failed"));
    let j = e.json();
    assert_eq!(
        (j["phase"].clone(), j["condition"].clone(), j["condition_name"].clone(), j["op_index"].clone()),
        (json!("after"), json!(0), json!("funds"), json!(0))
    );
    assert_eq!(j["path"], "Account/A1");
    assert_eq!(balance(&t), "-5.00");
}

#[test]
fn a_where_condition_names_the_failed_condition_and_the_operation() {
    let t = setup("cond-where");
    t.ok("PATCH", "/v1/aggregates/Account/A1", json!({"fields": {"status": "closed"}}));
    // The failing operation is the second of the request; the first one is rolled back.
    let ops = json!([{"op": "update", "path": "Account/A1", "add": {"hits": 1}}, debit("-1.00")[0].clone()]);
    let e = t.txn(ops).unwrap_err();
    assert_eq!((e.status, e.kind), (412, "condition-failed"));
    let j = e.json();
    assert_eq!(
        (j["phase"].clone(), j["condition"].clone(), j["condition_name"].clone(), j["op_index"].clone()),
        (json!("where"), json!(0), json!("open"), json!(1))
    );
    // The comparison that failed, as `check` names it.
    assert_eq!((j["field"].clone(), j["op"].clone(), j["expected"].clone()), (json!("status"), json!("eq"), json!("open")));
    assert_eq!(t.ok("GET", "/v1/aggregates/Account/A1", Value::Null)["fields"]["hits"], 0);
    // An unnamed object is condition 0; in a list the index is the place, and a second one fails on its own.
    let e = t.txn(json!([{"op": "update", "path": "Account/A1", "add": {"hits": 1}, "where": [{"status": "closed"}, {"hits": {"gt": 0}}]}])).unwrap_err();
    let j = e.json();
    assert_eq!((j["condition"].clone(), j.get("condition_name").cloned()), (json!(1), None));
}

#[test]
fn arithmetic_and_absent_values_follow_sql() {
    let t = setup("cond-arith");
    t.ok("POST", "/v1/aggregates/Account/A2", json!({"fields": {"balance": "1.00", "status": "open", "owner": "Bob", "hits": 3}}));
    let w = |id: &str, cond: Value| t.txn(json!([{"op": "update", "path": format!("Account/{id}"), "add": {"hits": 1}, "where": cond}]));
    // balance - 2.00 = -1.00 < 0 (plus, minus, neg).
    w("A1", json!({"balance": {"eq": {"minus": [{"field": "balance"}, "0.00"]}}})).unwrap();
    w("A1", json!({"balance": {"eq": {"plus": [{"field": "balance"}, "0.00"]}}})).unwrap();
    w("A1", json!({"balance": {"gt": {"neg": "10.00"}}})).unwrap();
    // A2 has no overdraft: a comparison with it is unknown, so it is not true; coalesce makes it a value.
    assert_eq!(w("A2", json!({"balance": {"ge": {"field": "overdraft"}}})).unwrap_err().status, 412);
    assert_eq!(w("A2", json!({"not": {"balance": {"ge": {"field": "overdraft"}}}})).unwrap_err().status, 412);
    w("A2", json!({"balance": {"ge": {"coalesce": [{"field": "overdraft"}, "0.00"]}}})).unwrap();
    // Refused before anything is done: a value that is not a decimal, a field that is masked, arithmetic on text,
    // an operand with two keys.
    assert_eq!(w("A1", json!({"balance": {"ge": {"neg": "banana"}}})).unwrap_err().status, 422);
    assert_eq!(w("A1", json!({"balance": {"ge": {"field": "owner"}}})).unwrap_err().status, 403);
    assert_eq!(w("A1", json!({"status": {"eq": {"neg": "x"}}})).unwrap_err().status, 422);
    assert_eq!(w("A1", json!({"balance": {"ge": {"neg": "1.00", "field": "balance"}}})).unwrap_err().status, 422);
    // A decimal beyond 38 digits is an error, not a wrapped number.
    assert_eq!(w("A1", json!({"balance": {"ge": {"plus": [{"field": "balance"}, "99999999999999999999999999999999999999.00"]}}})).unwrap_err().status, 422);
}

#[test]
fn a_put_that_creates_has_no_node_for_a_where_to_hold_of() {
    let t = setup("cond-put");
    let put = |where_: Value| {
        t.txn(json!([{"op": "put", "path": "Account/A9", "fields": {"balance": "1.00", "status": "open", "owner": "Z", "hits": 0}, "where": where_}]))
    };
    let e = put(json!({"status": "open"})).unwrap_err();
    assert_eq!((e.status, e.kind), (412, "condition-failed"));
    // `after` holds of the node as the put leaves it, created or not.
    t.txn(json!([{"op": "put", "path": "Account/A9", "fields": {"balance": "1.00", "status": "open", "owner": "Z", "hits": 0}, "after": {"balance": {"ge": "1.00"}}}])).unwrap();
    let e = t.txn(json!([{"op": "put", "path": "Account/A9", "fields": {"balance": "0.50", "status": "open", "owner": "Z", "hits": 0}, "after": {"balance": {"ge": "1.00"}}}])).unwrap_err();
    assert_eq!(e.kind, "condition-failed");
}

#[test]
fn if_version_refuses_a_lost_update_and_a_subtree_guard_sees_a_changed_child() {
    let t = setup("cond-version");
    let read = t.ok("GET", "/v1/aggregates/Account/A1", Value::Null);
    let v = read["version"].clone();
    // A child is posted: the node itself is not changed, its subtree is.
    t.ok("POST", "/v1/aggregates/Account/A1/Entry/1", json!({"fields": {"amount": "1.00"}}));
    let node = json!([{"op": "update", "path": "Account/A1", "fields": {"hits": 1}, "if_version": v}]);
    t.txn(node).unwrap();
    // The node changed by that update: its own version guard now refuses.
    let e = t.txn(json!([{"op": "update", "path": "Account/A1", "fields": {"hits": 2}, "if_version": v}])).unwrap_err();
    assert_eq!((e.status, e.kind), (412, "precondition-failed"));
    assert_eq!((e.json()["reason"].clone(), e.json()["op_index"].clone()), (json!("changed"), json!(0)));
    // The subtree guard: read the version, change a child, and the stale delete of the parent is refused.
    let v2 = t.ok("GET", "/v1/aggregates/Account/A1", Value::Null)["version"].clone();
    t.ok("PATCH", "/v1/aggregates/Account/A1/Entry/1", json!({"fields": {"amount": "2.00"}}));
    let del = |scope: Value| t.txn(json!([{"op": "delete", "path": "Account/A1", "if_version": v2, "scope": scope}]));
    let e = del(json!("aggregate")).unwrap_err();
    assert_eq!((e.status, e.kind), (412, "precondition-failed"));
    assert_eq!(e.json()["scope"], "aggregate");
    assert!(t.run("GET", "/v1/aggregates/Account/A1/Entry/1", Value::Null).is_ok(), "nothing was deleted");
    // `unchanged` takes the same scope; a child added since (a phantom) is a change too.
    let v3 = t.ok("GET", "/v1/aggregates/Account/A1", Value::Null)["version"].clone();
    let unch = |scope: &str| t.txn(json!([{"op": "unchanged", "path": "Account/A1", "since": v3, "scope": scope}]));
    unch("aggregate").unwrap();
    t.ok("POST", "/v1/aggregates/Account/A1/Entry/2", json!({"fields": {"amount": "3.00"}}));
    assert_eq!(unch("aggregate").unwrap_err().status, 412);
    unch("node").unwrap();
    // A child removed since is a change as well.
    let v4 = t.ok("GET", "/v1/aggregates/Account/A1", Value::Null)["version"].clone();
    t.ok("DELETE", "/v1/aggregates/Account/A1/Entry/2", Value::Null);
    let e = t.txn(json!([{"op": "unchanged", "path": "Account/A1", "since": v4, "scope": "aggregate"}])).unwrap_err();
    assert_eq!(e.status, 412);
    // With nothing changed since, the guarded delete goes through.
    let v5 = t.ok("GET", "/v1/aggregates/Account/A1", Value::Null)["version"].clone();
    t.txn(json!([{"op": "delete", "path": "Account/A1", "if_version": v5, "scope": "aggregate"}])).unwrap();
}

#[test]
fn returning_answers_fields_of_the_node_after_the_operation() {
    let t = setup("cond-returning");
    let r = t.txn(json!([{"op": "update", "path": "Account/A1", "add": {"balance": "1.00"}, "returning": ["hits", "status"]}])).unwrap();
    let r0 = &r["results"][0];
    assert_eq!(r0["values"], json!({"balance": "11.00", "hits": 0, "status": "open"}));
    // true: every field the profile shows (the owner is masked, so it is not among them).
    let r = t.txn(json!([{"op": "update", "path": "Account/A1", "fields": {"hits": 4}, "returning": true}])).unwrap();
    let v = &r["results"][0]["values"];
    assert_eq!((v["hits"].clone(), v["balance"].clone(), v.get("owner").cloned()), (json!(4), json!("11.00"), None));
    // A masked field named is refused, not left out; so is a field the type does not have.
    assert_eq!(t.txn(json!([{"op": "update", "path": "Account/A1", "fields": {"hits": 5}, "returning": ["owner"]}])).unwrap_err().status, 403);
    assert_eq!(t.txn(json!([{"op": "update", "path": "Account/A1", "fields": {"hits": 5}, "returning": ["nope"]}])).unwrap_err().status, 422);
}

#[test]
fn a_single_patch_or_put_answers_returning_as_a_transaction_does() {
    // spec/native-protocol.md, "returning": the answer's `values` holds the fields after the operation.
    let t = setup("cond-returning-http");
    let r = t.ok("PATCH", "/v1/aggregates/Account/A1", json!({"fields": {"hits": 4}, "returning": ["hits", "status"]}));
    assert_eq!(r["values"], json!({"hits": 4, "status": "open"}));
    let r = t.ok("PATCH", "/v1/aggregates/Account/A1", json!({"add": {"balance": "1.00"}, "returning": true}));
    assert_eq!((r["values"]["balance"].clone(), r["values"]["hits"].clone()), (json!("11.00"), json!(4)));
    // Without `returning` the answer is as it was.
    let r = t.ok("PATCH", "/v1/aggregates/Account/A1", json!({"fields": {"hits": 5}}));
    assert!(r.get("values").is_none());
    // An `add` answers the new value of the field it added to, with no `returning` (issue 583, docs network-api).
    let r = t.ok("PATCH", "/v1/aggregates/Account/A1", json!({"add": {"balance": "1.00"}}));
    assert_eq!(r["values"], json!({"balance": "12.00"}));
    // PUT answers the same way.
    let r = t.ok("PUT", "/v1/aggregates/Account/A1", json!({"fields": {"balance": "2.00", "status": "open", "owner": "Z", "hits": 6}, "returning": ["hits"]}));
    assert_eq!(r["values"], json!({"hits": 6}));
}

#[test]
fn refusals_say_which_operation_and_why() {
    let t = setup("cond-provenance");
    let e = t.txn(json!([{"op": "update", "path": "Account/A1", "add": {"hits": 1}}, {"op": "insert", "path": "Account/A1", "fields": {"balance": "1.00", "status": "open", "owner": "Z", "hits": 0}}])).unwrap_err();
    let j = e.json();
    assert_eq!((e.status, j["op_index"].clone(), j["reason"].clone()), (409, json!(1), json!("exists")));
    let e = t.txn(json!([{"op": "update", "path": "Account/NOPE", "add": {"hits": 1}}])).unwrap_err();
    assert_eq!((e.status, e.json()["reason"].clone(), e.json()["op_index"].clone()), (404, json!("node-missing"), json!(0)));
    let e = t.txn(json!([{"op": "insert", "path": "Account/NOPE/Entry/1", "fields": {"amount": "1.00"}}])).unwrap_err();
    assert_eq!((e.status, e.json()["reason"].clone()), (404, json!("parent-missing")));
    // Members that do not fit the operation are refused, not ignored.
    assert_eq!(
        t.txn(json!([{"op": "insert", "path": "Account/A7", "fields": {"balance": "1.00", "status": "open", "owner": "Z", "hits": 0}, "where": {"hits": 0}}]))
            .unwrap_err()
            .status,
        422
    );
    assert_eq!(t.txn(json!([{"op": "delete", "path": "Account/A1", "after": {"hits": 0}}])).unwrap_err().status, 422);
    assert_eq!(t.txn(json!([{"op": "update", "path": "Account/A1", "add": {"hits": 1}, "scope": "aggregate"}])).unwrap_err().status, 422);
}

/// W12: one mutation per resolved key. Two inserts under `$s` name the same node once the name is replaced;
/// two plain updates of one path are the caller's choice and stay allowed.
#[test]
fn two_mutations_that_alias_after_a_name_is_replaced_are_refused() {
    let t = T::new("cond-alias");
    t.account("A1");
    let bump = json!({"op": "update", "path": "Account/A1", "add": {"next_seq": 1}, "as": "s"});
    let entry = |tag: &str| json!({"op": "insert", "path": "Account/A1/Entry/$s", "fields": {"amount": "1.00", "tag": tag}});
    let e = t.txn(json!([bump.clone(), entry("a"), entry("b")])).unwrap_err();
    let j = e.json();
    assert_eq!((e.status, j["reason"].clone(), j["op_index"].clone(), j["alias_of"].clone()), (422, json!("alias"), json!(2), json!(1)));
    // Nothing was written, not even the first entry.
    assert_eq!(t.ok("GET", "/v1/aggregates/Account/A1", Value::Null)["fields"]["next_seq"], 0);
    // One entry per bound name is fine, and so is a repeat of a plain path.
    t.txn(json!([bump, entry("a")])).unwrap();
    let up = json!({"op": "update", "path": "Account/A1", "add": {"balance": "1.00"}});
    t.txn(json!([up.clone(), up])).unwrap();
}

/// Issue 579: the body of a single DELETE is read like the body of a `delete` operation of POST /v1/txn
/// (docs write-conditions: "in the body of a single PATCH, PUT or DELETE of a node"). A guard that does
/// not hold refuses with 412 and deletes nothing; an unknown member is 422; a body that is not an object is 400.
#[test]
fn a_single_delete_honours_where_if_version_and_scope_and_refuses_unknown_members() {
    let t = setup("cond-single-delete");
    t.ok("POST", "/v1/aggregates/Account/A1/Entry/1", json!({"fields": {"amount": "2.00"}}));
    let exists = |p: &str| t.run("GET", p, Value::Null).is_ok();
    // where that does not hold, on the node and on a field that does not exist.
    let e = t.run("DELETE", "/v1/aggregates/Account/A1", json!({"where": {"status": "closed"}})).unwrap_err();
    assert_eq!((e.status, e.kind), (412, "condition-failed"));
    assert_eq!(t.run("DELETE", "/v1/aggregates/Account/A1", json!({"where": {"nope": 1}})).unwrap_err().status, 422);
    // unknown member, a member of another operation, a body that is not an object.
    assert_eq!(t.run("DELETE", "/v1/aggregates/Account/A1", json!({"bogus": 1})).unwrap_err().status, 422);
    assert_eq!(t.run("DELETE", "/v1/aggregates/Account/A1", json!({"after": {"hits": 0}})).unwrap_err().status, 422);
    assert_eq!(t.run("DELETE", "/v1/aggregates/Account/A1", json!([1])).unwrap_err().status, 400);
    assert!(exists("/v1/aggregates/Account/A1") && exists("/v1/aggregates/Account/A1/Entry/1"), "nothing was deleted");
    // if_version with scope aggregate after a child was added.
    let v = t.ok("GET", "/v1/aggregates/Account/A1", Value::Null)["version"].clone();
    t.ok("POST", "/v1/aggregates/Account/A1/Entry/2", json!({"fields": {"amount": "3.00"}}));
    let e = t.run("DELETE", "/v1/aggregates/Account/A1", json!({"if_version": v, "scope": "aggregate"})).unwrap_err();
    assert_eq!((e.status, e.kind), (412, "precondition-failed"));
    assert!(exists("/v1/aggregates/Account/A1/Entry/2"), "nothing was deleted");
    // A guard that holds, and a delete with no body, still delete.
    t.ok("DELETE", "/v1/aggregates/Account/A1/Entry/2", json!({"where": {"amount": "3.00"}}));
    t.ok("DELETE", "/v1/aggregates/Account/A1/Entry/1", Value::Null);
    let v = t.ok("GET", "/v1/aggregates/Account/A1", Value::Null)["version"].clone();
    t.ok("DELETE", "/v1/aggregates/Account/A1", json!({"if_version": v, "scope": "aggregate", "where": {"status": "open"}}));
    assert!(!exists("/v1/aggregates/Account/A1"));
}

#[test]
fn a_key_without_the_read_scope_sees_only_what_its_own_write_gave() {
    // `read` reads and `write` permits writes (docs/glossary.md, "Key scope"): a write answers a
    // caller without `read` with the values the request itself gave, never a stored or computed one.
    let mut t = setup("cond-write-only");
    t.caller.identity.profiles = vec![oliviadb_mcp::Profile::Memory];
    let values = |r: Value| r["results"][0]["values"].clone();
    let op = |m: Value| {
        let mut o = json!({"op": "update", "path": "Account/A1"});
        o.as_object_mut().unwrap().extend(m.as_object().unwrap().clone());
        json!([o])
    };
    assert_eq!(values(t.txn(op(json!({"fields": {"hits": 4}, "returning": true}))).unwrap()), json!({"hits": 4}));
    assert_eq!(values(t.txn(op(json!({"fields": {"hits": 5}, "returning": ["hits"]}))).unwrap()), json!({"hits": 5}));
    for body in [json!({"fields": {"hits": 6}, "returning": ["balance"]}), json!({"add": {"balance": "0.00"}, "returning": ["balance"]})] {
        let e = t.txn(op(body.clone())).unwrap_err();
        assert_eq!(e.status, 403, "{body}: {}", e.detail);
    }
    // A sum is computed from the stored value: `add` writes, and the answer does not hold it.
    assert_eq!(values(t.txn(op(json!({"add": {"balance": "1.00"}}))).unwrap()), Value::Null);
    assert_eq!(values(t.txn(op(json!({"add": {"balance": "1.00"}, "returning": true}))).unwrap()), json!({}));
    let r = t.ok("PATCH", "/v1/aggregates/Account/A1", json!({"add": {"hits": 1}}));
    assert_eq!(r["values"], Value::Null, "{r}");
    // `as` would hand the value on as the next operation's key, where the answer's path holds it:
    // refused from the scope, and nothing of the transaction is written.
    let ops = json!([{"op": "update", "path": "Account/A1", "add": {"hits": 0}, "as": "n"},
                     {"op": "insert", "path": "Account/A1/Entry/$n", "fields": {"amount": "1.00"}}]);
    let e = t.txn(ops).unwrap_err();
    assert_eq!(e.status, 403, "{}", e.detail);
    assert!(e.detail.contains("oliviadb.read") && e.detail.contains("UUIDv7"), "{}", e.detail);
    t.caller.identity.profiles.push(oliviadb_mcp::Profile::Read);
    assert_eq!(balance(&t), "12.00");
}

#[test]
fn a_field_the_profile_hides_is_not_bound_with_as() {
    // The key has `read`; the profile takes `hits` out of what it shows (`except`, `fields`).
    for (name, get) in
        [("except", "get Account/{id}/** except Account.hits"), ("fields", "get Account/{id} fields(balance, status)\n  get Account/{id}/Entry/{seq}")]
    {
        let schema = SCHEMA.replace("get Account/{id}\n  get Account/{id}/Entry/{seq}", get);
        let t = T::with_schema(&format!("cond-as-{name}"), &schema);
        t.ok("POST", "/v1/aggregates/Account/A1", json!({"fields": {"balance": "10.00", "status": "open", "owner": "Ada Lovelace", "hits": 7}}));
        let ops = json!([{"op": "update", "path": "Account/A1", "add": {"hits": 0}, "as": "n"},
                         {"op": "insert", "path": "Account/A1/Entry/$n", "fields": {"amount": "1.00"}}]);
        let e = t.txn(ops).unwrap_err();
        assert_eq!(e.status, 403, "{name}: {}", e.detail);
        assert!(!e.detail.contains('7') && t.run("GET", "/v1/aggregates/Account/A1/Entry/7", serde_json::Value::Null).is_err(), "{name}");
    }
}

/// The status and problem type of a request, and its problem.
fn refusal(t: &T, ops: Value) -> (u16, String, Value) {
    match t.txn(ops) {
        Ok(_) => (200, String::new(), Value::Null),
        Err(e) => (e.status, e.kind.to_string(), e.json()),
    }
}

#[test]
fn a_key_without_the_read_scope_conditions_no_write_on_a_stored_value() {
    let mut t = setup("cond-values");
    t.caller.identity.profiles = vec![oliviadb_mcp::Profile::Memory];
    // A right and a wrong guess get the same answer, and nothing is written.
    for guess in ["10.00", "11.00"] {
        for ops in [
            json!([{"op": "check", "path": "Account/A1", "where": {"balance": guess}}]),
            json!([{"op": "update", "path": "Account/A1", "fields": {"hits": 1}, "where": {"balance": guess}}]),
            json!([{"op": "update", "path": "Account/A1", "fields": {"hits": 1}, "after": {"balance": guess}}]),
            json!([{"op": "delete", "path": "Account/A1", "where": {"balance": guess}}]),
        ] {
            let (status, _, j) = refusal(&t, ops.clone());
            assert_eq!(status, 403, "{ops}: {j}");
        }
    }
    // A condition on existence stays.
    t.txn(json!([{"op": "delete", "path": "Account/A9", "if_exists": true}])).unwrap();
    t.caller.identity.profiles.push(oliviadb_mcp::Profile::Read);
    assert_eq!(t.ok("GET", "/v1/aggregates/Account/A1", Value::Null)["fields"]["hits"], 0);
}

/// `unchanged` and `if_version` judge the committed state before the transaction by its version:
/// what a guess of a stored value writes first plays no part, and a committed write of the same
/// value is a change.
#[test]
fn a_version_condition_says_nothing_of_the_values() {
    let write_only = vec![oliviadb_mcp::Profile::Memory];
    for (who, profiles) in [("write-only", write_only), ("masked", vec![oliviadb_mcp::Profile::Memory, oliviadb_mcp::Profile::Read])] {
        for scope in ["node", "aggregate"] {
            let mut t = setup(&format!("cond-version-{who}-{scope}"));
            let all = t.caller.identity.profiles.clone();
            t.caller.identity.profiles = profiles.clone();
            // `owner` is masked for the profile. The stored value is "Ada Lovelace".
            let set = |v: &str| json!({"op": "update", "path": "Account/A1", "fields": {"owner": v}});
            let version = |t: &T| t.txn(json!([{"op": "update", "path": "Account/A1", "fields": {"hits": 1}}])).unwrap()["version"].clone();
            for guess in ["Ada Lovelace", "Grace Hopper"] {
                // In one transaction: the caller's own write before the condition does not count.
                let since = version(&t);
                let one = refusal(&t, json!([set(guess), {"op": "unchanged", "path": "Account/A1", "since": since, "scope": scope}]));
                assert_eq!(one.0, 200, "{who} {scope} {guess}: {}", one.2);
                let since = version(&t);
                let one = refusal(&t, json!([set(guess), {"op": "update", "path": "Account/A1", "fields": {"hits": 2}, "if_version": since, "scope": scope}]));
                assert_eq!(one.0, 200, "{who} {scope} {guess}: {}", one.2);
                // In two: the committed write is a change, whatever value it wrote.
                t.txn(json!([set("Ada Lovelace")])).unwrap();
                let since = version(&t);
                t.txn(json!([set(guess)])).unwrap();
                let two = refusal(&t, json!([{"op": "unchanged", "path": "Account/A1", "since": since, "scope": scope}]));
                assert_eq!((two.0, two.1.as_str()), (412, "precondition-failed"), "{who} {scope} {guess}");
            }
            t.caller.identity.profiles = all;
        }
    }
}

#[test]
fn a_unique_conflict_does_not_name_the_other_node_to_a_key_without_read() {
    let schema = SCHEMA.replace("profile teller", "index by_owner on Account(owner) unique\nprofile teller");
    let node = |owner: &str| json!({"balance": "1.00", "status": "open", "owner": owner, "hits": 0});
    let ops = json!([{"op": "insert", "path": "Account/A2", "fields": node("Ada Lovelace")}]);
    // The name of the other node says what its `owner` holds. It goes to who sees that field in
    // clear; the profile above masks it, so it is told only that the value is taken.
    for (name, schema, sees) in [("cond-unique", schema.replace("  mask Account.owner partial(2)\n", ""), true), ("cond-unique-mask", schema.clone(), false)] {
        let mut t = T::with_schema(name, &schema);
        t.ok("POST", "/v1/aggregates/Account/A1", json!({"fields": node("Ada Lovelace")}));
        let (status, _, j) = refusal(&t, ops.clone());
        assert!(status == 409 && j.to_string().contains("Account/A1") == sees, "with read: {j}");
        t.caller.identity.profiles = vec![oliviadb_mcp::Profile::Memory];
        let (status, _, j) = refusal(&t, ops.clone());
        assert!(status == 409 && !j.to_string().contains("Account/A1"), "{j}");
    }
}
