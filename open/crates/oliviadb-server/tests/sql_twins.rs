// SPDX-License-Identifier: Apache-2.0
//! The SQL projection of node types whose twins share a key (issue 141): the occurrence
//! column is `seq`, or `<type>_seq` when a key part is itself called `seq`, so the table has
//! no two columns of one name and its primary key is unique. Expected names and values come
//! from docs/sql.md ("`seq` (`<type>_seq`)", occurrence numbers 1, 2, ... among twins) and
//! from PostgreSQL (42702 for an ambiguous column, 42703 for an unknown one: PostgreSQL 16
//! documentation, Appendix A).

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{AuthConfig, Caller};
use oliviadb_server::sql::{NativeProvider, SqlUser};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use oliviadb_sql::data::Provider;
use oliviadb_sql::exec::{Limits, Session};
use oliviadb_sql::wire::Verifier;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

const SCHEMA: &str = r#"schema ledger version 1
aggregate Customer {
  key id: string(4)
  child Entry [posted: timestamp desc, seq: int32] duplicate {
    1 memo: string(10)
  }
  child Note [n: int32] duplicate {
    1 text: string(10)
  }
}
profile reader for service "svc" {
  get Customer/{id}/**
  list Customer limit 100
  list Customer/{id}/Entry
  list Customer/{id}/Note
  insert Customer
  insert Customer/{id}/Entry
  insert Customer/{id}/Note
}
"#;

fn app(name: &str) -> Arc<App> {
    let d = std::env::temp_dir().join(format!("oliviadb-server-sqltwins-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-twins"))).unwrap());
    Arc::new(
        App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly))
            .with_profiles(AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap())
            .with_native_data()
            .unwrap(),
    )
}

fn post(app: &App, path: &str, fields: Value) -> Value {
    let caller = Caller {
        key_id: None,
        identity: Identity { tenant: "t".into(), principal: "svc".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        user: None,
        attrs: HashMap::new(),
        method: "api-key",
    };
    let body = json!({ "fields": fields }).to_string();
    oliviadb_server::native::handle(app, &caller, "POST", path, &BTreeMap::new(), body.as_bytes())
        .unwrap()
        .map(|(_, v)| v)
        .unwrap_or_else(|e| panic!("POST {path}: {} {}", e.status, e.detail))
}

fn session(app: &Arc<App>) -> Session {
    let mut users = HashMap::new();
    users.insert(
        "u".to_string(),
        SqlUser {
            verifier: Verifier::from_password("x", b"0123456789abcdef", 4096),
            tenant: "t".into(),
            principal: "svc".into(),
            attrs: HashMap::new(),
            limits: Limits { scan_rows: None, timeout_ms: Some(10_000) },
            profile: true,
        },
    );
    let p = NativeProvider { app: app.clone(), users };
    let (limits, (tables, data)) = (p.user("u").unwrap().1, p.open("u", [0; 32], None).unwrap());
    Session::with_data(tables, data, limits)
}

fn rows(s: &mut Session, q: &str) -> Vec<Vec<Option<String>>> {
    oliviadb_sql::server::text_rows(&s.query(q).unwrap_or_else(|e| panic!("{q}: {e}")))
}

fn col(v: &[&str]) -> Vec<Vec<Option<String>>> {
    v.iter().map(|x| vec![Some(x.to_string())]).collect()
}

#[test]
fn a_key_part_named_seq_does_not_hide_the_occurrence_column() {
    let app = app("seq");
    post(&app, "/v1/aggregates/Customer/C1", json!({}));
    let t = "2026-03-01T00:00:00.000001Z";
    // Two twins under one key: the server numbers them ~02 and ~03.
    post(&app, &format!("/v1/aggregates/Customer/C1/Entry/{t},0"), json!({"memo": "first"}));
    post(&app, &format!("/v1/aggregates/Customer/C1/Entry/{t},0"), json!({"memo": "second"}));
    post(&app, "/v1/aggregates/Customer/C1/Note/1", json!({"text": "n"}));
    let mut s = session(&app);
    // Every column name is there once; the key's `seq` and the occurrence column are two.
    assert_eq!(
        rows(&mut s, "SELECT column_name FROM information_schema.columns WHERE table_schema = 'customer' AND table_name = 'entry' ORDER BY ordinal_position"),
        col(&["customer_id", "posted", "seq", "entry_seq", "memo"])
    );
    // The primary key names each column once, the occurrence column last.
    assert_eq!(
        rows(
            &mut s,
            "SELECT kcu.column_name FROM information_schema.table_constraints tc JOIN information_schema.key_column_usage kcu ON kcu.constraint_name = tc.constraint_name \
             AND kcu.table_schema = tc.table_schema WHERE tc.table_schema = 'customer' AND tc.table_name = 'entry' AND tc.constraint_type = 'PRIMARY KEY' ORDER BY kcu.ordinal_position"
        ),
        col(&["customer_id", "posted", "seq", "entry_seq"])
    );
    // The twins are told apart: occurrence numbers 1 and 2 in listing order, which under a `desc` key is newest first (#378).
    assert_eq!(
        rows(&mut s, "SELECT seq, entry_seq, memo FROM customer.entry ORDER BY entry_seq"),
        [vec![Some("0".into()), Some("1".into()), Some("second".into())], vec![Some("0".into()), Some("2".into()), Some("first".into())]]
    );
    // `SELECT seq` is the key part, once.
    assert_eq!(rows(&mut s, "SELECT seq FROM customer.entry ORDER BY entry_seq"), col(&["0", "0"]));
    // A table without such a key part keeps `seq` (a twin level of its own).
    assert_eq!(
        rows(&mut s, "SELECT column_name FROM information_schema.columns WHERE table_schema = 'customer' AND table_name = 'note' ORDER BY ordinal_position"),
        col(&["customer_id", "n", "seq", "text"])
    );
}
