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

/// Issue 284: the items' tokens and `overhead_tokens` (the header, the notice, the prefix) add up
/// to the pack's `tokens`.
#[test]
fn pack_tokens_are_items_plus_overhead() {
    let e = env("pack284");
    let s = agent(&e, "claude", &[]);
    six_facts(&s);
    let r = call(&s, "memory_recall", json!({"query": "eval-probe", "budget": 400}));
    let sc = &r["structuredContent"];
    let items: u64 = sc["items"].as_array().unwrap().iter().map(|i| i["tokens"].as_u64().unwrap()).sum();
    let overhead = sc["overhead_tokens"].as_u64().expect("overhead_tokens is reported");
    assert!(overhead > 0, "{sc}");
    assert_eq!(items + overhead, sc["tokens"].as_u64().unwrap(), "{sc}");
}

/// Issue 259: a `limit` outside the list's range is refused (it was clamped, so `limit: 0` was
/// answered like 1).
#[test]
fn memory_lists_refuse_a_limit_outside_their_range() {
    let e = env("limit259");
    let s = agent(&e, "claude", &[]);
    for bad in [0, 201] {
        let r = call(&s, "memory_list_facts", json!({"limit": bad}));
        assert_eq!(r["isError"], json!(true), "limit {bad}: {r}");
        assert!(text(&r).contains("limit: 1 to 200"), "{r}");
    }
    assert_ne!(call(&s, "memory_list_facts", json!({"limit": 200}))["isError"], json!(true));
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

/// Wire contract (spec `state_delete_request`, `oliviadb-api.openapi.json`: "with prefix=true every
/// document under the namespace path"): 0.6.1 clients send `prefix: true` next to a namespace list.
/// The list check of issue 688 must not refuse that flag; a list as `prefix` of a delete is still wrong.
#[test]
fn state_delete_accepts_the_prefix_flag_of_the_061_clients() {
    let e = env("del061");
    let s = agent(&e, "claude", &[]);
    call(&s, "state_put", json!({"namespace": ["chat", "a"], "key": "m1", "value": 1}));
    call(&s, "state_put", json!({"namespace": ["chat", "b"], "key": "m2", "value": 2}));
    let r = rpc(&s, "tools/call", json!({"name": "state_delete", "arguments": {"namespace": ["chat"], "prefix": ["chat"]}}));
    assert_eq!(r["result"]["isError"], json!(true), "{r}");
    let d = call(&s, "state_delete", json!({"namespace": ["chat"], "prefix": true}));
    assert_eq!(d["structuredContent"]["deleted"], json!(2), "{d}");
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

/// Issue 80: a confirmation round trip (`input_required`) does not exist before 2026-07-28. A
/// client of an earlier revision gets a tool error that names the revision for a tool that needs
/// one, and for the erasure of a data subject a result it can read: `confirmation_required` with
/// a `request_state` and where to confirm (no erasure, no elicitation), then the same call with
/// `request_state` and `confirm: true` erases once another admin confirmed, and only once.
#[test]
fn earlier_revisions_confirm_an_erasure_through_arguments() {
    let e = env("earlier80-erase");
    let s = Server::new(e.mem.clone(), "acme", "root", vec![], vec![Profile::Read, Profile::Memory, Profile::Admin]);
    s.set_confirm_base("https://example.test/v1/admin/confirmations/");
    for version in ["2025-06-18", "2025-11-25"] {
        let who = format!("Eve{}", &version[3..4]);
        call(&s, "memory_assert", json!({"entity": who, "attr": "location", "value": "Lyon", "evidence": "x"}));
        let call = |id: u64, args: Value| {
            s.handle_legacy(
                &json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": "memory_erase_subject", "arguments": args}}),
                version,
            )
        };
        let r = call(3, json!({"entity": who}));
        let res = &r[0]["result"];
        assert_eq!(res["isError"], json!(false), "{}", r[0]);
        assert_eq!(res["structuredContent"]["status"], json!("confirmation_required"), "{}", r[0]);
        assert!(res.get("requestState").is_none() && res.get("resultType").is_none(), "{}", r[0]);
        let state = res["structuredContent"]["request_state"].as_str().unwrap().to_string();
        let url = res["structuredContent"]["confirm_with"].as_str().unwrap().to_string();
        let with = |confirm: Option<bool>| {
            let mut a = json!({"entity": who, "request_state": state});
            if let Some(c) = confirm {
                a["confirm"] = json!(c);
            }
            a
        };
        let no = call(4, with(None));
        assert_eq!(no[0]["result"]["isError"], json!(true), "request_state without confirm: true: {}", no[0]);
        let no = call(5, with(Some(true)));
        assert_eq!(no[0]["result"]["isError"], json!(true), "not confirmed by another admin yet: {}", no[0]);
        s.approve(url.rsplit('/').next().unwrap());
        let done = call(6, with(Some(true)));
        assert_eq!(done[0]["result"]["structuredContent"]["key_destroyed"], json!(true), "{}", done[0]);
        let again = call(7, with(Some(true)));
        assert_eq!(again[0]["result"]["isError"], json!(true), "a confirmation is single use: {}", again[0]);
    }
    // The tool offers the arguments.
    let t = s.handle_legacy(&json!({"jsonrpc": "2.0", "id": 9, "method": "tools/list", "params": {}}), "2025-06-18");
    let erase = t[0]["result"]["tools"].as_array().unwrap().iter().find(|t| t["name"] == "memory_erase_subject").unwrap().clone();
    assert!(erase["inputSchema"]["properties"].get("request_state").is_some() && erase["inputSchema"]["properties"].get("confirm").is_some());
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

/// Task claims of a swarm (`swarm_claim`, `swarm_heartbeat`, `swarm_release`): one holder of a
/// lease per task; a claim of a held task answers `claimed: false` with the holder; a heartbeat
/// or release is only the holder's, at the epoch it was given; a task whose lease ended or was
/// released is claimable and the epoch grows by one, so a late worker of the old epoch is refused.
/// The history is one entry per epoch, visible to the whole tenant. The expected values are those
/// of this protocol's description in the tools' text and docs/agent-memory.md.
#[test]
fn swarm_claims_give_one_holder_per_lease_and_a_history_per_epoch() {
    let e = env("swarm-claims");
    let (ann, bob) = (agent(&e, "ann", &["T"]), agent(&e, "bob", &["T"]));
    let a = call(&ann, "swarm_claim", json!({"task": "t1", "lease_ms": 60_000}));
    assert_eq!((a["structuredContent"]["claimed"].clone(), a["structuredContent"]["epoch"].clone()), (json!(true), json!(1)), "{a}");
    let held = call(&bob, "swarm_claim", json!({"task": "t1"}));
    let h = &held["structuredContent"];
    assert_eq!((&h["claimed"], &h["owner"], &h["epoch"]), (&json!(false), &json!("ann"), &json!(1)), "{held}");
    assert_ne!(held["isError"], json!(true), "a held task is an answer, not an error");
    let stolen = call(&bob, "swarm_heartbeat", json!({"task": "t1", "epoch": 1}));
    assert_eq!(stolen["isError"], json!(true), "{stolen}");
    let stolen = call(&bob, "swarm_release", json!({"task": "t1", "epoch": 1}));
    assert_eq!(stolen["isError"], json!(true), "{stolen}");
    let hb = call(&ann, "swarm_heartbeat", json!({"task": "t1", "epoch": 1, "lease_ms": 120_000}));
    assert!(hb["structuredContent"]["lease_until_ms"].as_u64().unwrap() > a["structuredContent"]["lease_until_ms"].as_u64().unwrap(), "{hb}");
    let again = call(&ann, "swarm_claim", json!({"task": "t1"}));
    assert_eq!((&again["structuredContent"]["renewed"], &again["structuredContent"]["epoch"]), (&json!(true), &json!(1)), "the holder's claim renews: {again}");
    let rel = call(&ann, "swarm_release", json!({"task": "t1", "epoch": 1}));
    assert_eq!(rel["structuredContent"]["released"], json!(true), "{rel}");
    let b = call(&bob, "swarm_claim", json!({"task": "t1"}));
    assert_eq!((&b["structuredContent"]["claimed"], &b["structuredContent"]["epoch"]), (&json!(true), &json!(2)), "{b}");
    let late = call(&ann, "swarm_heartbeat", json!({"task": "t1", "epoch": 1}));
    assert_eq!(late["isError"], json!(true), "the old epoch is refused: {late}");
    // A lease that ended: anyone claims, the epoch grows.
    let a2 = call(&ann, "swarm_claim", json!({"task": "t2", "lease_ms": 1}));
    assert_eq!(a2["structuredContent"]["epoch"], json!(1));
    std::thread::sleep(std::time::Duration::from_millis(30));
    let b2 = call(&bob, "swarm_claim", json!({"task": "t2"}));
    assert_eq!((&b2["structuredContent"]["claimed"], &b2["structuredContent"]["epoch"]), (&json!(true), &json!(2)), "{b2}");
    assert_eq!(call(&ann, "swarm_heartbeat", json!({"task": "t2", "epoch": 1}))["isError"], json!(true));
    // The history: epoch 1 claimed and released by ann, epoch 2 claimed by bob; the tenant reads it.
    let log = call(&bob, "state_list", json!({"namespace": ["swarm", "claims", "t1", "log"]}));
    let keys: Vec<&str> = log["structuredContent"]["items"].as_array().unwrap().iter().map(|i| i["key"].as_str().unwrap()).collect();
    assert_eq!(keys, ["00000001", "00000001.end", "00000002"], "{log}");
    let cur = call(&ann, "state_get", json!({"namespace": ["swarm", "claims"], "key": "t1"}));
    assert_eq!(cur["structuredContent"]["value"]["owner"], json!("bob"), "{cur}");
}

/// The namespace `swarm/claims` is written only by the swarm operations: a state write by any
/// member of the scope (which would keep the epoch and change the owner) is refused, and a
/// private item can neither be created there to shadow the shared claim nor change what a
/// state read shows. The expected behaviour is the one docs/agent-memory.md states for claims
/// ("changed only by a transaction that read it first", the epoch fences old work).
#[test]
fn the_claims_namespace_is_written_only_by_the_swarm_operations() {
    let e = env("swarm-claims-reserved");
    let (ann, bob, solo, solo2) = (agent(&e, "ann", &["T"]), agent(&e, "bob", &["T"]), agent(&e, "solo", &[]), agent(&e, "solo2", &[]));
    let ns = json!(["swarm", "claims"]);
    call(&ann, "swarm_claim", json!({"task": "build"}));
    call(&solo, "swarm_claim", json!({"task": "tk", "visibility": "tenant"}));
    let forged = json!({"owner": "solo2", "epoch": 1, "lease_until_ms": 9_999_999_999_999u64});
    for (who, tool, args) in [
        (&solo2, "state_put", json!({"namespace": ns, "key": "tk", "visibility": "tenant", "expected_version": 1, "value": forged})),
        (&solo2, "state_put", json!({"namespace": ns, "key": "tk", "value": forged})),
        (&bob, "state_put", json!({"namespace": ns, "key": "build", "value": forged})),
        (&bob, "state_update", json!({"namespace": ns, "key": "build", "ops": [{"op": "set", "path": "/owner", "value": "bob"}]})),
        (&bob, "state_update", json!({"namespace": ns, "key": "build", "visibility": "tenant", "ops": [{"op": "set", "path": "/owner", "value": "bob"}]})),
        (&bob, "state_append", json!({"namespace": ["swarm", "claims", "build", "log"], "value": {"x": 1}})),
        (&solo2, "state_delete", json!({"namespace": ns, "key": "tk"})),
        (&solo2, "state_delete", json!({"namespace": ["swarm"], "prefix": true, "tenant": true})),
    ] {
        let r = call(who, tool, args.clone());
        assert_eq!(r["isError"], json!(true), "{tool} {args}: {r}");
    }
    // The claims are what the swarm operations made.
    let h = call(&solo, "swarm_heartbeat", json!({"task": "tk", "epoch": 1, "visibility": "tenant"}));
    assert_ne!(h["isError"], json!(true), "the holder still extends its lease: {h}");
    assert_eq!(call(&solo2, "swarm_claim", json!({"task": "tk", "visibility": "tenant"}))["structuredContent"]["owner"], json!("solo"));
    let seen = call(&bob, "state_get", json!({"namespace": ns, "key": "build"}));
    assert_eq!((&seen["structuredContent"]["value"]["owner"], &seen["structuredContent"]["visibility"]), (&json!("ann"), &json!("team")), "{seen}");
    let list = call(&bob, "state_list", json!({"namespace": ns}));
    let owners: Vec<&Value> = list["structuredContent"]["items"].as_array().unwrap().iter().map(|i| &i["value"]["owner"]).collect();
    assert_eq!(owners, [&json!("ann"), &json!("solo")], "{list}");
}

#[test]
fn swarm_claims_are_visible_to_the_team_and_to_the_tenant_only_when_asked() {
    let e = env("swarm-claims-teams");
    let (ann, bob, eve, solo) = (agent(&e, "ann", &["T"]), agent(&e, "bob", &["T"]), agent(&e, "eve", &["U"]), agent(&e, "solo", &[]));
    // Ann claims for her team (the default): a teammate sees the holder, an outsider does not.
    let a = call(&ann, "swarm_claim", json!({"task": "build"}));
    assert_eq!((&a["structuredContent"]["claimed"], &a["structuredContent"]["scope"]), (&json!(true), &json!("team T")), "{a}");
    let seen = call(&bob, "state_get", json!({"namespace": ["swarm", "claims"], "key": "build"}));
    assert_eq!((&seen["structuredContent"]["value"]["owner"], &seen["structuredContent"]["visibility"]), (&json!("ann"), &json!("team")), "{seen}");
    assert_eq!(call(&bob, "swarm_claim", json!({"task": "build"}))["structuredContent"]["owner"], json!("ann"));
    assert_eq!(call(&eve, "state_get", json!({"namespace": ["swarm", "claims"], "key": "build"}))["isError"], json!(true), "an outsider reads nothing");
    let list = call(&eve, "state_list", json!({"namespace": ["swarm", "claims"]}));
    assert_eq!(list["structuredContent"]["items"], json!([]), "{list}");
    let hits = call(&eve, "state_search", json!({"namespace_prefix": ["swarm"]}));
    assert_eq!(hits["structuredContent"]["items"], json!([]), "{hits}");
    let ns = call(&eve, "state_namespaces", json!({"prefix": ["swarm"]}));
    assert_eq!(ns["structuredContent"]["namespaces"], json!([]), "{ns}");
    let ns = call(&bob, "state_namespaces", json!({"prefix": ["swarm"]}));
    assert_eq!(ns["structuredContent"]["namespaces"], json!([["swarm", "claims"], ["swarm", "claims", "build", "log"]]), "{ns}");
    // The outsider cannot claim into the team's scope, and her own team's claim of the same name is another claim.
    let no = call(&eve, "swarm_claim", json!({"task": "build", "team": "T"}));
    assert_eq!(no["isError"], json!(true), "{no}");
    let mine = call(&eve, "swarm_claim", json!({"task": "build"}));
    assert_eq!((&mine["structuredContent"]["claimed"], &mine["structuredContent"]["scope"]), (&json!(true), &json!("team U")), "{mine}");
    assert_eq!(call(&eve, "swarm_heartbeat", json!({"task": "build", "epoch": 1, "team": "T"}))["isError"], json!(true));
    // A teammate takes the team's claim over once it is released.
    assert_eq!(call(&ann, "swarm_release", json!({"task": "build", "epoch": 1}))["structuredContent"]["released"], json!(true));
    assert_eq!(call(&bob, "swarm_claim", json!({"task": "build"}))["structuredContent"]["epoch"], json!(2));
    // Tenant-wide only when asked: everyone sees it, and it is not the team's claim of the name.
    let t = call(&ann, "swarm_claim", json!({"task": "deploy", "visibility": "tenant"}));
    assert_eq!((&t["structuredContent"]["claimed"], &t["structuredContent"]["scope"]), (&json!(true), &json!("tenant")), "{t}");
    let seen = call(&eve, "state_get", json!({"namespace": ["swarm", "claims"], "key": "deploy"}));
    assert_eq!((&seen["structuredContent"]["value"]["owner"], &seen["structuredContent"]["visibility"]), (&json!("ann"), &json!("tenant")), "{seen}");
    assert_eq!(call(&eve, "swarm_claim", json!({"task": "deploy", "visibility": "tenant"}))["structuredContent"]["claimed"], json!(false));
    assert_eq!(
        call(&bob, "swarm_claim", json!({"task": "deploy"}))["structuredContent"]["claimed"],
        json!(true),
        "the team's claim of that name is another claim"
    );
    // Without a team the default is refused with a way out; several teams need a name.
    let none = call(&solo, "swarm_claim", json!({"task": "x"}));
    assert_eq!(none["isError"], json!(true), "{none}");
    assert_eq!(call(&solo, "swarm_claim", json!({"task": "x", "visibility": "tenant"}))["structuredContent"]["claimed"], json!(true));
    let two = agent(&e, "dan", &["T", "U"]);
    assert_eq!(call(&two, "swarm_claim", json!({"task": "y"}))["isError"], json!(true));
    assert_eq!(call(&two, "swarm_claim", json!({"task": "y", "team": "U"}))["structuredContent"]["scope"], json!("team U"));
}

/// Issue 161: a subject the store does not hold is refused at the first step of the erasure,
/// not after a second administrator has confirmed; one that only has agent state about it
/// (a Mem0 memory of that `user_id`) is accepted, and the answer says what was not reached.
#[test]
fn erasure_checks_the_subject_at_the_first_step() {
    let e = env("erase-first-step");
    let admin = Server::new(e.mem.clone(), "acme", "root", vec![], vec![Profile::Read, Profile::Memory, Profile::Admin]);
    admin.set_confirm_base("https://example.test/v1/admin/confirmations/");
    let r = rpc(&admin, "tools/call", json!({"name": "memory_erase_subject", "arguments": {"entity": "Nobody Atall"}}));
    assert_eq!(r["result"]["isError"], json!(true), "{r}");
    assert!(r["result"]["content"][0]["text"].as_str().unwrap().contains("not found"), "{r}");
    assert!(r["result"].get("requestState").is_none(), "{r}");
    e.mem
        .state
        .put(
            "acme",
            "planner",
            &["mem0".to_string(), "memories".to_string()],
            "m1",
            json!({"memory": "likes tea", "user_id": "Zed Quill"}),
            &oliviadb_memory::state::Put::default(),
        )
        .unwrap();
    let r = rpc(&admin, "tools/call", json!({"name": "memory_erase_subject", "arguments": {"entity": "Zed Quill"}}));
    assert!(r["result"]["requestState"].is_string(), "{r}");
}

/// Issue 98: a hit's own `kind` is accepted back by the filter; retracting an episode twice is
/// answered alike; the ids in the text of `memory_remember` are strings; discovery lists
/// the revisions the server serves.
#[test]
fn mcp_consistency_items() {
    let e = env("issue98");
    let s = Server::new(e.mem.clone(), "acme", "root", vec![], vec![Profile::Read, Profile::Memory]);
    let r = call(
        &s,
        "memory_remember",
        json!({"step_id": "s1", "thread": "t", "text": "The port of widget is 3000.", "entities": ["widget"], "facts": [{"entity": "widget", "attr": "port", "value": "3000"}]}),
    );
    // Ids above 2^53 are strings in the text as in structuredContent.
    assert!(!text(&r).contains("{\"New\":1") && text(&r).contains("\"New\":\""), "{}", text(&r));
    for kind in ["episode", "episodes", "fact", "facts", "any"] {
        let r = call(&s, "memory_search", json!({"query": "port widget", "kind": kind}));
        assert!(r["isError"] != json!(true), "{kind}: {}", text(&r));
    }
    let ep = r["structuredContent"]["episode"].clone();
    let a = call(&s, "memory_episode_retract", json!({"episode_id": ep, "reason": "test"}));
    assert!(a["isError"] != json!(true), "{}", text(&a));
    let b = call(&s, "memory_episode_retract", json!({"episode_id": ep, "reason": "test"}));
    assert!(b["isError"] != json!(true), "the second retract answers like the first: {}", text(&b));
    let d = rpc(&s, "server/discover", json!({}));
    let v = d["result"]["supportedVersions"].as_array().unwrap();
    assert!(v.contains(&json!("2026-07-28")) && v.contains(&json!("2025-06-18")) && v.contains(&json!("2025-11-25")), "{d}");
}

/// Refs OliviaDB/oliviadb#430: `state_get_many` reads several keys of one namespace in one call,
/// one entry per requested key in the order asked (the document, or null where the key is
/// missing, expired or not the caller's to see), as `state_get` reads each of them.
#[test]
fn state_get_many_answers_one_entry_per_key_in_order() {
    let e = env("getmany430");
    let (ann, bob) = (agent(&e, "ann", &[]), agent(&e, "bob", &[]));
    let ns = json!(["many"]);
    call(&ann, "state_put", json!({"namespace": ns, "key": "a", "value": {"n": 1}}));
    call(&ann, "state_put", json!({"namespace": ns, "key": "b", "value": {"n": 2}}));
    call(&ann, "state_put", json!({"namespace": ns, "key": "short", "value": {"n": 3}, "ttl_ms": 1000}));
    call(&ann, "state_put", json!({"namespace": ns, "key": "shared", "value": {"n": 4}, "visibility": "tenant"}));
    e.clock.advance(5000);
    let r = call(&ann, "state_get_many", json!({"namespace": ns, "keys": ["b", "nope", "a", "a", "short", "shared"]}));
    assert_ne!(r["isError"], json!(true), "{r}");
    let items = r["structuredContent"]["items"].as_array().expect("items");
    assert_eq!(items.len(), 6, "{r}");
    let n = |i: usize| items[i]["value"]["n"].clone();
    assert_eq!((n(0), n(2), n(3), n(5)), (json!(2), json!(1), json!(1), json!(4)), "{r}");
    assert_eq!(items[0]["key"], json!("b"));
    assert!(items[1].is_null() && items[4].is_null(), "a missing and an expired key answer null: {r}");
    // Each entry is what state_get gives.
    let one = call(&ann, "state_get", json!({"namespace": ns, "key": "a"}));
    assert_eq!(items[2], one["structuredContent"]);
    // Another principal sees only what is the tenant's: ann's private documents are null.
    let r = call(&bob, "state_get_many", json!({"namespace": ns, "keys": ["a", "shared"]}));
    let items = r["structuredContent"]["items"].as_array().unwrap();
    assert!(items[0].is_null() && items[1]["value"]["n"] == json!(4), "{r}");
    // The text form is the structured content.
    let t: Value = serde_json::from_str(&text(&r)).unwrap();
    assert_eq!(t, r["structuredContent"]);
    // Bounds: 1 to 100 keys, strings only.
    for keys in [json!([]), json!((0..101).map(|i| format!("k{i}")).collect::<Vec<_>>()), json!(["a", 1])] {
        let r = call(&ann, "state_get_many", json!({"namespace": ns, "keys": keys}));
        assert_eq!(r["isError"], json!(true), "{keys}: {r}");
    }
    let r = call(&ann, "state_get_many", json!({"namespace": ns, "keys": (0..100).map(|i| format!("k{i}")).collect::<Vec<_>>()}));
    assert_ne!(r["isError"], json!(true), "100 keys are allowed: {r}");
}

/// Refs OliviaDB/oliviadb#429: `state_search` with `lexical` ranks by BM25 and says so in `score_scale`.
#[test]
fn state_search_lexical_names_its_score_scale() {
    let e = env("lexical429");
    let s = agent(&e, "ann", &[]);
    let ns = json!(["lex"]);
    call(&s, "state_put", json!({"namespace": ns, "key": "a", "value": {"text": "peanut allergy"}}));
    call(&s, "state_put", json!({"namespace": ns, "key": "b", "value": {"text": "invoices in EUR"}}));
    let r = call(&s, "state_search", json!({"namespace_prefix": ns, "query": "peanut allergy", "lexical": true, "only_matches": true}));
    assert_ne!(r["isError"], json!(true), "{r}");
    let c = &r["structuredContent"];
    assert_eq!(c["score_scale"], json!("bm25"), "{r}");
    assert_eq!(c["items"].as_array().unwrap().len(), 1, "{r}");
    assert_eq!(c["items"][0]["key"], json!("a"));
    let r = call(&s, "state_search", json!({"namespace_prefix": ns, "query": "peanut", "lexical": true, "semantic": true}));
    assert_eq!(r["isError"], json!(true), "{r}");
}

/// Refs OliviaDB/oliviadb#930: stdio `oliviadb-mcp` (no HTTP confirmation route) does not offer
/// `memory_erase_subject`, refuses calling it without ever returning `oliviadb.invalid`, and
/// refuses `--scopes memory_audit` with exit 2 naming `oliviadb-server`.
#[test]
fn stdio_omits_erase_and_refuses_memory_audit() {
    let e = env("stdio-930");
    let admin = Server::new(e.mem.clone(), "acme", "root", vec![], vec![Profile::Read, Profile::Memory, Profile::Admin]);
    let list = rpc(&admin, "tools/list", json!({}));
    let names: Vec<&str> = list["result"]["tools"].as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
    assert_eq!(names.len(), 34, "read,write,admin on stdio omits memory_erase_subject: {names:?}");
    assert!(!names.contains(&"memory_erase_subject"), "stdio must not list memory_erase_subject");
    let res = rpc(&admin, "tools/call", json!({"name": "memory_erase_subject", "arguments": {"entity": "Ann Lee"}}));
    assert!(res["error"].is_object() || res["result"]["isError"] == json!(true), "{res}");
    assert!(!res.to_string().contains("oliviadb.invalid"), "oliviadb.invalid must never reach a user: {res}");

    let bin = env!("CARGO_BIN_EXE_oliviadb-mcp");
    let out = std::process::Command::new(bin)
        .args(["--dir", e.dir.to_str().unwrap(), "--tenant", "acme", "--principal", "agent", "--scopes", "memory_audit"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("memory_audit") && stderr.contains("oliviadb-server"), "{stderr}");
}

/// A time to live above the maximum (spec server-limits.md 14) is refused by the tools, with
/// nothing written: added to the clock it wrapped and the document was expired at once.
#[test]
fn a_time_to_live_above_the_maximum_is_refused_by_the_state_tools() {
    let e = env("ttl-max");
    let s = agent(&e, "agent", &[]);
    for (tool, args) in [
        ("state_put", json!({"namespace": ["t"], "key": "k", "value": 1, "ttl_ms": u64::MAX})),
        ("state_append", json!({"namespace": ["t"], "value": 1, "ttl_ms": 3_153_600_000_001u64})),
        ("state_put", json!({"namespace": ["t"], "items": [{"key": "a", "value": 1}, {"key": "b", "value": 1, "ttl_ms": u64::MAX}]})),
    ] {
        let r = call(&s, tool, args.clone());
        assert_eq!(r["isError"], json!(true), "{tool} {args}: {r}");
        assert!(r.to_string().contains("at most 3153600000000"), "{r}");
    }
    let r = call(&s, "state_list", json!({"namespace": ["t"]}));
    assert_eq!(r["structuredContent"]["items"], json!([]), "{r}");
}
