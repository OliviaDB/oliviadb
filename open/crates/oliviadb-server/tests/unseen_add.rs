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
profile blind for service "blind" {
  update Card/{id} fields(lim, pin)
}
profile counter for service "counter" {
  get Card/{id}
  update Card/{id} fields(lim, pin)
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

/// Without any `get` grant, or without the read scope, `add` still writes; the refusal of a sum
/// that the field does not hold names the field and no number.
#[test]
fn a_range_refusal_holds_no_number_for_a_caller_that_does_not_read() {
    let mut t = setup("unseen-range");
    let all = t.caller.identity.profiles.clone();
    let update = |add: serde_json::Value| json!([{"op": "update", "path": "Card/C1", "add": add}]);
    let write_only = vec![oliviadb_mcp::Profile::Memory];
    for (principal, profiles) in [("blind", all.clone()), ("counter", write_only)] {
        t.caller.identity.principal = principal.into();
        t.caller.identity.profiles = profiles;
        t.txn(update(json!({"lim": 0}))).unwrap();
        for field in ["lim", "pin"] {
            let add = json!({field: i32::MAX});
            let e = t.txn(update(add.clone())).unwrap_err();
            let patch = t.run("PATCH", "/v1/aggregates/Card/C1", json!({"add": add})).unwrap_err();
            for e in [e, patch] {
                let text = e.json().to_string();
                assert_eq!(e.status, 422, "{principal} {field}: {text}");
                // 73219 and 4711 are the stored values; the sums are them plus 2147483647.
                for secret in ["73219", "4711", "2147556866", "2147488358"] {
                    assert!(!text.contains(secret), "{principal} {field}: {text}");
                }
                assert!(text.contains(field), "{principal} {field}: {text}");
            }
        }
    }
}
