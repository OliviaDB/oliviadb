// SPDX-License-Identifier: Apache-2.0
//! Problem documents carry what `detail` says as members (RFC 9457, section 3.2): the index
//! and the existing node of a unique-key conflict, the grant and its limit, the field and
//! target of a reference. Expected members follow from the schema and the requests made
//! (`tests/common`).

mod common;

use common::T;
use serde_json::{Value, json};

/// A posting under an entry number chosen by the caller.
fn post(t: &T, acct: &str, seq: u32, tag: &str) -> Result<Value, oliviadb_server::Problem> {
    t.txn(json!([{"op": "insert", "path": format!("Account/{acct}/Entry/{seq}"), "fields": {"amount": "1.00", "tag": tag}}]))
}

#[test]
fn problem_documents_carry_the_index_the_existing_node_the_grant_and_the_field() {
    let t = T::new("members");
    t.account("A1");
    post(&t, "A1", 1, "dup").unwrap();
    // 409: the unique index and the node that has the key.
    let e = post(&t, "A1", 2, "dup").unwrap_err();
    assert_eq!(e.status, 409, "{}", e.detail);
    let j = e.json();
    assert_eq!((j["index"].clone(), j["existing"].clone()), (json!("entry_by_tag"), json!("Account/A1/Entry/1")));
    assert_eq!(j["status"], 409, "the standard members stay as they are");
    // 403: the grant and its limit.
    let e = t.run("GET", "/v1/aggregates/Account/A1/Entry?limit=50", Value::Null).unwrap_err();
    assert_eq!(e.status, 403, "{}", e.detail);
    let j = e.json();
    assert_eq!((j["grant"].clone(), j["limit"].clone()), (json!("list Account/{id}/Entry"), json!(5)));
    // 422: the reference's field and the node it names.
    let e = t.run("PATCH", "/v1/aggregates/Account/A1", json!({"fields": {"peer": "NOPE"}})).unwrap_err();
    assert_eq!(e.status, 422, "{}", e.detail);
    let j = e.json();
    assert_eq!((j["field"].clone(), j["target"].clone()), (json!("peer"), json!("Account/NOPE")));
}
