// SPDX-License-Identifier: Apache-2.0
//! A refused cycle names a node of the chain only to who may learn the link that leads to it.

mod common;

use common::T;
use serde_json::{Value, json};

const SCHEMA: &str = r#"schema tree version 1
aggregate Node { key id: string(8)  1 parent: ref Node on delete keep optional acyclic  2 n: int32 }
profile admin for service "svc" { get Node/{x} insert Node update Node/{x} txn scope cross }
profile msk for service "msk" { mask Node.parent redact get Node/{x} update Node/{x} txn scope cross }
profile bot for agent "bot" { get Node/{x} propose update Node/{x} fields(parent) }
profile appr for service "appr" { get Node/{x} except Node.parent  approve proposals of bot }
"#;

/// `T1` under `SECRX` under `SECRY` under `L1`, and `OTH` alone.
fn seeded(name: &str) -> T {
    let t = T::with_schema(name, SCHEMA);
    for (id, parent) in [("L1", None), ("OTH", None), ("SECRY", Some("L1")), ("SECRX", Some("SECRY")), ("T1", Some("SECRX"))] {
        let fields = parent.map_or(json!({"n": 1}), |p| json!({"n": 1, "parent": p}));
        t.ok("POST", &format!("/v1/aggregates/Node/{id}"), json!({"fields": fields}));
    }
    t
}

fn set(id: &str, field: &str, v: Value) -> Value {
    json!({"op": "update", "path": format!("Node/{id}"), "fields": {field: v}})
}

/// An operation on a node is not the knowledge of the link that leads to it.
#[test]
fn a_guess_of_a_node_is_not_confirmed_by_the_chain() {
    let mut t = seeded("cycle-guess");
    t.caller.identity.principal = "msk".into();
    let close = set("L1", "parent", json!("T1"));
    for guesses in [vec![json!({"op": "read", "path": "Node/SECRX"}), close.clone()], vec![set("SECRX", "n", json!(2)), close.clone()]] {
        let e = t.txn(Value::Array(guesses)).unwrap_err();
        let said = e.json().to_string();
        assert!(e.status == 409 && said.contains("Node/L1") && said.contains("Node/T1") && !said.contains("SECR"), "{said}");
    }
}

/// An approver that does not see the field is not told the proposed value, and is told the
/// record it reads.
#[test]
fn an_approver_is_not_told_the_proposed_link() {
    let mut t = seeded("cycle-approver");
    t.caller.identity.principal = "bot".into();
    let p = t.ok("POST", "/v1/proposals", json!({"reason": "r", "ops": [set("OTH", "parent", json!("T1"))]}));
    let at = format!("/v1/proposals/{}", p["id"].as_str().unwrap());
    t.caller.identity.principal = "svc".into();
    t.ok("PATCH", "/v1/aggregates/Node/SECRY", json!({"fields": {"parent": "OTH"}}));
    t.caller.identity.principal = "appr".into();
    let refused = t.run("POST", &format!("{at}/approve"), json!({})).unwrap_err().json();
    let after = t.ok("GET", &at, Value::Null);
    for a in [refused, after] {
        let said = a.to_string();
        assert!(!said.contains("Node/T1") && !said.contains("SECR"), "{said}");
    }
    let detail = t.ok("GET", &at, Value::Null)["error"].as_str().unwrap().to_string();
    assert!(detail.starts_with("Node/OTH: parent would close a cycle: Node/OTH -> ") && detail.contains("-> Node/OTH"), "{detail}");
}
