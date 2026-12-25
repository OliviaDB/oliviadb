// SPDX-License-Identifier: Apache-2.0
//! The refusal of an `add` whose sum the field does not hold says the sum only to who sees
//! the field in clear; the status is the same for everyone.

mod common;

use common::T;
use serde_json::{Value, json};

const SCHEMA: &str = r#"schema bank version 1
aggregate Num { key id: string(8)  1 n: int32  2 v: int32  3 d: decimal(9,2) }
profile admin for service "svc" { get Num/{x} insert Num update Num/{x} txn scope cross }
profile blind for service "blind" { update Num/{x} txn scope cross idempotency keep 1h }
profile partly for service "partly" { get Num/{x} except Num.v, Num.d  update Num/{x} txn scope cross }
profile bot for agent "bot" { propose update Num/{x} }
profile appr for service "appr" { get Num/{x} except Num.v, Num.d  approve proposals of bot }
"#;

fn seeded(name: &str) -> T {
    let t = T::with_schema(name, SCHEMA);
    t.ok("POST", "/v1/aggregates/Num/a", json!({"fields": {"n": 1, "v": 471147, "d": "4711.47"}}));
    t
}

/// What is stored plus what is added: 471147 + 2147483647 and 4711.47 + 9999999.99.
const CASES: [(&str, &str); 2] = [("v", "2147954794"), ("d", "10004711")];

fn delta(field: &str) -> Value {
    if field == "v" { json!({"v": 2147483647}) } else { json!({"d": "9999999.99"}) }
}

#[test]
fn a_refused_add_says_the_sum_only_to_who_sees_the_field() {
    let mut t = seeded("add-sum");
    for (field, sum) in CASES {
        t.caller.identity.principal = "svc".into();
        let e = t.txn(json!([{"op": "update", "path": "Num/a", "add": delta(field)}])).unwrap_err();
        assert!(e.status == 422 && e.detail.contains(sum), "{} {}", e.status, e.detail);
        t.caller.identity.principal = "blind".into();
        let requests = [
            ("POST", "/v1/txn", json!({"ops": [{"op": "update", "path": "Num/a", "add": delta(field)}]})),
            ("POST", "/v1/txn", json!({"ops": [{"op": "update", "path": "Num/a", "add": delta(field)}], "idempotency_key": field})),
            ("POST", "/v1/txn", json!({"ops": [{"op": "update", "path": "Num/a", "add": delta(field)}], "idempotency_key": field})),
        ];
        for (m, p, body) in requests {
            let e = t.run(m, p, body).unwrap_err();
            let said = format!("{} {}", e.detail, e.json());
            assert_eq!(e.status, 422, "{said}");
            assert!(!said.contains(sum) && !said.contains("4711"), "{said}");
            assert_eq!(e.json()["field"], json!(field), "{said}");
        }
    }
    // Who may not add to the field at all is told no number either.
    t.caller.identity.principal = "partly".into();
    for (field, sum) in CASES {
        let e = t.txn(json!([{"op": "update", "path": "Num/a", "add": delta(field)}])).unwrap_err();
        assert!(e.status == 403 && !e.detail.contains(sum), "{} {}", e.status, e.detail);
    }
    t.caller.identity.principal = "svc".into();
    assert_eq!(t.ok("GET", "/v1/aggregates/Num/a", Value::Null)["fields"]["v"], json!(471147));
}

/// An author without `get` proposes an add that does not fit: no answer about the proposal
/// holds the sum.
#[test]
fn a_proposed_add_says_no_sum_to_its_author_or_approver() {
    let mut t = seeded("add-sum-proposal");
    for (field, sum) in CASES {
        t.caller.identity.principal = "bot".into();
        let body = json!({"reason": "r", "ops": [{"op": "update", "path": "Num/a", "add": delta(field)}]});
        let said = match t.run("POST", "/v1/proposals", body) {
            Err(e) => format!("{} {}", e.detail, e.json()),
            Ok(p) => {
                let at = format!("/v1/proposals/{}", p["id"].as_str().unwrap());
                let own = t.ok("GET", &at, Value::Null);
                t.caller.identity.principal = "appr".into();
                let shown = t.ok("GET", &at, Value::Null);
                let approved = t.run("POST", &format!("{at}/approve"), json!({}));
                let approved = approved.map_or_else(|e| format!("{} {}", e.detail, e.json()), |v| v.to_string());
                let after = t.ok("GET", &at, Value::Null);
                format!("{p} {own} {shown} {approved} {after}")
            }
        };
        assert!(said.contains("outside") || said.contains("digits"), "{said}");
        assert!(!said.contains(sum) && !said.contains("4711"), "{said}");
    }
}
