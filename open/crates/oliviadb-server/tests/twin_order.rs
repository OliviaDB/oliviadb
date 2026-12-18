// SPDX-License-Identifier: Apache-2.0
//! Twins of one key list in the key's direction (OliviaDB/oliviadb#378): a key whose first part is
//! `desc` lists newest first, twins included; any other key lists twins in insertion order.

mod common;

use common::T;
use serde_json::{Value, json};

const SCHEMA: &str = r#"schema twins version 1
aggregate C {
  key id: string(4)
  1 name: string(8)
  child E [posted: timestamp desc, seq: int32] duplicate {
    1 memo: text
  }
  child F [seq: int32] duplicate {
    1 memo: text
  }
}
profile svc for service "svc" {
  get C/{id}
  insert C
  insert C/{id}/E
  list C/{id}/E limit 10
  insert C/{id}/F
  list C/{id}/F limit 10
}
"#;

fn memos(v: &Value) -> Vec<String> {
    v["nodes"].as_array().unwrap().iter().map(|n| n["fields"]["memo"].as_str().unwrap().to_string()).collect()
}

#[test]
fn twins_under_a_desc_key_list_newest_first() {
    let t = T::with_schema("twinorder", SCHEMA);
    t.ok("POST", "/v1/aggregates/C/c1", json!({"fields": {"name": "c"}}));
    // The issue's order: three at the same millisecond, then a later one.
    for (ts, memo) in [
        ("2026-12-17T10:00:00.123000Z", "m1"),
        ("2026-12-17T10:00:00.123000Z", "m2"),
        ("2026-12-17T10:00:00.123000Z", "m3"),
        ("2026-12-17T10:00:00.124000Z", "m4"),
    ] {
        t.ok("POST", &format!("/v1/aggregates/C/c1/E/{ts},0"), json!({"fields": {"memo": memo}}));
    }
    let l = t.ok("GET", "/v1/aggregates/C/c1/E?limit=10", Value::Null);
    assert_eq!(memos(&l), ["m4", "m3", "m2", "m1"], "{l}");
    // An explicit position still wins.
    t.ok("POST", "/v1/aggregates/C/c1/E/2026-12-17T10:00:00.123000Z,0", json!({"fields": {"memo": "m0"}, "position": "last"}));
    let l = t.ok("GET", "/v1/aggregates/C/c1/E?limit=10", Value::Null);
    assert_eq!(memos(&l), ["m4", "m3", "m2", "m1", "m0"], "{l}");
}

#[test]
fn twins_under_an_ascending_key_stay_in_insertion_order() {
    let t = T::with_schema("twinorderasc", SCHEMA);
    t.ok("POST", "/v1/aggregates/C/c1", json!({"fields": {"name": "c"}}));
    for memo in ["a", "b", "c"] {
        t.ok("POST", "/v1/aggregates/C/c1/F/1", json!({"fields": {"memo": memo}}));
    }
    let l = t.ok("GET", "/v1/aggregates/C/c1/F?limit=10", Value::Null);
    assert_eq!(memos(&l), ["a", "b", "c"], "{l}");
}
