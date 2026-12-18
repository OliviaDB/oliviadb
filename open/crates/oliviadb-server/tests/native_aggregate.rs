// SPDX-License-Identifier: Apache-2.0
//! `aggregate=sum:F|min:F|max:F` over a bounded listing (spec/native-protocol.md 4.7). Expected values
//! follow from the data written here and from PostgreSQL's aggregate functions ("Aggregate
//! Functions": sum, min and max ignore null inputs; the aggregate of no input is null; sum of
//! numeric is exact): the sum is of what the page examined and matched, a hidden node and a masked
//! field never reach it.

mod common;

use common::T;
use serde_json::{Value, json};

const SCHEMA: &str = r#"schema q version 1
aggregate Customer {
  key id: string(4)
  1 name: string(20)
  child Note [seq: int64] unique {
    1 amount: decimal(9,2)
    2 qty: int64
    3 secret: decimal(9,2)
    4 show: string(1)
    5 pinned: bool
    6 opened: date
    7 weight: decimal(9,2) optional
    8 ratio: float64
    9 big: decimal(38,0)
    10 body: string(8)
  }
}
profile reader for service "svc" {
  get Customer/{id}
  get Customer/{id}/Note/{seq}
  insert Customer
  insert Customer/{id}/Note
  list Customer/{id}/Note limit 50
  rows Customer/Note where show = "y"
  mask Customer/Note.secret redact
}
profile hider for service "adm" {
  insert Customer
  insert Customer/{id}/Note
}
"#;

fn setup(name: &str) -> T {
    let t = T::with_schema(name, SCHEMA);
    let mut adm = t.caller.clone();
    adm.identity.principal = "adm".into();
    let w = |p: &str, body: Value| {
        oliviadb_server::native::handle(&t.app, &adm, "POST", p, &Default::default(), body.to_string().as_bytes())
            .unwrap()
            .unwrap_or_else(|e| panic!("{p}: {}", e.detail));
    };
    w("/v1/aggregates/Customer/C1", json!({"fields": {"name": "Ada"}}));
    for i in 1..=10i64 {
        // seq 7 is hidden by the rows rule and holds the extremes; seq 1 and 2 hold the largest decimals.
        let mut f = json!({"amount": format!("{}.25", i - 5), "qty": if i == 7 { 1000 } else { i * i }, "secret": "99.00",
            "show": if i == 7 { "n" } else { "y" }, "pinned": i % 2 == 0, "opened": format!("2026-{:02}-15", i), "ratio": i as f64 / 2.0,
            "big": match i { 1 => "90000000000000000000000000000000000000", 2 => "30000000000000000000000000000000000000", _ => "1" }, "body": format!("b{}", 10 - i)});
        if i % 3 == 0 {
            f["weight"] = json!(format!("{i}.50"));
        }
        w(&format!("/v1/aggregates/Customer/C1/Note/{i}"), json!({"fields": f}));
    }
    t
}

const BASE: &str = "/v1/aggregates/Customer/C1/Note";

fn agg(t: &T, q: &str) -> Value {
    t.ok("GET", &format!("{BASE}?{q}"), Value::Null)
}

fn status(t: &T, q: &str) -> (u16, String) {
    t.run("GET", &format!("{BASE}?{q}"), Value::Null).map(|_| (0, String::new())).unwrap_or_else(|e| (e.status, e.detail))
}

#[test]
fn sum_min_max_are_exact_and_skip_the_hidden_node() {
    let t = setup("agg-basic");
    // amounts (i - 5).25 for i = 1..=10, except the hidden 7 (2.25): -4.25 -3.25 -2.25 -1.25 0.25 1.25 3.25 4.25 5.25.
    let a = agg(&t, "aggregate=sum:amount&limit=50");
    // The first six add up to -9.50, the last three to 12.75: 3.25.
    assert_eq!(a["aggregate"], json!({"op": "sum", "field": "amount", "value": "3.25", "values": 9}));
    assert_eq!((a["count"].clone(), a["scanned"].clone(), a["next"].clone()), (json!(9), json!(10), Value::Null));
    // qty: 1+4+9+16+25+36+64+81+100 = 336, the hidden 1000 is not in it, as an exact integer text.
    assert_eq!(agg(&t, "aggregate=sum:qty&limit=50")["aggregate"]["value"], json!("336"));
    assert_eq!(agg(&t, "aggregate=max:qty&limit=50")["aggregate"]["value"], json!(100));
    assert_eq!(agg(&t, "aggregate=min:qty&limit=50")["aggregate"]["value"], json!(1));
    assert_eq!(agg(&t, "aggregate=min:amount&limit=50")["aggregate"]["value"], json!("-4.25"));
    assert_eq!(agg(&t, "aggregate=max:amount&limit=50")["aggregate"]["value"], json!("5.25"));
    // Strings, dates and floats have an order.
    assert_eq!(agg(&t, "aggregate=min:body&limit=50")["aggregate"]["value"], json!("b0"));
    assert_eq!(agg(&t, "aggregate=max:opened&limit=50")["aggregate"]["value"], json!("2026-10-15"));
    assert_eq!(agg(&t, "aggregate=max:ratio&limit=50")["aggregate"]["value"], json!(5.0));
    // With where: pinned (even) nodes 2 4 6 8 10: -3.25 -1.25 1.25 3.25 5.25 = 5.25.
    let a = agg(&t, r#"aggregate=sum:amount&limit=50&where={"pinned":true}"#);
    assert_eq!((a["aggregate"]["value"].clone(), a["count"].clone()), (json!("5.25"), json!(5)));
}

#[test]
fn pages_combine_into_the_total_and_a_key_range_bounds_the_sum() {
    let t = setup("agg-pages");
    let (mut sum, mut after, mut pages) = (0i64, String::new(), 0);
    loop {
        let a = agg(&t, &format!("aggregate=sum:qty&limit=3&after={after}"));
        sum += a["aggregate"]["value"].as_str().map_or(0, |s| s.parse::<i64>().unwrap());
        pages += 1;
        match a["next"].as_str() {
            Some(n) => after = n.to_string(),
            None => break,
        }
    }
    assert_eq!((sum, pages), (336, 4));
    // A key range: after 3, to... the first 3 nodes after seq 3 are 4 5 6: 16 + 25 + 36.
    let a = agg(&t, "aggregate=sum:qty&limit=3&after=3");
    assert_eq!((a["aggregate"]["value"].clone(), a["next"].clone()), (json!("77"), json!("6")));
}

#[test]
fn no_value_is_null_and_an_absent_field_is_ignored() {
    let t = setup("agg-null");
    // An empty range: null, as PostgreSQL's aggregates of no rows; values 0, count 0.
    let a = agg(&t, "aggregate=sum:amount&limit=50&after=10");
    assert_eq!(a["aggregate"], json!({"op": "sum", "field": "amount", "value": null, "values": 0}));
    assert_eq!(agg(&t, "aggregate=max:qty&limit=50&after=10")["aggregate"]["value"], Value::Null);
    // Nothing matches: null as well.
    assert_eq!(agg(&t, r#"aggregate=min:qty&limit=50&where={"qty":-1}"#)["aggregate"]["value"], Value::Null);
    // weight is set on seq 3, 6, 9 only: 3.50 + 6.50 + 9.50 = 19.50 over 3 values, 9 nodes matched.
    let a = agg(&t, "aggregate=sum:weight&limit=50");
    assert_eq!((a["aggregate"]["value"].clone(), a["aggregate"]["values"].clone(), a["count"].clone()), (json!("19.50"), json!(3), json!(9)));
    assert_eq!(agg(&t, "aggregate=min:weight&limit=50")["aggregate"]["value"], json!("3.50"));
}

#[test]
fn a_masked_hidden_or_unsuitable_field_is_refused() {
    let t = setup("agg-refuse");
    // The masked field: a sum of one node would be its value.
    for op in ["sum", "min", "max"] {
        let (s, d) = status(&t, &format!("aggregate={op}:secret&limit=50"));
        assert_eq!(s, 403, "{op}: {d}");
        assert!(d.contains("secret"), "{d}");
    }
    assert_eq!(status(&t, "aggregate=sum:nope&limit=50").0, 422);
    assert_eq!(status(&t, "aggregate=avg:amount&limit=50").0, 422);
    assert_eq!(status(&t, "aggregate=amount&limit=50").0, 422);
    // A float's sum is not exact; a string or a bool is not summed; a bool has no order.
    let (s, d) = status(&t, "aggregate=sum:ratio&limit=50");
    assert_eq!(s, 422);
    assert!(d.contains("order of the additions"), "{d}");
    assert_eq!(status(&t, "aggregate=sum:body&limit=50").0, 422);
    assert_eq!(status(&t, "aggregate=min:pinned&limit=50").0, 422);
    // The grant's limit and the listing grant apply as to a listing; a node is no listing.
    assert_eq!(status(&t, "aggregate=sum:qty&limit=51").0, 403);
    assert_eq!(t.run("GET", &format!("{BASE}/1?aggregate=sum:qty"), Value::Null).unwrap_err().status, 422);
    // where on the masked field stays refused when an aggregate is asked.
    assert_eq!(status(&t, r#"aggregate=sum:qty&where={"secret":"x"}"#).0, 403);
}

#[test]
fn a_sum_that_does_not_fit_is_an_error_not_a_wrapped_number() {
    let t = setup("agg-overflow");
    // decimal(38,0): 9e37 and 3e37 add up to 1.2e38: inside i128 (about 1.7e38), but 39 digits,
    // which a numeric(38) client cannot take (issue 277).
    let (s, d) = status(&t, "aggregate=sum:big&limit=2");
    assert_eq!(s, 422, "{d}");
    assert!(d.contains("does not fit 38 digits"), "{d}");
    let (s, d) = status(&t, "aggregate=sum:big&limit=50");
    assert_eq!(s, 422);
    assert!(d.contains("aggregate overflow"), "{d}");
    // One of them fits, and the extremes never overflow.
    assert_eq!(agg(&t, "aggregate=sum:big&limit=1")["aggregate"]["value"], json!("90000000000000000000000000000000000000"));
    assert_eq!(agg(&t, "aggregate=max:big&limit=50")["aggregate"]["value"], json!("90000000000000000000000000000000000000"));
}

/// The published OpenAPI document (what `/v1/openapi.json` serves) accepts what the server answers
/// to `GET /v1/aggregates/{path}`: a listing, a `count`, an `aggregate`, and a node (the tree read that cut a
/// listing, with its `next` map, is checked in native_more.rs). The validator is a JSON Schema 2020-12 one, run on the
/// response schema of the operation with the document's components, as a client generator would.
/// Contract: spec/native-protocol.md 4.6 and 4.7.
#[test]
fn the_published_openapi_accepts_the_servers_read_answers() {
    let t = setup("agg-openapi");
    let doc = oliviadb_server::openapi::document();
    let mut schema = doc["paths"]["/v1/aggregates/{path}"]["get"]["responses"]["200"]["content"]["application/json"]["schema"].clone();
    schema["components"] = doc["components"].clone();
    let v = jsonschema::validator_for(&schema).unwrap();
    let check = |what: &str, answer: &Value| {
        let errs: Vec<String> = v.iter_errors(answer).map(|e| e.to_string()).collect();
        assert!(errs.is_empty(), "{what}: {answer}: {errs:?}");
    };
    let listing = agg(&t, "limit=3");
    assert!(listing["nodes"].is_array());
    check("listing", &listing);
    let count = agg(&t, "count=true&limit=50");
    assert_eq!(count["count"], json!(9));
    check("count", &count);
    for op in ["sum:amount", "min:amount", "max:qty", "min:weight", "max:big"] {
        let a = agg(&t, &format!("aggregate={op}&limit=4"));
        assert!(a["aggregate"].is_object() && a["next"].is_string(), "{a}");
        check(op, &a);
    }
    check("aggregate of no value", &agg(&t, "aggregate=sum:amount&limit=50&where={\"qty\":-1}"));
    check("node", &t.ok("GET", "/v1/aggregates/Customer/C1", Value::Null));
}

/// Issue 259: a member the body does not know is refused by name (422), not ignored, and a
/// value of a query parameter outside its range is 422 like every other invalid value.
#[test]
fn unknown_body_members_and_out_of_range_values_are_refused_as_422() {
    let t = setup("strict259");
    let p = "/v1/aggregates/Customer/C1/Note/50";
    let e = t.run("POST", p, json!({"fields": {"amount": "1.00"}, "postion": "first"})).expect_err("a misspelled member is refused");
    assert_eq!(e.status, 422, "{}", e.detail);
    assert!(e.detail.contains("postion"), "{}", e.detail);
    let e = t.run("PATCH", "/v1/aggregates/Customer/C1", json!({"feilds": {"name": "Eve"}})).expect_err("refused");
    assert_eq!((e.status, e.detail.contains("feilds")), (422, true), "{}", e.detail);
    // Without the typo the refusal is about the data (missing fields), not about a member.
    let e = t.run("POST", p, json!({"fields": {"amount": "1.00"}})).err().map(|e| e.detail).unwrap_or_default();
    assert!(!e.contains("unknown member"), "{e}");
    for q in ["limit=0", "limit=1001", "limit=abc", "each=0"] {
        assert_eq!(status(&t, q).0, 422, "{q}");
    }
}
