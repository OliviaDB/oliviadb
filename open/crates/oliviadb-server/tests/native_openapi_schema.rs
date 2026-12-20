// SPDX-License-Identifier: Apache-2.0
//! `GET /v1/openapi/schema.json` (issue 313): the OpenAPI document of the deployed schema with
//! typed `fields` for the node types the caller's profile may read, and the operations it grants.

mod common;

use common::T;
use serde_json::Value;

const SCHEMA: &str = r#"schema o version 1
aggregate Customer {
  key id: string(4)
  1 name: string(20)
  2 email: string(40) optional
  3 balance: decimal(9,2)
  4 opened: date
  5 visits: uint64
  child Order [no: uint16] {
    1 total: decimal(9,2)
  }
}
profile p for service "svc" {
  get Customer/{id}/**
  insert Customer
}
"#;

#[test]
fn the_schema_document_types_the_fields_the_profile_shows() {
    let t = T::with_schema("oa313", SCHEMA);
    let d = t.ok("GET", "/v1/openapi/schema.json", Value::Null);
    let f = &d["components"]["schemas"]["CustomerFields"];
    assert_eq!(f["properties"]["name"]["maxLength"], 20, "{f}");
    assert_eq!(f["properties"]["opened"]["format"], "date");
    assert_eq!(f["properties"]["balance"]["type"], "string");
    assert!(f["properties"]["email"]["oneOf"].is_array(), "an optional field may be null: {f}");
    assert!(f["properties"]["visits"]["oneOf"].is_array(), "a 64-bit integer is a number or a string: {f}");
    let req: Vec<&str> = f["required"].as_array().unwrap().iter().map(|x| x.as_str().unwrap()).collect();
    assert!(req.contains(&"name") && !req.contains(&"email"), "{req:?}");
    assert_eq!(d["components"]["schemas"]["Customer.OrderFields"]["properties"]["total"]["type"], "string");
    // The path of the type, with the schemas; insert is granted, update is not.
    let item = &d["paths"]["/v1/aggregates/Customer/{id}"];
    assert_eq!(item["get"]["responses"]["200"]["content"]["application/json"]["schema"]["$ref"], "#/components/schemas/CustomerNode");
    assert_eq!(item["post"]["requestBody"]["content"]["application/json"]["schema"]["properties"]["fields"]["$ref"], "#/components/schemas/CustomerFields");
    assert!(item.get("patch").is_none(), "no update grant: {item}");
    assert!(d["paths"]["/v1/aggregates/Customer/{id}/Order/{no}"]["get"].is_object());
    // The generic document stays as it is.
    assert!(d["paths"]["/v1/lookup/{index}"].is_object());
}

const NARROW: &str = r#"schema o version 1
aggregate Customer {
  key id: string(12)
  1 name: string(40)
  2 credit: decimal(18,2)
  3 email: string(60) optional
  4 tier: string(10) optional
}
profile narrow for service "svc" {
  get    Customer/{id}
  insert Customer
  update Customer/{id} fields(name, credit, email)
}
"#;

/// Issue 589: an update grant restricted to fields has `patch`, with the granted fields only.
#[test]
fn a_field_restricted_update_grant_has_patch_with_the_granted_fields() {
    let t = T::with_schema("oa589", NARROW);
    let d = t.ok("GET", "/v1/openapi/schema.json", Value::Null);
    let item = &d["paths"]["/v1/aggregates/Customer/{id}"];
    let patch = &item["patch"];
    assert!(patch.is_object(), "{item}");
    let mut names: Vec<&str> = patch["requestBody"]["content"]["application/json"]["schema"]["properties"]["fields"]["properties"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    names.sort();
    assert_eq!(names, ["credit", "email", "name"]);
}

const MASKED: &str = r#"schema o version 1
aggregate Customer {
  key id: string(12)
  1 name: string(40)
  2 credit: decimal(18,2)
  3 email: string(60) optional
}
profile ro for service "svc" {
  mask Customer.name partial(2)
  get  Customer/{id}
}
"#;

/// Issue 590: a masked field is in `<Type>Fields` (the answer has it, masked, as a string); the schema
/// forbids other members, so leaving it out made every answer invalid.
#[test]
fn a_masked_field_is_in_the_fields_schema_as_a_string() {
    let t = T::with_schema("oa590", MASKED);
    let d = t.ok("GET", "/v1/openapi/schema.json", Value::Null);
    let f = &d["components"]["schemas"]["CustomerFields"];
    assert_eq!(f["properties"]["name"]["type"], "string", "{f}");
    assert!(f["properties"]["name"].get("maxLength").is_none(), "a mask changes the value: {f}");
    assert!(f["required"].as_array().unwrap().iter().any(|x| x == "name"), "{f}");
}
