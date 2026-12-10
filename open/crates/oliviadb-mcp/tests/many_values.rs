// SPDX-License-Identifier: Apache-2.0
//! Attributes with several values (issue 69). Reference behaviour (the issue's): Datomic declares
//! cardinality per attribute (`:db.cardinality/many`, docs.datomic.com/schema/schema-reference.html,
//! "Attribute Cardinality"): asserting a datom for a many attribute adds a value and leaves the
//! others, retracting removes that one value, reading gives the set; Wikidata and RDF properties
//! are multi-valued the same way. Each value has its own validity (valid time), as every claim.

#![allow(dead_code)]

use oliviadb_mcp::{Profile, Server};
use oliviadb_memory::{Config, Memory};
use serde_json::{Value, json};
use std::sync::Arc;

#[allow(dead_code)]
const V: &str = "2026-07-28";

fn meta() -> Value {
    json!({"io.modelcontextprotocol/protocolVersion": V, "io.modelcontextprotocol/clientInfo": {"name": "t", "version": "1"}, "io.modelcontextprotocol/clientCapabilities": {}})
}

fn rpc(srv: &Server, method: &str, mut params: Value) -> Value {
    params["_meta"] = meta();
    let r = srv.handle(&json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}));
    r.into_iter().last().expect("a response")
}

/// The result object of a tool call (panics on a protocol error).
fn call(srv: &Server, name: &str, args: Value) -> Value {
    let r = rpc(srv, "tools/call", json!({"name": name, "arguments": args}));
    r.get("result").cloned().unwrap_or_else(|| panic!("{name}: {r}"))
}

fn text(r: &Value) -> String {
    r["content"][0]["text"].as_str().unwrap_or_default().to_string()
}

struct Env {
    mem: Arc<Memory>,
    dir: std::path::PathBuf,
    clock: Arc<oliviadb_core::clock::ManualClock>,
}

fn env(name: &str) -> Env {
    let dir = std::env::temp_dir().join(format!("oliviadb-mcp-issues-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let clock = Arc::new(oliviadb_core::clock::ManualClock::new(1_800_000_000_000));
    let mut cfg = Config::new(&dir, oliviadb_testkit::key("master-issues"));
    cfg.clock = clock.clone();
    let mem = Arc::new(Memory::open(cfg).unwrap());
    Env { mem, dir, clock }
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn agent(e: &Env, principal: &str, teams: &[&str]) -> Server {
    Server::new(e.mem.clone(), "acme", principal, teams.iter().map(|t| t.to_string()).collect(), vec![Profile::Read, Profile::Memory, Profile::Admin])
}

fn facts(srv: &Server, attr: &str) -> Vec<Value> {
    let r = call(srv, "memory_browse", json!({"path": format!("ENTITY=eve/ATTR={attr}")}));
    r["structuredContent"]["facts"].as_array().cloned().unwrap_or_else(|| panic!("{r}"))
}

fn values(srv: &Server, attr: &str) -> Vec<String> {
    let mut v: Vec<String> = facts(srv, attr).iter().map(|f| f["value"].as_str().unwrap().to_string()).collect();
    v.sort();
    v
}

fn assert_val(srv: &Server, attr: &str, value: &str) -> Value {
    call(srv, "memory_assert", json!({"entity": "eve", "attr": attr, "value": value, "evidence": "test"}))
}

#[test]
fn one_is_the_default_and_a_new_value_supersedes() {
    let e = env("many-default");
    let s = agent(&e, "a", &[]);
    assert_val(&s, "language", "French");
    e.clock.advance(1000);
    assert_val(&s, "language", "German");
    assert_eq!(values(&s, "language"), ["German"]);
    let r = call(&s, "memory_attribute", json!({"attr": "language"}));
    assert_eq!(r["structuredContent"]["cardinality"], json!("one"));
}

#[test]
fn many_values_are_added_and_each_is_retracted_alone() {
    let e = env("many-set");
    let s = agent(&e, "a", &[]);
    let r = call(&s, "memory_attribute", json!({"attr": "Language", "cardinality": "many"}));
    assert_eq!(r["structuredContent"], json!({"attr": "language", "cardinality": "many"}));
    for v in ["French", "German", "Spanish"] {
        e.clock.advance(1000);
        let r = assert_val(&s, "language", v);
        assert_eq!(r["structuredContent"]["decision"].as_object().unwrap().keys().next().unwrap(), "New", "{v}: {r}");
    }
    assert_eq!(values(&s, "language"), ["French", "German", "Spanish"]);
    // The same value again reinforces it: the set does not grow.
    e.clock.advance(1000);
    let r = assert_val(&s, "language", "german");
    assert!(r["structuredContent"]["decision"].get("Reinforce").is_some(), "{r}");
    assert_eq!(values(&s, "language").len(), 3);
    // Each value has its own validity: the first is valid from its own time.
    let f = facts(&s, "language");
    let mut from: Vec<u64> = f.iter().map(|x| x["valid_from"].as_u64().unwrap()).collect();
    from.sort();
    from.dedup();
    assert_eq!(from.len(), 3, "{f:?}");
    // Retract one value: the others stay.
    let german = f.iter().find(|x| x["value"] == "German").unwrap()["id"].clone();
    call(&s, "memory_retract", json!({"fact_id": german, "reason": "not spoken"}));
    assert_eq!(values(&s, "language"), ["French", "Spanish"]);
    // The removed value can be added again (a fresh claim).
    e.clock.advance(1000);
    let r = assert_val(&s, "language", "German");
    assert!(r["structuredContent"]["decision"].get("New").is_some(), "{r}");
    assert_eq!(values(&s, "language"), ["French", "German", "Spanish"]);
}

#[test]
fn recall_shows_the_set_on_one_line() {
    let e = env("many-recall");
    let s = agent(&e, "a", &[]);
    call(&s, "memory_attribute", json!({"attr": "language", "cardinality": "many"}));
    for v in ["French", "German"] {
        e.clock.advance(1000);
        assert_val(&s, "language", v);
    }
    let r = call(&s, "memory_recall", json!({"query": "which language does eve speak", "budget": 400}));
    let items = r["structuredContent"]["items"].as_array().unwrap();
    let it = items.iter().find(|i| i["text"].as_str().unwrap().contains("several values")).unwrap_or_else(|| panic!("{r}"));
    let t = it["text"].as_str().unwrap();
    assert!(t.contains("French") && t.contains("German") && t.contains("eve language (several values)"), "{t}");
    assert_eq!(it["facts"].as_array().unwrap().len(), 2, "{it}");
}

#[test]
fn scopes_each_have_their_own_set_and_a_private_set_does_not_hide_the_tenant_one() {
    let e = env("many-scopes");
    let a = agent(&e, "a", &[]);
    let b = agent(&e, "b", &[]);
    call(&a, "memory_attribute", json!({"attr": "tag", "cardinality": "many"}));
    call(&a, "memory_assert", json!({"entity": "eve", "attr": "tag", "value": "vip", "evidence": "t", "visibility": "tenant"}));
    e.clock.advance(1000);
    call(&b, "memory_assert", json!({"entity": "eve", "attr": "tag", "value": "late", "evidence": "t"}));
    assert_eq!(values(&a, "tag"), ["vip"], "a does not see b's private value");
    assert_eq!(values(&b, "tag"), ["late", "vip"], "b sees its own and the tenant's");
}

#[test]
fn declaring_one_again_is_refused_and_remembered_facts_follow_the_declaration() {
    let e = env("many-decl");
    let s = agent(&e, "a", &[]);
    call(&s, "memory_attribute", json!({"attr": "tag", "cardinality": "many"}));
    let r = rpc(&s, "tools/call", json!({"name": "memory_attribute", "arguments": {"attr": "tag", "cardinality": "one"}}));
    assert_eq!(r["result"]["isError"], json!(true), "{r}");
    assert!(text(&r["result"]).contains("stays many"), "{r}");
    let r = call(
        &s,
        "memory_remember",
        json!({"step_id": "s1", "thread": "t", "text": "Eve is tagged vip and also tagged early.", "entities": ["eve"],
               "facts": [{"entity": "eve", "attr": "tag", "value": "vip"}, {"entity": "eve", "attr": "tag", "value": "early"}]}),
    );
    assert!(r["structuredContent"]["decisions"].to_string().contains("New"), "{r}");
    assert_eq!(values(&s, "tag"), ["early", "vip"]);
}

#[test]
fn declaring_many_needs_the_admin_profile() {
    let e = env("many-admin");
    let plain = Server::new(e.mem.clone(), "acme", "a", vec![], vec![Profile::Read, Profile::Memory]);
    let r = rpc(&plain, "tools/call", json!({"name": "memory_attribute", "arguments": {"attr": "tag", "cardinality": "many"}}));
    assert_eq!(r["result"]["isError"], json!(true), "{r}");
    assert!(text(&r["result"]).contains("admin profile"), "{r}");
    // Nothing changed for the tenant, and reading the declaration stays open.
    let r = call(&plain, "memory_attribute", json!({"attr": "tag"}));
    assert_eq!(r["structuredContent"]["cardinality"], json!("one"), "{r}");
    // An administrator declares it.
    let admin = agent(&e, "root", &[]);
    let r = call(&admin, "memory_attribute", json!({"attr": "tag", "cardinality": "many"}));
    assert_eq!(r["structuredContent"]["cardinality"], json!("many"), "{r}");
}
