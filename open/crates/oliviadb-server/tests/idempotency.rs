// SPDX-License-Identifier: Apache-2.0
//! Idempotency keys on transactions (OliviaDB/oliviadb#322, spec/schema.md 6.4): a repeat of a
//! request that committed answers its stored results with `replayed: true` and writes nothing; the
//! same key with another request is 409 `idempotency-conflict`; a request that failed leaves no
//! result under its key. Expected values follow from the contract: a balance changes once.

mod common;

use common::{SCHEMA, T};
use serde_json::{Value, json};

fn keyed(name: &str, keep: &str) -> T {
    T::with_schema(name, &SCHEMA.replace("profile teller for service \"svc\" {", &format!("profile teller for service \"svc\" {{\n  idempotency keep {keep}")))
}

fn post(t: &T, key: Option<&str>, amount: &str) -> Result<Value, oliviadb_server::Problem> {
    let mut body = json!({"ops": [{"op": "update", "path": "Account/A1", "add": {"balance": amount}}]});
    if let Some(k) = key {
        body["idempotency_key"] = json!(k);
    }
    t.run("POST", "/v1/txn", body)
}

fn balance(t: &T) -> String {
    t.ok("GET", "/v1/aggregates/Account/A1", Value::Null)["fields"]["balance"].as_str().unwrap().to_string()
}

#[test]
fn a_repeat_under_the_key_replays_the_stored_result_and_writes_nothing() {
    let t = keyed("idem-replay", "7d");
    t.account("A1");
    let first = post(&t, Some("post:R-1"), "5.00").unwrap();
    assert_eq!(first["replayed"], false, "{first}");
    assert_eq!(first["results"][0]["values"]["balance"], "5.00", "{first}");
    let again = post(&t, Some("post:R-1"), "5.00").unwrap();
    assert_eq!(again["replayed"], true, "{again}");
    // The answer is the original one (the balance it produced), not the balance now.
    assert_eq!(again["results"], first["results"], "{again}");
    assert_eq!(balance(&t), "5.00");
    // Another key is another request; no key leaves `replayed` out.
    assert_eq!(post(&t, Some("post:R-2"), "1.00").unwrap()["replayed"], false);
    assert!(post(&t, None, "1.00").unwrap().get("replayed").is_none());
    assert_eq!(balance(&t), "7.00");
}

#[test]
fn the_same_key_with_another_request_is_a_conflict() {
    let t = keyed("idem-conflict", "7d");
    t.account("A1");
    post(&t, Some("k"), "5.00").unwrap();
    let e = post(&t, Some("k"), "6.00").unwrap_err();
    assert_eq!((e.status, e.kind), (409, "idempotency-conflict"), "{}", e.detail);
    assert_eq!(balance(&t), "5.00");
}

#[test]
fn a_request_that_failed_leaves_no_result_under_its_key() {
    let t = keyed("idem-failed", "7d");
    // The account does not exist: the request is refused, and the key is free for the retry.
    assert_eq!(post(&t, Some("k"), "5.00").unwrap_err().status, 404);
    t.account("A1");
    assert_eq!(post(&t, Some("k"), "5.00").unwrap()["replayed"], false);
    assert_eq!(balance(&t), "5.00");
}

#[test]
fn a_profile_without_idempotency_refuses_a_key() {
    let t = T::new("idem-off");
    t.account("A1");
    let e = post(&t, Some("k"), "5.00").unwrap_err();
    assert_eq!(e.status, 422, "{}", e.detail);
    assert!(e.detail.contains("idempotency keep"), "{}", e.detail);
    assert_eq!(e.json()["reason"], "idempotency-not-kept", "{}", e.detail);
    assert_eq!(balance(&t), "0.00");
}

#[test]
fn a_result_is_kept_for_the_declared_time_only() {
    let t = keyed("idem-expiry", "1ms");
    t.account("A1");
    assert_eq!(post(&t, Some("k"), "1.00").unwrap()["replayed"], false);
    // After the keep time the key is free again: wait for that state, not for a fixed time.
    let mut free = false;
    for _ in 0..2000 {
        if post(&t, Some("k"), "1.00").unwrap()["replayed"] == false {
            free = true;
            break;
        }
        std::thread::yield_now();
    }
    assert!(free, "the key was never free again");
}

fn version_of(v: &Value) -> String {
    v["version"].to_string()
}

#[test]
fn a_replay_answers_the_version_the_request_committed_at() {
    let t = keyed("idem-version", "7d");
    t.account("A1");
    let first = post(&t, Some("k"), "5.00").unwrap();
    // Another commit moves the database on; the replay still names the first request's version.
    t.ok("POST", "/v1/txn", json!({"ops": [{"op": "update", "path": "Account/A1", "add": {"balance": "1.00"}}]}));
    let again = post(&t, Some("k"), "5.00").unwrap();
    assert_eq!(again["replayed"], true);
    assert_eq!(version_of(&again), version_of(&first), "{again} {first}");
}

#[test]
fn the_key_may_come_as_a_parameter_and_must_not_disagree_with_the_body() {
    let t = keyed("idem-param", "7d");
    t.account("A1");
    let body = json!({"ops": [{"op": "update", "path": "Account/A1", "add": {"balance": "2.00"}}]});
    let first = t.ok("POST", "/v1/txn?idempotency-key=p1", body.clone());
    assert_eq!(first["replayed"], false);
    assert_eq!(t.ok("POST", "/v1/txn?idempotency-key=p1", body.clone())["replayed"], true);
    assert_eq!(balance(&t), "2.00");
    // The same key in the body is the same key.
    let mut b2 = body.clone();
    b2["idempotency_key"] = json!("p1");
    assert_eq!(t.ok("POST", "/v1/txn?idempotency-key=p1", b2.clone())["replayed"], true);
    // Two keys for one request are refused, nothing is written.
    b2["idempotency_key"] = json!("p2");
    let e = t.run("POST", "/v1/txn?idempotency-key=p1", b2).unwrap_err();
    assert_eq!(e.status, 422, "{}", e.detail);
    assert_eq!(balance(&t), "2.00");
}

// OliviaDB/oliviadb#570: spec/schema.md 6.4 says 1 to 255 characters; the server counted bytes, so
// 128 two-byte characters were refused.
#[test]
fn the_key_length_is_counted_in_characters() {
    let t = keyed("idem-chars", "7d");
    t.account("A1");
    let k = "\u{449}".repeat(255);
    assert!(post(&t, Some(&k), "5.00").is_ok());
    let e = post(&t, Some(&"\u{449}".repeat(256)), "5.00").unwrap_err();
    assert_eq!(e.status, 422, "{}", e.detail);
    assert_eq!(balance(&t), "5.00");
}

// A key without the read scope is answered only what its request gave (spec/schema.md 6.4), and a
// stored answer is no way round that: the replay of another key's request, the lookup of its key.
#[test]
fn a_stored_answer_holds_nothing_the_asking_key_may_not_read() {
    use oliviadb_mcp::Profile;
    let mut t = keyed("idem-scope", "1h");
    t.account("A1");
    let body = |k: &str| json!({"idempotency_key": k, "ops": [{"op": "update", "path": "Account/A1", "add": {"balance": "1.00"}, "returning": true}]});
    let both = t.caller.identity.profiles.clone();
    let first = t.ok("POST", "/v1/txn", body("K2"));
    assert_eq!(first["results"][0]["values"]["balance"], "1.00", "{first}");

    t.caller.identity.profiles.retain(|p| *p != Profile::Read);
    // What a fresh run of the write-only key is told.
    let fresh = t.ok("POST", "/v1/txn", body("fresh"));
    let again = t.ok("POST", "/v1/txn", body("K2"));
    assert_eq!(again["replayed"], true, "{again}");
    assert_eq!(again["results"], fresh["results"], "{again}");
    let looked = t.ok("POST", "/v1/txn", json!({"lookup": true, "idempotency_key": "K2"}));
    // No path (the lookup has no request to have it from) and no value.
    assert_eq!(looked["results"], json!([{"op": "update", "values": {}}]), "{looked}");

    // The key that may read still gets the stored answer as it was.
    t.caller.identity.profiles = both;
    assert_eq!(t.ok("POST", "/v1/txn", body("K2"))["results"], first["results"]);
}
