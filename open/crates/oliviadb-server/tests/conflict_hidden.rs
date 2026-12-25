// SPDX-License-Identifier: Apache-2.0
//! A refused write names another node (`existing`, `target`, `cycle`, and its text), whatever
//! the status, only when the request named it or the caller may read it: a node the row rules hide is not named (`spec/schema.md` 6, "as if absent").

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, Caller, sha256};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

const SCHEMA: &str = r#"schema shop version 1
aggregate Merchant {
  key id: string(12)
  1 name: string(12)
}
aggregate Customer {
  key id: string(12)
  1 branch: string(4)
  2 tax_id: string(12)
  3 merchant: ref Merchant on delete restrict
}
index by_tax on Customer(tax_id) unique
profile loader for service "loader" {
  insert Merchant
  insert Customer
  get Customer/{id}
}
profile low for service "low" {
  rows Customer where branch = $user.branch
  get Customer/{id}
  insert Customer
  update Customer/{id}
  get Merchant/{id}
  delete Merchant/{id}
}
"#;

fn identity(principal: &str) -> Identity {
    Identity { tenant: "acme".into(), principal: principal.into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] }
}

fn caller(principal: &str) -> Caller {
    let attrs: HashMap<String, String> = [("branch".to_string(), "NORT".to_string())].into_iter().collect();
    Caller { key_id: None, identity: identity(principal), user: None, attrs, method: "api-key" }
}

fn call(app: &App, who: &str, method: &str, path: &str, body: Value) -> (u16, Value) {
    let b = if body.is_null() { String::new() } else { body.to_string() };
    match oliviadb_server::native::handle(app, &caller(who), method, path, &BTreeMap::new(), b.as_bytes()).unwrap() {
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
fn a_conflict_does_not_name_a_hidden_node() {
    let d = std::env::temp_dir().join(format!("oliviadb-conflict-hidden-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-7"))).unwrap());
    let api_keys = ["loader", "low"]
        .iter()
        .map(|p| ApiKey { id: None, expires_ms: None, sha256: sha256(p.as_bytes()), identity: identity(p), attrs: Default::default(), act_for: vec![] })
        .collect();
    let app = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys }, Arc::new(MemoryOnly))
        .with_profiles(AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap())
        .with_native_data()
        .unwrap();
    let ok = |who: &str, path: &str, fields: Value| {
        let (st, v) = call(&app, who, "POST", path, json!({ "fields": fields }));
        assert_eq!(st, 201, "{v}");
    };
    ok("loader", "/v1/aggregates/Merchant/M1", json!({"name": "m"}));
    ok("loader", "/v1/aggregates/Merchant/M2", json!({"name": "n"}));
    ok("loader", "/v1/aggregates/Customer/SEEN", json!({"branch": "NORT", "tax_id": "T-1", "merchant": "M2"}));
    ok("loader", "/v1/aggregates/Customer/HID1", json!({"branch": "SOUT", "tax_id": "T-55", "merchant": "M1"}));

    // A unique value held by a hidden node: the code and the index, no name of the node.
    let (st, v) = call(&app, "low", "POST", "/v1/aggregates/Customer/NEW", json!({"fields": {"branch": "NORT", "tax_id": "T-55", "merchant": "M2"}}));
    assert_eq!((st, &v["reason"], &v["index"]), (409, &json!("unique-index"), &json!("by_tax")), "{v}");
    assert!(v.get("existing").is_none() && !v.to_string().contains("HID1"), "{v}");
    // Held by a node the caller reads: named as before.
    let (st, v) = call(&app, "low", "POST", "/v1/aggregates/Customer/NEW", json!({"fields": {"branch": "NORT", "tax_id": "T-1", "merchant": "M2"}}));
    assert_eq!((st, &v["existing"]), (409, &json!("Customer/SEEN")), "{v}");
    // A delete a hidden referrer stops.
    let (st, v) = call(&app, "low", "DELETE", "/v1/aggregates/Merchant/M1", Value::Null);
    assert_eq!((st, &v["reason"], &v["target"]), (409, &json!("referenced"), &json!("Merchant/M1")), "{v}");
    assert!(v.get("existing").is_none() && !v.to_string().contains("HID1"), "{v}");
    let _ = std::fs::remove_dir_all(&d);
}

const TREE: &str = r#"schema shop version 1
aggregate Merchant {
  key id: string(12)
  1 name: string(12)
}
aggregate Sale {
  key id: string(12)
  1 branch: string(4)
  2 merchant: ref Merchant on delete cascade
}
aggregate Org {
  key id: string(12)
  child Acc [id: string(12)] unique {
    1 branch: string(4)
  }
}
aggregate Node {
  key id: string(12)
  1 branch: string(4)
  2 parent: ref Node on delete keep optional acyclic
}
profile loader for service "loader" {
  insert Merchant
  insert Sale
  insert Org
  insert Org/{id}/Acc
  insert Node
  update Node/{id}
}
profile low for service "low" {
  txn scope cross on (Merchant, Sale, Org, Node)
  rows Sale where branch = $user.branch
  rows Org/Acc where branch = $user.branch
  rows Node where branch = $user.branch
  get Merchant/{id}
  delete Merchant/{id}
  get Org/{id}
  get Org/{id}/Acc/{a}
  insert Org
  insert Org/{id}/Acc
  delete Org/{id}
  delete Org/{id}/Acc/{a}
  get Node/{id}
  update Node/{id}
}
"#;

#[test]
fn no_refusal_names_a_hidden_node() {
    let d = std::env::temp_dir().join(format!("oliviadb-refusal-hidden-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-7"))).unwrap());
    let api_keys = ["loader", "low"]
        .iter()
        .map(|p| ApiKey { id: None, expires_ms: None, sha256: sha256(p.as_bytes()), identity: identity(p), attrs: Default::default(), act_for: vec![] })
        .collect();
    let app = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys }, Arc::new(MemoryOnly))
        .with_profiles(AccessProfiles::new(oliviadb_schema::load(TREE).unwrap(), false).unwrap())
        .with_native_data()
        .unwrap();
    let ok = |path: &str, fields: Value| {
        let (st, v) = call(&app, "loader", "POST", path, json!({ "fields": fields }));
        assert_eq!(st, 201, "{v}");
    };
    ok("/v1/aggregates/Merchant/M1", json!({"name": "m"}));
    ok("/v1/aggregates/Sale/HID1", json!({"branch": "SOUT", "merchant": "M1"}));
    ok("/v1/aggregates/Org/O1", json!({}));
    ok("/v1/aggregates/Org/O1/Acc/HID2", json!({"branch": "SOUT"}));
    ok("/v1/aggregates/Node/SEEN", json!({"branch": "NORT"}));
    ok("/v1/aggregates/Node/HID3", json!({"branch": "SOUT", "parent": "SEEN"}));
    ok("/v1/aggregates/Node/HID4", json!({"branch": "SOUT", "parent": "HID3"}));
    // Read by the caller, and its chain of parents reaches SEEN through a hidden node.
    ok("/v1/aggregates/Node/OVER", json!({"branch": "NORT", "parent": "HID3"}));

    let txn = |op: Value| call(&app, "low", "POST", "/v1/txn", json!({ "ops": [op] }));
    for (what, (st, v), status) in [
        ("a cascade without a delete grant", call(&app, "low", "DELETE", "/v1/aggregates/Merchant/M1", Value::Null), 403),
        ("the same in a transaction", txn(json!({"op": "delete", "path": "Merchant/M1"})), 403),
        ("a move of a subtree with a hidden node", txn(json!({"op": "move", "path": "Org/O1", "to": "Org/O2"})), 403),
        ("a cycle through hidden nodes", txn(json!({"op": "update", "path": "Node/SEEN", "fields": {"parent": "OVER"}})), 409),
    ] {
        assert_eq!(st, status, "{what}: {v}");
        let text = v.to_string();
        for hidden in ["HID1", "HID2", "HID3", "HID4"] {
            assert!(!text.contains(hidden), "{what}: {v}");
        }
    }
    // A reference to a node that `rows` hides is a reference to one that is not there
    // (docs/schema-language.md, `rows`): the cycle behind it is not said.
    let refer = |to: &str| {
        let (st, v) = txn(json!({"op": "update", "path": "Node/SEEN", "fields": {"parent": to}}));
        (st, v.to_string().replace(to, "?"))
    };
    let absent = refer("NONE");
    assert_eq!(absent.0, 422, "{}", absent.1);
    assert_eq!(refer("HID4"), absent);
    let _ = std::fs::remove_dir_all(&d);
}

/// A key may end with the punctuation a sentence goes on with: such a hidden node is not named
/// either, by a restrict rule or by a move.
#[test]
fn a_hidden_key_ending_in_punctuation_is_not_named() {
    let d = std::env::temp_dir().join(format!("oliviadb-refusal-punct-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-7"))).unwrap());
    let api_keys = ["loader", "low"]
        .iter()
        .map(|p| ApiKey { id: None, expires_ms: None, sha256: sha256(p.as_bytes()), identity: identity(p), attrs: Default::default(), act_for: vec![] })
        .collect();
    let app = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys }, Arc::new(MemoryOnly))
        .with_profiles(AccessProfiles::new(oliviadb_schema::load(PUNCT).unwrap(), false).unwrap())
        .with_native_data()
        .unwrap();
    let ok = |path: &str, fields: Value| {
        let (st, v) = call(&app, "loader", "POST", path, json!({ "fields": fields }));
        assert_eq!(st, 201, "{v}");
    };
    for (i, key) in ["HID.", "HID:", "HID..", "HID.:", "HID", "HID%2C", "HID%2C."].iter().enumerate() {
        let cust = format!("c{i}");
        ok(&format!("/v1/aggregates/Cust/{cust}"), json!({}));
        ok(&format!("/v1/aggregates/Res/{key}"), json!({"cust": cust, "branch": "SOUT", "code": format!("u{i}")}));
        let txn = |op: Value| call(&app, "low", "POST", "/v1/txn", json!({ "ops": [op] }));
        for (what, (st, v)) in [
            ("delete", call(&app, "low", "DELETE", &format!("/v1/aggregates/Cust/{cust}"), Value::Null)),
            ("move", txn(json!({"op": "move", "path": format!("Cust/{cust}"), "to": format!("Cust/d{i}")}))),
            ("unique", txn(json!({"op": "insert", "path": format!("Res/w{i}"), "fields": {"cust": cust, "branch": "NORT", "code": format!("u{i}")}}))),
        ] {
            assert!(st >= 400, "{key} {what}: {v}");
            assert!(!v.to_string().contains("HID"), "{key} {what}: {v}");
        }
    }
    // A node the caller may read is still named, whatever its key ends with.
    ok("/v1/aggregates/Cust/v1", json!({}));
    ok("/v1/aggregates/Res/SEEN.", json!({"cust": "v1", "branch": "NORT", "code": "v"}));
    let (st, v) = call(&app, "low", "DELETE", "/v1/aggregates/Cust/v1", Value::Null);
    assert_eq!(st, 409, "{v}");
    assert!(v.to_string().contains("Res/SEEN."), "{v}");
    let _ = std::fs::remove_dir_all(&d);
}

const PUNCT: &str = r#"schema bank version 1
aggregate Cust {
  key id: string(12)
}
aggregate Res {
  key id: string(16)
  1 cust: ref Cust on delete restrict
  2 branch: string(4)
  3 code: string(12)
}
index by_code on Res(code) unique
profile loader for service "loader" {
  insert Cust
  insert Res
}
profile low for service "low" {
  txn scope cross
  rows Res where branch = $user.branch
  get Cust/{x}
  delete Cust/{x}
  insert Cust
  get Res/{x}
  insert Res
}
"#;
