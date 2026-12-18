// SPDX-License-Identifier: Apache-2.0
//! Expression indexes (issue 218): an index part that is a function of a field. The expected
//! values come from the relational equivalent: PostgreSQL 16 documentation 11.7 "Indexes on
//! Expressions" (`CREATE UNIQUE INDEX ON t (lower(email))` makes `lower(email) = 'x'` unique and
//! case-insensitive) and 9.9 "Date/Time Functions" (`date_trunc`, `EXTRACT` in UTC).

mod common;

use common::T;
use serde_json::{Value, json};

const SCHEMA: &str = r#"schema e version 1
aggregate Customer {
  key id: string(4)
  1 name: string(20)
  2 email: string(40)
  3 joined: timestamp
  4 code: string(12)
}
index by_email on Customer(lower(email)) unique
index by_name3 on Customer(prefix(name, 3))
index by_day on Customer(date(joined))
index by_ym on Customer(year(joined), month(joined))
profile p for service "svc" {
  get Customer/{id}
  insert Customer
  update Customer/{id}
  lookup by_email -> Customer
  lookup by_name3 -> Customer
  lookup by_day -> Customer
  lookup by_ym -> Customer
}
"#;

fn hits(t: &T, ix: &str, key: &str) -> Vec<String> {
    let v = t.ok("GET", &format!("/v1/lookup/{ix}?key={key}"), Value::Null);
    let mut r: Vec<String> = v["results"].as_array().unwrap().iter().map(|r| r["record"].as_str().unwrap().to_string()).collect();
    r.sort();
    r
}

fn put(t: &T, id: &str, name: &str, email: &str, joined: &str) {
    t.ok("POST", &format!("/v1/aggregates/Customer/{id}"), json!({"fields": {"name": name, "email": email, "joined": joined, "code": "x"}}));
}

#[test]
fn a_function_of_a_field_is_indexed_and_found() {
    let t = T::with_schema("exprix", SCHEMA);
    put(&t, "C1", "Adalbert", "Ada@Example.ORG", "2026-12-03T23:30:00Z");
    put(&t, "C2", "Adrian", "bob@example.org", "2026-12-04T00:00:00Z");
    put(&t, "C3", "Bea", "cy@example.org", "2026-11-30T12:00:00.5Z");
    // lower(email): either spelling finds the record; a second spelling of the same address is refused.
    assert_eq!(hits(&t, "by_email", "ada@example.org"), ["Customer/C1"]);
    assert_eq!(hits(&t, "by_email", "ADA@EXAMPLE.org"), ["Customer/C1"]);
    let e = t
        .run("POST", "/v1/aggregates/Customer/C9", json!({"fields": {"name": "n", "email": "ADA@example.org", "joined": "2026-01-01T00:00:00Z", "code": "x"}}))
        .unwrap_err();
    assert_eq!(e.status, 409, "{}", e.detail);
    // prefix(name, 3)
    assert_eq!(hits(&t, "by_name3", "Adr"), ["Customer/C2"]);
    assert_eq!(hits(&t, "by_name3", "Ada"), ["Customer/C1"]);
    // date(joined) is the UTC day; year and month are its parts.
    assert_eq!(hits(&t, "by_day", "2026-12-03"), ["Customer/C1"]);
    assert_eq!(hits(&t, "by_day", "2026-12-04"), ["Customer/C2"]);
    assert_eq!(hits(&t, "by_ym", "2026,12"), ["Customer/C1", "Customer/C2"]);
    assert_eq!(hits(&t, "by_ym", "2026,11"), ["Customer/C3"]);
    // An update moves the entry.
    t.txn(json!([{"op": "update", "path": "Customer/C1", "fields": {"email": "New@Example.org", "joined": "2027-01-01T00:00:00Z"}}])).unwrap();
    assert!(hits(&t, "by_email", "ada@example.org").is_empty());
    assert_eq!(hits(&t, "by_email", "NEW@example.org"), ["Customer/C1"]);
    assert_eq!(hits(&t, "by_ym", "2026,12"), ["Customer/C2"]);
    assert_eq!(hits(&t, "by_ym", "2027,1"), ["Customer/C1"]);
}

#[test]
fn trim_and_upper_apply_to_the_value_asked_for() {
    let t = T::with_schema(
        "exprix2",
        r#"schema e version 1
aggregate Customer {
  key id: string(4)
  1 code: string(12)
}
index by_code on Customer(trim(code))
profile p for service "svc" {
  get Customer/{id}
  insert Customer
  lookup by_code -> Customer
}
"#,
    );
    t.ok("POST", "/v1/aggregates/Customer/C1", json!({"fields": {"code": "  ab1 \t"}}));
    assert_eq!(hits(&t, "by_code", "ab1"), ["Customer/C1"]);
    assert_eq!(hits(&t, "by_code", "%20ab1%20"), ["Customer/C1"]);
}
