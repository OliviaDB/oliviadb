// SPDX-License-Identifier: Apache-2.0
//! One record in several hierarchies (OliviaDB/oliviadb#243), as the schema language builds it
//! today: the person is stored once, each hierarchy holds a child that refers to it and carries
//! its own sibling order in its key. Expected results follow from the rules docs/multiple-hierarchies.md
//! states (restrict refuses the delete of a person that is still placed, a lookup through the
//! reference finds every placement, the order is the child key's), not from an earlier run.

mod common;

use common::T;
use serde_json::{Value, json};

pub const SCHEMA: &str = r#"schema hier version 1
aggregate Person {
  key id: string(8)
  1 name: string(40)
}
aggregate Family {
  key id: string(8)
  1 surname: string(40)
  child Child [birth_order: int32] unique {
    1 person: ref Person on delete restrict placement
  }
}
aggregate Company {
  key id: string(8)
  1 title: string(40)
  child Report [seq: int32] unique {
    1 person: ref Person on delete restrict placement
    2 role: string(20)
  }
}
profile app for service "svc" {
  insert Person
  delete Person/{id}
  get Person/{id}
  insert Family
  insert Family/{id}/Child
  delete Family/{id}/Child/{birth_order}
  get Family/{id}/**
  insert Company
  insert Company/{id}/Report
  get Company/{id}/**
  lookup Family_Child_person -> Family
  lookup Company_Report_person -> Company
}
"#;

fn paths(v: &Value) -> Vec<String> {
    v["results"].as_array().unwrap_or_else(|| panic!("{v}")).iter().map(|r| r["path"].as_str().unwrap().to_string()).collect()
}

#[test]
fn a_person_is_in_a_family_and_a_company_and_both_find_it() {
    let t = T::with_schema("hier", SCHEMA);
    for (p, n) in [("ann", "Ann"), ("bob", "Bob")] {
        t.ok("POST", &format!("/v1/aggregates/Person/{p}"), json!({"fields": {"name": n}}));
    }
    t.ok("POST", "/v1/aggregates/Family/f1", json!({"fields": {"surname": "Smith"}}));
    t.ok("POST", "/v1/aggregates/Company/c1", json!({"fields": {"title": "Acme"}}));
    // The daughter of the family, second child; her own order among the company's reports is 1.
    t.ok("POST", "/v1/aggregates/Family/f1/Child/1", json!({"fields": {"person": "bob"}}));
    t.ok("POST", "/v1/aggregates/Family/f1/Child/2", json!({"fields": {"person": "ann"}}));
    t.ok("POST", "/v1/aggregates/Company/c1/Report/1", json!({"fields": {"person": "ann", "role": "manager"}}));
    // The family lists its children in the family's order, the reference naming the person.
    let l = t.ok("GET", "/v1/aggregates/Family/f1/Child?limit=10", Value::Null);
    let keys: Vec<i64> = l["nodes"].as_array().unwrap().iter().map(|n| n["key"]["birth_order"].as_i64().unwrap()).collect();
    assert_eq!(keys, [1, 2], "{l}");
    // Every placement of Ann is found through the reference.
    assert_eq!(paths(&t.ok("GET", "/v1/lookup/Family_Child_person?key=ann", Value::Null)), ["Family/f1/Child/2"]);
    assert_eq!(paths(&t.ok("GET", "/v1/lookup/Company_Report_person?key=ann", Value::Null)), ["Company/c1/Report/1"]);
    // A person who is still placed cannot be deleted; once the placements go, the person can.
    let e = t.run("DELETE", "/v1/aggregates/Person/ann", Value::Null).unwrap_err();
    assert_eq!(e.status, 409, "{}", e.detail);
    t.ok("DELETE", "/v1/aggregates/Family/f1/Child/2", Value::Null);
    let e = t.run("DELETE", "/v1/aggregates/Person/ann", Value::Null).unwrap_err();
    assert_eq!(e.status, 409, "still a report: {}", e.detail);
}

// #243, the inline read: `include=person` on a node or a listing returns the referenced record in the
// answer. What a caller sees of the person is its own read of Person/{id}: when the profile does not
// grant that read, the entry is an error, not a silent null.
#[test]
fn include_reads_the_referenced_person_with_the_callers_grants() {
    let t = T::with_schema("hier-include", SCHEMA);
    t.ok("POST", "/v1/aggregates/Person/ann", json!({"fields": {"name": "Ann"}}));
    t.ok("POST", "/v1/aggregates/Person/bob", json!({"fields": {"name": "Bob"}}));
    t.ok("POST", "/v1/aggregates/Family/f1", json!({"fields": {"surname": "Smith"}}));
    t.ok("POST", "/v1/aggregates/Family/f1/Child/1", json!({"fields": {"person": "bob"}}));
    t.ok("POST", "/v1/aggregates/Family/f1/Child/2", json!({"fields": {"person": "ann"}}));
    let one = t.ok("GET", "/v1/aggregates/Family/f1/Child/2?include=person", Value::Null);
    assert_eq!(one["fields"]["person"], "ann", "{one}");
    assert_eq!(one["included"]["person"]["fields"]["name"], "Ann", "{one}");
    assert_eq!(one["included"]["person"]["path"], "Person/ann", "{one}");
    let l = t.ok("GET", "/v1/aggregates/Family/f1/Child?include=person&limit=10", Value::Null);
    let names: Vec<&str> = l["nodes"].as_array().unwrap().iter().map(|n| n["included"]["person"]["fields"]["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["Bob", "Ann"], "{l}");
    // Without include nothing is added.
    let plain = t.ok("GET", "/v1/aggregates/Family/f1/Child/2", Value::Null);
    assert!(plain.get("included").is_none(), "{plain}");
    // A field that is not a ref, and a tree, are refused.
    let e = t.run("GET", "/v1/aggregates/Family/f1/Child/2?include=nope", Value::Null).unwrap_err();
    assert_eq!(e.status, 422, "{}", e.detail);
    let e = t.run("GET", "/v1/aggregates/Family/f1?include=person&tree=true", Value::Null).unwrap_err();
    assert_eq!(e.status, 422, "{}", e.detail);
    // Issue 587: also on a leaf node (docs/multiple-hierarchies.md: a tree, a count, an ancestors read are refused).
    for q in ["tree=true", "count=true", "ancestors=true", "descendants=true"] {
        let e = t.run("GET", &format!("/v1/aggregates/Family/f1/Child/2?include=person&{q}"), Value::Null).unwrap_err();
        assert_eq!(e.status, 422, "{q}: {}", e.detail);
    }
}

#[test]
fn include_of_a_person_the_caller_may_not_read_is_an_error_entry() {
    let schema = SCHEMA.replace("  get Person/{id}\n", "");
    let t = T::with_schema("hier-include-denied", &schema);
    t.ok("POST", "/v1/aggregates/Person/ann", json!({"fields": {"name": "Ann"}}));
    t.ok("POST", "/v1/aggregates/Family/f1", json!({"fields": {"surname": "Smith"}}));
    t.ok("POST", "/v1/aggregates/Family/f1/Child/1", json!({"fields": {"person": "ann"}}));
    let one = t.ok("GET", "/v1/aggregates/Family/f1/Child/1?include=person", Value::Null);
    let e = &one["included"]["person"]["error"];
    assert!(e["status"].as_u64().is_some_and(|s| s == 403 || s == 404), "{one}");
    assert_eq!(one["fields"]["person"], "ann", "{one}");
}
