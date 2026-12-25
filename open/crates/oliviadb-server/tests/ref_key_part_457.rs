// SPDX-License-Identifier: Apache-2.0
//! A `ref` as a key part (OliviaDB/oliviadb#457, spec/schema.md 4.15). Expected results follow
//! from the issue and from the rules of a foreign key as PostgreSQL documents them
//! (https://www.postgresql.org/docs/16/ddl-constraints.html, "Foreign Keys"): a row whose
//! key column names no row of the target is refused, and the delete action decides what
//! deleting the target does (RESTRICT refuses, CASCADE deletes the referring rows).

mod common;

use common::T;
use serde_json::{Value, json};

const SCHEMA: &str = r#"schema links version 1
aggregate Part {
  key no: string(8)
  1 name: string(20)
}
aggregate Tool {
  key no: string(8)
  1 name: string(20)
}
aggregate Item {
  key no: string(4)
  child Uses [part: ref Part on delete restrict] unique { 1 qty: int32 }
  child Needs [tool: ref Tool on delete cascade] unique { 1 qty: int32 }
}
profile app for service "svc" {
  insert Part
  insert Tool
  insert Item
  insert Item/{no}/Uses
  insert Item/{no}/Needs
  get Part/{no}
  get Item/{no}/Uses/{part}
  list Item/{no}/Uses limit 10
  list Item/{no}/Needs limit 10
  delete Part/{no}
  delete Tool/{no}
  delete Item/{no}
  delete Item/{no}/Needs/{tool}
  delete Item/{no}/Uses/{part}
}
"#;

fn setup(name: &str) -> T {
    let t = T::with_schema(name, SCHEMA);
    for p in ["P1", "P2", "P3"] {
        t.ok("POST", &format!("/v1/aggregates/Part/{p}"), json!({"fields": {"name": p}}));
    }
    t.ok("POST", "/v1/aggregates/Tool/T1", json!({"fields": {"name": "saw"}}));
    t.ok("POST", "/v1/aggregates/Item/A", json!({"fields": {}}));
    t
}

#[test]
fn the_key_names_a_target_that_exists() {
    let t = setup("rk-insert");
    t.ok("POST", "/v1/aggregates/Item/A/Uses/P1", json!({"fields": {"qty": 2}}));
    let e = t.run("POST", "/v1/aggregates/Item/A/Uses/P9", json!({"fields": {"qty": 1}})).unwrap_err();
    assert_eq!(e.status, 422, "{}", e.detail);
    assert!(e.detail.contains("part") && e.detail.contains("P9") && e.detail.contains("does not exist"), "{}", e.detail);
    // The same through a transaction: nothing of it is written.
    let e = t
        .txn(json!([
            {"op": "insert", "path": "Item/A/Uses/P2", "fields": {"qty": 1}},
            {"op": "insert", "path": "Item/A/Uses/P8", "fields": {"qty": 1}}
        ]))
        .unwrap_err();
    assert_eq!(e.status, 422, "{}", e.detail);
    let got = t.ok("GET", "/v1/aggregates/Item/A/Uses?limit=10", Value::Null);
    assert_eq!(got["nodes"].as_array().unwrap().len(), 1, "{got}");
}

#[test]
fn the_key_reads_back_and_the_list_is_in_key_order() {
    let t = setup("rk-read");
    for p in ["P3", "P1", "P2"] {
        t.ok("POST", &format!("/v1/aggregates/Item/A/Uses/{p}"), json!({"fields": {"qty": 1}}));
    }
    let got = t.ok("GET", "/v1/aggregates/Item/A/Uses?limit=10", Value::Null);
    let keys: Vec<String> = got["nodes"].as_array().unwrap().iter().map(|i| i["path"].as_str().unwrap().to_string()).collect();
    assert_eq!(keys, ["Item/A/Uses/P1", "Item/A/Uses/P2", "Item/A/Uses/P3"], "{got}");
    let one = t.ok("GET", "/v1/aggregates/Item/A/Uses/P2", Value::Null);
    assert_eq!(one["fields"]["qty"], 1, "{one}");
}

#[test]
fn on_delete_restrict_refuses_and_cascade_deletes_the_link() {
    let t = setup("rk-delete");
    t.ok("POST", "/v1/aggregates/Item/A/Uses/P1", json!({"fields": {"qty": 1}}));
    t.ok("POST", "/v1/aggregates/Item/A/Needs/T1", json!({"fields": {"qty": 1}}));
    // RESTRICT: the part is referred to by a key.
    let e = t.run("DELETE", "/v1/aggregates/Part/P1", Value::Null).unwrap_err();
    assert_eq!(e.status, 409, "{}", e.detail);
    assert!(e.detail.contains("Item/A/Uses/P1"), "{}", e.detail);
    // A part nobody uses goes.
    t.ok("DELETE", "/v1/aggregates/Part/P2", Value::Null);
    // CASCADE: the link goes with the tool.
    t.ok("DELETE", "/v1/aggregates/Tool/T1", Value::Null);
    let got = t.ok("GET", "/v1/aggregates/Item/A/Needs?limit=10", Value::Null);
    assert_eq!(got["nodes"].as_array().unwrap().len(), 0, "{got}");
    // Once the link is deleted the part can be deleted.
    t.ok("DELETE", "/v1/aggregates/Item/A/Uses/P1", Value::Null);
    t.ok("DELETE", "/v1/aggregates/Part/P1", Value::Null);
}

#[test]
fn deleting_the_item_frees_its_parts() {
    let t = setup("rk-free");
    t.ok("POST", "/v1/aggregates/Item/A/Uses/P1", json!({"fields": {"qty": 1}}));
    t.ok("DELETE", "/v1/aggregates/Item/A", Value::Null);
    t.ok("DELETE", "/v1/aggregates/Part/P1", Value::Null);
}

#[test]
fn a_link_moves_with_its_key_and_the_reference_entries_follow() {
    let t = setup("rk-move");
    t.ok("POST", "/v1/aggregates/Item/B", json!({"fields": {}}));
    t.ok("POST", "/v1/aggregates/Item/A/Uses/P1", json!({"fields": {"qty": 1}}));
    // The key names the part, so the link is moved under another item with the same key.
    t.txn(json!([{"op": "move", "path": "Item/A/Uses/P1", "to": "Item/B/Uses/P1"}])).unwrap();
    let got = t.ok("GET", "/v1/aggregates/Item/B/Uses?limit=10", Value::Null);
    assert_eq!(got["nodes"].as_array().unwrap().len(), 1, "{got}");
    // The part is still referred to, now by the link at its new place, and free when that goes.
    let e = t.run("DELETE", "/v1/aggregates/Part/P1", Value::Null).unwrap_err();
    assert_eq!(e.status, 409, "{}", e.detail);
    assert!(e.detail.contains("Item/B/Uses/P1"), "{}", e.detail);
    // A new key is the key of another part: it must exist.
    let e = t.txn(json!([{"op": "move", "path": "Item/B/Uses/P1", "to": "Item/B/Uses/P9"}])).unwrap_err();
    assert_eq!(e.status, 422, "{}", e.detail);
    t.txn(json!([{"op": "move", "path": "Item/B/Uses/P1", "to": "Item/B/Uses/P2"}])).unwrap();
    t.ok("DELETE", "/v1/aggregates/Part/P1", Value::Null);
    assert_eq!(t.run("DELETE", "/v1/aggregates/Part/P2", Value::Null).unwrap_err().status, 409);
}
