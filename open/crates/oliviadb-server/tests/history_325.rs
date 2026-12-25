// SPDX-License-Identifier: Apache-2.0
//! The retention floor of as-of reads (OliviaDB/oliviadb#325, spec/native-protocol.md 4.10). Expected
//! values come from the spec: a version older than the versions kept is 410 `gone`, which names the
//! oldest version and time that can be read; a time is `(ms << 16) | 0xFFFF`.

mod common;

use common::{SCHEMA, T};
use serde_json::{Value, json};
use std::sync::atomic::Ordering::Relaxed;

fn t(name: &str) -> T {
    let s = SCHEMA.replace("  4 owner: string(20)", "  4 owner: string(20)\n  history 1s").replace(
        "profile teller for service \"svc\" {",
        "profile teller for service \"svc\" {\n  consistency strong, as_of allowed\n  lookup entry_by_tag -> Account",
    );
    let t = T::with_schema(name, &s);
    t.app.native.as_ref().unwrap().min_history_ms.store(0, Relaxed);
    t.account("A1");
    t
}

#[test]
fn a_read_below_the_floor_is_refused_and_names_the_floor() {
    let t = t("h325-floor");
    let old = t.ok("GET", "/v1/aggregates/Account/A1", Value::Null)["version"].as_str().unwrap().to_string();
    t.ok("PATCH", "/v1/aggregates/Account/A1", json!({"add": {"balance": "1.00"}}));
    std::thread::sleep(std::time::Duration::from_millis(1300));
    let kept = t.app.native.as_ref().unwrap().maintain().unwrap().gc_watermark;
    assert!(kept > old.parse::<u64>().unwrap());
    for (m, path, body) in [
        ("GET", format!("/v1/aggregates/Account/A1?as_of={old}"), Value::Null),
        ("GET", format!("/v1/aggregates/Account/A1/Entry?limit=5&as_of={old}"), Value::Null),
        ("GET", "/v1/aggregates/Account/A1?as_of=2001-01-01T00:00:00Z".to_string(), Value::Null),
        ("GET", format!("/v1/lookup/entry_by_tag?key=x&as_of={old}"), Value::Null),
        ("POST", "/v1/aggregates:batchGet".to_string(), json!({"paths": ["Account/A1"], "as_of": old})),
    ] {
        let e = t.run(m, &path, body).unwrap_err();
        assert_eq!((e.status, e.kind), (410, "gone"), "{path}: {}", e.detail);
        let p = e.json();
        assert_eq!(p["oldest_version"], kept.to_string(), "{path}: {p}");
        // The oldest time: the first millisecond whose as-of version (ms << 16 | 0xFFFF) is kept.
        let time = p["oldest_time"].as_str().unwrap_or_else(|| panic!("{p}"));
        let at = t.run("GET", &format!("/v1/aggregates/Account/A1?as_of={time}"), Value::Null);
        assert!(at.is_ok(), "{time}: {:?}", at.map_err(|e| e.detail));
    }
}

/// A lookup and a find as of a version answer what the index held then; a profile without
/// `as_of allowed` is refused, as on the other reads (spec/native-protocol.md 4.10).
#[test]
fn a_lookup_as_of_a_version_answers_what_the_index_held_then() {
    let s = SCHEMA.replace(
        "profile teller for service \"svc\" {",
        "profile teller for service \"svc\" {\n  consistency strong, as_of allowed\n  lookup entry_by_tag -> Account",
    );
    let t = T::with_schema("h325-lookup", &s);
    t.account("A1");
    let before = t.ok("GET", "/v1/aggregates/Account/A1", Value::Null)["version"].as_str().unwrap().to_string();
    t.ok("POST", "/v1/aggregates/Account/A1/Entry/1", json!({"fields": {"amount": "1.00", "tag": "rent"}}));
    let after = t.ok("GET", "/v1/aggregates/Account/A1", Value::Null)["version"].as_str().unwrap().to_string();
    for route in ["/v1/lookup/entry_by_tag?key=rent", "/v1/find/Account/Entry?by=tag&key=rent"] {
        let now = t.ok("GET", route, Value::Null);
        assert_eq!(now["results"].as_array().unwrap().len(), 1, "{route}: {now}");
        let then = t.ok("GET", &format!("{route}&as_of={before}"), Value::Null);
        assert_eq!((then["results"].as_array().unwrap().len(), &then["version"]), (0, &json!(before)), "{route}: {then}");
        let later = t.ok("GET", &format!("{route}&as_of={after}"), Value::Null);
        assert_eq!(later["results"].as_array().unwrap().len(), 1, "{route}: {later}");
    }
}

#[test]
fn a_lookup_as_of_needs_the_right_to_read_as_of() {
    let s = SCHEMA.replace("profile teller for service \"svc\" {", "profile teller for service \"svc\" {\n  lookup entry_by_tag -> Account");
    let t = T::with_schema("h325-right", &s);
    let e = t.run("GET", "/v1/lookup/entry_by_tag?key=rent&as_of=2001-01-01T00:00:00Z", Value::Null).unwrap_err();
    assert_eq!(e.status, 403, "{}", e.detail);
}

/// An asynchronous index is behind the data by an unrecorded amount at a past version: refused.
#[test]
fn a_lookup_through_an_asynchronous_index_takes_no_as_of() {
    let s = SCHEMA.replace("index entry_by_tag on Account/Entry(tag) unique", "index entry_by_tag on Account/Entry(tag) async").replace(
        "profile teller for service \"svc\" {",
        "profile teller for service \"svc\" {\n  consistency strong, as_of allowed\n  lookup entry_by_tag -> Account",
    );
    let t = T::with_schema("h325-async", &s);
    let e = t.run("GET", "/v1/lookup/entry_by_tag?key=rent&as_of=2001-01-01T00:00:00Z", Value::Null).unwrap_err();
    assert_eq!(e.status, 422, "{}", e.detail);
}
