// SPDX-License-Identifier: Apache-2.0
//! `group_by` on a counting or aggregating listing (spec/native-protocol.md 4.7). Expected values follow
//! from the data written here and from SQL's GROUP BY (PostgreSQL, "GROUP BY and HAVING Clauses"): one
//! row per distinct value, counts and sums per group.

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

const BASE: &str = "/v1/aggregates/Customer/C1/Note";

// Data: seq 1..=10, pinned for the even ones, amount seq-5, tag T:1 (1-4), T:2 (5-8), X:1 (9-10); seq 7 is
// hidden from the reader by a rows rule.
#[test]
fn groups_count_and_sum_per_value() {
    let t = setup("qgroup");
    let a = t.ok("GET", &format!("{BASE}?limit=50&group_by=tag&aggregate=sum:amount"), Value::Null);
    assert_eq!(
        a["groups"],
        json!([
            {"key": {"tag": "T:1"}, "count": 4, "aggregate": {"op": "sum", "field": "amount", "value": "-10.00", "values": 4}},
            {"key": {"tag": "T:2"}, "count": 3, "aggregate": {"op": "sum", "field": "amount", "value": "4.00", "values": 3}},
            {"key": {"tag": "X:1"}, "count": 2, "aggregate": {"op": "sum", "field": "amount", "value": "9.00", "values": 2}},
        ])
    );
    // The totals of the request are those of the groups.
    assert_eq!((a["count"].clone(), a["aggregate"]["value"].clone()), (json!(9), json!("3.00")));
    let c = t.ok("GET", &format!("{BASE}?limit=50&group_by=pinned&count=true"), Value::Null);
    assert_eq!(c["groups"], json!([{"key": {"pinned": false}, "count": 4}, {"key": {"pinned": true}, "count": 5}]));
    // Two fields, and a where first.
    let c = t.ok("GET", &format!(r#"{BASE}?limit=50&group_by=tag,pinned&where={{"amount":{{"ge":"0.00"}}}}"#), Value::Null);
    assert_eq!(
        c["groups"],
        json!([
            {"key": {"tag": "T:2", "pinned": false}, "count": 1},
            {"key": {"tag": "T:2", "pinned": true}, "count": 2},
            {"key": {"tag": "X:1", "pinned": false}, "count": 1},
            {"key": {"tag": "X:1", "pinned": true}, "count": 1},
        ])
    );
    // A page of the listing: the groups of the nodes it examined, `next` continues, and the pages add up.
    let p1 = t.ok("GET", &format!("{BASE}?limit=5&group_by=tag"), Value::Null);
    assert_eq!(p1["groups"], json!([{"key": {"tag": "T:1"}, "count": 4}, {"key": {"tag": "T:2"}, "count": 1}]));
    let p2 = t.ok("GET", &format!("{BASE}?limit=5&group_by=tag&after={}", p1["next"].as_str().unwrap()), Value::Null);
    assert_eq!(p2["groups"], json!([{"key": {"tag": "T:2"}, "count": 2}, {"key": {"tag": "X:1"}, "count": 2}]));
}

#[test]
fn a_group_by_that_cannot_be_asked_is_refused() {
    let t = setup("qgroupbad");
    let st = |q: &str| t.run("GET", &format!("{BASE}?limit=5&{q}"), Value::Null).map(|_| 0).unwrap_or_else(|e| e.status);
    assert_eq!(st("group_by=secret"), 403);
    assert_eq!(st("group_by=nope"), 422);
    assert_eq!(st("group_by=tag,tag"), 422);
    assert_eq!(st("group_by="), 422);
    assert_eq!(st("group_by=a,b,c,d,e"), 422);
    assert_eq!(t.run("GET", "/v1/aggregates/Customer/C1/Note/1?group_by=tag", Value::Null).unwrap_err().status, 422);
}

/// `year(F)`, `month(F)` and `day(F)` as group keys (OliviaDB/oliviadb#324): PostgreSQL's `date_trunc` of the
/// value, as a date. Data: `opened` is the first of month 1..=10 of 2026 (seq 1..=10), seq 7 hidden from the
/// reader: nine nodes, months 01-06 and 08-10.
#[test]
fn a_date_can_be_grouped_by_its_year_month_or_day() {
    let t = setup("qgroupdate");
    let y = t.ok("GET", &format!("{BASE}?limit=50&group_by=year(opened)&aggregate=sum:amount"), Value::Null);
    assert_eq!(
        y["groups"],
        json!([{"key": {"year(opened)": "2026-01-01"}, "count": 9, "aggregate": {"op": "sum", "field": "amount", "value": "3.00", "values": 9}}])
    );
    let m = t.ok("GET", &format!("{BASE}?limit=50&group_by=tag,month(opened)&count=true"), Value::Null);
    let g: Vec<(String, String, u64)> = m["groups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| (g["key"]["tag"].as_str().unwrap().into(), g["key"]["month(opened)"].as_str().unwrap().into(), g["count"].as_u64().unwrap()))
        .collect();
    let want = |t: &str, d: &str| (t.to_string(), d.to_string(), 1u64);
    assert_eq!(
        g,
        vec![
            want("T:1", "2026-01-01"),
            want("T:1", "2026-02-01"),
            want("T:1", "2026-03-01"),
            want("T:1", "2026-04-01"),
            want("T:2", "2026-05-01"),
            want("T:2", "2026-06-01"),
            want("T:2", "2026-08-01"),
            want("X:1", "2026-09-01"),
            want("X:1", "2026-10-01"),
        ]
    );
    let d = t.ok("GET", &format!("{BASE}?limit=2&group_by=day(opened)&count=true"), Value::Null);
    assert_eq!(d["groups"], json!([{"key": {"day(opened)": "2026-01-01"}, "count": 1}, {"key": {"day(opened)": "2026-02-01"}, "count": 1}]));
    // Only for dates and timestamps; a name twice is still 422.
    let st = |q: &str| t.run("GET", &format!("{BASE}?limit=5&{q}"), Value::Null).map(|_| 0).unwrap_or_else(|e| e.status);
    assert_eq!(st("group_by=month(amount)"), 422);
    assert_eq!(st("group_by=month(opened),month(opened)"), 422);
    assert_eq!(st("group_by=month(secret)"), 403);
}
