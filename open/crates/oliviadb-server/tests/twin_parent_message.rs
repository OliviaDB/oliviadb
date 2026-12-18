// SPDX-License-Identifier: Apache-2.0
//! Issue 265: inserting a new twin under a parent that does not exist names the path the caller
//! wrote, not one with an ordinal the server would have assigned (no such twin exists).

mod common;

use common::T;
use serde_json::json;

const SCHEMA: &str = r#"schema q version 1
aggregate Party {
  key id: string(4)
  1 name: string(20)
  child Note ordered {
    1 text: string(20)
  }
}
profile writer for service "svc" {
  get Party/{id}
  insert Party
  insert Party/{id}/Note
}
"#;

#[test]
fn a_missing_parent_message_does_not_invent_an_ordinal() {
    let t = T::with_schema("twinparent", SCHEMA);
    let e = t.run("POST", "/v1/aggregates/Party/ZZ/Note", json!({"fields": {"text": "x"}})).expect_err("no parent");
    assert_eq!(e.status, 404, "{}", e.detail);
    assert!(e.detail.contains("Party/ZZ/Note: the parent Party/ZZ does not exist"), "{}", e.detail);
    assert!(!e.detail.contains('~'), "{}", e.detail);
}
