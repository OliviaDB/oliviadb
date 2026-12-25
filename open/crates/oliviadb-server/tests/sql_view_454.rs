// SPDX-License-Identifier: Apache-2.0
//! Views in SQL (OliviaDB/oliviadb#454, spec/schema.md 4.19).
//!
//! Expected values are the issue's "Done when": the same query text gives the same rows before and
//! after the data moves to another aggregate; a view shows no masked or hidden field; EXPLAIN says
//! what a view reads; a view is not writable (PostgreSQL 16, CREATE VIEW).

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::AuthConfig;
use oliviadb_server::sql::{NativeProvider, SqlUser};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use oliviadb_sql::data::Provider;
use oliviadb_sql::exec::{Limits, Session};
use oliviadb_sql::wire::Verifier;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;

const BEFORE: &str = r#"schema plant version 1
aggregate Project {
  key pno: string(4)
  child Commit [part: string(4)] unique { 1 qty: int32 2 card: string(16) 3 secret: string(8) }
}
view commitment {
  from Project/Commit
  part_no = part, project_no = ../pno, qty = qty, card = card, secret = secret
}
profile app for service "svc" {
  insert Project
  insert Project/{p}/Commit
  list Project/{p}/Commit limit 100 except Project/Commit.secret
  list Project limit 100
  mask Project/Commit.card partial(4)
}
"#;

const AFTER: &str = r#"schema plant version 1
aggregate Part {
  key pno: string(4)
  child Commit [project: string(4)] unique { 1 qty: int32 2 card: string(16) 3 secret: string(8) }
}
view commitment {
  from Part/Commit
  part_no = ../pno, project_no = project, qty = qty, card = card, secret = secret
}
profile app for service "svc" {
  insert Part
  insert Part/{p}/Commit
  list Part/{p}/Commit limit 100 except Part/Commit.secret
  list Part limit 100
  mask Part/Commit.card partial(4)
}
"#;

fn session(schema: &str, name: &str, writes: &[(&str, Value)]) -> (Session, std::path::PathBuf) {
    session_as("svc", schema, name, writes)
}

fn session_as(writer: &str, schema: &str, name: &str, writes: &[(&str, Value)]) -> (Session, std::path::PathBuf) {
    let d = std::env::temp_dir().join(format!("oliviadb-server-sqlview-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-3"))).unwrap());
    let app = Arc::new(
        App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly))
            .with_profiles(AccessProfiles::new(oliviadb_schema::load(schema).unwrap(), false).unwrap())
            .with_native_data()
            .unwrap(),
    );
    let caller = oliviadb_server::auth::Caller {
        key_id: None,
        identity: Identity { tenant: "acme".into(), principal: writer.into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        user: None,
        attrs: HashMap::new(),
        method: "api-key",
    };
    for (p, f) in writes {
        let b = json!({ "fields": f }).to_string();
        oliviadb_server::native::handle(&app, &caller, "POST", p, &Default::default(), b.as_bytes()).unwrap().unwrap_or_else(|e| panic!("{p}: {}", e.detail));
    }
    let users = HashMap::from([(
        "u".to_string(),
        SqlUser {
            verifier: Verifier::from_password("change-me", b"0123456789abcdef", 4096),
            tenant: "acme".into(),
            principal: "svc".into(),
            attrs: Default::default(),
            limits: Limits { scan_rows: None, timeout_ms: Some(10_000) },
            profile: true,
        },
    )]);
    let p = NativeProvider { app, users };
    let (limits, (tables, data)) = (p.user("u").unwrap().1, p.open("u", [0; 32], None).unwrap());
    let mut s = Session::with_data(tables, data, limits);
    s.can_profile = p.can_profile("u");
    (s, d)
}

fn rows(s: &mut Session, q: &str) -> Vec<Vec<Option<String>>> {
    oliviadb_sql::server::text_rows(&s.query(q).unwrap_or_else(|e| panic!("{q}: {e}")))
}

const QUERY: &str = "SELECT part_no, project_no, qty, card FROM commitment ORDER BY part_no, project_no";

#[test]
fn the_same_query_answers_the_same_before_and_after_the_move() {
    let fields = |qty: i32| json!({"qty": qty, "card": "1111222233334444", "secret": "hidden"});
    let (mut before, d1) = session(
        BEFORE,
        "before",
        &[
            ("/v1/aggregates/Project/J1", json!({})),
            ("/v1/aggregates/Project/J2", json!({})),
            ("/v1/aggregates/Project/J1/Commit/P1", fields(5)),
            ("/v1/aggregates/Project/J2/Commit/P1", fields(7)),
            ("/v1/aggregates/Project/J2/Commit/P2", fields(2)),
        ],
    );
    let (mut after, d2) = session(
        AFTER,
        "after",
        &[
            ("/v1/aggregates/Part/P1", json!({})),
            ("/v1/aggregates/Part/P2", json!({})),
            ("/v1/aggregates/Part/P1/Commit/J1", fields(5)),
            ("/v1/aggregates/Part/P1/Commit/J2", fields(7)),
            ("/v1/aggregates/Part/P2/Commit/J2", fields(2)),
        ],
    );
    let got = rows(&mut before, QUERY);
    let want = [["P1", "J1", "5"], ["P1", "J2", "7"], ["P2", "J2", "2"]];
    assert_eq!(got.len(), 3, "{got:?}");
    for (row, want) in got.iter().zip(want) {
        assert_eq!(row[..3].iter().map(|x| x.as_deref().unwrap()).collect::<Vec<_>>(), want, "{got:?}");
        // The mask of the base field: the number itself is not shown.
        let card = row[3].as_deref().unwrap();
        assert!(card.ends_with("4444") && !card.contains("1111"), "{card}");
    }
    assert_eq!(rows(&mut after, QUERY), got);
    for s in [&mut before, &mut after] {
        // The hidden field is in the view's declaration and not in what the session sees.
        assert!(s.query("SELECT secret FROM commitment").is_err());
        let all = rows(s, "SELECT * FROM commitment");
        assert!(all.iter().all(|r| r.len() == 4 && !r.iter().flatten().any(|v| v == "hidden")), "{all:?}");
        assert!(s.query("UPDATE commitment SET qty = 1").is_err());
        let plan = rows(s, "EXPLAIN SELECT * FROM commitment").into_iter().flatten().flatten().collect::<Vec<_>>().join("\n");
        assert!(plan.contains("view of ") && plan.contains(".commit"), "{plan}");
    }
    let _ = (std::fs::remove_dir_all(d1), std::fs::remove_dir_all(d2));
}

#[test]
fn row_rules_of_the_base_data_hold_in_the_view() {
    let schema = r#"schema plant version 1
aggregate Project {
  key pno: string(4)
  child Commit [part: string(4)] unique { 1 qty: int32 2 region: string(2) }
}
view commitment {
  from Project/Commit
  part_no = part, qty = qty
}
profile app for service "svc" {
  rows Project/Commit where region = "eu"
  list Project/{p}/Commit limit 100
  list Project limit 100
}
profile loader for service "loader" {
  insert Project
  insert Project/{p}/Commit
}
"#;
    let (mut s, d) = session_as(
        "loader",
        schema,
        "rows",
        &[
            ("/v1/aggregates/Project/J1", json!({})),
            ("/v1/aggregates/Project/J1/Commit/P1", json!({"qty": 1, "region": "eu"})),
            ("/v1/aggregates/Project/J1/Commit/P2", json!({"qty": 2, "region": "us"})),
        ],
    );
    assert_eq!(rows(&mut s, "SELECT part_no, qty FROM commitment ORDER BY part_no"), [vec![Some("P1".to_string()), Some("1".to_string())]]);
    let _ = std::fs::remove_dir_all(d);
}
