// SPDX-License-Identifier: Apache-2.0
//! Code that finds a child by a unique index survives a change of the tree (OliviaDB/oliviadb#456):
//! the schemas are the two of docs/indexes.md "Code that survives a change of the tree", read from
//! the page. The lookup answers the same account in both trees with the path it has in each; the
//! old full path is refused in the deeper one.

mod common;

use common::T;
use serde_json::{Value, json};

fn page_schema(name: &str) -> String {
    let d = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../docs/indexes.md")).unwrap();
    let i = d.find(&format!("<!-- test: schema-indexes/{name} -->")).unwrap();
    let j = d[i..].find("```text\n").unwrap() + i + 8;
    d[j..j + d[j..].find("```").unwrap()].replace("service \"app\"", "service \"svc\"")
}

#[test]
fn a_lookup_by_a_unique_index_gives_the_same_account_after_a_level_is_added() {
    let flat = T::with_schema("tree-flat", &page_schema("05-flat.olv"));
    flat.ok("POST", "/v1/aggregates/Customer/C1", json!({"fields": {"name": "Ann"}}));
    flat.ok("POST", "/v1/aggregates/Customer/C1/Account/A1", json!({"fields": {"iban": "X1"}}));
    let a = flat.ok("GET", "/v1/lookup/account_by_iban?key=X1", Value::Null);
    assert!(a.to_string().contains("Customer/C1/Account/A1"), "{a}");

    let deep = T::with_schema("tree-deep", &page_schema("05-deeper.olv"));
    deep.ok("POST", "/v1/aggregates/Customer/C1", json!({"fields": {"name": "Ann"}}));
    deep.ok("POST", "/v1/aggregates/Customer/C1/Contract/K1", json!({"fields": {}}));
    deep.ok("POST", "/v1/aggregates/Customer/C1/Contract/K1/Account/A1", json!({"fields": {"iban": "X1"}}));
    let b = deep.ok("GET", "/v1/lookup/account_by_iban?key=X1", Value::Null);
    assert!(b.to_string().contains("Customer/C1/Contract/K1/Account/A1"), "{b}");
    // The old path, built by the program, is refused.
    let e = deep.run("GET", "/v1/aggregates/Customer/C1/Account/A1", Value::Null).unwrap_err();
    assert_eq!(e.status, 422, "{}", e.detail);
}
