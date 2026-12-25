// SPDX-License-Identifier: Apache-2.0
//! Refusals of the change stream (`GET /v1/changes`, spec/native-protocol.md 4, "A position
//! that is newer", OliviaDB/oliviadb#914): an unknown name is refused by that name, with what
//! the server does stream, and a position newer than the newest committed version is refused,
//! naming the newest position. Expected answers come from the spec and the writes made here.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{AuthConfig, Caller};
use oliviadb_server::{AccessProfiles, App, MemoryOnly, cdc};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

const SCHEMA: &str = r#"schema w version 1
aggregate Doc {
  key id: string(4)
  1 title: string(20)
}
aggregate Secret {
  key id: string(4)
  1 title: string(20)
}
profile w for service "svc" {
  get Doc/{id}/**
  insert Doc
  watch Doc/**
}
"#;

fn app(name: &str) -> Arc<App> {
    let d = std::env::temp_dir().join(format!("oliviadb-changes-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-4"))).unwrap());
    let app = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly))
        .with_profiles(AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap())
        .with_native_data()
        .unwrap();
    Arc::new(app)
}

fn caller() -> Caller {
    Caller {
        key_id: None,
        identity: Identity { tenant: "t".into(), principal: "svc".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        user: None,
        attrs: HashMap::new(),
        method: "api-key",
    }
}

fn write(app: &App, id: &str) {
    let body = serde_json::json!({"fields": {"title": id}}).to_string();
    oliviadb_server::native::handle(app, &caller(), "POST", &format!("/v1/aggregates/Doc/{id}"), &BTreeMap::new(), body.as_bytes()).unwrap().unwrap();
}

fn ask(app: &App, paths: &[&str], from: &str) -> Result<(usize, String), oliviadb_server::Problem> {
    let paths: Vec<String> = paths.iter().map(|p| p.to_string()).collect();
    cdc::batch(app, &caller(), &paths, from, 100).map(|(r, p)| (r.len(), p))
}

/// The change stream hands out stored values: a caller without the read scope is refused,
/// for aggregates and for agent memory.
#[test]
fn the_stream_needs_the_read_scope() {
    let app = app("scope");
    let mut c = caller();
    c.identity.profiles = vec![Profile::Memory];
    for path in ["MEMORY", "Doc/*"] {
        let paths = [path.to_string()];
        let p = cdc::batch(&app, &c, &paths, "start", 100).unwrap_err();
        assert_eq!((p.status, p.kind), (403, "forbidden"), "{path}: {}", p.detail);
        assert!(ask(&app, &[path], "start").is_ok(), "{path}");
    }
}

#[test]
fn an_unknown_aggregate_is_named_with_what_the_server_streams() {
    let app = app("unknown");
    for paths in [vec!["Nope/*"], vec!["Nope"], vec!["Doc/*", "Nope/*"]] {
        let p = ask(&app, &paths, "start").unwrap_err();
        assert_eq!(p.status, 422, "{}", p.detail);
        // Secret is not listed: the caller's profile has no watch grant on it.
        assert_eq!(p.detail, "no aggregate \"Nope\" (this server streams: Doc/..., MEMORY)");
    }
}

#[test]
fn a_position_newer_than_the_newest_version_is_refused_naming_the_newest() {
    let app = app("ahead");
    write(&app, "d1");
    let (_, newest) = ask(&app, &["Doc/*"], "now").unwrap();
    // The newest position itself is where a caught-up reader stands.
    assert_eq!(ask(&app, &["Doc/*"], &newest).unwrap(), (0, newest.clone()));
    let v: u64 = newest.strip_prefix("agg_").unwrap().parse().unwrap();
    for from in [format!("agg_{}", v + 1), format!("agg_{}_0", v + 1), "agg_18000000000000000000_0".to_string()] {
        let p = ask(&app, &["Doc/*"], &from).unwrap_err();
        assert_eq!((p.status, p.kind), (400, "invalid-request"), "{from}: {}", p.detail);
        let j = p.json();
        assert_eq!(j["reason"], "position-ahead", "{j}");
        assert_eq!(j["position"], from.as_str(), "{j}");
        assert_eq!(j["newest_position"], newest.as_str(), "{j}");
        assert!(p.detail.contains(&newest), "{}", p.detail);
    }
    // A version written later is reached by the same position: nothing was skipped.
    write(&app, "d2");
    assert_eq!(ask(&app, &["Doc/*"], &newest).unwrap().0, 1);
}

#[test]
fn a_memory_position_newer_than_the_newest_version_is_refused() {
    let app = app("memory");
    let (_, newest) = ask(&app, &["MEMORY"], "now").unwrap();
    assert_eq!(ask(&app, &["MEMORY"], &newest).unwrap().0, 0);
    let v: u64 = newest.strip_prefix("mem_").unwrap().parse().unwrap();
    let p = ask(&app, &["MEMORY"], &format!("mem_{}", v + 1)).unwrap_err();
    assert_eq!((p.status, p.kind), (400, "invalid-request"), "{}", p.detail);
    assert_eq!(p.json()["reason"], "position-ahead");
    assert_eq!(p.json()["newest_position"], newest.as_str());
}

/// A position of the other stream is told what the memory stream takes, once (OliviaDB/oliviadb#1007).
#[test]
fn an_aggregate_position_on_the_memory_stream_says_what_the_memory_stream_takes() {
    let app = app("wrongkind");
    for from in ["agg_999999999999999999", "garbage"] {
        let p = ask(&app, &["MEMORY"], from).unwrap_err();
        assert_eq!((p.status, p.kind), (422, "invalid-request"), "{from}: {}", p.detail);
        assert!(p.detail.contains("mem_"), "{from}: {}", p.detail);
        assert!(p.detail.contains(from), "{from}: {}", p.detail);
        assert_eq!(p.detail.matches("invalid").count(), 1, "{from}: {}", p.detail);
    }
}
