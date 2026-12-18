// SPDX-License-Identifier: Apache-2.0
//! `or`, `and` and `not` in `where` of a listing, an index lookup and a `check` (spec/native-protocol.md
//! 4.6). Expected values follow from the data written here and from boolean logic over it (PostgreSQL,
//! "Logical Operators", for the three-valued case).

mod common;

use common::T;
use serde_json::{Value, json};

const SCHEMA: &str = r#"schema q version 1
aggregate Customer {
  key id: string(4)
  1 name: string(20)
  child Note [seq: int64] unique {
    1 body: string(20)
    2 pinned: bool
    3 amount: decimal(9,2)
    4 secret: string(20)
    5 tag: string(12)
    6 opened: date
    7 show: string(1)
  }
}
index note_by_tag on Customer/Note(tag, opened)
profile reader for service "svc" {
  get Customer/{id}
  get Customer/{id}/Note/{seq}
  insert Customer
  insert Customer/{id}/Note
  list Customer/{id}/Note limit 50
  lookup note_by_tag -> Customer
  rows Customer/Note where show = "y"
  mask Customer/Note.secret redact
}
profile loader for service "adm" {
  insert Customer
  insert Customer/{id}/Note
}
"#;

fn setup(name: &str) -> T {
    let t = T::with_schema(name, SCHEMA);
    // The loader's profile has no rows rule, so it may write the node the reader does not see.
    let mut adm = t.caller.clone();
    adm.identity.principal = "adm".into();
    let w = |p: &str, body: Value| {
        oliviadb_server::native::handle(&t.app, &adm, "POST", p, &Default::default(), body.to_string().as_bytes())
            .unwrap()
            .unwrap_or_else(|e| panic!("{p}: {}", e.detail));
    };
    w("/v1/aggregates/Customer/C1", json!({"fields": {"name": "Ada"}}));
    // seq 1..=10: pinned for the even ones, amount 1.00 - 5.00 .. , tags T:1 / T:2 / X:1, one hidden row (seq 7).
    for i in 1..=10 {
        let tag = if i <= 4 {
            "T:1"
        } else if i <= 8 {
            "T:2"
        } else {
            "X:1"
        };
        w(
            &format!("/v1/aggregates/Customer/C1/Note/{i}"),
            json!({"fields": {"body": format!("n{i}"), "pinned": i % 2 == 0, "amount": format!("{}.00", i - 5), "secret": "s3cret",
                "tag": tag, "opened": format!("2026-{:02}-01", i), "show": if i == 7 { "n" } else { "y" }}}),
        );
    }
    t
}

fn seqs(v: &Value) -> Vec<i64> {
    v["nodes"].as_array().unwrap().iter().map(|n| n["path"].as_str().unwrap().rsplit('/').next().unwrap().parse().unwrap()).collect()
}

const BASE: &str = "/v1/aggregates/Customer/C1/Note";

fn list(t: &T, w: &str) -> Vec<i64> {
    let mut out = vec![];
    let mut after = String::new();
    loop {
        let p = t.ok("GET", &format!("{BASE}?limit=3&where={w}&after={after}"), Value::Null);
        out.extend(seqs(&p));
        match p["next"].as_str() {
            Some(n) => after = n.to_string(),
            None => return out,
        }
    }
}

fn status(t: &T, w: &str) -> u16 {
    t.run("GET", &format!("{BASE}?limit=5&where={w}"), Value::Null).map(|_| 0).unwrap_or_else(|e| e.status)
}

// Data: seq 1..=10, pinned for the even ones, amount seq-5, tag T:1 (1-4), T:2 (5-8), X:1 (9-10); seq 7 is
// hidden from the reader by a rows rule.
#[test]
fn or_and_not_combine_conditions_over_pages() {
    let t = setup("qbool");
    assert_eq!(list(&t, r#"{"or":[{"tag":"T:1"},{"tag":"X:1"}]}"#), [1, 2, 3, 4, 9, 10]);
    assert_eq!(list(&t, r#"{"not":{"pinned":true}}"#), [1, 3, 5, 9]);
    // not (pinned and amount < 0): the even ones with a negative amount (2, 4) drop out.
    assert_eq!(list(&t, r#"{"not":{"and":[{"pinned":true},{"amount":{"lt":"0.00"}}]}}"#), [1, 3, 5, 6, 8, 9, 10]);
    // The flat members are an implicit and, next to an or.
    assert_eq!(list(&t, r#"{"pinned":true,"or":[{"tag":"T:1"},{"tag":"X:1"}]}"#), [2, 4, 10]);
    // Nested: (tag = T:2 or (pinned and tag = X:1)) and not amount = 1.00 (seq 6).
    assert_eq!(list(&t, r#"{"or":[{"tag":"T:2"},{"and":[{"pinned":true},{"tag":"X:1"}]}],"not":{"amount":"1.00"}}"#), [5, 8, 10]);
    // Several comparisons of one field in one object, and in an or.
    assert_eq!(list(&t, r#"{"or":[{"amount":{"ge":"4.00"}},{"amount":{"lt":"-3.00"}}]}"#), [1, 9, 10]);
    // The row the rules hide is in no result and no count.
    let c = t.ok("GET", &format!(r#"{BASE}?count=true&limit=50&where={{"or":[{{"tag":"T:2"}},{{"tag":"X:1"}}]}}"#), Value::Null);
    assert_eq!(c["count"], 5);
}

#[test]
fn a_boolean_where_that_cannot_be_asked_is_refused() {
    let t = setup("qboolbad");
    // The secret field is masked for the reader: in no branch.
    assert_eq!(status(&t, r#"{"or":[{"tag":"T:1"},{"secret":"s3cret"}]}"#), 403);
    assert_eq!(status(&t, r#"{"not":{"secret":"x"}}"#), 403);
    // Not an array, an empty array, an empty object, no such field in a branch, a bad value in a branch.
    assert_eq!(status(&t, r#"{"or":{"tag":"T:1"}}"#), 422);
    assert_eq!(status(&t, r#"{"or":[]}"#), 422);
    assert_eq!(status(&t, r#"{"not":{}}"#), 422);
    assert_eq!(status(&t, r#"{"not":[{"tag":"T:1"}]}"#), 422);
    assert_eq!(status(&t, r#"{"or":[{"tag":"T:1"},{"nope":1}]}"#), 422);
    assert_eq!(status(&t, r#"{"or":[{"tag":"T:1"},{"opened":"banana"}]}"#), 422);
    // An order the type has none of is refused in a branch no node reaches.
    assert_eq!(status(&t, r#"{"or":[{"tag":"T:1"},{"pinned":{"gt":true}}]}"#), 422);
    // Limits: eight levels of nesting are allowed, nine are not; 64 conditions, not 65.
    let nest = |n: usize| (0..n).fold(r#"{"tag":"T:1"}"#.to_string(), |s, _| format!(r#"{{"not":{s}}}"#));
    assert_eq!(status(&t, &nest(8)), 0);
    assert_eq!(status(&t, &nest(9)), 422);
    let many = |n: usize| format!(r#"{{"or":[{}]}}"#, vec![r#"{"tag":"T:1"}"#; n].join(","));
    assert_eq!(status(&t, &many(63)), 0);
    assert_eq!(status(&t, &many(64)), 422);
}

#[test]
fn an_index_lookup_takes_where() {
    let t = setup("qboolix");
    let ix = "/v1/lookup/note_by_tag";
    let n = |l: &[i64]| l.iter().map(|i| format!("Customer/C1/Note/{i}")).collect::<Vec<_>>();
    assert_eq!(hits(&t.ok("GET", &format!(r#"{ix}?key=T:1&where={{"pinned":true}}"#), Value::Null)), n(&[2, 4]));
    assert_eq!(
        hits(&t.ok("GET", &format!(r#"{ix}?prefix=T:&where={{"or":[{{"pinned":true}},{{"amount":{{"lt":"-3.00"}}}}]}}"#), Value::Null)),
        n(&[1, 2, 4, 6, 8])
    );
    // limit counts the hits that match, and next continues.
    let p = t.ok("GET", &format!(r#"{ix}?prefix=T:&limit=2&where={{"not":{{"pinned":true}}}}"#), Value::Null);
    assert_eq!(hits(&p), n(&[1, 3]));
    let p = t.ok("GET", &format!(r#"{ix}?prefix=T:&limit=2&where={{"not":{{"pinned":true}}}}&after={}"#, p["next"].as_str().unwrap()), Value::Null);
    assert_eq!(hits(&p), n(&[5]));
    let c = t.ok("GET", &format!(r#"{ix}?prefix=T:&count=true&where={{"pinned":true}}"#), Value::Null);
    assert_eq!(c["count"], 4);
    let e = t.run("GET", &format!(r#"{ix}?prefix=T:&where={{"secret":"x"}}"#), Value::Null).unwrap_err();
    assert_eq!(e.status, 403);
}

fn hits(v: &Value) -> Vec<String> {
    v["results"].as_array().unwrap().iter().map(|r| r["path"].as_str().unwrap().to_string()).collect()
}

#[test]
fn a_check_takes_or_not_and_several_comparisons() {
    let t = setup("qboolcheck");
    let one = |w: Value| t.txn(json!([{"op": "check", "path": "Customer/C1/Note/2", "where": w}]));
    one(json!({"or": [{"pinned": false}, {"tag": "T:1"}]})).unwrap();
    one(json!({"not": {"tag": "X:1"}})).unwrap();
    // Several comparisons of one field: amount is -3.00.
    one(json!({"amount": {"ge": "-5.00", "lt": "0.00"}})).unwrap();
    let e = one(json!({"amount": {"ge": "-2.00", "lt": "0.00"}})).unwrap_err();
    assert_eq!(e.status, 412);
    assert_eq!((e.json()["field"].clone(), e.json()["op"].clone(), e.json()["expected"].clone()), (json!("amount"), json!("ge"), json!("-2.00")));
    // A failed or / not names the condition as a whole.
    let e = one(json!({"or": [{"pinned": false}, {"tag": "X:1"}]})).unwrap_err();
    assert_eq!(e.status, 412);
    assert_eq!(e.json()["where"], json!({"or": [{"pinned": false}, {"tag": "X:1"}]}));
    assert_eq!(one(json!({"not": {"pinned": true}})).unwrap_err().status, 412);
    // A masked field in a branch, a branch no node reaches with a bad value.
    assert_eq!(one(json!({"or": [{"tag": "T:1"}, {"secret": "x"}]})).unwrap_err().status, 403);
    assert_eq!(one(json!({"or": [{"tag": "T:1"}, {"opened": "banana"}]})).unwrap_err().status, 422);
}
