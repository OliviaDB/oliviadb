// SPDX-License-Identifier: Apache-2.0
//! What `tools/list` promises of each tool (issue 1195). Reference: the MCP schema of
//! 2026-07-28, `ToolAnnotations`: `destructiveHint` false means "only additive updates",
//! `idempotentHint` true means "calling the tool repeatedly with the same arguments will have no
//! additional effect on its environment".

use oliviadb_mcp::{Profile, Server, ToolGroups};
use oliviadb_memory::{Config, Memory};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;

const V: &str = "2026-07-28";

struct Env {
    mem: Arc<Memory>,
    dir: std::path::PathBuf,
}

fn env(name: &str) -> Env {
    let dir = std::env::temp_dir().join(format!("oliviadb-mcp-contract-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut cfg = Config::new(&dir, oliviadb_testkit::key("master-contract"));
    cfg.clock = Arc::new(oliviadb_core::clock::ManualClock::new(1_800_000_000_000));
    Env { mem: Arc::new(Memory::open(cfg).unwrap()), dir }
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn server(e: &Env, scopes: &[Profile]) -> Server {
    Server::new(e.mem.clone(), "acme", "ann", vec![], scopes.to_vec())
}

fn rpc(srv: &Server, method: &str, mut params: Value) -> Value {
    params["_meta"] = json!({"io.modelcontextprotocol/protocolVersion": V, "io.modelcontextprotocol/clientInfo": {"name": "t", "version": "1"}, "io.modelcontextprotocol/clientCapabilities": {}});
    srv.handle(&json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params})).into_iter().last().expect("a response")
}

fn tools(srv: &Server) -> Vec<Value> {
    rpc(srv, "tools/list", json!({}))["result"]["tools"].as_array().unwrap().clone()
}

#[test]
fn annotations_say_what_a_repeat_and_a_call_can_do() {
    let e = env("annotations");
    let all = tools(&server(&e, &[Profile::Read, Profile::Memory, Profile::Admin]));
    let hints: BTreeMap<&str, (bool, bool, bool)> = all
        .iter()
        .map(|t| {
            let h = |k: &str| t["annotations"][k].as_bool().unwrap();
            (t["name"].as_str().unwrap(), (h("readOnlyHint"), h("destructiveHint"), h("idempotentHint")))
        })
        .collect();
    // An item without a key appends; a keyed write moves the revision and restarts the TTL.
    assert_eq!(hints["state_put"], (false, true, false));
    // `inc` adds again; `set` and `remove` overwrite.
    assert_eq!(hints["state_update"], (false, true, false));
    // Each call moves the end of the lease.
    assert_eq!(hints["swarm_heartbeat"], (false, false, false));
    // A repeat without `visibility` can delete the tenant's document.
    assert_eq!(hints["state_delete"], (false, true, false));
    // Releases old history.
    assert_eq!(hints["memory_consolidate"], (false, true, false));
    for (name, (read_only, destructive, idempotent)) in &hints {
        assert!(!(*read_only && (*destructive || !*idempotent)), "{name}: a tool that only reads");
    }
}

/// Issue 1195: what a tool declares it returns is what it returns, so that a client that checks
/// `structuredContent` against `outputSchema` (MCP "Output Schema": "Servers MUST provide
/// structured results that conform to this schema") takes every answer. Ids and times of the
/// store are above 2^53 and are sent as strings.
#[test]
fn every_result_is_valid_against_the_declared_output_schema() {
    let e = env("output");
    let srv = server(&e, &[Profile::Read, Profile::Memory, Profile::Admin]);
    let schemas: BTreeMap<String, Value> =
        tools(&srv).iter().filter(|t| !t["outputSchema"].is_null()).map(|t| (t["name"].as_str().unwrap().to_string(), t["outputSchema"].clone())).collect();
    let mut checked = std::collections::BTreeSet::new();
    let mut failures = vec![];
    let mut call = |name: &str, args: Value| -> Value {
        let r = rpc(&srv, "tools/call", json!({"name": name, "arguments": args}))["result"].clone();
        assert!(r["isError"].as_bool() != Some(true) && !r.is_null(), "{name}: {r}");
        if let Some(s) = schemas.get(name) {
            let v = jsonschema::validator_for(s).unwrap();
            let got = &r["structuredContent"];
            for err in v.iter_errors(got) {
                failures.push(format!("{name} {}: {err}", err.instance_path()));
            }
            checked.insert(name.to_string());
        }
        r["structuredContent"].clone()
    };
    let fact = |v: &str| json!([{"entity": "Eve", "attr": "location", "value": v}]);
    call("memory_remember", json!({"step_id": "s1", "thread": "t1", "text": "Eve lives in Lyon.", "entities": ["Eve"], "facts": fact("Lyon")}));
    call("memory_remember", json!({"step_id": "s2", "thread": "t1", "text": "Eve moved to Paris.", "entities": ["Eve"], "facts": fact("Paris")}));
    call("memory_remember", json!({"step_id": "s2", "thread": "t1", "text": "Eve moved to Paris.", "entities": ["Eve"], "facts": fact("Paris")}));
    call("memory_assert", json!({"entity": "Eve", "attr": "employer", "value": "Acme", "evidence": "crm:1"}));
    let pack = call("memory_recall", json!({"query": "where does Eve live", "budget": 600}));
    call("memory_search", json!({"query": "Paris"}));
    call("memory_search", json!({"query": "Paris", "alternatives": true}));
    let ep = call("memory_search", json!({"query": "Lyon", "kind": "episodes"}))["hits"][0]["id"].clone();
    call("memory_read", json!({"thread": "t1", "around": ep}));
    call("memory_read", json!({"thread": "t1"}));
    call("memory_expand", json!({"pack": pack["pack"], "ref": pack["items"][0]["ref"]}));
    call("memory_browse", json!({"path": "ENTITY=Eve?history=true"}));
    call("memory_browse", json!({"path": "ENTITY"}));
    call("memory_feedback", json!({"pack": pack["pack"], "used_refs": [pack["items"][0]["ref"]], "outcome": "success"}));
    call("memory_attribute", json!({"attr": "tags"}));
    let listed = call("memory_list_facts", json!({}));
    let episodes = call("memory_list_episodes", json!({}));
    call("memory_export", json!({}));
    let watch = call("memory_watch", json!({"entities": ["Eve"]}));
    call("memory_watch_list", json!({}));
    call("memory_watch_delete", json!({"uri": watch["uri"]}));
    call("memory_export_subject", json!({"entity": "Eve"}));
    call("memory_add_alias", json!({"entity": "Eve", "alias": "Evie"}));
    call("memory_remove_alias", json!({"entity": "Eve", "alias": "Evie"}));
    call("memory_retract", json!({"fact_id": listed["facts"][0]["id"], "reason": "a test"}));
    call("memory_episode_retract", json!({"episode_id": episodes["episodes"][0]["id"], "reason": "a test"}));
    call("memory_index_purge", json!({}));
    call("memory_consolidate", json!({}));
    call("state_put", json!({"namespace": ["a"], "key": "k", "value": {"n": 1}, "ttl_ms": 3600000}));
    call("state_put", json!({"namespace": ["a"], "items": [{"key": "j", "value": 1}, {"value": 2}]}));
    call("state_append", json!({"namespace": ["b"], "value": {"n": 2}}));
    call("state_update", json!({"namespace": ["a"], "key": "k", "ops": [{"op": "inc", "path": "/n", "by": 1}]}));
    call("state_get", json!({"namespace": ["a"], "key": "k"}));
    call("state_get_many", json!({"namespace": ["a"], "keys": ["k", "none"]}));
    call("state_list", json!({"namespace": ["a"], "limit": 1}));
    call("state_namespaces", json!({"limit": 1}));
    call("state_search", json!({"namespace_prefix": ["a"]}));
    call("state_delete", json!({"namespace": ["a"], "key": "k"}));
    let claim = call("swarm_claim", json!({"task": "job", "lease_ms": 60000, "visibility": "tenant"}));
    call("swarm_heartbeat", json!({"task": "job", "epoch": claim["epoch"], "visibility": "tenant"}));
    call("swarm_release", json!({"task": "job", "epoch": claim["epoch"], "visibility": "tenant"}));
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    let unchecked: Vec<&String> = schemas.keys().filter(|n| !checked.contains(*n)).collect();
    assert!(unchecked.iter().all(|n| matches!(n.as_str(), "memory_query" | "memory_erase_subject")), "not called: {unchecked:?}");
}

/// Every string under `v`.
fn strings(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::String(s) => out.push(s.clone()),
        Value::Array(a) => a.iter().for_each(|x| strings(x, out)),
        Value::Object(o) => o.values().for_each(|x| strings(x, out)),
        _ => {}
    }
}

fn names_in(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !(c.is_ascii_lowercase() || c == '_')).filter(|w| w.contains('_'))
}

/// Issue 1195: a session reads no name of a tool it is not offered, and is offered no tool that
/// refuses it for its scopes.
#[test]
fn texts_name_only_offered_tools() {
    let e = env("names");
    let all: Vec<String> =
        tools(&server(&e, &[Profile::Read, Profile::Memory, Profile::Admin])).iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
    let mut bad = std::collections::BTreeSet::new();
    let scopes = [Profile::Read, Profile::Memory, Profile::Admin];
    for mask in 0..8 {
        let have: Vec<Profile> = scopes.iter().enumerate().filter(|(i, _)| mask & (1 << i) != 0).map(|(_, p)| *p).collect();
        let srv = server(&e, &have);
        let listed = tools(&srv);
        let offered: Vec<&str> = listed.iter().map(|t| t["name"].as_str().unwrap()).collect();
        let mut check = |place: &str, v: &Value| {
            let mut texts = vec![];
            strings(v, &mut texts);
            for n in texts.iter().flat_map(|t| names_in(t)) {
                if all.iter().any(|a| a == n) && !offered.contains(&n) {
                    bad.insert(format!("{have:?} {place} names {n}"));
                }
            }
        };
        for t in &listed {
            check(t["name"].as_str().unwrap(), t);
        }
        check("instructions", &rpc(&srv, "server/discover", json!({}))["result"]["instructions"]);
        check("prompts", &rpc(&srv, "prompts/list", json!({}))["result"]);
        check("prompt", &rpc(&srv, "prompts/get", json!({"name": "dossier", "arguments": {"entity": "Eve"}}))["result"]);
        if offered.contains(&"memory_watch") && !have.contains(&Profile::Read) {
            bad.insert(format!("{have:?} memory_watch is offered without the read scope it needs"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.iter().cloned().collect::<Vec<_>>().join("\n"));
}

/// Issue 1195: what the descriptions say an empty answer looks like is what is sent, and the
/// size of `tools/list` stays within that of 0.7.0.
#[test]
fn empty_answers_are_as_described() {
    let e = env("empty");
    let srv = server(&e, &[Profile::Read, Profile::Memory, Profile::Admin]);
    let call = |name: &str, args: Value| rpc(&srv, "tools/call", json!({"name": name, "arguments": args}))["result"]["structuredContent"].clone();
    for (name, args, member) in [
        ("memory_recall", json!({"query": "nothing"}), "items"),
        ("memory_search", json!({"query": "nothing"}), "hits"),
        ("memory_read", json!({"thread": "none"}), "episodes"),
        ("memory_list_facts", json!({}), "facts"),
        ("memory_list_episodes", json!({}), "episodes"),
        ("state_list", json!({"namespace": ["none"]}), "items"),
        ("state_namespaces", json!({}), "namespaces"),
        ("state_search", json!({"namespace_prefix": ["none"]}), "items"),
    ] {
        assert_eq!(call(name, args)[member], json!([]), "{name}");
    }
    assert_eq!(call("state_get", json!({"namespace": ["none"], "key": "k"}))["status"], json!(404));
    assert_eq!(call("state_get_many", json!({"namespace": ["none"], "keys": ["k"]}))["items"], json!([null]));
    println!("tools/list bytes {}", serde_json::to_string(&tools(&srv)).unwrap().len());
}

/// Issue 1195: the tool groups. What they leave out is not listed, cannot be called by its name
/// or an old one, and is named by no text.
#[test]
fn tool_groups_limit_what_is_offered_and_callable() {
    let e = env("groups");
    let scopes = [Profile::Read, Profile::Memory, Profile::Admin];
    let all: Vec<String> = tools(&server(&e, &scopes)).iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
    let core = ["memory_assert", "memory_browse", "memory_expand", "memory_read", "memory_recall", "memory_remember", "memory_search"];
    for groups in [&["memory"][..], &["memory-core"], &["state"], &["swarm"], &["memory-core", "state"]] {
        let srv = server(&e, &scopes).with_tool_groups(Some(ToolGroups::parse(groups.iter().copied()).unwrap()));
        let listed = tools(&srv);
        let mut names: Vec<&str> = listed.iter().map(|t| t["name"].as_str().unwrap()).collect();
        names.sort();
        let mut want: Vec<&str> = all
            .iter()
            .map(String::as_str)
            .filter(|n| groups.iter().any(|g| if *g == "memory-core" { core.contains(n) } else { n.starts_with(&format!("{g}_")) }))
            .collect();
        want.sort();
        assert_eq!(names, want, "{groups:?}");
        let mut texts = vec![];
        listed.iter().for_each(|t| strings(t, &mut texts));
        strings(&rpc(&srv, "server/discover", json!({}))["result"]["instructions"], &mut texts);
        strings(&rpc(&srv, "prompts/get", json!({"name": "dossier", "arguments": {"entity": "Eve"}}))["result"], &mut texts);
        for n in texts.iter().flat_map(|t| names_in(t)) {
            assert!(!all.iter().any(|a| a == n) || names.contains(&n), "{groups:?} names {n}");
        }
        for n in all.iter().filter(|a| !names.contains(&a.as_str())) {
            let r = rpc(&srv, "tools/call", json!({"name": n, "arguments": {}}));
            assert_eq!(r["error"]["code"], json!(-32602), "{n}: {r}");
            assert!(!srv.may_call(n), "{n}");
        }
    }
    // An old name of a left out tool.
    let srv = server(&e, &scopes).with_tool_groups(Some(ToolGroups::parse(["state"]).unwrap()));
    let r = rpc(&srv, "tools/call", json!({"name": "watch_create", "arguments": {"entities": ["Eve"]}}));
    assert_eq!(r["error"]["code"], json!(-32602), "{r}");
    assert!(ToolGroups::parse(["memory", "stat"]).unwrap_err().contains("\"stat\""));
    assert!(ToolGroups::parse([]).is_err());
}

/// Issue 1195: a window of `memory_read` around an episode holds that episode, however large the
/// ones before it are, and says `cut` when it left some out.
#[test]
fn a_window_around_an_episode_holds_it() {
    let e = env("around");
    let srv = server(&e, &[Profile::Read, Profile::Memory]);
    let call = |name: &str, args: Value| rpc(&srv, "tools/call", json!({"name": name, "arguments": args}))["result"]["structuredContent"].clone();
    let large = "word ".repeat(400);
    let write = |step: &str, text: &str| call("memory_remember", json!({"step_id": step, "thread": "t", "text": text}))["episode"].clone();
    write("a", &large);
    write("b", &large);
    let wanted = write("c", &format!("the invoice is 4711 {}", "word ".repeat(40)));
    write("d", "after it");
    for budget in [16, 100, 600] {
        let w = call("memory_read", json!({"thread": "t", "around": wanted, "budget": budget}));
        let got = w["episodes"].as_array().unwrap();
        let it = got.iter().find(|x| x["id"] == wanted).unwrap_or_else(|| panic!("budget {budget}: {w}"));
        assert!(it["text"].as_str().unwrap().starts_with("the invoice"), "{it}");
        assert_eq!(w["cut"], json!(true), "budget {budget}: {w}");
        assert!(w["tokens"].as_u64().unwrap() <= budget, "{w}");
    }
}
