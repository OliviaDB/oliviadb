// SPDX-License-Identifier: Apache-2.0
//! What a write says of a node the profile's `rows` rules hide is what it says of one that is not
//! there (docs/schema-language.md, `rows`; spec/schema.md 6): `delete` with `if_exists`, a
//! reference to it, a `copy` or `move` onto it, and the stored answer of an idempotency key sent
//! again by a caller that may not read it. The expected answers follow from those rules and the
//! profile below.

mod common;

use common::T;
use serde_json::{Value, json};

const SCHEMA: &str = r#"schema h version 1
aggregate Account {
  key id: string(4)
  1 branch: string(4)
  2 peer: ref Account optional
}
profile loader for service "loader" {
  get Account/{id}
  insert Account
}
profile teller for service "svc" {
  rows Account where branch = $user.branch
  idempotency keep 1d
  get Account/{id}
  insert Account
  update Account/{id}
  delete Account/{id}
}
"#;

/// A1 of branch B1, H1 of branch B2; the caller is a teller of B1.
fn setup(name: &str) -> T {
    let mut t = T::with_schema(name, SCHEMA);
    t.caller.identity.principal = "loader".into();
    for (id, branch) in [("A1", "B1"), ("H1", "B2")] {
        t.ok("POST", &format!("/v1/aggregates/Account/{id}"), json!({"fields": {"branch": branch}}));
    }
    t.caller.identity.principal = "svc".into();
    t.caller.attrs.insert("branch".into(), "B1".into());
    t
}

fn still_there(t: &mut T) {
    t.caller.identity.principal = "loader".into();
    t.ok("GET", "/v1/aggregates/Account/H1", Value::Null);
    t.caller.identity.principal = "svc".into();
}

/// The answer without what tells the two requests apart: the key in them.
fn told(r: Result<Value, oliviadb_server::Problem>, id: &str) -> (u16, String) {
    match r {
        Ok(v) => (200, v["results"].to_string().replace(id, "?")),
        Err(e) => (e.status, e.json().to_string().replace(id, "?")),
    }
}

#[test]
fn a_hidden_record_and_an_absent_one_answer_alike() {
    let mut t = setup("hidden-write");
    let delete = |id: &str| json!([{"op": "delete", "path": format!("Account/{id}"), "if_exists": true}]);
    let absent = told(t.txn(delete("Z9")), "Z9");
    assert_eq!(absent.0, 200, "{}", absent.1);
    assert_eq!(told(t.txn(delete("H1")), "H1"), absent);
    still_there(&mut t);

    let refer = |to: &str| json!([{"op": "insert", "path": "Account/A2", "fields": {"branch": "B1", "peer": to}}]);
    let absent = told(t.txn(refer("Z9")), "Z9");
    assert_eq!(absent.0, 422, "{}", absent.1);
    assert_eq!(told(t.txn(refer("H1")), "H1"), absent);
    let change = |to: &str| json!([{"op": "update", "path": "Account/A1", "fields": {"peer": to}}]);
    assert_eq!(told(t.txn(change("H1")), "H1"), told(t.txn(change("Z9")), "Z9"));

    let insert = told(t.txn(json!([{"op": "insert", "path": "Account/H1", "fields": {"branch": "B1"}}])), "H1");
    assert_eq!(insert.0, 404, "{}", insert.1);
    for op in ["copy", "move"] {
        let onto = told(t.txn(json!([{"op": op, "path": "Account/A1", "to": "Account/H1"}])), "H1");
        assert_eq!(onto, insert, "{op}");
    }
    still_there(&mut t);
}

#[test]
fn a_replay_answers_only_who_may_read_what_it_names() {
    let mut t = setup("hidden-replay");
    let write = json!({"idempotency_key": "k1", "ops": [{"op": "update", "path": "Account/A1", "fields": {"branch": "B1"}, "returning": true}]});
    t.ok("POST", "/v1/txn", write.clone());
    assert_eq!(t.ok("POST", "/v1/txn", write.clone())["replayed"], true);
    let gone = json!({"idempotency_key": "k2", "ops": [{"op": "insert", "path": "Account/A3", "fields": {"branch": "B1"}}]});
    t.ok("POST", "/v1/txn", gone.clone());
    let delete = json!({"idempotency_key": "k3", "ops": [{"op": "delete", "path": "Account/A3"}]});
    t.ok("POST", "/v1/txn", delete.clone());
    assert_eq!(t.ok("POST", "/v1/txn", gone)["replayed"], true);
    assert_eq!(t.ok("POST", "/v1/txn", delete)["replayed"], true);
    // The same principal with the attributes of another branch: A1 is not there for it.
    t.caller.attrs.insert("branch".into(), "B2".into());
    for body in [write.clone(), json!({"lookup": true, "idempotency_key": "k1"})] {
        let e = t.run("POST", "/v1/txn", body).unwrap_err();
        assert_eq!(e.status, 404, "{}", e.detail);
        assert!(!e.json().to_string().contains("B1"), "{}", e.json());
    }
    t.caller.attrs.insert("branch".into(), "B1".into());
    assert_eq!(t.ok("POST", "/v1/txn", write)["replayed"], true);
}
