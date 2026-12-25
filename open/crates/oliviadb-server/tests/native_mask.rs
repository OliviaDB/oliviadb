// SPDX-License-Identifier: Apache-2.0
//! `mask T.f partial(N, fixed)`: the last N characters after a fixed `***`, so that the length
//! of the value is not shown (docs/schema-language.md, "What `partial(N)` shows"). Expected
//! values are the definition's: `partial(4)` keeps one `*` per hidden character, the fixed
//! variant three whatever the length.

mod common;

use common::T;
use serde_json::{Value, json};

const SCHEMA: &str = r#"schema m version 1
aggregate Customer {
  key id: string(4)
  1 name: string(30)
  2 card: string(20)
}
profile p for service "svc" {
  get Customer/{id}
  list Customer
  insert Customer
  mask Customer.name partial(4, fixed)
  mask Customer.card partial(4)
}
"#;

#[test]
fn a_fixed_partial_mask_shows_the_last_characters_and_not_the_length() {
    let t = T::with_schema("mask", SCHEMA);
    for (id, name, card) in [("C1", "Ada Lovelace", "4111111111111111"), ("C2", "Alan Mathison Turing", "4222222222")] {
        t.ok("POST", &format!("/v1/aggregates/Customer/{id}"), json!({"fields": {"name": name, "card": card}}));
    }
    let f = |id: &str, field: &str| t.ok("GET", &format!("/v1/aggregates/Customer/{id}"), Value::Null)["fields"][field].clone();
    assert_eq!((f("C1", "name"), f("C2", "name")), (json!("***lace"), json!("***ring")));
    // The plain variant keeps the length: 12 and 6 hidden characters.
    assert_eq!((f("C1", "card"), f("C2", "card")), (json!("************1111"), json!("******2222")));
    // A listing shows the same.
    let l = t.ok("GET", "/v1/aggregates/Customer", Value::Null);
    assert_eq!(l["nodes"][0]["fields"]["name"], "***lace");
}

/// Issue 280: an optional field with no value under a mask. The mask hides whether a value
/// exists: a masked absent field is shown as the empty string, as a stored empty value would be
/// (docs/schema-language.md, "A masked optional field").
#[test]
fn a_masked_optional_field_with_no_value_is_shown_as_empty() {
    let t = T::with_schema(
        "mask-opt",
        r#"schema m version 1
aggregate Customer {
  key id: string(4)
  1 name: string(30)
  2 tax_id: string(20) optional
}
profile p for service "svc" {
  get Customer/{id}
  insert Customer
  mask Customer.tax_id partial(4)
}
"#,
    );
    t.ok("POST", "/v1/aggregates/Customer/C1", json!({"fields": {"name": "Ada"}}));
    t.ok("POST", "/v1/aggregates/Customer/C2", json!({"fields": {"name": "Alan", "tax_id": "123456789"}}));
    let f = |id: &str| t.ok("GET", &format!("/v1/aggregates/Customer/{id}"), Value::Null)["fields"].clone();
    assert_eq!(f("C2")["tax_id"], "*****6789");
    assert_eq!(f("C1")["tax_id"], "", "{}", f("C1"));
}
