// SPDX-License-Identifier: Apache-2.0
//! `on delete` of references by the value of a unique index (spec/schema.md 4.16: "the rules of a
//! `ref` field (`restrict`, `cascade`, `keep`) hold for the node the index names") beside a second
//! reference of the same record to the same node, by another index or by path. The strictest rule
//! wins whatever the order of the fields (docs/schema-language.md "References").

mod common;

use common::T;
use serde_json::{Value, json};

const RULES: [&str; 3] = ["keep", "cascade", "restrict"];

fn schema(x: &str, y: &str, second_by_index: bool, swapped: bool) -> String {
    let a = format!("a: ref P by p_code on delete {x} optional");
    let b = format!("b: ref P{} on delete {y} optional", if second_by_index { " by p_alt" } else { "" });
    let (f1, f2) = if swapped { (b, a) } else { (a, b) };
    format!(
        r#"schema s version 1
aggregate P {{
  key id: string(8)
  1 code: string(8)
  2 alt: string(8)
}}
aggregate R {{
  key id: string(8)
  1 {f1}
  2 {f2}
}}
index p_code on P(code) unique
index p_alt on P(alt) unique
profile app for service "svc" {{
  consistency strong
  txn scope cross
  get P/{{id}}
  get R/{{id}}
  insert P
  insert R
  update R/{{id}}
  delete P/{{id}}
  delete R/{{id}}
}}
"#
    )
}

fn exists(t: &T, p: &str) -> bool {
    match t.run("GET", &format!("/v1/aggregates/{p}"), Value::Null) {
        Ok(_) => true,
        Err(e) if e.status == 404 => false,
        Err(e) => panic!("{p}: {} {}", e.status, e.detail),
    }
}

/// Every pair of rules, both kinds of second field, both declaration orders; `prepare` runs
/// after the records are stored and returns the path of the target then.
fn all_cases(name: &str, prepare: fn(&T) -> &'static str) {
    let mut wrong = vec![];
    for (i, x) in RULES.iter().enumerate() {
        for (j, y) in RULES.iter().enumerate() {
            for second_by_index in [true, false] {
                for swapped in [false, true] {
                    let case = format!("{name}-{x}-{y}-{}-{}", second_by_index as u8, swapped as u8);
                    let t = T::with_schema(&case, &schema(x, y, second_by_index, swapped));
                    t.ok("POST", "/v1/aggregates/P/p1", json!({"fields": {"code": "c1", "alt": "d1"}}));
                    let b = if second_by_index { "d1" } else { "p1" };
                    t.ok("POST", "/v1/aggregates/R/r1", json!({"fields": {"a": "c1", "b": b}}));
                    let target = prepare(&t);
                    let want = RULES[i.max(j)];
                    let got = match t.run("DELETE", &format!("/v1/aggregates/{target}"), Value::Null) {
                        Ok(_) if exists(&t, "R/r1") => "keep",
                        Ok(_) => "cascade",
                        Err(e) => {
                            assert_eq!(e.status, 409, "{case}: {}", e.detail);
                            assert!(e.detail.contains("R/r1") && e.detail.contains(target), "{case}: {}", e.detail);
                            assert!(exists(&t, "R/r1") && exists(&t, target), "{case}");
                            "restrict"
                        }
                    };
                    if got != want {
                        wrong.push(format!("{case}: {got}, not {want}"));
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
}

#[test]
fn the_strictest_rule_applies_beside_a_second_reference() {
    all_cases("plain", |_| "P/p1");
}

#[test]
fn and_after_the_target_is_renamed_with_its_references() {
    all_cases("renamed", |t| {
        t.txn(json!([{"op": "move", "path": "P/p1", "to": "P/p2", "rewrite_refs": true}])).unwrap_or_else(|e| panic!("{}", e.detail));
        "P/p2"
    });
}

/// A record that goes by cascade leaves no reference behind that would protect a later node.
#[test]
fn a_cascaded_referrer_by_index_leaves_nothing_behind() {
    for swapped in [false, true] {
        let t = T::with_schema(&format!("left-{}", swapped as u8), &schema("cascade", "cascade", true, swapped));
        t.ok("POST", "/v1/aggregates/P/p1", json!({"fields": {"code": "c1", "alt": "d1"}}));
        t.ok("POST", "/v1/aggregates/R/r1", json!({"fields": {"a": "c1", "b": "d1"}}));
        t.ok("DELETE", "/v1/aggregates/P/p1", Value::Null);
        assert!(!exists(&t, "R/r1"));
        t.ok("POST", "/v1/aggregates/P/p1", json!({"fields": {"code": "c1", "alt": "d1"}}));
        t.ok("DELETE", "/v1/aggregates/P/p1", Value::Null);
    }
}
