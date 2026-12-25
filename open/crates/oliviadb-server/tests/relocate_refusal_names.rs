// SPDX-License-Identifier: Apache-2.0
//! What a refused `move` or `copy` names (spec/schema.md 6: a node the caller may not read is
//! as absent). A node below the one the request names, at its old or its new place, is named
//! only to a caller who may read it. The expected texts follow from the profiles below.

mod common;

use common::T;
use oliviadb_server::Problem;
use serde_json::{Value, json};

const SCHEMA: &str = r#"schema names version 1
aggregate Customer {
  key id: string(4)
  1 name: string(12)
  child Account [no: string(16)] unique { 1 region: string(4) }
}
profile loader for service "svc" {
  insert Customer
  insert Customer/{id}/Account
}
profile delonly for service "delonly" {
  get Customer/{id}
  insert Customer
  delete Customer/{id}
  delete Customer/{id}/Account/{a}
}
profile reader for service "reader" {
  get Customer/{id}/**
  insert Customer
  delete Customer/{id}
  delete Customer/{id}/Account/{a}
}
profile rows for service "rows" {
  rows Customer/Account where region = "EU"
  get Customer/{id}/**
  insert Customer
  insert Customer/{id}/Account
  delete Customer/{id}
  delete Customer/{id}/Account/{a}
}
profile quota for service "quota" {
  rows Customer/Account where region = "EU"
  quota 12 calls/h
  txn scope cross
  get Customer/{id}
  insert Customer
  insert Customer/{id}/Account
  delete Customer/{id}
  delete Customer/{id}/Account/{a}
}
profile chain for service "chain" {
  txn scope cross
  get Customer/{id}
  insert Customer
  insert Customer/{id}/Account
  delete Customer/{id}
  delete Customer/{id}/Account/{a}
}
"#;

fn seeded(name: &str) -> T {
    let t = T::with_schema(name, SCHEMA);
    for (p, f) in [("Customer/C1", json!({"name": "Ada"})), ("Customer/C1/Account/SECRET-ACC", json!({"region": "US"}))] {
        t.ok("POST", &format!("/v1/aggregates/{p}"), json!({"fields": f}));
    }
    t
}

fn refused(t: &mut T, who: &str, ops: Value) -> Problem {
    t.caller.identity.principal = who.into();
    let e = t.txn(ops).unwrap_err();
    assert_eq!(e.status, 403, "{}", e.detail);
    e
}

fn silent(e: &Problem) {
    assert!(!e.detail.contains("SECRET"), "{}", e.detail);
    let members = format!("{:?}", e.members);
    assert!(!members.contains("SECRET"), "{members}");
}

#[test]
fn a_refused_move_does_not_name_a_node_at_its_new_place_to_who_may_not_read_it() {
    let mut t = seeded("rn-move");
    silent(&refused(&mut t, "delonly", json!([{"op": "move", "path": "Customer/C1", "to": "Customer/C2"}])));
}

#[test]
fn nor_a_refused_rename() {
    let mut t = seeded("rn-rename");
    silent(&refused(&mut t, "delonly", json!([{"op": "move", "path": "Customer/C1", "to": "Customer/C9", "rewrite_refs": true}])));
}

#[test]
fn nor_a_refused_move_that_follows_others_in_the_request() {
    let mut t = seeded("rn-after");
    // The second operation is refused; the first, which was not run, would map its names elsewhere.
    let ops = json!([
        {"op": "move", "path": "Customer/C1", "to": "Customer/C2"},
        {"op": "move", "path": "Customer/C7", "to": "Customer/C2"},
    ]);
    silent(&refused(&mut t, "delonly", ops));
}

#[test]
fn nor_a_copy_or_a_move_under_rows() {
    let mut t = seeded("rn-copy");
    for op in ["move", "copy"] {
        for who in ["delonly", "rows"] {
            silent(&refused(&mut t, who, json!([{"op": op, "path": "Customer/C1", "to": "Customer/C2"}])));
        }
    }
}

#[test]
fn a_caller_who_may_read_the_node_is_still_told_its_name() {
    let mut t = seeded("rn-reader");
    let e = refused(&mut t, "reader", json!([{"op": "move", "path": "Customer/C1", "to": "Customer/C2"}]));
    assert!(e.detail.contains("does not grant insert Customer/C2/Account/SECRET-ACC"), "{}", e.detail);
}

#[test]
fn nor_after_the_node_was_moved_earlier_in_the_request() {
    let mut t = seeded("rn-chain");
    let ops = json!([
        {"op": "move", "path": "Customer/C1", "to": "Customer/C2"},
        {"op": "copy", "path": "Customer/C2", "to": "Customer/C3"},
    ]);
    silent(&refused(&mut t, "chain", ops));
    let ops = json!([
        {"op": "move", "path": "Customer/C1", "to": "Customer/C2"},
        {"op": "move", "path": "Customer/C2", "to": "Customer/C4"},
        {"op": "copy", "path": "Customer/C4", "to": "Customer/C5"},
    ]);
    silent(&refused(&mut t, "chain", ops));
}

/// Finding out whether a name may be told is not a call of the caller: 12 calls an hour are
/// 12 refused moves (spec/schema.md 6: the quota counts calls).
#[test]
fn a_refused_write_costs_one_call() {
    let mut t = seeded("rn-quota");
    t.caller.identity.principal = "quota".into();
    let op = || json!([{"op": "move", "path": "Customer/C1", "to": "Customer/C2"}]);
    for i in 0..12 {
        let e = t.txn(op()).unwrap_err();
        assert_eq!(e.status, 403, "call {i}: {}", e.detail);
    }
    assert_eq!(t.txn(op()).unwrap_err().status, 429);
}
