// SPDX-License-Identifier: Apache-2.0
//! A node named by its type, `Customer/C1/**/Account/A1` (OliviaDB/oliviadb#452,
//! spec/schema.md 4.18).
//!
//! The expected values are those of the issue: the same request answers the same node before and
//! after a level is put between (the access path dependence of E. F. Codd, CACM 13(6), 1970), the
//! answer gives the full path, more than one match is refused and names the candidates, and a
//! grant in the form gives no more access than the full paths.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::AuthConfig;
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

const FLAT: &str = r#"schema bank version 1
aggregate Customer {
  key id: string(8)
  child Account [number: string(8)] unique { 1 balance: int64 2 note: string(20) }
}
profile p for service "svc" {
  insert Customer
  insert Customer/{c}/**/Account
  get Customer/{c}/**/Account/{a}
  update Customer/{c}/**/Account/{a}
  delete Customer/{c}/**/Account/{a}
}
profile reader for service "reader" {
  get Customer/{c}
}
"#;

fn deep() -> String {
    let child = "  child Account [number: string(8)] unique { 1 balance: int64 2 note: string(20) }\n";
    FLAT.replace(child, &format!("  child Contract [no: string(8)] unique {{\n  {child}  }}\n"))
        .replace("  insert Customer\n", "  insert Customer\n  insert Customer/{c}/Contract\n")
}

struct Db {
    app: App,
    d: std::path::PathBuf,
}

impl Drop for Db {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.d);
    }
}

impl Db {
    fn new(name: &str, schema: &str) -> Db {
        let d = std::env::temp_dir().join(format!("oliviadb-server-gap-452-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-7"))).unwrap());
        let app = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly))
            .with_profiles(AccessProfiles::new(oliviadb_schema::load(schema).unwrap(), false).unwrap())
            .with_native_data()
            .unwrap();
        Db { app, d }
    }

    fn run_as(&self, who: &str, m: &str, p: &str, body: &str) -> Result<Value, (u16, String, Value)> {
        let caller = oliviadb_server::auth::Caller {
            key_id: None,
            identity: Identity { tenant: "acme".into(), principal: who.into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
            user: None,
            attrs: HashMap::new(),
            method: "api-key",
        };
        oliviadb_server::native::handle(&self.app, &caller, m, p, &BTreeMap::new(), body.as_bytes())
            .unwrap()
            .map(|(_, v)| v)
            .map_err(|p| (p.status, p.detail.clone(), p.json()))
    }

    fn run(&self, m: &str, p: &str, body: &str) -> Result<Value, (u16, String, Value)> {
        self.run_as("svc", m, p, body)
    }

    fn post(&self, p: &str, fields: Value) {
        self.run("POST", &format!("/v1/aggregates/{p}"), &json!({"fields": fields}).to_string()).unwrap();
    }
}

const BY_TYPE: &str = "/v1/aggregates/Customer/C1/**/Account/A1";

#[test]
fn the_same_path_reads_the_account_before_and_after_a_level_is_put_between() {
    let flat = Db::new("flat", FLAT);
    flat.post("Customer/C1", json!({}));
    flat.post("Customer/C1/Account/A1", json!({"balance": 10, "note": "n"}));
    let v = flat.run("GET", BY_TYPE, "").unwrap();
    assert_eq!((v["fields"]["balance"].as_i64(), v["path"].as_str()), (Some(10), Some("Customer/C1/Account/A1")), "{v}");

    let db = Db::new("deep", &deep());
    db.post("Customer/C1", json!({}));
    db.post("Customer/C1/Contract/K1", json!({}));
    db.post("Customer/C1/Contract/K1/Account/A1", json!({"balance": 10, "note": "n"}));
    let v = db.run("GET", BY_TYPE, "").unwrap();
    assert_eq!((v["fields"]["balance"].as_i64(), v["path"].as_str()), (Some(10), Some("Customer/C1/Contract/K1/Account/A1")), "{v}");
    // Writes by the same form act on that node.
    db.run("PATCH", BY_TYPE, r#"{"fields": {"balance": 11}}"#).unwrap();
    assert_eq!(db.run("GET", BY_TYPE, "").unwrap()["fields"]["balance"].as_i64(), Some(11));
    let txn = json!({"ops": [{"op": "update", "path": "Customer/C1/**/Account/A1", "fields": {"balance": 12}}]});
    db.run("POST", "/v1/txn", &txn.to_string()).unwrap();
    assert_eq!(db.run("GET", BY_TYPE, "").unwrap()["fields"]["balance"].as_i64(), Some(12));
    // No such account: 404; an insert names its parent; a listing is not a node.
    assert_eq!(db.run("GET", "/v1/aggregates/Customer/C1/**/Account/A9", "").unwrap_err().0, 404);
    assert_eq!(db.run("POST", "/v1/aggregates/Customer/C1/**/Account/A9", r#"{"fields": {"balance": 1}}"#).unwrap_err().0, 422);
    assert_eq!(db.run("GET", "/v1/aggregates/Customer/C1/**/Account", "").unwrap_err().0, 422);
    assert_eq!(db.run("GET", "/v1/aggregates/Customer/C1/**/Nope/A1", "").unwrap_err().0, 422);
}

#[test]
fn two_matches_are_refused_and_named_and_the_form_gives_no_more_access() {
    let db = Db::new("two", &deep());
    db.post("Customer/C1", json!({}));
    for k in ["K1", "K2"] {
        db.post(&format!("Customer/C1/Contract/{k}"), json!({}));
        db.post(&format!("Customer/C1/Contract/{k}/Account/A1"), json!({"balance": 1, "note": "n"}));
    }
    let (st, detail, x) = db.run("GET", BY_TYPE, "").unwrap_err();
    assert_eq!((st, x["reason"].as_str()), (409, Some("ambiguous-path")), "{detail} {x}");
    assert_eq!(x["candidates"], json!(["Customer/C1/Contract/K1/Account/A1", "Customer/C1/Contract/K2/Account/A1"]), "{x}");
    assert_eq!(db.run("DELETE", BY_TYPE, "").unwrap_err().0, 409);
    // A caller without the right to the accounts learns nothing, in either form.
    assert_eq!(db.run_as("reader", "GET", BY_TYPE, "").unwrap_err().0, 404);
    let (st, ..) = db.run_as("reader", "GET", "/v1/aggregates/Customer/C1/Contract/K1/Account/A1", "").unwrap_err();
    assert_eq!(st, 403);
}

/// A transaction's `**` paths are looked up once each, and all of them together examine at most
/// 100000 nodes (spec/schema.md 4.18).
#[test]
fn a_transaction_examines_the_levels_once_for_equal_paths_and_has_a_bound_for_all() {
    let db = Db::new("budget", &deep());
    db.post("Customer/C1", json!({}));
    for k in 0..900 {
        db.post(&format!("Customer/C1/Contract/K{k}"), json!({}));
    }
    for n in 0..120 {
        db.post(&format!("Customer/C1/Contract/K1/Account/A{n}"), json!({"balance": 1, "note": "n"}));
    }
    // 200 operations on one path: 180000 nodes if each walked the contracts again.
    let same: Vec<Value> = (0..200).map(|_| json!({"op": "update", "path": "Customer/C1/**/Account/A1", "fields": {"balance": 2}})).collect();
    db.run("POST", "/v1/txn", &json!({"ops": same}).to_string()).unwrap();
    // 120 different paths walk 900 contracts each: refused at the 112th.
    let different: Vec<Value> = (0..120).map(|n| json!({"op": "update", "path": format!("Customer/C1/**/Account/A{n}"), "fields": {"balance": 3}})).collect();
    let e = db.run("POST", "/v1/txn", &json!({"ops": different}).to_string()).unwrap_err();
    assert_eq!(e.0, 422, "{e:?}");
    assert_eq!(e.2["op_index"], 111, "{e:?}");
    assert!(e.1.contains("more than 100000 nodes"), "{e:?}");
}
