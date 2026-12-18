// SPDX-License-Identifier: Apache-2.0
//! `PUT /v1/aggregates/<path>` (OliviaDB/oliviadb#115): the node's value, an insert when the node
//! does not exist and an update when it does, as the `put` operation of `POST /v1/txn`
//! (`docs/network-api.md`, "Writes").

mod common;

use common::T;
use serde_json::{Value, json};

#[test]
fn put_inserts_a_new_node_and_updates_an_existing_one() {
    let t = T::new("httpput");
    let fields = |bal: &str| json!({"fields": {"balance": bal, "next_seq": 0, "status": "open", "owner": "Ada Lovelace", "peer": ""}});
    let first = t.ok("PUT", "/v1/aggregates/Account/P1", fields("1.00"));
    assert_eq!((first["op"].clone(), first["path"].clone()), (json!("insert"), json!("Account/P1")), "{first}");
    // The update is under the profile's update grant: the teller may not change the owner (#256).
    let e = t
        .run("PUT", "/v1/aggregates/Account/P1", json!({"fields": {"balance": "2.00", "next_seq": 0, "status": "open", "owner": "Other", "peer": ""}}))
        .unwrap_err();
    assert_eq!(e.status, 403, "{}", e.detail);
    // PUT replaces the node: the whole body is sent; the unchanged owner is no change to it.
    let again = t.ok("PUT", "/v1/aggregates/Account/P1", fields("2.00"));
    assert_eq!(again["op"], "update", "{again}");
    assert_eq!(t.ok("GET", "/v1/aggregates/Account/P1", Value::Null)["fields"]["balance"], "2.00");
    // A put on a path with no node that the fields do not fit is refused like an insert.
    let e = t.run("PUT", "/v1/aggregates/Account/P2", json!({"fields": {"balance": "1.00"}})).unwrap_err();
    assert_eq!(e.status, 422, "{}", e.detail);
}

/// `PUT` replaces the node (#256): a field the body leaves out is cleared, a required one is refused
/// as on create, and `PATCH` stays the merge. Expected values come from the issue's statement of the
/// semantics (HTTP PUT replaces the target resource, RFC 9110 section 9.3.4).
#[test]
fn put_replaces_an_existing_node_and_patch_merges() {
    let schema = r#"schema cust version 1
aggregate Customer {
  key id: string(4)
  1 name: string(20)
  2 phone: string(20) optional
  3 tier: enum { gold = "G", basic = "B" } optional
}
profile svc for service "svc" {
  get Customer/{id}
  insert Customer
  update Customer/{id} fields(name, phone, tier)
}
"#;
    let t = T::with_schema("httpputrepl", schema);
    let get = || t.ok("GET", "/v1/aggregates/Customer/A", Value::Null)["fields"].clone();
    t.ok("PUT", "/v1/aggregates/Customer/A", json!({"fields": {"name": "A", "phone": "1", "tier": "gold"}}));
    // PUT with a body that leaves optional fields out clears them.
    let r = t.ok("PUT", "/v1/aggregates/Customer/A", json!({"fields": {"name": "A2"}}));
    assert_eq!(r["op"], "update", "{r}");
    let f = get();
    assert_eq!(f["name"], "A2", "{f}");
    assert!(f.get("phone").is_none_or(|x| x.is_null()) && f.get("tier").is_none_or(|x| x.is_null()), "{f}");
    // A required field left out is refused, as on create, and nothing changes.
    let e = t.run("PUT", "/v1/aggregates/Customer/A", json!({"fields": {"phone": "2"}})).unwrap_err();
    assert_eq!(e.status, 422, "{}", e.detail);
    assert_eq!(get()["name"], "A2");
    // PATCH merges.
    t.ok("PATCH", "/v1/aggregates/Customer/A", json!({"fields": {"phone": "3"}}));
    let f = get();
    assert_eq!((f["name"].clone(), f["phone"].clone()), (json!("A2"), json!("3")), "{f}");
}
