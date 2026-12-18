// SPDX-License-Identifier: Apache-2.0
//! An update refuses what an insert refuses (OliviaDB/oliviadb#448): a field the type does not
//! have is 422 naming the field, and so is a key field (a key cannot be changed by an update).
//! Expected results follow from the insert's refusal (`Emp: no field bogus`) and spec/native-protocol.md.

mod common;

use common::T;
use serde_json::{Value, json};

const SCHEMA: &str = r#"schema updf version 1
aggregate Emp {
  key id: string(4)
  1 name: string(20)
  2 badge: string(4)
}
profile app for service "svc" {
  get Emp/{id}
  insert Emp
  update Emp/{id}
}
"#;

#[test]
fn an_update_with_an_unknown_or_key_field_is_refused_like_an_insert() {
    let t = T::with_schema("updf", SCHEMA);
    t.ok("POST", "/v1/aggregates/Emp/E1", json!({"fields": {"name": "Ann", "badge": "1a"}}));
    let ins = t.run("POST", "/v1/aggregates/Emp/E2", json!({"fields": {"bogus": "x", "name": "B", "badge": "1"}})).unwrap_err();
    assert_eq!(ins.status, 422, "{}", ins.detail);
    let read = || t.ok("GET", "/v1/aggregates/Emp/E1", Value::Null);
    let before = read();
    for body in [json!({"fields": {"bogus": "New"}}), json!({"fields": {"bogus": "New", "badge": "1b"}})] {
        let e = t.run("PATCH", "/v1/aggregates/Emp/E1", body).unwrap_err();
        assert_eq!(e.status, 422, "{}", e.detail);
        assert!(e.detail.contains("no field bogus"), "{}", e.detail);
    }
    let e = t.run("PATCH", "/v1/aggregates/Emp/E1", json!({"fields": {"id": "E9"}})).unwrap_err();
    assert_eq!(e.status, 422, "{}", e.detail);
    assert!(e.detail.contains("key"), "{}", e.detail);
    for f in [json!({"bogus": "New"}), json!({"bogus": "New", "badge": "1b"}), json!({"id": "E9"})] {
        let e = t.txn(json!([{"op": "update", "path": "Emp/E1", "fields": f}])).unwrap_err();
        assert_eq!(e.status, 422, "{}: {}", f, e.detail);
    }
    assert_eq!(read(), before, "nothing was written");
    t.ok("PATCH", "/v1/aggregates/Emp/E1", json!({"fields": {"badge": "1b"}}));
    assert_eq!(read()["fields"]["badge"], "1b");
}
