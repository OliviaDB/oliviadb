// SPDX-License-Identifier: Apache-2.0
//! An optional field as an index part (issue 217, first step): a node without a value for it has
//! no entry in the index, so a unique index lets any number of nodes be without one and a lookup
//! finds only nodes that have it. The rule is spec/schema.md 3 ("an absent part is not indexed"),
//! the relational equivalent being PostgreSQL's `CREATE UNIQUE INDEX` on a column where NULLs do
//! not conflict (PostgreSQL 16 documentation, 11.6 "Unique Indexes").

mod common;

use common::T;
use serde_json::{Value, json};

const SCHEMA: &str = r#"schema o version 1
aggregate Customer {
  key id: string(4)
  1 name: string(20)
  2 email: string(40) optional
}
index customer_by_email on Customer(email) unique
index customer_by_name_email on Customer(name, email)
profile p for service "svc" {
  get Customer/{id}
  insert Customer
  update Customer/{id}
  delete Customer/{id}
  lookup customer_by_email -> Customer
  lookup customer_by_name_email -> Customer
}
"#;

fn hits(t: &T, email: &str) -> Vec<String> {
    let v = t.ok("GET", &format!("/v1/lookup/customer_by_email?key={email}"), Value::Null);
    v["results"].as_array().unwrap().iter().map(|r| r["record"].as_str().unwrap().to_string()).collect()
}

#[test]
fn an_optional_index_part_is_not_indexed_when_absent() {
    let t = T::with_schema("optidx", SCHEMA);
    // Any number of nodes without an email: a unique index has no entry for them.
    t.ok("POST", "/v1/aggregates/Customer/C1", json!({"fields": {"name": "a"}}));
    t.ok("POST", "/v1/aggregates/Customer/C2", json!({"fields": {"name": "b", "email": null}}));
    t.ok("POST", "/v1/aggregates/Customer/C3", json!({"fields": {"name": "c", "email": "x@y"}}));
    let e = t.run("POST", "/v1/aggregates/Customer/C4", json!({"fields": {"name": "d", "email": "x@y"}})).unwrap_err();
    assert_eq!(e.status, 409, "{}", e.detail);
    assert_eq!(hits(&t, "x@y"), ["Customer/C3"]);
    // A value given later enters the index; cleared, it leaves it, and another node may take it.
    t.txn(json!([{"op": "update", "path": "Customer/C1", "fields": {"email": "p@q"}}])).unwrap();
    assert_eq!(hits(&t, "p@q"), ["Customer/C1"]);
    t.txn(json!([{"op": "update", "path": "Customer/C1", "fields": {"email": null}}])).unwrap();
    assert!(hits(&t, "p@q").is_empty());
    t.ok("POST", "/v1/aggregates/Customer/C5", json!({"fields": {"name": "e", "email": "p@q"}}));
    assert_eq!(hits(&t, "p@q"), ["Customer/C5"]);
    // Deleting a node without a value, and one with it.
    t.txn(json!([{"op": "delete", "path": "Customer/C2"}])).unwrap();
    t.txn(json!([{"op": "delete", "path": "Customer/C5"}])).unwrap();
    assert!(hits(&t, "p@q").is_empty());
}

/// `unique async` (issue 219): a unique index is kept in the writing transaction, so a duplicate
/// is refused at once (409), as for `unique` (spec/schema.md 3, "Unique and async").
#[test]
fn a_unique_async_index_refuses_a_duplicate() {
    let t = T::with_schema(
        "uniqasync",
        &SCHEMA.replace("index customer_by_email on Customer(email) unique", "index customer_by_email on Customer(email) unique async"),
    );
    t.ok("POST", "/v1/aggregates/Customer/C1", json!({"fields": {"name": "a", "email": "x@y"}}));
    let e = t.run("POST", "/v1/aggregates/Customer/C2", json!({"fields": {"name": "b", "email": "x@y"}})).unwrap_err();
    assert_eq!(e.status, 409, "{}", e.detail);
    let e = t
        .txn(json!([{"op": "insert", "path": "Customer/C3", "fields": {"name": "c", "email": "p@q"}},
                         {"op": "insert", "path": "Customer/C4", "fields": {"name": "d", "email": "p@q"}}]))
        .unwrap_err();
    assert_eq!(e.status, 409, "{}", e.detail);
    assert_eq!(hits(&t, "x@y"), ["Customer/C1"]);
    assert!(hits(&t, "p@q").is_empty());
}
