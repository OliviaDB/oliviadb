// SPDX-License-Identifier: Apache-2.0
//! SQL over a node whose key part is a `ref` (OliviaDB/oliviadb#457, spec/schema.md 4.15): the
//! key column is the target's key as text, a join on it reads the target by key. Expected rows
//! come from the writes made here (a join on equal columns, PostgreSQL 16 documentation 7.2.1.2).

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::AuthConfig;
use oliviadb_server::sql::{NativeProvider, SqlUser};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use oliviadb_sql::data::Provider;
use oliviadb_sql::exec::{Limits, Session};
use oliviadb_sql::wire::Verifier;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

const SCHEMA: &str = r#"schema links version 1
aggregate Part {
  key no: string(8)
  1 name: string(20)
}
aggregate Item {
  key no: string(4)
  child Uses [part: ref Part on delete restrict] unique { 1 qty: int32 }
}
profile app for service "svc" {
  get Part/{no}
  list Part limit 100
  get Item/{no}/**
  list Item limit 100
  list Item/{no}/Uses limit 100
  insert Part
  insert Item
  insert Item/{no}/Uses
}
"#;

#[test]
fn the_key_column_is_the_targets_key_and_joins_to_it() {
    let d = std::env::temp_dir().join(format!("oliviadb-server-sqlrefkey-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-3"))).unwrap());
    let app = Arc::new(
        App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly))
            .with_profiles(AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap())
            .with_native_data()
            .unwrap(),
    );
    let caller = oliviadb_server::auth::Caller {
        key_id: None,
        identity: Identity { tenant: "acme".into(), principal: "svc".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        user: None,
        attrs: HashMap::new(),
        method: "api-key",
    };
    let put = |p: &str, f: serde_json::Value| {
        let b = json!({ "fields": f }).to_string();
        oliviadb_server::native::handle(&app, &caller, "POST", p, &Default::default(), b.as_bytes()).unwrap().unwrap_or_else(|e| panic!("{p}: {}", e.detail));
    };
    put("/v1/aggregates/Part/P1", json!({"name": "bolt"}));
    put("/v1/aggregates/Part/P2", json!({"name": "nut"}));
    put("/v1/aggregates/Item/A", json!({}));
    put("/v1/aggregates/Item/A/Uses/P2", json!({"qty": 4}));
    put("/v1/aggregates/Item/A/Uses/P1", json!({"qty": 2}));
    let mut users = HashMap::new();
    users.insert(
        "u".to_string(),
        SqlUser {
            verifier: Verifier::from_password("change-me", b"0123456789abcdef", 4096),
            tenant: "acme".into(),
            principal: "svc".into(),
            attrs: Default::default(),
            limits: Limits { scan_rows: None, timeout_ms: Some(10_000) },
            profile: true,
        },
    );
    let p = NativeProvider { app: app.clone(), users };
    let (limits, (tables, data)) = (p.user("u").unwrap().1, p.open("u", [0; 32], None).unwrap());
    let mut s = Session::with_data(tables, data, limits);
    let rows = |s: &mut Session, q: &str| oliviadb_sql::server::text_rows(&s.query(q).unwrap_or_else(|e| panic!("{q}: {e}")));
    let t = |v: &[&str]| v.iter().map(|x| Some(x.to_string())).collect::<Vec<_>>();
    assert_eq!(rows(&mut s, "SELECT part, qty FROM uses ORDER BY part"), [t(&["P1", "2"]), t(&["P2", "4"])]);
    assert_eq!(
        rows(&mut s, "SELECT u.item_no, p.name, u.qty FROM uses u JOIN part p ON p.no = u.part ORDER BY p.name"),
        [t(&["A", "bolt", "2"]), t(&["A", "nut", "4"])]
    );
}
