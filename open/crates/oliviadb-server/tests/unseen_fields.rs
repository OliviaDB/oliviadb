// SPDX-License-Identifier: Apache-2.0
//! A write tells nothing of a field the caller does not see in clear (masked, or not in its
//! `get` grant): the answer to a guess is the same, right or wrong. The expected answers
//! follow from that rule and the profile below.

mod common;

use common::T;
use serde_json::{Value, json};

const SCHEMA: &str = r#"schema u version 1
aggregate Card {
  key id: string(4)
  1 lim: int32
  2 pin: int32
  3 note: string(8)
}
profile loader for service "loader" {
  get Card/{id}
  insert Card
}
profile svc for service "svc" {
  mask Card.lim redact
  get Card/{id} except Card.pin
  insert Card
  update Card/{id} fields(note)
}
"#;

fn setup(name: &str) -> T {
    let mut t = T::with_schema(name, SCHEMA);
    t.caller.identity.principal = "loader".into();
    t.ok("POST", "/v1/aggregates/Card/C1", json!({"fields": {"lim": 73219, "pin": 4711, "note": "a"}}));
    t.caller.identity.principal = "svc".into();
    t
}

#[test]
fn a_put_answers_the_same_for_a_right_and_a_wrong_guess() {
    let t = setup("unseen-put");
    let put = |f: Value| t.run("PUT", "/v1/aggregates/Card/C1", json!({"fields": f})).map_err(|e| (e.status, e.detail));
    let wrong = put(json!({"lim": 1, "pin": 1, "note": "b"})).unwrap_err();
    assert_eq!(wrong.0, 403, "{}", wrong.1);
    for f in [json!({"lim": 73219, "pin": 1, "note": "b"}), json!({"lim": 1, "pin": 4711, "note": "b"}), json!({"lim": 73219, "pin": 4711, "note": "b"})] {
        assert_eq!(put(f).unwrap_err(), wrong);
    }
}

/// What the clients do to change a field they see: read the node, change it, put it back.
#[test]
fn a_node_put_back_as_it_was_read_is_accepted_when_the_mask_shows_all() {
    const SHORT: &str = r#"schema w version 1
aggregate Card {
  key id: string(4)
  1 last4: string(8)
  2 extra: string(8) optional
  3 hidden: int32 optional
  4 note: string(8)
}
profile loader for service "loader" {
  insert Card
}
profile svc for service "svc" {
  mask Card.last4 partial(4)
  mask Card.extra redact
  get Card/{id} except Card.hidden
  insert Card
  update Card/{id} fields(note)
}
"#;
    let mut t = T::with_schema("unseen-rmw", SHORT);
    t.caller.identity.principal = "loader".into();
    t.ok("POST", "/v1/aggregates/Card/C1", json!({"fields": {"last4": "1234", "note": "a"}}));
    t.caller.identity.principal = "svc".into();
    let mut fields = t.ok("GET", "/v1/aggregates/Card/C1", Value::Null)["fields"].clone();
    assert_eq!(fields["last4"], "1234", "{fields}");
    // A client's write leaves the masked fields it cannot type out; here they are empty.
    fields.as_object_mut().unwrap().remove("extra");
    fields["note"] = json!("b");
    t.ok("PUT", "/v1/aggregates/Card/C1", json!({"fields": fields}));
    fields["extra"] = Value::Null;
    fields["hidden"] = Value::Null;
    fields["note"] = json!("c");
    t.ok("PUT", "/v1/aggregates/Card/C1", json!({"fields": fields}));
}

#[test]
fn add_is_refused_on_a_field_that_is_not_seen_in_clear() {
    let t = setup("unseen-add");
    for (field, d) in [("lim", 1), ("lim", i32::MAX), ("pin", 1), ("pin", i32::MAX)] {
        let e = t.txn(json!([{"op": "update", "path": "Card/C1", "add": {field: d}}])).unwrap_err();
        assert_eq!(e.status, 403, "{field} {d}: {}", e.detail);
    }
}

/// The ordinary round trip under a mask: what the read showed is sent back with the mask
/// unchanged. The mask text is not the stored value, so it counts as a change of that field, as
/// it always did: without the `update` grant on it the write is refused, naming the grant and no
/// value; `PATCH` of the visible field goes through.
#[test]
fn a_masked_record_put_back_as_read_is_answered_as_before() {
    let t = setup("unseen-round-trip");
    let mut fields = t.ok("GET", "/v1/aggregates/Card/C1", Value::Null)["fields"].clone();
    assert_eq!(fields["lim"], "[masked]", "{fields}");
    fields["note"] = json!("b");
    let e = t.run("PUT", "/v1/aggregates/Card/C1", json!({"fields": fields})).unwrap_err();
    assert_eq!(e.status, 403, "{}", e.detail);
    assert!(e.detail.contains("does not grant changing lim"), "{}", e.detail);
    assert!(!e.detail.contains("73219") && !e.detail.contains("4711"), "{}", e.detail);
    t.ok("PATCH", "/v1/aggregates/Card/C1", json!({"fields": {"note": "b"}}));
}

const TILL: &str = r#"schema t version 1
aggregate Card {
  key id: string(4)
  1 card: string(16) optional
  2 lim: int32 optional
  3 born: date optional
  4 nick: string(8) optional
  5 note: string(8)
}
profile loader for service "loader" {
  get Card/{id}
  insert Card
}
profile svc for service "svc" {
  mask Card.card partial(4)
  mask Card.lim redact
  mask Card.born redact
  mask Card.nick redact
  get Card/{id}
  insert Card
  update Card/{id}
}
profile blind for service "blind" {
  mask Card.lim redact
  insert Card
  update Card/{id}
}
"#;

const CARD: &str = "/v1/aggregates/Card/C1";

fn stored(t: &mut T) -> Value {
    let was = std::mem::replace(&mut t.caller.identity.principal, "loader".into());
    let f = t.ok("GET", CARD, Value::Null)["fields"].clone();
    t.caller.identity.principal = was;
    f
}

fn till(name: &str) -> (T, Value) {
    let mut t = T::with_schema(name, TILL);
    t.caller.identity.principal = "loader".into();
    let f = json!({"card": "4000111122223333", "lim": 73219, "born": "1990-05-17", "note": "a"});
    t.ok("POST", CARD, json!({"fields": f}));
    let before = stored(&mut t);
    t.caller.identity.principal = "svc".into();
    (t, before)
}

#[track_caller]
fn masked_value(t: &T, method: &str, body: Value, field: &str) {
    let e = t.run(method, CARD, body.clone()).unwrap_err();
    let j = e.json();
    assert_eq!((e.status, &j["reason"], &j["field"]), (422, &json!("masked-value"), &json!(field)), "{method} {body}: {}", e.detail);
    assert!(e.detail.contains("PATCH"), "{}", e.detail);
    for hidden in ["4000111122223333", "73219", "1990-05-17"] {
        assert!(!e.detail.contains(hidden), "{}", e.detail);
    }
}

/// A mask sent back is not stored in the place of the value it hides.
#[test]
fn the_mask_shown_to_a_caller_is_not_written_over_the_value() {
    let (mut t, before) = till("mask-back");
    let read = t.ok("GET", CARD, Value::Null)["fields"].clone();
    assert_eq!(read["card"], "************3333", "{read}");
    for (field, mask) in [("card", read["card"].clone()), ("lim", read["lim"].clone()), ("born", read["born"].clone())] {
        let mut whole = json!({"card": "4000111122223333", "lim": 73219, "born": "1990-05-17", "note": "b"});
        whole[field] = mask.clone();
        masked_value(&t, "PUT", json!({"fields": whole}), field);
        masked_value(&t, "PATCH", json!({"fields": {field: mask, "note": "b"}}), field);
        let e = t.txn(json!([{"op": "update", "path": "Card/C1", "fields": {field: mask}}])).unwrap_err();
        assert_eq!(e.json()["reason"], "masked-value", "{field}: {}", e.detail);
    }
    assert_eq!(stored(&mut t), before);
    // Another value, or the real one, is what the caller means.
    t.ok("PATCH", CARD, json!({"fields": {"card": "4000111122223333"}}));
    t.ok("PATCH", CARD, json!({"fields": {"card": "5000111122224444", "note": "b"}}));
    assert_eq!(stored(&mut t)["card"], "5000111122224444");
}

/// A typed client reads a masked number or date as nothing and saves the object without it.
#[test]
fn a_replacement_that_leaves_a_masked_field_out_does_not_delete_it() {
    let (mut t, before) = till("mask-left-out");
    let whole = json!({"card": "4000111122223333", "lim": 73219, "born": "1990-05-17", "note": "b"});
    for field in ["card", "lim", "born"] {
        let mut f = whole.clone();
        f.as_object_mut().unwrap().remove(field);
        masked_value(&t, "PUT", json!({"fields": f}), field);
        f[field] = Value::Null;
        masked_value(&t, "PUT", json!({"fields": f}), field);
        let e = t.txn(json!([{"op": "put", "path": "Card/C1", "fields": f}])).unwrap_err();
        assert_eq!(e.json()["reason"], "masked-value", "{field}: {}", e.detail);
    }
    assert_eq!(stored(&mut t), before);
    // `nick` has no value: leaving it out deletes nothing. PATCH and a merge upsert keep the rest.
    t.ok("PUT", CARD, json!({"fields": whole}));
    t.ok("PATCH", CARD, json!({"fields": {"note": "c"}}));
    t.txn(json!([{"op": "put", "path": "Card/C1", "merge": true, "fields": {"note": "d"}}])).unwrap();
    assert_eq!(stored(&mut t)["lim"], 73219);
    // Who sees the value plain replaces the node as before (the loader has no update grant).
    // PATCH with null deletes.
    t.ok("PATCH", CARD, json!({"fields": {"nick": "n"}}));
    let e = t.run("PATCH", CARD, json!({"fields": {"nick": null}}));
    assert!(e.is_ok(), "{:?}", e.err().map(|e| e.detail));
    // A caller without a read grant of the record was shown no mask.
    t.caller.identity.principal = "blind".into();
    t.ok("PUT", CARD, json!({"fields": {"card": "1", "born": "2000-01-01", "note": "e"}}));
    assert_eq!(stored(&mut t)["lim"], Value::Null);
}
