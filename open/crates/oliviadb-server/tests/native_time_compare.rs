// SPDX-License-Identifier: Apache-2.0
//! `where` and `check` compare `timestamp` and `date` fields as instants and days (RFC 3339
//! 5.6 date-time, with any fraction and offset), not as text, and refuse a value that is not
//! one with 422 (Refs OliviaDB/oliviadb#305). The expected rows follow from the instants
//! written here.

mod common;

use common::T;
use serde_json::{Value, json};

const SCHEMA: &str = r#"schema t version 1
aggregate Acct {
  key id: string(4)
  1 name: string(10)
  child Posting [seq: int64] unique {
    1 posted: timestamp
    2 day: date
  }
}
profile app for service "svc" {
  consistency strong, as_of allowed
  get Acct/{id}
  get Acct/{id}/Posting/{seq}
  insert Acct
  insert Acct/{id}/Posting
  update Acct/{id}/Posting/{seq} fields(day)
  list Acct/{id}/Posting limit 200
}
"#;

fn setup(name: &str) -> T {
    let t = T::with_schema(name, SCHEMA);
    t.ok("POST", "/v1/aggregates/Acct/A1", json!({"fields": {"name": "x"}}));
    // seq 1..=3 before 15:03:06Z (two with a fraction), seq 4..=5 after it.
    for (seq, at) in [
        (1, "2026-12-15T15:03:05.311754Z"),
        (2, "2026-12-15T15:03:05.900000Z"),
        (3, "2026-12-15T15:03:05Z"),
        (4, "2026-12-15T15:03:06.220000Z"),
        (5, "2026-12-15T15:03:07Z"),
    ] {
        t.ok("POST", &format!("/v1/aggregates/Acct/A1/Posting/{seq}"), json!({"fields": {"posted": at, "day": "2026-12-15"}}));
    }
    t
}

fn seqs(v: &Value) -> Vec<i64> {
    v["nodes"].as_array().unwrap().iter().map(|n| n["path"].as_str().unwrap().rsplit('/').next().unwrap().parse().unwrap()).collect()
}

fn list(t: &T, w: Value) -> Result<Vec<i64>, oliviadb_server::Problem> {
    t.run("GET", &format!("/v1/aggregates/Acct/A1/Posting?where={w}"), Value::Null).map(|v| seqs(&v))
}

#[test]
fn where_compares_timestamps_as_instants() {
    let t = setup("tc-where");
    // As text "...05Z" sorts after "...05.311754Z" and "...06.22Z" sorts before "...06Z"'s upper bound.
    assert_eq!(list(&t, json!({"posted": {"ge": "2026-12-15T15:03:05Z", "lt": "2026-12-15T15:03:06Z"}})).unwrap(), vec![1, 2, 3]);
    // The same instant with an offset.
    assert_eq!(list(&t, json!({"posted": {"lt": "2026-12-15T16:03:06+01:00"}})).unwrap(), vec![1, 2, 3]);
    assert_eq!(list(&t, json!({"posted": {"gt": "2026-12-15T15:03:05.5Z", "le": "2026-12-15T16:03:07+01:00"}})).unwrap(), vec![2, 4, 5]);
    assert_eq!(list(&t, json!({"posted": "2026-12-15T15:03:05.000Z"})).unwrap(), vec![3]);
}

#[test]
fn where_refuses_a_value_that_is_not_a_time_or_a_date() {
    let t = setup("tc-where-bad");
    for w in [json!({"posted": {"lt": "banana"}}), json!({"day": {"ge": "banana"}}), json!({"day": "2026-13-40"})] {
        let e = list(&t, w.clone()).unwrap_err();
        assert_eq!(e.status, 422, "{w}: {}", e.detail);
    }
    assert_eq!(list(&t, json!({"day": {"ge": "2026-12-15"}})).unwrap().len(), 5);
}

#[test]
fn check_compares_timestamps_as_instants_and_refuses_a_bad_value_with_422() {
    let t = setup("tc-check");
    let check = |field: &str, cond: Value| t.txn(json!([{"op": "check", "path": "Acct/A1/Posting/1", "where": {field: cond}}]));
    // 15:03:05.311754Z is not ge 15:03:06Z, and is ge 15:03:05Z (as text it would be the other way).
    assert!(check("posted", json!({"ge": "2026-12-15T15:03:05Z"})).is_ok());
    assert_eq!(check("posted", json!({"ge": "2026-12-15T15:03:06Z"})).unwrap_err().status, 412);
    assert!(check("posted", json!({"lt": "2026-12-15T16:03:06+01:00"})).is_ok());
    assert_eq!(check("day", json!({"ge": "banana"})).unwrap_err().status, 422);
    assert_eq!(check("posted", json!({"ge": "banana"})).unwrap_err().status, 422);
}

/// Refs OliviaDB/oliviadb#312: a moment that has passed with no commit since is answered with
/// the newest state; only a moment still to come is 412 `not-yet-visible`. A version is
/// `milliseconds since 1970 << 16` with a counter below (docs/network-api.md).
#[test]
fn as_of_a_time_after_the_last_commit_answers_the_newest_state() {
    let t = setup("tc-asof");
    let now_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
    let latest = t.ok("GET", "/v1/aggregates/Acct/A1", Value::Null)["version"].clone();
    // The last commit is a few milliseconds old and nothing was written since: the state at "now".
    let at_now = (now_ms << 16) | 0xFFFF;
    let r = t.ok("GET", &format!("/v1/aggregates/Acct/A1/Posting/5?as_of={at_now}"), Value::Null);
    assert_eq!(r["fields"]["day"], "2026-12-15", "{r}");
    let r = t.ok("GET", &format!("/v1/aggregates/Acct/A1?as_of={at_now}"), Value::Null);
    assert_eq!(r["version"], latest, "{r}");
    // A time an hour ahead has not happened: not visible yet.
    let ahead = ((now_ms + 3_600_000) << 16) | 0xFFFF;
    let e = t.run("GET", &format!("/v1/aggregates/Acct/A1?as_of={ahead}"), Value::Null).unwrap_err();
    assert_eq!((e.status, e.kind), (412, "not-yet-visible"), "{}", e.detail);
}

/// Refs OliviaDB/oliviadb#325: `as_of` takes an RFC 3339 time as well as a version. A time is the
/// newest version of its millisecond (the documented layout), so the time of a version's own
/// millisecond reads that version; a time that has passed reads the newest state; one still to
/// come is 412 `not-yet-visible`, retryable (not a failed condition); text that is neither is 400.
#[test]
fn as_of_takes_a_time() {
    let t = setup("tc-asof-time");
    let latest = t.ok("GET", "/v1/aggregates/Acct/A1/Posting/5", Value::Null)["version"].clone();
    let v: u64 = latest.as_str().map_or_else(|| latest.as_u64().unwrap(), |s| s.parse().unwrap());
    let at = oliviadb_schema::codec::timestamp_text(((v >> 16) * 1000) as i64);
    let r = t.ok("GET", &format!("/v1/aggregates/Acct/A1/Posting/5?as_of={at}"), Value::Null);
    assert_eq!(r["version"], latest, "{r}");
    // With an offset: the same instant, written an hour later on the wall clock (RFC 3339 section 5.6).
    let off = oliviadb_schema::codec::timestamp_text(((v >> 16) * 1000) as i64 + 3_600_000_000).replace('Z', "+01:00");
    assert_eq!(t.ok("GET", &format!("/v1/aggregates/Acct/A1/Posting/5?as_of={off}"), Value::Null)["version"], latest, "{off}");
    // A listing and the batch read take it too, and the batch answers its version as a string.
    assert_eq!(t.ok("GET", &format!("/v1/aggregates/Acct/A1/Posting?limit=10&as_of={at}"), Value::Null)["nodes"].as_array().unwrap().len(), 5);
    let b = t.ok("POST", "/v1/aggregates:batchGet", json!({"paths": ["Acct/A1/Posting/5"], "as_of": at}));
    assert_eq!(b["results"][0]["status"], 200, "{b}");
    assert!(b["version"].is_string(), "{b}");
    // Still to come: not visible yet, and retryable; its own problem type, not a failed condition.
    let e = t.run("GET", "/v1/aggregates/Acct/A1/Posting/5?as_of=2999-01-01T00:00:00Z", Value::Null).unwrap_err();
    assert_eq!((e.status, e.kind, e.retryable), (412, "not-yet-visible", true), "{}", e.detail);
    // Neither a version nor a time.
    for bad in ["banana", "2026-12-15", "1969-12-31T23:59:59Z"] {
        assert_eq!(t.run("GET", &format!("/v1/aggregates/Acct/A1?as_of={bad}"), Value::Null).unwrap_err().status, 400, "{bad}");
    }
}

/// Refs OliviaDB/oliviadb#568: a read as of a moment a little ahead of the server's clock (the client's
/// "now" when the two clocks differ by milliseconds) waits for it and answers the newest state, as
/// the HTTP clients' retry did; a moment far ahead is 412 after the bounded wait.
#[test]
fn as_of_a_moment_a_few_milliseconds_ahead_is_waited_for() {
    let t = setup("tc-asof-wait");
    let latest = t.ok("GET", "/v1/aggregates/Acct/A1", Value::Null)["version"].clone();
    let now_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
    let soon = ((now_ms + 300) << 16) | 0xFFFF;
    let r = t.ok("GET", &format!("/v1/aggregates/Acct/A1?as_of={soon}"), Value::Null);
    assert_eq!(r["version"], latest, "{r}");
}
