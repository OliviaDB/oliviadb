// SPDX-License-Identifier: Apache-2.0
//! Every refusal of a write names the node it is about as a member `path` (OliviaDB/oliviadb#326): a transfer can
//! tell which side was missing without reading `detail`. The members are those of RFC 9457 section 3.2 (extension
//! members of a problem document); which path each names follows from the data written here.

mod common;

use common::T;
use serde_json::{Value, json};

const SCHEMA: &str = r#"schema probs version 1
aggregate Account {
  key id: string(4)
  1 ref: string(8)
  child Posting [seq: int64] unique {
    1 amount: decimal(9,2)
  }
}
index account_ref on Account(ref) unique
profile app for service "svc" {
  get Account/{id}
  insert Account
  update Account/{id}
  get Account/{id}/Posting/{seq}
  insert Account/{id}/Posting
  update Account/{id}/Posting/{seq}
}
"#;

fn member(p: &oliviadb_server::Problem, k: &str) -> Value {
    p.members.iter().find(|(n, _)| *n == k).map(|(_, v)| v.clone()).unwrap_or(Value::Null)
}

#[test]
fn a_refusal_names_its_node() {
    let t = T::with_schema("probpaths", SCHEMA);
    t.ok("POST", "/v1/aggregates/Account/A1", json!({"fields": {"ref": "r1"}}));
    // 404: the node an update names is missing.
    let e = t.txn(json!([{"op": "update", "path": "Account/NOPE", "fields": {"ref": "x"}}])).unwrap_err();
    assert_eq!((e.status, member(&e, "path")), (404, json!("Account/NOPE")), "{}", e.detail);
    // 404: the parent of an insert is the missing node.
    let e = t.txn(json!([{"op": "insert", "path": "Account/NOPE/Posting/1", "fields": {"amount": "1.00"}}])).unwrap_err();
    assert_eq!((e.status, member(&e, "path")), (404, json!("Account/NOPE")), "{}", e.detail);
    // 409: the node exists, and it is the existing one.
    let e = t.txn(json!([{"op": "insert", "path": "Account/A1", "fields": {"ref": "r2"}}])).unwrap_err();
    assert_eq!((e.status, member(&e, "path"), member(&e, "existing")), (409, json!("Account/A1"), json!("Account/A1")), "{}", e.detail);
    // 409: the unique index has the key; `path` is the node written, `existing` the node that holds the key.
    let e = t.txn(json!([{"op": "insert", "path": "Account/A2", "fields": {"ref": "r1"}}])).unwrap_err();
    assert_eq!(e.status, 409, "{}", e.detail);
    assert_eq!(
        (member(&e, "path"), member(&e, "existing"), member(&e, "index")),
        (json!("Account/A2"), json!("Account/A1"), json!("account_ref")),
        "{}",
        e.detail
    );
    // The operation is named too, as before.
    let e = t
        .txn(json!([{"op": "update", "path": "Account/A1", "fields": {"ref": "r9"}}, {"op": "update", "path": "Account/NOPE", "fields": {"ref": "x"}}]))
        .unwrap_err();
    assert_eq!((member(&e, "op_index"), member(&e, "path")), (json!(1), json!("Account/NOPE")), "{}", e.detail);
}
