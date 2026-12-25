// SPDX-License-Identifier: Apache-2.0
//! `order=desc` on a listing (spec/native-protocol.md 4.6). Expected values follow from the data written
//! here: a descending listing is the ascending listing reversed, page by page, `next` continues behind
//! the last node returned, and a node with children is one entry whatever its subtree holds.

mod common;

use common::T;
use serde_json::{Value, json};

const SCHEMA: &str = r#"schema o version 1
aggregate Doc {
  key id: string(4)
  1 title: string(8)
  child Page [n: int32] unique {
    1 text: string(8)
    2 even: bool
  }
}
profile reader for service "svc" {
  get Doc/{id}
  get Doc/{id}/Page/{n}
  insert Doc
  insert Doc/{id}/Page
  list Doc limit 50
  list Doc/{id}/Page limit 50
}
"#;

fn setup(name: &str) -> T {
    let t = T::with_schema(name, SCHEMA);
    for d in ["D1", "D2", "D3", "D4", "D5"] {
        t.ok("POST", &format!("/v1/aggregates/Doc/{d}"), json!({"fields": {"title": d}}));
        // D2 and D4 have no pages: a root with a subtree and one without.
        if d != "D2" && d != "D4" {
            for n in 1..=3 {
                t.ok("POST", &format!("/v1/aggregates/Doc/{d}/Page/{n}"), json!({"fields": {"text": format!("p{n}"), "even": n % 2 == 0}}));
            }
        }
    }
    t
}

fn paths(v: &Value) -> Vec<String> {
    v["nodes"].as_array().unwrap().iter().map(|n| n["path"].as_str().unwrap().to_string()).collect()
}

fn all(t: &T, base: &str, limit: usize) -> (Vec<String>, usize) {
    let (mut out, mut after, mut pages) = (vec![], String::new(), 0);
    loop {
        let p = t.ok("GET", &format!("{base}{}limit={limit}&after={after}", if base.contains('?') { '&' } else { '?' }), Value::Null);
        out.extend(paths(&p));
        pages += 1;
        match p["next"].as_str() {
            Some(n) => after = n.to_string(),
            None => return (out, pages),
        }
    }
}

#[test]
fn a_listing_in_descending_order_is_the_ascending_one_reversed() {
    let t = setup("ordesc");
    let (asc, _) = all(&t, "/v1/aggregates/Doc", 50);
    assert_eq!(asc, ["Doc/D1", "Doc/D2", "Doc/D3", "Doc/D4", "Doc/D5"]);
    // Roots with and without a subtree, in pages of two: the subtrees are skipped, each root once.
    let (desc, pages) = all(&t, "/v1/aggregates/Doc?order=desc", 2);
    assert_eq!(desc, ["Doc/D5", "Doc/D4", "Doc/D3", "Doc/D2", "Doc/D1"]);
    assert_eq!(pages, 3);
    let p = t.ok("GET", "/v1/aggregates/Doc?order=desc&limit=2", Value::Null);
    assert_eq!(paths(&p), ["Doc/D5", "Doc/D4"]);
    assert_eq!(p["next"], "D4");
    // The newest N of a child listing: the last two pages of D1.
    let p = t.ok("GET", "/v1/aggregates/Doc/D1/Page?order=desc&limit=2", Value::Null);
    assert_eq!(paths(&p), ["Doc/D1/Page/3", "Doc/D1/Page/2"]);
    assert_eq!(t.ok("GET", "/v1/aggregates/Doc/D1/Page?order=asc&limit=2", Value::Null)["nodes"].as_array().unwrap().len(), 2);
    // An empty listing, and a listing under a parent with none.
    assert_eq!(paths(&t.ok("GET", "/v1/aggregates/Doc/D2/Page?order=desc&limit=50", Value::Null)), Vec::<String>::new());
}

#[test]
fn descending_works_with_where_count_and_aggregate() {
    let t = setup("ordescwhere");
    // where: the limit counts the matches, from the end; a null next is the end of the listing.
    let p = t.ok("GET", r#"/v1/aggregates/Doc/D1/Page?order=desc&limit=2&where={"even":false}"#, Value::Null);
    assert_eq!(paths(&p), ["Doc/D1/Page/3", "Doc/D1/Page/1"]);
    assert_eq!(p["next"], Value::Null);
    let p = t.ok("GET", r#"/v1/aggregates/Doc/D1/Page?order=desc&limit=1&where={"even":false}"#, Value::Null);
    assert_eq!((paths(&p), p["next"].clone()), (vec!["Doc/D1/Page/3".to_string()], json!("3")));
    let p = t.ok("GET", r#"/v1/aggregates/Doc/D1/Page?order=desc&limit=2&where={"even":false}&after=3"#, Value::Null);
    assert_eq!(paths(&p), ["Doc/D1/Page/1"]);
    let c = t.ok("GET", "/v1/aggregates/Doc/D1/Page?order=desc&count=true&limit=2", Value::Null);
    assert_eq!((c["count"].clone(), c["next"].clone()), (json!(2), json!("2")));
}

#[test]
fn an_order_that_cannot_be_asked_is_refused() {
    let t = setup("orbad");
    for q in ["/v1/aggregates/Doc?order=up", "/v1/aggregates/Doc/D1?order=desc", "/v1/aggregates/Doc/D1?tree=true&order=desc"] {
        assert_eq!(t.run("GET", q, Value::Null).unwrap_err().status, 422, "{q}");
    }
}

/// `from` is the inclusive lower end of a listing (spec/native-protocol.md 4.6): ascending it is where the
/// listing starts, descending where it stops; `after` and `to` still apply. Expected values follow from
/// the keys written in `setup` (D1 to D5, pages 1 to 3).
#[test]
fn from_is_the_inclusive_lower_end_of_a_listing() {
    let t = setup("orfrom");
    let (a, _) = all(&t, "/v1/aggregates/Doc?from=D3", 50);
    assert_eq!(a, ["Doc/D3", "Doc/D4", "Doc/D5"]);
    let (a, _) = all(&t, "/v1/aggregates/Doc?from=D3&to=D4", 50);
    assert_eq!(a, ["Doc/D3", "Doc/D4"]);
    // descending: the newest first, stopping at `from`
    let (d, _) = all(&t, "/v1/aggregates/Doc?order=desc&from=D2", 2);
    assert_eq!(d, ["Doc/D5", "Doc/D4", "Doc/D3", "Doc/D2"]);
    // a page continued by `after` stays above `from`
    let p = t.ok("GET", "/v1/aggregates/Doc?from=D2&limit=2", Value::Null);
    assert_eq!(paths(&p), ["Doc/D2", "Doc/D3"]);
    assert_eq!(paths(&t.ok("GET", &format!("/v1/aggregates/Doc?from=D2&limit=2&after={}", p["next"].as_str().unwrap()), Value::Null)), ["Doc/D4", "Doc/D5"]);
    // a child listing, and a `from` past the end
    assert_eq!(paths(&t.ok("GET", "/v1/aggregates/Doc/D1/Page?limit=50&from=2", Value::Null)), ["Doc/D1/Page/2", "Doc/D1/Page/3"]);
    assert_eq!(paths(&t.ok("GET", "/v1/aggregates/Doc?limit=50&from=D9", Value::Null)), Vec::<String>::new());
}
