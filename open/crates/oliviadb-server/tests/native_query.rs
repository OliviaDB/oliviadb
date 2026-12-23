// SPDX-License-Identifier: Apache-2.0
//! Index ranges, filters over a bounded listing and `count` (spec/native-protocol.md 4.4 and
//! 4.5). Expected values follow from the data written here and from the rules of the spec:
//! an index is ordered by its parts, a page examines at most `limit` nodes, a filter never
//! tells a value the profile hides.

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

fn pages(t: &T, base: &str) -> Vec<Value> {
    let mut out = vec![];
    let mut after = String::new();
    loop {
        let sep = if base.contains('?') { '&' } else { '?' };
        let p = t.ok("GET", &format!("{base}{sep}after={after}"), Value::Null);
        let next = p["next"].as_str().map(String::from);
        out.push(p);
        match next {
            Some(n) => after = n,
            None => return out,
        }
    }
}

#[test]
fn a_filter_examines_a_page_and_returns_its_matches_with_next() {
    let t = setup("qfilter");
    let base = "/v1/aggregates/Customer/C1/Note";
    // Without a filter the listing hides seq 7 (a rows rule), limit counts what is shown.
    let all = t.ok("GET", &format!("{base}?limit=50"), Value::Null);
    assert_eq!(seqs(&all), vec![1, 2, 3, 4, 5, 6, 8, 9, 10]);
    // The first 4 nodes examined: pinned ones are seq 2 and 4; next continues after seq 4.
    let p = t.ok("GET", &format!(r#"{base}?limit=4&where={{"pinned":true}}"#), Value::Null);
    assert_eq!(seqs(&p), vec![2, 4]);
    assert_eq!(p["next"], "4");
    // A page that matches nothing still has its next.
    let p = t.ok("GET", &format!(r#"{base}?limit=1&where={{"pinned":true}}"#), Value::Null);
    assert_eq!((seqs(&p), p["next"].clone()), (vec![], json!("1")));
    // Every page: the matches in order, the hidden node (seq 7) never among them.
    let got: Vec<i64> = pages(&t, &format!(r#"{base}?limit=3&where={{"amount":{{"ge":"0.00","lt":"5.00"}}}}"#)).iter().flat_map(seqs).collect();
    assert_eq!(got, vec![5, 6, 8, 9]);
    // Several conditions all hold; a string and a bool.
    let got: Vec<i64> = pages(&t, &format!(r#"{base}?limit=50&where={{"pinned":true,"body":{{"ne":"n4"}}}}"#)).iter().flat_map(seqs).collect();
    assert_eq!(got, vec![2, 6, 8, 10]);
    // The last page has no next.
    let p = t.ok("GET", &format!(r#"{base}?limit=50&where={{"pinned":false}}"#), Value::Null);
    assert_eq!((seqs(&p), p["next"].clone()), (vec![1, 3, 5, 9], Value::Null));
}

#[test]
fn a_filter_is_refused_where_it_would_tell_a_hidden_value() {
    let t = setup("qmask");
    let base = "/v1/aggregates/Customer/C1/Note";
    let status = |w: &str| t.run("GET", &format!("{base}?limit=5&where={w}"), Value::Null).map(|_| 0).unwrap_or_else(|e| e.status);
    // A masked field: 403, whatever the value (a match would tell it).
    assert_eq!(status(r#"{"secret":"s3cret"}"#), 403);
    assert_eq!(status(r#"{"secret":{"ne":"[masked]"}}"#), 403);
    // Not the request: no such field, an order of a bool, a bad operator, empty, not JSON,
    // on a node or a tree.
    assert_eq!(status(r#"{"nope":1}"#), 422);
    assert_eq!(status(r#"{"pinned":{"gt":false}}"#), 422);
    assert_eq!(status(r#"{"body":{"like":"n%"}}"#), 422);
    assert_eq!(status("{}"), 422);
    assert_eq!(status("[1]"), 422);
    assert_eq!(t.run("GET", "/v1/aggregates/Customer/C1/Note/1?where={\"pinned\":true}", Value::Null).unwrap_err().status, 422);
    assert_eq!(t.run("GET", "/v1/aggregates/Customer/C1?tree=true&count=true", Value::Null).unwrap_err().status, 422);
}

#[test]
fn count_adds_up_over_pages_and_obeys_rows() {
    let t = setup("qcount");
    let base = "/v1/aggregates/Customer/C1/Note";
    // 10 nodes, seq 7 hidden by the rows rule: 9 are counted, in pages of 4 examined.
    let (mut total, mut after, mut n) = (0, String::new(), 0);
    loop {
        let c = t.ok("GET", &format!("{base}?count=true&limit=4&after={after}"), Value::Null);
        total += c["count"].as_u64().unwrap();
        n += 1;
        match c["next"].as_str() {
            Some(x) => after = x.to_string(),
            None => break,
        }
    }
    assert_eq!((total, n), (9, 3));
    // A filter counts what it matches.
    let c = t.ok("GET", &format!(r#"{base}?count=true&limit=50&where={{"pinned":true}}"#), Value::Null);
    assert_eq!((c["count"].clone(), c["scanned"].clone(), c["next"].clone()), (json!(5), json!(9), Value::Null));
    // The grant's limit applies to a count as to a listing.
    assert_eq!(t.run("GET", &format!("{base}?count=true&limit=51"), Value::Null).unwrap_err().status, 403);
    // A masked field is no more countable than listable.
    assert_eq!(t.run("GET", &format!(r#"{base}?count=true&where={{"secret":"x"}}"#), Value::Null).unwrap_err().status, 403);
}

fn hits(v: &Value) -> Vec<String> {
    v["results"].as_array().unwrap().iter().map(|r| r["path"].as_str().unwrap().to_string()).collect()
}

#[test]
fn an_index_range_is_ordered_by_its_parts() {
    let t = setup("qrange");
    let ix = "/v1/lookup/note_by_tag";
    let n = |l: &[i64]| l.iter().map(|i| format!("Customer/C1/Note/{i}")).collect::<Vec<_>>();
    // key: the first part exactly (as before).
    assert_eq!(hits(&t.ok("GET", &format!("{ix}?key=T:2"), Value::Null)), n(&[5, 6, 8]));
    // from and to: the part after key's, both ends inclusive; 2026-02-01 to 2026-03-01.
    assert_eq!(hits(&t.ok("GET", &format!("{ix}?key=T:1&from=2026-02-01&to=2026-03-01"), Value::Null)), n(&[2, 3]));
    assert_eq!(hits(&t.ok("GET", &format!("{ix}?key=T:1&from=2026-03-01"), Value::Null)), n(&[3, 4]));
    assert_eq!(hits(&t.ok("GET", &format!("{ix}?key=T:1&to=2026-02-01"), Value::Null)), n(&[1, 2]));
    // prefix: a string part's start, without a key: every tag that starts with T:.
    assert_eq!(hits(&t.ok("GET", &format!("{ix}?prefix=T:"), Value::Null)), n(&[1, 2, 3, 4, 5, 6, 8]));
    assert_eq!(hits(&t.ok("GET", &format!("{ix}?prefix=X"), Value::Null)), n(&[9, 10]));
    assert_eq!(hits(&t.ok("GET", &format!("{ix}?prefix=Q"), Value::Null)), Vec::<String>::new());
    // Pages: next is a cursor, after continues behind it, the pages join to the whole range.
    let mut got = vec![];
    let (mut after, mut pages) = (String::new(), 0);
    loop {
        let p = t.ok("GET", &format!("{ix}?prefix=T:&limit=3&after={after}"), Value::Null);
        got.extend(hits(&p));
        pages += 1;
        match p["next"].as_str() {
            Some(c) => after = c.to_string(),
            None => break,
        }
    }
    assert_eq!((got, pages), (n(&[1, 2, 3, 4, 5, 6, 8]), 3));
    // count over the range, in pages of at most `limit` entries the caller may see: an entry
    // the rows hide is skipped and neither counted nor reported in `scanned`.
    let c = t.ok("GET", &format!("{ix}?prefix=T:&count=true&limit=100"), Value::Null);
    assert_eq!((c["count"].clone(), c["next"].clone()), (json!(7), Value::Null));
    let c = t.ok("GET", &format!("{ix}?prefix=T:&count=true&limit=4"), Value::Null);
    assert_eq!((c["count"].clone(), c["scanned"].clone()), (json!(4), json!(4)));
    let c2 = t.ok("GET", &format!("{ix}?prefix=T:&count=true&limit=4&after={}", c["next"].as_str().unwrap()), Value::Null);
    assert_eq!((c2["count"].clone(), c2["scanned"].clone(), c2["next"].clone()), (json!(3), json!(3), Value::Null));
}

#[test]
fn an_index_range_that_cannot_be_asked_is_refused() {
    let t = setup("qrangebad");
    let st = |q: &str| t.run("GET", &format!("/v1/lookup/note_by_tag?{q}"), Value::Null).unwrap_err().status;
    assert_eq!(st("prefix=T&from=x"), 422);
    assert_eq!(st("key=T:1&prefix=2026"), 422); // the second part is a date, not a string
    assert_eq!(st("key=T:1,2026-01-01&from=2026-01-01"), 422); // all parts fixed
    assert_eq!(st("after=zz"), 422);
    assert_eq!(st("key=T:1&after=00"), 422); // a position outside the range
    assert_eq!(st("count=maybe"), 422);
}
