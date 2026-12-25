// SPDX-License-Identifier: Apache-2.0
//! `auto per_parent` and `auto commit_time` (OliviaDB/oliviadb#323, spec/schema.md 4.11): the
//! server assigns a counter key part and the time of the commit. Expected values follow from
//! the rules of the spec: counters start at 1, step by 1, are never given again after a delete
//! or a refused transaction (the counter moves with the transaction), and every node of one
//! transaction has the same time.

mod common;

use common::T;
use serde_json::{Value, json};

const SCHEMA: &str = r#"schema autos version 1
aggregate Account {
  key id: string(4)
  1 balance: decimal(9,2)
  child Posting [seq: int64 auto per_parent] unique {
    1 posted: timestamp auto commit_time
    2 amount: decimal(9,2)
  }
}
aggregate Line {
  key account: string(4), n: int64 auto per_parent
  1 note: string(8)
}
profile teller for service "svc" {
  get Account/{id}
  insert Account
  get Account/{id}/Posting/{seq}
  insert Account/{id}/Posting
  delete Account/{id}/Posting/{seq}
  insert Line
}
"#;

fn t(name: &str) -> T {
    let t = T::with_schema(name, SCHEMA);
    t.ok("POST", "/v1/aggregates/Account/A1", json!({"fields": {"balance": "0.00"}}));
    t
}

fn path(r: &Value) -> String {
    r["results"][0]["path"].as_str().unwrap_or_else(|| panic!("{r}")).to_string()
}

#[test]
fn a_plus_key_takes_the_next_counter_value_and_it_is_not_given_again() {
    let t = t("autokeys");
    let ins = |a: &str| t.txn(json!([{"op": "insert", "path": "Account/A1/Posting/+", "fields": {"amount": a}}])).unwrap();
    assert_eq!(path(&ins("1.00")), "Account/A1/Posting/1");
    assert_eq!(path(&ins("2.00")), "Account/A1/Posting/2");
    // A deleted node's value is not used again.
    t.txn(json!([{"op": "delete", "path": "Account/A1/Posting/2"}])).unwrap();
    assert_eq!(path(&ins("3.00")), "Account/A1/Posting/3");
    // A refused transaction leaves no gap: the counter moved with it and went back with it.
    let e = t
        .txn(json!([
            {"op": "insert", "path": "Account/A1/Posting/+", "fields": {"amount": "4.00"}},
            {"op": "insert", "path": "Account/NOPE/Posting/+", "fields": {"amount": "4.00"}}
        ]))
        .unwrap_err();
    assert_eq!(e.status, 404, "{}", e.detail);
    assert_eq!(path(&ins("4.00")), "Account/A1/Posting/4");
    // `+` on a key part that is not auto is refused by name.
    let e = t.txn(json!([{"op": "insert", "path": "Account/+", "fields": {"balance": "1.00"}}])).unwrap_err();
    assert_eq!(e.status, 422, "{}", e.detail);
    assert!(e.detail.contains("auto per_parent"), "{}", e.detail);
}

/// Issue 597: `+` in the path of an update (or delete) is 422 "only for an insert path", not a 403 that names a key
/// `0` the caller never wrote.
#[test]
fn a_plus_in_an_update_or_delete_path_is_422() {
    let t = t("autokeys-update");
    for op in [json!({"op": "update", "path": "Account/A1/Posting/+", "fields": {"amount": "1.00"}}), json!({"op": "delete", "path": "Account/A1/Posting/+"})] {
        let e = t.txn(json!([op])).unwrap_err();
        assert_eq!(e.status, 422, "{}", e.detail);
        assert!(e.detail.contains("only for an insert"), "{}", e.detail);
    }
}

#[test]
fn the_counter_of_a_composite_key_runs_per_value_of_the_parts_before_it() {
    let t = t("autocomposite");
    let ins = |a: &str| t.txn(json!([{"op": "insert", "path": format!("Line/{a},+"), "fields": {"note": "x"}}])).unwrap();
    assert_eq!(path(&ins("A1")), "Line/A1,1");
    assert_eq!(path(&ins("A1")), "Line/A1,2");
    assert_eq!(path(&ins("B2")), "Line/B2,1");
}

#[test]
fn a_commit_time_field_has_one_time_for_the_whole_transaction_and_is_not_given_by_the_client() {
    let t = t("autotime");
    let r = t
        .txn(json!([
            {"op": "insert", "path": "Account/A1/Posting/+", "fields": {"amount": "1.00"}},
            {"op": "insert", "path": "Account/A1/Posting/+", "fields": {"amount": "2.00"}}
        ]))
        .unwrap();
    assert_eq!(r["results"][1]["path"], "Account/A1/Posting/2");
    let a = t.ok("GET", "/v1/aggregates/Account/A1/Posting/1", Value::Null);
    let b = t.ok("GET", "/v1/aggregates/Account/A1/Posting/2", Value::Null);
    assert_eq!(a["fields"]["posted"], b["fields"]["posted"], "{a} {b}");
    assert!(a["fields"]["posted"].as_str().unwrap().starts_with("20"), "{a}");
    let e = t.txn(json!([{"op": "insert", "path": "Account/A1/Posting/+", "fields": {"amount": "1.00", "posted": "2001-01-01T00:00:00Z"}}])).unwrap_err();
    assert_eq!(e.status, 422, "{}", e.detail);
    assert!(e.detail.contains("auto commit_time"), "{}", e.detail);
}

/// Issue 323: an insert at `+` answers with what the server assigned (the time of the commit, the key part in the
/// path), so the caller does not read the node again. Expected: spec/schema.md 4.11 says every node of one
/// transaction has the same commit time; the two postings of one transaction show one `posted`.
#[test]
fn an_insert_with_returning_answers_the_assigned_values() {
    let t = t("autokeys-returning");
    let r = t
        .txn(json!([
            {"op": "insert", "path": "Account/A1/Posting/+", "fields": {"amount": "1.00"}, "returning": true},
            {"op": "insert", "path": "Account/A1/Posting/+", "fields": {"amount": "2.00"}, "returning": ["posted"]}
        ]))
        .unwrap();
    let a = &r["results"][0];
    let b = &r["results"][1];
    assert_eq!(a["path"], "Account/A1/Posting/1", "{r}");
    assert_eq!(b["path"], "Account/A1/Posting/2", "{r}");
    assert_eq!(a["values"]["amount"], "1.00", "{r}");
    let posted = a["values"]["posted"].as_str().unwrap_or_else(|| panic!("{r}"));
    assert_eq!(b["values"]["posted"], posted, "{r}");
    assert!(b["values"].get("amount").is_none(), "{r}");
    // The read after the commit shows the same time.
    let g = t.ok("GET", "/v1/aggregates/Account/A1/Posting/1", json!(null));
    assert_eq!(g["fields"]["posted"], posted, "{g}");
}

/// Issue 560: the typed SDKs send a single insert (not a transaction) to `.../+` over HTTP; the answer names the
/// assigned key (spec/schema.md 4.11).
#[test]
fn a_single_insert_at_plus_answers_the_path() {
    let t = t("autokeys-single");
    let r = t.ok("POST", "/v1/aggregates/Account/A1/Posting/+", json!({"fields": {"amount": "1.00"}}));
    let p = r["path"].as_str().or_else(|| r["results"][0]["path"].as_str()).unwrap_or_else(|| panic!("{r}"));
    assert_eq!(p, "Account/A1/Posting/1", "{r}");
}
