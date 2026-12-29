// SPDX-License-Identifier: Apache-2.0
//! A listing as of a version older than a type's listing index (spec/schema.md 4.8) reads the
//! nodes, whether or not this process has seen the index complete: over HTTP's handler, with a
//! cursor begun before the build, and over SQL.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{AuthConfig, Caller};
use oliviadb_server::native::{self, Reply};
use oliviadb_server::sql::{NativeProvider, SqlUser};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use oliviadb_sql::data::Provider;
use oliviadb_sql::exec::{Limits, Session};
use oliviadb_sql::wire::Verifier;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::Arc;

const BASE: &str = r#"schema li version 1
aggregate Cust {
  key id: string(6)
  1 name: string(10)
  2 branch: string(4)
  3 note: string(20)
  child Acct [n: int16] unique {
    1 bal: int32
    2 memo: string(8)
  }
  child Item [i: int16] unique { 1 x: int16 }
}
profile full for service "svc" {
  get Cust/{id}/**
  list Cust limit 100
  list Cust/{id}/Acct
  list Cust/{id}/Item
  insert Cust
  insert Cust/{id}/Acct
  insert Cust/{id}/Item
  update Cust/{id}
  update Cust/{id}/Acct/{n}
  delete Cust/{id}
  delete Cust/{id}/Acct/{n}
}
profile narrow for service "nar" {
  consistency strong, as_of allowed
  rows Cust where branch = $user.b
  mask Cust.name partial(2)
  list Cust limit 100 fields(name, branch)
  list Cust/{id}/Acct fields(bal)
}
profile wide for service "wide" {
  list Cust limit 100
}
"#;

fn with_index(src: &str) -> String {
    src.replace("  3 note: string(20)\n", "  3 note: string(20)\n  listing index include (name, branch)\n")
        .replace("    2 memo: string(8)\n", "    2 memo: string(8)\n    listing index include (bal)\n")
        .replace("{ 1 x: int16 }", "{ 1 x: int16 listing index }")
}

fn app(dir: &Path, schema: &str) -> App {
    let mem = Arc::new(Memory::open(Config::new(dir, oliviadb_testkit::key("master-6"))).unwrap());
    App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly))
        .with_profiles(AccessProfiles::new(oliviadb_schema::load(schema).unwrap(), false).unwrap())
        .with_native_data()
        .unwrap()
}

fn caller(principal: &str) -> Caller {
    Caller {
        key_id: None,
        identity: Identity { tenant: "t".into(), principal: principal.into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        user: None,
        attrs: [("b".to_string(), "B1".to_string())].into_iter().collect::<HashMap<_, _>>(),
        method: "api-key",
    }
}

fn call(app: &App, who: &Caller, m: &str, p: &str, body: Option<Value>) -> Result<Value, (u16, String)> {
    let (path, q): (&str, BTreeMap<String, String>) = match p.split_once('?') {
        Some((a, qs)) => (a, qs.split('&').filter_map(|kv| kv.split_once('=')).map(|(a, b)| (a.to_string(), b.to_string())).collect()),
        None => (p, BTreeMap::new()),
    };
    let b = body.map(|v| v.to_string()).unwrap_or_default();
    match native::handle_reply(app, who, m, &format!("/v1/aggregates/{path}"), &q, b.as_bytes()).unwrap() {
        Ok((_, Reply::Raw(r))) => Ok(serde_json::from_slice(&r).unwrap()),
        Ok((_, Reply::Json(v))) => Ok(v),
        Err(e) => Err((e.status, e.detail)),
    }
}

fn session(app: &Arc<App>) -> Session {
    let user = SqlUser {
        verifier: Verifier::from_password("change-me", b"0123456789abcdef", 4096),
        tenant: "t".into(),
        principal: "nar".into(),
        attrs: [("b".to_string(), "B1".to_string())].into_iter().collect(),
        limits: Limits { scan_rows: None, timeout_ms: Some(10_000) },
        profile: true,
    };
    let p = NativeProvider { app: app.clone(), users: [("u".to_string(), user)].into_iter().collect() };
    let (limits, (tables, data)) = (p.user("u").unwrap().1, p.open("u", [0; 32], None).unwrap());
    let mut session = Session::with_data(tables, data, limits);
    session.can_profile = p.can_profile("u");
    session
}

#[test]
fn a_listing_as_of_before_the_index_answers_as_over_the_nodes() {
    let d = tempfile::tempdir().unwrap();
    {
        let a = app(d.path(), BASE);
        let w = caller("svc");
        for i in 0..10 {
            call(&a, &w, "POST", &format!("Cust/C{i:05}"), Some(json!({"fields": {"name": format!("N{i}"), "branch": "B1", "note": "n"}}))).unwrap();
        }
    }
    let a = Arc::new(app(d.path(), &with_index(BASE)));
    let who = caller("nar");
    let ids = |x: &Value| x["nodes"].as_array().unwrap().iter().map(|n| n["key"]["id"].clone()).collect::<Vec<_>>();
    let first = call(&a, &who, "GET", "Cust?limit=3", None).unwrap();
    let v = first["version"].as_str().unwrap().to_string();
    let q = format!("Cust?limit=100&as_of={v}");
    let before = call(&a, &who, "GET", &q, None).unwrap();
    assert_eq!(ids(&before).len(), 10);
    let sql = format!("SELECT id, branch FROM cust AS OF VERSION {v}");
    let count = |a: &Arc<App>| session(a).query(&sql).map(|r| oliviadb_sql::server::text_rows(&r).len()).unwrap();
    assert_eq!(count(&a), 10);

    a.native.as_ref().unwrap().maintain().unwrap();
    // A reader of now sees the index, and that changes nothing for an older one.
    let served = native::listing_index_reads();
    assert_eq!(ids(&call(&a, &who, "GET", "Cust?limit=100", None).unwrap()).len(), 10);
    assert!(native::listing_index_reads() > served, "the index is built and serves");
    assert_eq!(ids(&call(&a, &who, "GET", &q, None).unwrap()), ids(&before));
    assert_eq!(count(&a), 10);
    // A cursor begun before the build goes on.
    let after = first["next"].as_str().unwrap();
    let rest = call(&a, &who, "GET", &format!("Cust?limit=100&as_of={v}&after={after}"), None).unwrap();
    assert_eq!([ids(&first), ids(&rest)].concat(), ids(&before));
}
