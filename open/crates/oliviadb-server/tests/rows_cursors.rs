// SPDX-License-Identifier: Apache-2.0
//! Under a `rows` rule nothing of an answer tells of a hidden node: not its key in `next` or in a
//! tree's cut, and not its share of `count`, `scanned`, `limit` and `each`. Expected values follow
//! from the data written here: of the notes 1 to 8 the reader sees 3 and 6.

mod common;

use common::T;
use serde_json::{Value, json};

const NE: &str = r#"schema q version 1
aggregate Customer {
  key id: string(4)
  1 branch: string(4) optional
}
profile reader for service "svc" {
  get Customer/{id}/**
  insert Customer
  rows Customer where branch != $user.branch
}
profile loader for service "adm" {
  insert Customer
}
"#;

/// A `!=` rule admits nothing where there is nothing to compare: no attribute, or no value.
#[test]
fn an_unequal_rule_needs_both_sides() {
    let t = T::with_schema("rows-ne", NE);
    let mut adm = t.caller.clone();
    adm.identity.principal = "adm".into();
    for (id, fields) in [("C1", json!({"branch": "B1"})), ("C2", json!({}))] {
        let path = format!("/v1/aggregates/Customer/{id}");
        oliviadb_server::native::handle(&t.app, &adm, "POST", &path, &Default::default(), json!({"fields": fields}).to_string().as_bytes()).unwrap().unwrap();
    }
    let mut with = t.caller.clone();
    with.attrs.insert("branch".into(), "B2".into());
    let get = |c: &oliviadb_server::auth::Caller, id: &str| {
        let path = format!("/v1/aggregates/Customer/{id}");
        oliviadb_server::native::handle(&t.app, c, "GET", &path, &Default::default(), b"").unwrap().map_or_else(|e| e.status, |(s, _)| s)
    };
    assert_eq!(get(&t.caller, "C1"), 404, "a caller without the attribute");
    assert_eq!(get(&with, "C1"), 200);
    assert_eq!(get(&with, "C2"), 404, "a node without the field");
}

const SCHEMA: &str = r#"schema q version 1
aggregate Customer {
  key id: string(4)
  1 name: string(20)
  child Note [seq: int64] unique {
    1 body: string(20)
    2 show: string(1)
  }
}
profile reader for service "svc" {
  get Customer/{id}/**
  get Customer/{id}/Note/{seq}
  list Customer/{id}/Note limit 50
  rows Customer/Note where show = "y"
}
profile loader for service "adm" {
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
    for i in 1..=8 {
        w(&format!("/v1/aggregates/Customer/C1/Note/{i}"), json!({"fields": {"body": format!("n{i}"), "show": if i == 3 || i == 6 { "y" } else { "n" }}}));
    }
    t
}

#[test]
fn a_counting_page_counts_and_names_visible_nodes_only() {
    let t = setup("rows-count");
    let page = |after: &str| t.ok("GET", &format!("/v1/aggregates/Customer/C1/Note?count=true&limit=1{after}"), Value::Null);
    for (after, count, next) in [("", 1, json!("3")), ("&after=3", 1, json!("6")), ("&after=6", 0, Value::Null)] {
        let a = page(after);
        assert_eq!((&a["count"], &a["scanned"], &a["next"]), (&json!(count), &json!(count), &next), "{after}: {a}");
    }
}

#[test]
fn a_cut_of_a_tree_counts_and_names_visible_nodes_only() {
    let t = setup("rows-tree");
    let a = t.ok("GET", "/v1/aggregates/Customer/C1?tree=true&each=1", Value::Null).to_string();
    assert!(a.contains("\"n3\""), "{a}");
    // The cut continues after the node shown.
    assert!(a.contains("\"3\""), "{a}");
    for hidden in ["\"1\"", "\"2\""] {
        assert!(!a.contains(hidden), "{a}");
    }
}
