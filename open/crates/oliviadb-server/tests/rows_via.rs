// SPDX-License-Identifier: Apache-2.0
//! `rows <type> via <ref field>` (OliviaDB/oliviadb#331, spec/schema.md 6.5): a record is visible
//! when the node its reference names is visible, for reads, listings and writes; and `profile check`
//! warns of a grant of an aggregate that refers to a rows-restricted one with no rule of its own.
//! Expected answers follow from the rule as the spec states it (the record of a hidden customer is
//! as a record that is not there), as the plain `rows` tests state it for a field.

mod common;

use common::T;
use serde_json::{Value, json};

const SCHEMA: &str = r#"schema v version 1
aggregate Customer {
  key id: string(4)
  1 branch: string(4)
}
aggregate Posting {
  key id: string(8)
  1 customer: ref Customer
  2 amount: decimal(9,2)
}
profile teller for service "svc" {
  rows Customer where branch = $user.branch
  rows Posting via customer
  get Customer/{id}
  insert Customer
  get Posting/{id}
  list Posting limit 10
  insert Posting
  update Posting/{id} fields(amount)
}
"#;

fn as_branch(t: &mut T, b: &str) {
    t.caller.attrs.insert("branch".into(), b.into());
}

fn setup(name: &str) -> T {
    let mut t = T::with_schema(name, SCHEMA);
    for (id, br) in [("C1", "B1"), ("C2", "B2")] {
        as_branch(&mut t, br);
        t.ok("POST", &format!("/v1/aggregates/Customer/{id}"), json!({"fields": {"branch": br}}));
        t.ok("POST", &format!("/v1/aggregates/Posting/P-{id}"), json!({"fields": {"customer": id, "amount": "5.00"}}));
    }
    t
}

fn ids(v: &Value) -> Vec<String> {
    v["nodes"].as_array().unwrap_or_else(|| panic!("{v}")).iter().map(|x| x["key"]["id"].as_str().unwrap().to_string()).collect()
}

#[test]
fn a_record_follows_the_visibility_of_the_node_it_refers_to() {
    let mut t = setup("via-reads");
    as_branch(&mut t, "B1");
    t.ok("GET", "/v1/aggregates/Posting/P-C1", Value::Null);
    assert_eq!(t.run("GET", "/v1/aggregates/Posting/P-C2", Value::Null).unwrap_err().status, 404);
    let list = t.ok("GET", "/v1/aggregates/Posting?limit=10", Value::Null);
    assert_eq!(ids(&list), ["P-C1"], "{list}");
    as_branch(&mut t, "B2");
    assert_eq!(ids(&t.ok("GET", "/v1/aggregates/Posting?limit=10", Value::Null)), ["P-C2"]);
}

#[test]
fn a_write_that_refers_to_a_hidden_node_or_changes_a_hidden_record_is_refused() {
    let mut t = setup("via-writes");
    as_branch(&mut t, "B1");
    // B2's customer is answered as one that does not exist (spec/schema.md 6.5).
    let refer = |t: &T, to: &str| {
        let e = t.run("POST", "/v1/aggregates/Posting/P-X", json!({"fields": {"customer": to, "amount": "1.00"}})).unwrap_err();
        (e.status, e.detail.replace(to, "?"))
    };
    let absent = refer(&t, "C9");
    assert_eq!(absent.0, 422, "{}", absent.1);
    assert_eq!(refer(&t, "C2"), absent);
    // A posting of B2's customer is not B1's to change: it is not there for B1.
    let e = t.run("PATCH", "/v1/aggregates/Posting/P-C2", json!({"fields": {"amount": "9.00"}})).unwrap_err();
    assert_eq!(e.status, 404, "{}", e.detail);
    t.ok("POST", "/v1/aggregates/Posting/P-OK", json!({"fields": {"customer": "C1", "amount": "1.00"}}));
}

#[test]
fn profile_check_warns_of_a_grant_that_rows_does_not_reach() {
    let plain = SCHEMA.replace("  rows Posting via customer\n", "");
    let sc = oliviadb_schema::load(&plain).unwrap();
    let warns: Vec<String> = oliviadb_schema::check::check(&sc, None).into_iter().filter_map(|p| p.warn).collect();
    assert!(warns.iter().any(|w| w.contains("rows on Customer") && w.contains("rows Posting via customer")), "{warns:?}");
    let sc = oliviadb_schema::load(SCHEMA).unwrap();
    assert!(oliviadb_schema::check::check(&sc, None).into_iter().all(|p| p.warn.is_none_or(|w| !w.contains("rows on Customer"))));
}
