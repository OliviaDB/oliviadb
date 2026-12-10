// SPDX-License-Identifier: Apache-2.0
//! Behaviour of the MCP memory and state tools reported in OliviaDB issues 54-82. Where a rule
//! comes from an external text it is named at the test: MCP specification revision 2026-07-28
//! (https://modelcontextprotocol.io/specification/2026-07-28), "Server / Tools",
//! "Structured Content": a tool that returns structured content also returns the same content
//! serialised as text.

use oliviadb_mcp::{Profile, Server};
use oliviadb_memory::{Config, Memory};
use serde_json::{Value, json};
use std::sync::Arc;

pub const V: &str = "2026-07-28";

pub fn meta() -> Value {
    json!({"io.modelcontextprotocol/protocolVersion": V, "io.modelcontextprotocol/clientInfo": {"name": "t", "version": "1"}, "io.modelcontextprotocol/clientCapabilities": {}})
}

pub fn rpc(srv: &Server, method: &str, mut params: Value) -> Value {
    params["_meta"] = meta();
    let r = srv.handle(&json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}));
    r.into_iter().last().expect("a response")
}

/// The result object of a tool call (panics on a protocol error).
pub fn call(srv: &Server, name: &str, args: Value) -> Value {
    let r = rpc(srv, "tools/call", json!({"name": name, "arguments": args}));
    r.get("result").cloned().unwrap_or_else(|| panic!("{name}: {r}"))
}

pub fn text(r: &Value) -> String {
    r["content"][0]["text"].as_str().unwrap_or_default().to_string()
}

pub struct Env {
    pub mem: Arc<Memory>,
    pub dir: std::path::PathBuf,
    pub clock: Arc<oliviadb_core::clock::ManualClock>,
}

pub fn env(name: &str) -> Env {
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

pub fn agent(e: &Env, principal: &str, teams: &[&str]) -> Server {
    Server::new(e.mem.clone(), "acme", principal, teams.iter().map(|t| t.to_string()).collect(), vec![Profile::Read, Profile::Memory])
}

/// Every JSON number above 2^53 in `v`.
pub fn big_numbers(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Number(n) if n.as_u64().is_some_and(|x| x > (1 << 53)) => out.push(n.to_string()),
        Value::Array(a) => a.iter().for_each(|x| big_numbers(x, out)),
        Value::Object(o) => o.values().for_each(|x| big_numbers(x, out)),
        _ => {}
    }
}

fn six_facts(s: &Server) {
    for (a, v) in [("port", "6060"), ("owner", "team falcon"), ("timeout", "30 seconds"), ("colour", "blue"), ("region", "eu-1"), ("tier", "gold")] {
        call(s, "memory_assert", json!({"entity": "eval-probe", "attr": a, "value": v, "evidence": "issue repro"}));
    }
}

/// Issue 54: the structured result of memory_recall is complete (each item has its text and
/// facts), as the text form is.
#[test]
fn recall_structured_content_carries_the_text() {
    let e = env("recall54");
    let s = agent(&e, "claude", &[]);
    six_facts(&s);
    let r = call(&s, "memory_recall", json!({"query": "eval-probe", "budget": 400}));
    let items = r["structuredContent"]["items"].as_array().unwrap();
    assert!(!items.is_empty());
    let t = text(&r);
    for it in items {
        let it_text = it["text"].as_str().expect("an item carries its text");
        assert!(t.contains(it_text), "{it_text} not in {t}");
        let facts = it["facts"].as_array().expect("a claim or digest names its facts");
        for f in facts {
            assert!(f["entity"].is_string() && f["attr"].is_string() && f["value"].is_string() && f["id"].is_string(), "{f}");
        }
    }
}

/// Issue 55: expanding a digest returns every fact it stands for, with their ids.
#[test]
fn expand_of_a_digest_returns_all_its_facts() {
    let e = env("expand55");
    let s = agent(&e, "claude", &[]);
    six_facts(&s);
    let r = call(&s, "memory_recall", json!({"query": "eval-probe", "budget": 400}));
    let digest = r["structuredContent"]["items"].as_array().unwrap().iter().find(|i| i["kind"] == "digest").expect("six facts form a digest").clone();
    let x = call(&s, "memory_expand", json!({"pack": r["structuredContent"]["pack"], "ref": digest["ref"]}));
    let facts = x["structuredContent"]["facts"].as_array().expect("facts of the digest");
    assert_eq!(facts.len(), 6, "{x}");
    let t = text(&x);
    for v in ["6060", "team falcon", "30 seconds", "blue", "eu-1", "gold"] {
        assert!(t.contains(v), "{v} missing from {t}");
    }
    assert!(facts.iter().all(|f| f["id"].is_string()));
}

/// Issue 56: 64-bit ids are strings in the text form too (a client that reads JSON numbers as
/// doubles would round them).
#[test]
fn ids_above_2_pow_53_are_strings_in_text_and_structured_content() {
    let e = env("ids56");
    let s = agent(&e, "claude", &[]);
    let a = call(&s, "memory_assert", json!({"entity": "eval-probe", "attr": "port", "value": "6060", "evidence": "x"}));
    let p = call(&s, "memory_browse", json!({"path": "ENTITY=eval-probe/ATTR=port?history=true"}));
    let id = p["structuredContent"]["facts"][0]["id"].as_str().expect("id is a string").to_string();
    assert!(id.parse::<u64>().unwrap() > (1 << 53), "the test needs a large id");
    for r in [&a, &p] {
        let mut big = vec![];
        if let Ok(j) = serde_json::from_str::<Value>(&text(r)) {
            big_numbers(&j, &mut big);
        }
        big_numbers(&r["structuredContent"], &mut big);
        assert!(big.is_empty(), "numbers above 2^53 in {r}: {big:?}");
    }
    assert!(text(&p).contains(&format!("\"id\":\"{id}\"")), "{}", text(&p));
    assert!(text(&a).contains(&a["structuredContent"]["wts"].as_str().unwrap().to_string()));
    let _ = rpc(&s, "tools/list", json!({}));
}

/// Issue 54, state tools: the text form is the structured content.
#[test]
fn state_tools_text_equals_structured_content() {
    let e = env("state54");
    let s = agent(&e, "claude", &[]);
    call(&s, "state_put", json!({"namespace": ["n", "a"], "key": "k", "value": {"x": "hello world"}}));
    for (tool, args) in [
        ("state_list", json!({"namespace": ["n", "a"]})),
        ("state_namespaces", json!({"prefix": ["n"]})),
        ("state_search", json!({"namespace_prefix": ["n"], "query": "hello"})),
    ] {
        let r = call(&s, tool, args);
        let t: Value = serde_json::from_str(&text(&r)).unwrap();
        assert_eq!(t, r["structuredContent"], "{tool}");
    }
}

/// Issue 58: the stdio transport serves subscriptions/listen and says so; and an unknown method
/// is "Method not found" before `_meta` is looked at (issue 57, spec streamable-http: -32601).
#[test]
fn stdio_advertises_subscriptions_and_unknown_methods_are_not_found() {
    let e = env("disc58");
    let s = agent(&e, "claude", &[]);
    let d = rpc(&s, "server/discover", json!({}));
    assert_eq!(d["result"]["capabilities"]["resources"]["subscribe"], json!(true));
    let r = s.handle(&json!({"jsonrpc": "2.0", "id": 7, "method": "initialize", "params": {}}));
    assert_eq!(r[0]["error"]["code"], json!(-32601), "{}", r[0]);
    let r = s.handle(&json!({"jsonrpc": "2.0", "id": 8, "method": "no/such", "params": {}}));
    assert_eq!(r[0]["error"]["code"], json!(-32601));
}

/// Issue 63: a rejected fact says which half of the verification rule failed (the value or the
/// entity appears in the episode text, docs/agent-memory.md "Limits and what is not built").
#[test]
fn remember_rejection_names_the_missing_entity_or_value() {
    let e = env("verify63");
    let s = agent(&e, "claude", &[]);
    let r = call(
        &s,
        "memory_remember",
        json!({"step_id": "v1", "thread": "t", "text": "The eval-widget service runs on port 9090.",
               "facts": [{"entity": "eval-other", "attr": "port", "value": "9090"}, {"entity": "eval-widget", "attr": "port", "value": "7070"}]}),
    );
    let d = r["structuredContent"]["decisions"].to_string();
    assert!(d.contains("entity \\\"eval-other\\\" is neither mentioned in the episode text nor listed in entities"), "{d}");
    assert!(d.contains("value \\\"7070\\\" not found in the episode text"), "{d}");
    assert!(!d.contains("eval-other.port: value"), "the value is in the text: {d}");
}

/// Issue 66: single-precision trust is shown as the number it prints as.
#[test]
fn trust_is_not_a_widened_float() {
    let e = env("trust66");
    let s = agent(&e, "claude", &[]);
    call(&s, "memory_assert", json!({"entity": "eval-probe", "attr": "port", "value": "6060", "evidence": "x"}));
    let p = call(&s, "memory_browse", json!({"path": "ENTITY=eval-probe/ATTR=port?history=true"}));
    assert_eq!(p["structuredContent"]["facts"][0]["trust"].as_f64(), Some(0.6));
    assert!(text(&p).contains("\"trust\":0.6,"), "{}", text(&p));
    let r = call(&s, "memory_recall", json!({"query": "eval-probe port"}));
    for it in r["structuredContent"]["items"].as_array().unwrap() {
        let sc = it["score"].as_f64().unwrap();
        assert_eq!(format!("{}", sc as f32).parse::<f64>().unwrap(), sc, "score {sc} is a widened float");
    }
}

/// Issue 75: `create_parents: false` makes `inc` and `set` on a missing parent fail (as an
/// operation on a missing parent does in JSON Patch, RFC 6902 section 4.1); the default
/// creates the objects, as documented.
#[test]
fn state_update_can_refuse_to_create_parents() {
    let e = env("parents75");
    let s = agent(&e, "claude", &[]);
    let ns = json!(["eval-issue", "s"]);
    call(&s, "state_put", json!({"namespace": ns, "key": "k1", "value": {"a": 1}}));
    let r = rpc(
        &s,
        "tools/call",
        json!({"name": "state_update", "arguments": {"namespace": ns, "key": "k1", "create_parents": false, "ops": [{"op": "inc", "path": "/missing/deep", "by": 1}]}}),
    );
    assert_eq!(r["result"]["isError"], json!(true), "{r}");
    assert!(text(&r["result"]).contains("parent /missing does not exist"), "{r}");
    let g = call(&s, "state_get", json!({"namespace": ns, "key": "k1"}));
    assert_eq!(g["structuredContent"]["value"], json!({"a": 1}), "a refused update changes nothing");
    // An existing parent is fine with the last step new; the default creates the branch.
    let ok = call(
        &s,
        "state_update",
        json!({"namespace": ns, "key": "k1", "create_parents": false, "ops": [{"op": "inc", "path": "/a", "by": 2}, {"op": "set", "path": "/b", "value": 1}]}),
    );
    assert_eq!(ok["structuredContent"]["value"], json!({"a": 3, "b": 1}));
    let d = call(&s, "state_update", json!({"namespace": ns, "key": "k1", "ops": [{"op": "inc", "path": "/missing/deep", "by": 1}]}));
    assert_eq!(d["structuredContent"]["value"]["missing"]["deep"], json!(1));
}

/// Issue 76: an expired document is not counted as deleted by a prefix delete; the answer says
/// how many expired ones were removed with them.
#[test]
fn state_delete_prefix_counts_visible_documents_only() {
    let e = env("ttl76");
    let s = agent(&e, "claude", &[]);
    call(&s, "state_put", json!({"namespace": ["eval-issue", "s"], "key": "k1", "value": {"a": 1}}));
    call(&s, "state_put", json!({"namespace": ["eval-issue", "t"], "key": "short", "value": {"x": 1}, "ttl_ms": 2000}));
    call(&s, "state_put", json!({"namespace": ["eval-issue", "t"], "key": "long", "value": {"x": 2}}));
    e.clock.advance(3000);
    let r = rpc(&s, "tools/call", json!({"name": "state_get", "arguments": {"namespace": ["eval-issue", "t"], "key": "short"}}));
    assert_eq!(r["result"]["isError"], json!(true), "the expired document is not found");
    let d = call(&s, "state_delete", json!({"namespace": ["eval-issue"], "prefix": true}));
    assert_eq!(d["structuredContent"]["deleted"], json!(2), "{d}");
    assert_eq!(d["structuredContent"]["expired_removed"], json!(1), "{d}");
    // A single delete of an expired document is "not found" too.
    call(&s, "state_put", json!({"namespace": ["x"], "key": "e", "value": 1, "ttl_ms": 10}));
    e.clock.advance(1000);
    let d = call(&s, "state_delete", json!({"namespace": ["x"], "key": "e"}));
    assert_eq!(d["structuredContent"]["deleted"], json!(0), "{d}");
}

fn undocumented(v: &Value, path: &str, out: &mut Vec<String>) {
    if let Some(props) = v.get("properties").and_then(|p| p.as_object()) {
        for (k, p) in props {
            if p.get("description").is_none() {
                out.push(format!("{path}.{k}"));
            }
            if let Some(items) = p.get("items") {
                undocumented(items, &format!("{path}.{k}[]"), out);
            }
        }
    }
}

/// Issue 78: every parameter of every memory and state tool has a description (the agent reads
/// the tool list as the only documentation).
#[test]
fn every_tool_parameter_is_described() {
    let mut missing = vec![];
    for (_, t) in Server::tool_catalogue() {
        let name = t["name"].as_str().unwrap();
        undocumented(&t["inputSchema"], name, &mut missing);
    }
    assert!(missing.is_empty(), "parameters without a description: {missing:?}");
    let e = env("desc78");
    let s = agent(&e, "claude", &[]);
    let list = rpc(&s, "tools/list", json!({}));
    let recall = list["result"]["tools"].as_array().unwrap().iter().find(|t| t["name"] == "memory_recall").unwrap().clone();
    assert!(recall["outputSchema"]["properties"]["prefix_hash"]["description"].as_str().unwrap().contains("empty text"));
    let remember = list["result"]["tools"].as_array().unwrap().iter().find(|t| t["name"] == "memory_remember").unwrap();
    assert!(remember["description"].as_str().unwrap().contains("case-insensitive substring"), "the verification rule is in the tool description");
}

/// Scoped timelines through MCP (private against tenant; the team scope is tested in
/// oliviadb-memory/tests/scoped_timelines.rs): a private write leaves the tenant value current
/// for the others and the writer's answer names no other scope's fact; recall and path show the
/// most specific visible value; `alternatives` keeps the others, and an outsider sees none of
/// the private ones.
#[test]
fn private_write_does_not_supersede_the_tenant_value() {
    let e = env("scope");
    let (ann, bob, eve) = (agent(&e, "ann", &["T"]), agent(&e, "bob", &["T"]), agent(&e, "eve", &["U"]));
    let t = call(&ann, "memory_assert", json!({"entity": "widget", "attr": "port", "value": "1000", "evidence": "x", "visibility": "tenant"}));
    let tenant_id = t["structuredContent"]["decision"]["New"].as_str().unwrap().to_string();
    let p = call(&ann, "memory_assert", json!({"entity": "widget", "attr": "port", "value": "3000", "evidence": "x"}));
    assert!(p["structuredContent"]["decision"]["New"].is_string(), "a private write does not supersede: {p}");
    assert!(!p.to_string().contains(&tenant_id), "the answer names no fact of another scope: {p}");
    let facts = |s: &Server, q: &str| -> Vec<String> {
        let r = call(s, "memory_browse", json!({"path": format!("ENTITY=widget/ATTR=port{q}")}));
        r["structuredContent"]["facts"].as_array().unwrap().iter().map(|f| f["value"].as_str().unwrap().to_string()).collect()
    };
    assert_eq!(facts(&ann, ""), vec!["3000"]);
    assert_eq!(facts(&bob, ""), vec!["1000"], "the tenant value is still current for others");
    assert_eq!(facts(&eve, "?alternatives=true"), vec!["1000"]);
    let mut alt = facts(&ann, "?alternatives=true");
    alt.sort();
    assert_eq!(alt, vec!["1000", "3000"]);
    let alt = call(&ann, "memory_browse", json!({"path": "ENTITY=widget?alternatives=true"}));
    let scopes: Vec<&str> = alt["structuredContent"]["facts"].as_array().unwrap().iter().map(|f| f["scope"].as_str().unwrap()).collect();
    assert!(scopes.contains(&"private") && scopes.contains(&"tenant"), "{scopes:?}");
    let r = call(&ann, "memory_recall", json!({"query": "widget port"}));
    assert!(text(&r).contains("3000") && !text(&r).contains("1000"), "{}", text(&r));
    let r = call(&ann, "memory_recall", json!({"query": "widget port", "alternatives": true}));
    assert!(text(&r).contains("3000") && text(&r).contains("1000"), "{}", text(&r));
    let r = call(&eve, "memory_recall", json!({"query": "widget port", "alternatives": true}));
    assert!(text(&r).contains("1000") && !text(&r).contains("3000"), "{}", text(&r));
}

/// Issue 80, stdio: a client of revision 2025-06-18 or 2025-11-25 sends `initialize`, then its
/// requests without `_meta` (modelcontextprotocol.io/specification/<revision>/basic/lifecycle:
/// the same version is answered when supported; the result has protocolVersion, capabilities,
/// serverInfo). Its results have no resultType (2026-07-28 only).
#[test]
fn stdio_serves_clients_of_earlier_revisions() {
    for version in ["2025-06-18", "2025-11-25"] {
        let e = env(&format!("earlier80-{version}"));
        let s = agent(&e, "claude", &[]);
        let lines = [
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": version, "capabilities": {}, "clientInfo": {"name": "c", "version": "1"}}}),
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
        ]
        .map(|m| m.to_string())
        .join("\n");
        let mut out = Vec::new();
        s.serve(std::io::Cursor::new(lines), &mut out).unwrap();
        let rs: Vec<Value> = String::from_utf8(out).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(rs.len(), 2, "a notification gets no answer: {rs:?}");
        assert_eq!(rs[0]["result"]["protocolVersion"], json!(version));
        assert_eq!(rs[0]["result"]["serverInfo"]["name"], json!("oliviadb-mcp"));
        assert!(rs[1]["result"]["tools"].as_array().unwrap().iter().any(|t| t["name"] == "memory_recall"), "{}", rs[1]);
        assert!(rs[1]["result"].get("resultType").is_none() && rs[1]["result"].get("ttlMs").is_none(), "{}", rs[1]);
    }
}

/// Issue 80: a confirmation round trip (`input_required`) does not exist before 2026-07-28; a client of
/// an earlier revision gets a tool error that names the revision, never a result it cannot read.
#[test]
fn earlier_revisions_get_an_error_for_a_round_trip_tool() {
    let e = env("earlier80-erase");
    let s = Server::new(e.mem.clone(), "acme", "root", vec![], vec![Profile::Read, Profile::Memory, Profile::Admin]);
    let r = s.handle_legacy(
        &json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "memory_erase_subject", "arguments": {"entity": "Eve"}}}),
        "2025-06-18",
    );
    assert_eq!(r[0]["result"]["isError"], json!(true), "{}", r[0]);
    assert!(r[0]["result"]["content"][0]["text"].as_str().unwrap().contains("2026-07-28"), "{}", r[0]);
    assert!(r[0]["result"].get("requestState").is_none());
}

/// Scoped timelines through MCP with team visibility (the memory crate's `scoped_timelines.rs`
/// tests the engine): a team value is seen by the members of that team only; a private write of
/// a member does not supersede it for the team, and a team write of another member does not
/// supersede the writer's private value; `alternatives` names every visible scope and an
/// outsider sees none of the team's values; a write for a team the caller is not in is refused,
/// never kept as private.
#[test]
fn team_scope_has_its_own_timeline() {
    let e = env("team-scope");
    let (ann, bob, eve) = (agent(&e, "ann", &["T"]), agent(&e, "bob", &["T"]), agent(&e, "eve", &["U"]));
    let w = call(&ann, "memory_assert", json!({"entity": "widget", "attr": "port", "value": "1000", "evidence": "x", "visibility": "team:T"}));
    assert!(w["structuredContent"]["decision"]["New"].is_string(), "{w}");
    let p = call(&ann, "memory_assert", json!({"entity": "widget", "attr": "port", "value": "3000", "evidence": "x"}));
    assert!(p["structuredContent"]["decision"]["New"].is_string(), "a private write does not supersede the team value: {p}");
    let b = call(&bob, "memory_assert", json!({"entity": "widget", "attr": "port", "value": "2000", "evidence": "x", "visibility": "team:T"}));
    assert!(b["structuredContent"]["decision"].to_string().contains("Supersede"), "a team write supersedes within the team: {b}");
    let facts = |s: &Server, q: &str| -> Vec<(String, String)> {
        let r = call(s, "memory_browse", json!({"path": format!("ENTITY=widget/ATTR=port{q}")}));
        let mut v: Vec<(String, String)> = r["structuredContent"]["facts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| (f["scope"].as_str().unwrap_or("").to_string(), f["value"].as_str().unwrap().to_string()))
            .collect();
        v.sort();
        v
    };
    let vals = |v: Vec<(String, String)>| v.into_iter().map(|x| x.1).collect::<Vec<_>>();
    assert_eq!(vals(facts(&ann, "")), vec!["3000"], "the most specific visible value");
    assert_eq!(vals(facts(&bob, "")), vec!["2000"]);
    assert_eq!(vals(facts(&eve, "?alternatives=true")), Vec::<String>::new(), "an outsider sees nothing of the team");
    let mut alt = vals(facts(&ann, "?alternatives=true"));
    alt.sort();
    assert_eq!(alt, vec!["2000", "3000"], "the superseded team value is no longer current");
    let r = call(&bob, "memory_recall", json!({"query": "widget port", "alternatives": true}));
    assert!(text(&r).contains("2000") && !text(&r).contains("3000"), "{}", text(&r));
    let r = call(&eve, "memory_recall", json!({"query": "widget port", "alternatives": true}));
    assert!(!text(&r).contains("2000") && !text(&r).contains("3000"), "{}", text(&r));
    let bad = call(&eve, "memory_assert", json!({"entity": "widget", "attr": "port", "value": "9", "evidence": "x", "visibility": "team:T"}));
    assert_eq!(bad["isError"], json!(true), "a team the caller is not in is refused: {bad}");
    assert!(facts(&ann, "").iter().all(|f| f.1 != "9"));
}
