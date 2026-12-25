// SPDX-License-Identifier: Apache-2.0
//! `**` and a node the row rules hide (spec/schema.md 4.18, "as if absent, and is not named"):
//! the answer for a hidden node is the answer for one that does not exist.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, Caller, sha256};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

const SCHEMA: &str = r#"schema shop version 1
aggregate Customer {
  key id: string(12)
  child Contract [no: string(12)] unique {
    1 branch: string(4)
    child Account [no: string(12)] unique {
      1 note: string(12)
    }
  }
}
profile loader for service "loader" {
  insert Customer
  insert Customer/{id}/Contract
  insert Customer/{id}/Contract/{c}/Account
}
profile low for service "low" {
  rows Customer/Contract where branch = $user.branch
  get Customer/{id}/Contract/{c}/Account/{a}
  update Customer/{id}/Contract/{c}/Account/{a}
  delete Customer/{id}/Contract/{c}/Account/{a}
}
profile blind for service "blind" {
  rows Customer/Contract where branch = $user.branch
  update Customer/{id}/Contract/{c}/Account/{a}
  delete Customer/{id}/Contract/{c}/Account/{a}
}
profile counted for service "counted" {
  get Customer/{id}/Contract/{c}/Account/{a}
  update Customer/{id}/Contract/{c}/Account/{a}
  quota 10 calls/h
}
"#;

fn identity(principal: &str) -> Identity {
    Identity { tenant: "acme".into(), principal: principal.into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] }
}

fn call(app: &App, who: &str, method: &str, path: &str, body: Value) -> (u16, Value) {
    let attrs: HashMap<String, String> = [("branch".to_string(), "NORT".to_string())].into_iter().collect();
    let caller = Caller { key_id: None, identity: identity(who), user: None, attrs, method: "api-key" };
    let b = if body.is_null() { String::new() } else { body.to_string() };
    match oliviadb_server::native::handle(app, &caller, method, path, &BTreeMap::new(), b.as_bytes()).unwrap() {
        Ok((st, v)) => (st, v),
        Err(p) => {
            let mut v = json!({"detail": p.detail});
            for (n, m) in p.members {
                v[n] = m;
            }
            (p.status, v)
        }
    }
}

#[test]
fn a_hidden_node_answers_as_an_absent_one() {
    let d = std::env::temp_dir().join(format!("oliviadb-gap-hidden-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-7"))).unwrap());
    let api_keys = ["loader", "low", "blind"]
        .iter()
        .map(|p| ApiKey { id: None, expires_ms: None, sha256: sha256(p.as_bytes()), identity: identity(p), attrs: Default::default(), act_for: vec![] })
        .collect();
    let app = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys }, Arc::new(MemoryOnly))
        .with_profiles(AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap())
        .with_native_data()
        .unwrap();
    for (path, fields) in [
        ("Customer/C1", json!({})),
        ("Customer/C1/Contract/HIDDEN9", json!({"branch": "SOUT"})),
        ("Customer/C1/Contract/HIDDEN9/Account/A7", json!({"note": "n"})),
    ] {
        let (st, v) = call(&app, "loader", "POST", &format!("/v1/aggregates/{path}"), json!({ "fields": fields }));
        assert_eq!(st, 201, "{v}");
    }
    for who in ["low", "blind"] {
        let ask = |account: &str| {
            let p = format!("Customer/C1/**/Account/{account}");
            let url = format!("/v1/aggregates/{p}");
            let mut answers = vec![
                call(&app, who, "PATCH", &url, json!({"fields": {"note": "x"}})),
                call(&app, who, "DELETE", &url, Value::Null),
                call(&app, who, "POST", "/v1/txn", json!({"ops": [{"op": "update", "path": p, "fields": {"note": "x"}}]})),
            ];
            if who == "low" {
                answers.push(call(&app, who, "GET", &url, Value::Null));
            }
            answers.iter().map(|(st, v)| format!("{st} {}", v.to_string().replace(account, "?"))).collect::<Vec<_>>()
        };
        let hidden = ask("A7");
        assert_eq!(hidden, ask("A8"), "{who}");
        assert!(hidden.iter().all(|a| a.starts_with("404") && !a.contains("HIDDEN9")), "{who}: {hidden:?}");
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// Telling which nodes `**` may mean is no read of the caller: a request costs one call of the
/// quota, however many nodes match.
#[test]
fn candidates_cost_no_calls() {
    let d = std::env::temp_dir().join(format!("oliviadb-gap-quota-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-7"))).unwrap());
    let api_keys = ["loader", "counted"]
        .iter()
        .map(|p| ApiKey { id: None, expires_ms: None, sha256: sha256(p.as_bytes()), identity: identity(p), attrs: Default::default(), act_for: vec![] })
        .collect();
    let app = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys }, Arc::new(MemoryOnly))
        .with_profiles(AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap())
        .with_native_data()
        .unwrap();
    let put = |path: &str, fields: Value| assert_eq!(call(&app, "loader", "POST", &format!("/v1/aggregates/{path}"), json!({ "fields": fields })).0, 201);
    put("Customer/C1", json!({}));
    for i in 0..8 {
        put(&format!("Customer/C1/Contract/K{i}"), json!({"branch": "NORT"}));
        put(&format!("Customer/C1/Contract/K{i}/Account/A"), json!({"note": "n"}));
    }
    let gap = "/v1/aggregates/Customer/C1/**/Account/A";
    for (method, body) in [("PATCH", json!({"fields": {"note": "z"}})), ("GET", Value::Null)] {
        let (st, v) = call(&app, "counted", method, gap, body);
        assert_eq!((st, v["candidates"].as_array().map(Vec::len)), (409, Some(8)), "{v}");
    }
    let one = "/v1/aggregates/Customer/C1/Contract/K0/Account/A";
    let left = (0..20).take_while(|_| call(&app, "counted", "GET", one, Value::Null).0 == 200).count();
    assert!(left >= 8, "{left} calls of 10 left after two refused requests");
}
