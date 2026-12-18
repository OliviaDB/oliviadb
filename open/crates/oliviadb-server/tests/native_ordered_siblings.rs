// SPDX-License-Identifier: Apache-2.0
//! The threaded-comments and outline template of docs/ordered-siblings.md (issue 242): the
//! schema is the page's own, and each operation the page describes is run on it. Expected
//! orders follow from the places asked for (first, last, after a named sibling).

mod common;

use common::T;
use serde_json::{Value, json};

/// The schema block after the page's marker.
fn template() -> String {
    let page = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../docs/ordered-siblings.md")).unwrap();
    let after = page.split("<!-- test: schema-ordered-siblings/threads.olv -->\n```text\n").nth(1).expect("the template's marker");
    after.split("\n```").next().unwrap().to_string()
}

fn thread(name: &str) -> T {
    let mut t = T::with_schema(&format!("ordered-{name}"), &template());
    t.caller.identity.principal = "threads".into();
    t.ok("POST", "/v1/aggregates/Thread/T1", json!({"fields": {"title": "Hello"}}));
    t
}

/// (ordinal text `~xx`, body, depth) of the comments in display order.
fn read(t: &T) -> Vec<(String, String, i64)> {
    let l = t.ok("GET", "/v1/aggregates/Thread/T1/Comment?limit=100", Value::Null);
    l["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| {
            (
                n["path"].as_str().unwrap().rsplit('/').next().unwrap().to_string(),
                n["fields"]["body"].as_str().unwrap().to_string(),
                n["fields"]["depth"].as_i64().unwrap(),
            )
        })
        .collect()
}

fn add(t: &T, body: &str, depth: i64, position: Option<Value>) -> String {
    let mut b = json!({"fields": {"author": "ann", "body": body, "depth": depth}});
    if let Some(p) = position {
        b["position"] = p;
    }
    let r = t.ok("POST", "/v1/aggregates/Thread/T1/Comment", b);
    r["path"].as_str().unwrap().rsplit('/').next().unwrap().to_string()
}

fn bodies(t: &T) -> Vec<String> {
    read(t).into_iter().map(|x| x.1).collect()
}

#[test]
fn the_template_is_the_page_s_schema_and_serves_the_operations_of_the_page() {
    let t = thread("template");
    // Add at the end, in order.
    let a = add(&t, "a", 0, None);
    let b = add(&t, "b", 0, None);
    let _c = add(&t, "c", 0, None);
    assert_eq!(bodies(&t), ["a", "b", "c"]);
    // A reply after a given sibling: after `a`, and a reply to the reply after that.
    let a1 = add(&t, "a1", 1, Some(json!({"after": a})));
    add(&t, "a1x", 2, Some(json!({"after": a1})));
    add(&t, "a2", 1, Some(json!({"before": b})));
    assert_eq!(bodies(&t), ["a", "a1", "a1x", "a2", "b", "c"]);
    assert_eq!(read(&t).iter().map(|x| x.2).collect::<Vec<_>>(), [0, 1, 2, 1, 0, 0]);
    // At the start.
    add(&t, "z", 0, Some(json!("first")));
    assert_eq!(bodies(&t)[0], "z");
}

#[test]
fn an_insert_in_the_middle_writes_one_node_and_renumbers_nothing() {
    let t = thread("middle");
    for x in ["a", "b", "c", "d"] {
        add(&t, x, 0, None);
    }
    let before = read(&t);
    let after_b = before[1].0.clone();
    add(&t, "b2", 0, Some(json!({"after": after_b})));
    add(&t, "b1", 0, Some(json!({"after": after_b})));
    let now = read(&t);
    assert_eq!(now.iter().map(|x| x.1.as_str()).collect::<Vec<_>>(), ["a", "b", "b1", "b2", "c", "d"]);
    // Every node that was there has the ordinal it had.
    for old in &before {
        assert!(now.iter().any(|n| n.0 == old.0 && n.1 == old.1), "{old:?} changed: {now:?}");
    }
}

#[test]
fn a_node_moves_up_and_down_by_a_move_to_a_place_among_its_siblings() {
    let t = thread("moves");
    let ids: Vec<String> = ["a", "b", "c", "d"].iter().map(|x| add(&t, x, 0, None)).collect();
    // c up, before b.
    t.txn(json!([{"op": "move", "path": format!("Thread/T1/Comment/{}", ids[2]), "to": "Thread/T1/Comment", "position": {"before": ids[1]}}])).unwrap();
    assert_eq!(bodies(&t), ["a", "c", "b", "d"]);
    // a down, after d.
    t.txn(json!([{"op": "move", "path": format!("Thread/T1/Comment/{}", ids[0]), "to": "Thread/T1/Comment", "position": {"after": ids[3]}}])).unwrap();
    assert_eq!(bodies(&t), ["c", "b", "d", "a"]);
    // Fields travel with the node.
    assert!(read(&t).iter().all(|x| x.2 == 0));
}

#[test]
fn promote_and_demote_change_the_depth_in_one_transaction() {
    let t = thread("depth");
    let a = add(&t, "a", 0, None);
    let a1 = add(&t, "a1", 1, Some(json!({"after": a})));
    let a1x = add(&t, "a1x", 2, Some(json!({"after": a1})));
    // Promote a1 and its reply: one less each, together.
    t.txn(json!([
        {"op": "update", "path": format!("Thread/T1/Comment/{a1}"), "fields": {"depth": 0}},
        {"op": "update", "path": format!("Thread/T1/Comment/{a1x}"), "fields": {"depth": 1}}
    ]))
    .unwrap();
    assert_eq!(read(&t).iter().map(|x| (x.1.as_str(), x.2)).collect::<Vec<_>>(), [("a", 0), ("a1", 0), ("a1x", 1)]);
}

#[test]
fn a_thread_is_read_in_pages_in_display_order_and_a_level_alone() {
    let t = thread("pages");
    let mut last = String::new();
    for i in 0..7 {
        last = add(&t, &format!("c{i}"), (i % 2) as i64, None);
    }
    let _ = last;
    let mut seen = vec![];
    let mut after = String::new();
    loop {
        let q = if after.is_empty() { "limit=3".to_string() } else { format!("limit=3&after={after}") };
        let p = t.ok("GET", &format!("/v1/aggregates/Thread/T1/Comment?{q}"), Value::Null);
        seen.extend(p["nodes"].as_array().unwrap().iter().map(|n| n["fields"]["body"].as_str().unwrap().to_string()));
        match p["next"].as_str() {
            Some(n) => after = n.to_string(),
            None => break,
        }
    }
    assert_eq!(seen, ["c0", "c1", "c2", "c3", "c4", "c5", "c6"]);
    // A comment inserted before the page does not move it: the cursor is the last node read.
    let p1 = t.ok("GET", "/v1/aggregates/Thread/T1/Comment?limit=3", Value::Null);
    add(&t, "first", 0, Some(json!("first")));
    let p2 = t.ok("GET", &format!("/v1/aggregates/Thread/T1/Comment?limit=3&after={}", p1["next"].as_str().unwrap()), Value::Null);
    assert_eq!(p2["nodes"][0]["fields"]["body"], "c3");
    // The top level alone, paged: `limit` is the number examined.
    let w = r#"{"depth":0}"#;
    let top = t.ok("GET", &format!("/v1/aggregates/Thread/T1/Comment?limit=100&where={w}"), Value::Null);
    let bodies: Vec<&str> = top["nodes"].as_array().unwrap().iter().map(|n| n["fields"]["body"].as_str().unwrap()).collect();
    assert_eq!(bodies, ["first", "c0", "c2", "c4", "c6"]);
}
