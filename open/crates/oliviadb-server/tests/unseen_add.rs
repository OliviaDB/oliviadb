// SPDX-License-Identifier: Apache-2.0
//! `add` tells nothing of a field the caller does not see in clear (masked, or not in its `get`
//! grant): its range check would give the value away. The expected answers follow from that
//! rule and the profile below.

mod common;

use common::T;
use serde_json::json;

const SCHEMA: &str = r#"schema u version 1
aggregate Card {
  key id: string(4)
  1 lim: int32
  2 pin: int32
  3 note: string(8)
}
profile loader for service "loader" {
  get Card/{id}
  insert Card
}
profile svc for service "svc" {
  mask Card.lim redact
  get Card/{id} except Card.pin
  insert Card
  update Card/{id} fields(note)
}
"#;

fn setup(name: &str) -> T {
    let mut t = T::with_schema(name, SCHEMA);
    t.caller.identity.principal = "loader".into();
    t.ok("POST", "/v1/aggregates/Card/C1", json!({"fields": {"lim": 73219, "pin": 4711, "note": "a"}}));
    t.caller.identity.principal = "svc".into();
    t
}

#[test]
fn add_is_refused_on_a_field_that_is_not_seen_in_clear() {
    let t = setup("unseen-add");
    for (field, d) in [("lim", 1), ("lim", i32::MAX), ("pin", 1), ("pin", i32::MAX)] {
        let e = t.txn(json!([{"op": "update", "path": "Card/C1", "add": {field: d}}])).unwrap_err();
        assert_eq!(e.status, 403, "{field} {d}: {}", e.detail);
    }
}
