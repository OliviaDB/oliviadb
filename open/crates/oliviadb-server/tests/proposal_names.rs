// SPDX-License-Identifier: Apache-2.0
//! An approver of a proposal is told why it does not apply without the name of a record the
//! approver may not read (spec/schema.md 6: a record the caller may not see is as absent).
//! The expected answers follow from that and the profiles below.

mod common;

use common::T;
use serde_json::{Value, json};

const SCHEMA: &str = r#"schema p version 1
aggregate Cust {
  key id: string(4)
  1 name: string(8)
  child Acc [id: string(8)] unique { 1 bal: int32 }
}
profile loader for service "loader" {
  insert Cust
  insert Cust/{id}/Acc
  delete Cust/{id}/Acc/{a}
}
profile agent for agent "bot" {
  get Cust/{id}/**
  propose update Cust/{id}/Acc/{a}
}
profile appr for service "appr" {
  get Cust/{id}
  approve proposals of agent
}
profile lister for service "lister" {
  rows Cust where name = "ann"
  quota 3 calls/h
  get Cust/{id}
  get Cust/{id}/Acc/{a}
  approve proposals of agent
}
"#;

fn as_principal(t: &mut T, p: &str) {
    t.caller.identity.principal = p.into();
}

#[test]
fn the_approver_is_not_told_the_name_of_a_record_it_may_not_read() {
    let mut t = T::with_schema("proposal-names", SCHEMA);
    as_principal(&mut t, "loader");
    t.ok("POST", "/v1/aggregates/Cust/C1", json!({"fields": {"name": "ann"}}));
    t.ok("POST", "/v1/aggregates/Cust/C1/Acc/SECRET7", json!({"fields": {"bal": 1}}));
    as_principal(&mut t, "bot");
    let p = t.ok("POST", "/v1/proposals", json!({"reason": "r", "ops": [{"op": "update", "path": "Cust/C1/Acc/SECRET7", "fields": {"bal": 2}}]}));
    let id = p["id"].as_str().unwrap().to_string();
    as_principal(&mut t, "loader");
    t.ok("DELETE", "/v1/aggregates/Cust/C1/Acc/SECRET7", Value::Null);
    as_principal(&mut t, "appr");
    let path = format!("/v1/proposals/{id}");
    let shown = t.ok("GET", &path, Value::Null);
    assert_eq!(shown["applies"]["ok"], false, "{shown}");
    assert!(!shown.to_string().contains("SECRET7"), "{shown}");
    let e = t.run("POST", &format!("{path}/approve"), json!({})).unwrap_err();
    assert_eq!(e.status, 409, "{}", e.detail);
    let all = format!("{} {:?}", e.detail, e.members);
    assert!(!all.contains("SECRET7"), "{all}");
    for v in [t.ok("GET", &path, Value::Null), t.ok("GET", "/v1/proposals?status=all", Value::Null)] {
        assert!(!v.to_string().contains("SECRET7"), "{v}");
    }
    // The author is told which record it was.
    as_principal(&mut t, "bot");
    let own = t.ok("GET", &path, Value::Null);
    assert!(own["error"].as_str().unwrap().contains("SECRET7"), "{own}");
}

const REFS: &str = r#"schema q version 1
aggregate Keep { key id: string(8) 1 name: string(8) }
aggregate Res { key id: string(8) 1 n: int32 2 k: ref Keep on delete keep optional }
profile boss for service "boss" { insert Keep insert Res delete Keep/{x} }
profile agent for agent "bot" { get Res/{x} get Keep/{x} propose update Res/{x} fields(n) }
profile appr for service "appr" { get Res/{x} except Res.k get Keep/{x} approve proposals of agent }
"#;

/// The grant on the reference field decides, not the grant on the record it names.
#[test]
fn the_approver_is_not_told_the_value_of_a_reference_it_may_not_see() {
    let mut t = T::with_schema("proposal-ref-names", REFS);
    as_principal(&mut t, "boss");
    t.ok("POST", "/v1/aggregates/Keep/KVAL", json!({"fields": {"name": "x"}}));
    t.ok("POST", "/v1/aggregates/Res/R1", json!({"fields": {"n": 1, "k": "KVAL"}}));
    as_principal(&mut t, "bot");
    let p = t.ok("POST", "/v1/proposals", json!({"reason": "r", "ops": [{"op": "update", "path": "Res/R1", "fields": {"n": 2}}]}));
    let path = format!("/v1/proposals/{}", p["id"].as_str().unwrap());
    as_principal(&mut t, "boss");
    t.ok("DELETE", "/v1/aggregates/Keep/KVAL", Value::Null);
    as_principal(&mut t, "bot");
    let own = t.ok("GET", &path, Value::Null);
    assert!(own["applies"].to_string().contains("KVAL"), "{own}");
    as_principal(&mut t, "appr");
    let shown = t.ok("GET", &path, Value::Null);
    assert_eq!(shown["applies"]["ok"], false, "{shown}");
    assert!(!shown.to_string().contains("KVAL"), "{shown}");
    let e = t.run("POST", &format!("{path}/approve"), json!({})).unwrap_err();
    let all = format!("{} {:?}", e.detail, e.members);
    assert!(!all.contains("KVAL") && !all.contains("ref-field"), "{all}");
    for v in [t.ok("GET", &path, Value::Null), t.ok("GET", "/v1/proposals?status=all", Value::Null)] {
        assert!(!v.to_string().contains("KVAL") && !v.to_string().contains("ref-field"), "{v}");
    }
}

/// A list of proposals is one call, however many names its errors hold.
#[test]
fn a_list_of_proposals_costs_one_call() {
    let mut t = T::with_schema("proposal-list-cost", SCHEMA);
    as_principal(&mut t, "loader");
    t.ok("POST", "/v1/aggregates/Cust/C1", json!({"fields": {"name": "ann"}}));
    let mut ids = vec![];
    for i in 0..25 {
        let acc = format!("Cust/C1/Acc/A{i}");
        as_principal(&mut t, "loader");
        t.ok("POST", &format!("/v1/aggregates/{acc}"), json!({"fields": {"bal": 1}}));
        as_principal(&mut t, "bot");
        let p = t.ok("POST", "/v1/proposals", json!({"reason": "r", "ops": [{"op": "update", "path": acc, "fields": {"bal": 2}}]}));
        ids.push(p["id"].as_str().unwrap().to_string());
        as_principal(&mut t, "loader");
        t.ok("DELETE", &format!("/v1/aggregates/{acc}"), Value::Null);
    }
    as_principal(&mut t, "appr");
    for id in ids {
        assert_eq!(t.run("POST", &format!("/v1/proposals/{id}/approve"), json!({})).unwrap_err().status, 409);
    }
    as_principal(&mut t, "lister");
    for call in 0..3 {
        let list = t.run("GET", "/v1/proposals?status=stale&limit=200", Value::Null).unwrap_or_else(|e| panic!("call {call}: {}", e.detail));
        assert_eq!(list["proposals"].as_array().unwrap().len(), 25, "{list}");
    }
}
