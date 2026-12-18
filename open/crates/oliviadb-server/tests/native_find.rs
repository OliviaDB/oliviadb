// SPDX-License-Identifier: Apache-2.0
//! `GET /v1/find/<type>?by=<fields>&key=<values>` (issue 114): the question is asked by the
//! fields of a type and the server chooses the index. Without an index of the type that starts
//! with those fields the answer is 422 `no-index`, never a scan.

mod common;

use common::T;
use serde_json::{Value, json};

const SCHEMA: &str = r#"schema o version 1
aggregate Customer {
  key id: string(4)
  1 name: string(20)
  2 email: string(40)
  3 city: string(20)
}
index customer_by_email on Customer(email) unique
index customer_by_name_city on Customer(name, city)
index customer_by_name on Customer(name)
profile p for service "svc" {
  get Customer/{id}
  insert Customer
  lookup customer_by_email -> Customer
  lookup customer_by_name_city -> Customer
  lookup customer_by_name -> Customer
}
"#;

fn ids(v: &Value) -> Vec<String> {
    v["results"].as_array().unwrap().iter().map(|r| r["record"].as_str().unwrap().to_string()).collect()
}

#[test]
fn find_chooses_the_index_by_the_fields() {
    let t = T::with_schema("find114", SCHEMA);
    t.ok("POST", "/v1/aggregates/Customer/C1", json!({"fields": {"name": "ann", "email": "a@x", "city": "Rome"}}));
    t.ok("POST", "/v1/aggregates/Customer/C2", json!({"fields": {"name": "bob", "email": "b@x", "city": "Oslo"}}));
    let v = t.ok("GET", "/v1/find/Customer?by=email&key=a@x", Value::Null);
    assert_eq!(ids(&v), ["Customer/C1"]);
    assert_eq!(v["index"], "customer_by_email");
    // Two fields, asked in either order: the index with exactly these parts.
    let v = t.ok("GET", "/v1/find/Customer?by=city,name&key=Oslo,bob", Value::Null);
    assert_eq!(ids(&v), ["Customer/C2"]);
    assert_eq!(v["index"], "customer_by_name_city");
    // Two indexes start with name: the one with no more parts than the question wins.
    let v = t.ok("GET", "/v1/find/Customer?by=name&key=ann", Value::Null);
    assert_eq!(ids(&v), ["Customer/C1"]);
    assert_eq!(v["index"], "customer_by_name");
}

#[test]
fn find_without_an_index_is_refused_not_scanned() {
    let t = T::with_schema("find114b", SCHEMA);
    let e = t.run("GET", "/v1/find/Customer?by=city&key=Rome", Value::Null).unwrap_err();
    assert_eq!(e.status, 422, "{}", e.detail);
    assert!(e.detail.contains("index <name> on Customer(city)"), "{}", e.detail);
    let e = t.run("GET", "/v1/find/Customer?by=email", Value::Null).unwrap_err();
    assert_eq!(e.status, 422, "{}", e.detail);
    let e = t.run("GET", "/v1/find/Nope?by=email&key=a", Value::Null).unwrap_err();
    assert_eq!(e.status, 404, "{}", e.detail);
}
