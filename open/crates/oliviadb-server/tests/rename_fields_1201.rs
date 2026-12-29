// SPDX-License-Identifier: Apache-2.0
//! spec/schema.md 4.22, "Field numbers" (OliviaDB/oliviadb#1201): a renamed field keeps its number
//! and its data. A record written before the change follows the deployed layout: it reads and
//! behaves as one written after it.
mod common;
use common::T;
use oliviadb_memory::{Config, Memory};
use oliviadb_server::sql::{NativeProvider, SqlUser};
use oliviadb_sql::data::Provider;
use oliviadb_sql::exec::{Limits, Session};
use oliviadb_sql::wire::Verifier;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;

/// The schema with `FIELDS` of Customer, `NAME` the indexed field and `RULES` of the profile.
fn schema(fields: &str, name: &str, rules: &str) -> String {
    format!(
        r#"schema s version 1
aggregate Customer {{
  key id: string(8)
{fields}
}}
index by_name on Customer({name}) unique
profile app for service "svc" {{
  get Customer/{{id}}
  list Customer limit 10
  insert Customer
  update Customer/{{id}}
  lookup by_name -> Customer
{rules}
}}
"#
    )
}

fn v1() -> String {
    schema("  1 name: string(40)\n  2 city: string(20)", "name", "")
}

const RENAMED: &str = "  1 fullName: string(40) renamed from name\n  2 city: string(20)";

fn v2(rules: &str) -> String {
    schema(RENAMED, "fullName", rules)
}

fn settle(t: &T) {
    let n = t.app.native.as_ref().unwrap();
    for _ in 0..20 {
        if n.maintain().unwrap().index_ops == 0 {
            return;
        }
    }
    panic!("maintenance does not come to rest");
}

/// `C1`, "Ada", written under the first schema; the server then started with `next`.
fn stored_then(d: &Path, next: &str) -> T {
    let t = T::open(d, &v1(), "master-9");
    t.ok("POST", "/v1/aggregates/Customer/C1", json!({"fields": {"name": "Ada", "city": "Riga"}}));
    settle(&t);
    drop(t);
    let t = T::open(d, next, "master-9");
    settle(&t);
    t
}

fn get(t: &T, path: &str) -> Value {
    t.ok("GET", path, Value::Null)
}

fn found(t: &T, value: &str) -> Vec<String> {
    let v = get(t, &format!("/v1/lookup/by_name?key={value}"));
    v["results"].as_array().unwrap().iter().map(|r| r["record"].as_str().unwrap().to_string()).collect()
}

#[test]
fn an_old_record_is_answered_under_the_new_name_with_the_layout_that_says_so() {
    let d = tempfile::tempdir().unwrap();
    let t = stored_then(d.path(), &v2(""));
    t.ok("POST", "/v1/aggregates/Customer/C2", json!({"fields": {"fullName": "Bob", "city": "Oslo"}}));
    let (old, new) = (get(&t, "/v1/aggregates/Customer/C1"), get(&t, "/v1/aggregates/Customer/C2"));
    assert_eq!(old["fields"], json!({"fullName": "Ada", "city": "Riga"}));
    assert_eq!(old["layout"], new["layout"]);
    let list = get(&t, "/v1/aggregates/Customer?limit=10");
    assert_eq!(list["nodes"][0]["fields"], json!({"fullName": "Ada", "city": "Riga"}));
}

#[test]
fn an_old_record_is_changed_and_found_through_the_index_on_the_new_name() {
    let d = tempfile::tempdir().unwrap();
    let t = stored_then(d.path(), &v2(""));
    assert_eq!(found(&t, "Ada"), ["Customer/C1"]);
    let e = t.run("POST", "/v1/aggregates/Customer/C2", json!({"fields": {"fullName": "Ada", "city": "Oslo"}})).unwrap_err();
    assert_eq!(e.status, 409, "the index holds the old record: {}", e.detail);
    t.txn(json!([{"op": "update", "path": "Customer/C1", "fields": {"city": "Paris"}}])).unwrap();
    assert_eq!(get(&t, "/v1/aggregates/Customer/C1")["fields"], json!({"fullName": "Ada", "city": "Paris"}));
    assert_eq!(found(&t, "Ada"), ["Customer/C1"]);
}

#[test]
fn old_records_follow_the_deployed_layout_2() {
    let d = tempfile::tempdir().unwrap();
    let t = stored_then(d.path(), &v2("  mask Customer.fullName redact"));
    for answer in [get(&t, "/v1/aggregates/Customer/C1"), get(&t, "/v1/aggregates/Customer?limit=10")] {
        assert!(!answer.to_string().contains("Ada"), "{answer}");
    }
}

#[test]
fn old_records_follow_the_deployed_layout_3() {
    let d = tempfile::tempdir().unwrap();
    let t = stored_then(d.path(), &v2("  except Customer.fullName"));
    for answer in [get(&t, "/v1/aggregates/Customer/C1"), get(&t, "/v1/aggregates/Customer?limit=10")] {
        assert!(!answer.to_string().contains("Ada"), "{answer}");
    }
}

#[test]
fn old_records_follow_the_deployed_layout_4() {
    let d = tempfile::tempdir().unwrap();
    let t = stored_then(d.path(), &v2("  rows Customer where fullName = \"Ada\""));
    assert_eq!(get(&t, "/v1/aggregates/Customer/C1")["fields"]["fullName"], "Ada");
}

#[test]
fn a_field_renamed_twice_and_another_added_under_the_first_name() {
    let d = tempfile::tempdir().unwrap();
    drop(stored_then(d.path(), &v2("")));
    let v3 = schema("  1 legalName: string(40) renamed from fullName renamed from name\n  2 city: string(20)\n  3 name: string(10) optional", "legalName", "");
    let t = T::open(d.path(), &v3, "master-9");
    settle(&t);
    assert_eq!(get(&t, "/v1/aggregates/Customer/C1")["fields"], json!({"legalName": "Ada", "city": "Riga", "name": null}));
    assert_eq!(found(&t, "Ada"), ["Customer/C1"]);
}

const HISTORY: &str = "  watch Customer/*";

fn changes(t: &T) -> Vec<Value> {
    t.app.native.as_ref().unwrap().changes(&t.app, &t.caller, &["Customer/*".to_string()], "start", 100).unwrap().0
}

#[test]
fn history_keeps_the_written_names_under_the_layout_that_has_them() {
    let d = tempfile::tempdir().unwrap();
    let t = stored_then(d.path(), &v2(HISTORY));
    let c = &changes(&t)[0];
    assert_eq!(c["after"], json!({"name": "Ada", "city": "Riga"}), "{c}");
    let written = get(&t, &format!("/v1/layouts/{}", c["layout"].as_str().unwrap()));
    assert_eq!(written["fields"][0]["name"], "name", "{written}");
}

#[test]
fn old_records_follow_the_deployed_layout_in_history() {
    let d = tempfile::tempdir().unwrap();
    let t = stored_then(d.path(), &v2(&format!("{HISTORY}\n  mask Customer.fullName redact\n  consistency strong, as_of allowed")));
    let all = json!(changes(&t));
    assert!(!all.to_string().contains("Ada"), "{all}");
    let version = get(&t, "/v1/aggregates/Customer/C1")["version"].clone();
    let version = version.as_str().map_or_else(|| version.to_string(), str::to_string);
    let old = get(&t, &format!("/v1/aggregates/Customer/C1?as_of={version}"));
    assert!(!old.to_string().contains("Ada"), "{old}");
}

#[test]
fn a_field_taken_out_of_the_schema_is_not_answered_for_an_old_record() {
    let d = tempfile::tempdir().unwrap();
    let t = stored_then(d.path(), &schema("  1 name: string(40)\n  removed city", "name", HISTORY));
    assert_eq!(get(&t, "/v1/aggregates/Customer/C1")["fields"], json!({"name": "Ada"}));
    assert_eq!(changes(&t)[0]["after"], json!({"name": "Ada"}));
    t.txn(json!([{"op": "update", "path": "Customer/C1", "fields": {"name": "Bea"}}])).unwrap();
    assert_eq!(get(&t, "/v1/aggregates/Customer/C1")["fields"], json!({"name": "Bea"}));
}

#[test]
fn an_old_record_is_replaced_and_selected_by_the_new_name() {
    let d = tempfile::tempdir().unwrap();
    let t = stored_then(d.path(), &v2(""));
    let w = get(&t, r#"/v1/aggregates/Customer?limit=10&where={"fullName":"Ada"}"#);
    assert_eq!(w["nodes"].as_array().unwrap().len(), 1, "{w}");
    let version = get(&t, "/v1/aggregates/Customer/C1")["version"].clone();
    t.txn(json!([{"op": "unchanged", "path": "Customer/C1", "since": version}, {"op": "put", "path": "Customer/C1", "fields": {"fullName": "Bea", "city": "Riga"}}]))
        .unwrap();
    assert_eq!(found(&t, "Bea"), ["Customer/C1"]);
    assert!(found(&t, "Ada").is_empty());
}

/// What SQL answers over the server's native aggregates, as the caller of the other tests.
fn sql(t: T, q: &str) -> Vec<Vec<Option<String>>> {
    let user = SqlUser {
        verifier: Verifier::from_password("change-me", b"0123456789abcdef", 4096),
        tenant: "t".into(),
        principal: "svc".into(),
        attrs: Default::default(),
        limits: Limits { scan_rows: None, timeout_ms: Some(10_000) },
        profile: true,
    };
    let p = NativeProvider { app: Arc::new(t.app), users: [("u".to_string(), user)].into_iter().collect() };
    let (limits, (tables, data)) = (p.user("u").unwrap().1, p.open("u", [0; 32], None).unwrap());
    let mut session = Session::with_data(tables, data, limits);
    session.can_profile = p.can_profile("u");
    oliviadb_sql::server::text_rows(&session.query(q).unwrap_or_else(|e| panic!("{q}: {e}")))
}

#[test]
fn sql_reads_an_old_record_by_the_new_name() {
    let d = tempfile::tempdir().unwrap();
    let t = stored_then(d.path(), &v2(""));
    let rows = sql(t, "select * from customer");
    assert!(format!("{rows:?}").contains("Some(\"Ada\")"), "{rows:?}");
}

#[test]
fn old_records_follow_the_deployed_layout_over_sql() {
    let d = tempfile::tempdir().unwrap();
    let t = stored_then(d.path(), &v2("  mask Customer.fullName redact"));
    let rows = sql(t, "select * from customer");
    assert!(!format!("{rows:?}").contains("Ada"), "{rows:?}");
}

#[test]
fn a_listing_index_over_the_renamed_field_lists_an_old_record() {
    let d = tempfile::tempdir().unwrap();
    let listed = "  listing index include (name)";
    let t = T::open(d.path(), &schema(&format!("  1 name: string(40)\n  2 city: string(20)\n{listed}"), "name", ""), "master-9");
    t.ok("POST", "/v1/aggregates/Customer/C1", json!({"fields": {"name": "Ada", "city": "Riga"}}));
    settle(&t);
    drop(t);
    let t = T::open(d.path(), &schema(&format!("{RENAMED}\n  listing index include (fullName)"), "fullName", ""), "master-9");
    for _ in 0..3 {
        settle(&t);
        let v = get(&t, "/v1/aggregates/Customer?limit=10");
        assert_eq!(v["nodes"][0]["fields"]["fullName"], "Ada", "{v}");
    }
}

#[test]
fn only_what_needs_the_index_waits_while_it_is_built() {
    let d = tempfile::tempdir().unwrap();
    let t = T::open(d.path(), &v1(), "master-9");
    t.ok("POST", "/v1/aggregates/Customer/C1", json!({"fields": {"name": "Ada", "city": "Riga"}}));
    settle(&t);
    drop(t);
    // No maintenance pass yet.
    let t = T::open(d.path(), &v2(""), "master-9");
    for e in [
        t.run("GET", "/v1/lookup/by_name?key=Ada", Value::Null).unwrap_err(),
        t.run("POST", "/v1/aggregates/Customer/C2", json!({"fields": {"fullName": "Bob", "city": "Oslo"}})).unwrap_err(),
    ] {
        assert_eq!((e.status, e.kind, e.retryable), (503, "index-building", true), "{}", e.detail);
        let p = e.json();
        assert_eq!(p["index"], "by_name", "{p}");
        // How far the build is counts the records of every tenant: not for a caller of one.
        assert!(p.get("examined").is_none(), "{p}");
    }
    assert_eq!(get(&t, "/v1/aggregates/Customer/C1")["fields"]["fullName"], "Ada");
    t.txn(json!([{"op": "update", "path": "Customer/C1", "fields": {"city": "Paris"}}])).unwrap();
    settle(&t);
    assert_eq!(found(&t, "Ada"), ["Customer/C1"]);
}

/// A standby opens the store before the old records reach it: what it found then is found again
/// when it takes over.
#[test]
fn a_node_that_takes_over_looks_at_what_it_holds_by_then() {
    let d = tempfile::tempdir().unwrap();
    let mem = Arc::new(Memory::open(Config::new(d.path(), oliviadb_testkit::key("master-9"))).unwrap());
    let next = T::serve(mem.clone(), &v2("")).unwrap();
    let first = T::serve(mem.clone(), &v1()).unwrap();
    first.ok("POST", "/v1/aggregates/Customer/C1", json!({"fields": {"name": "Ada", "city": "Riga"}}));
    settle(&first);
    drop(first);
    next.app.native.as_ref().unwrap().serve_as_primary().unwrap();
    settle(&next);
    assert_eq!(found(&next, "Ada"), ["Customer/C1"]);
}
