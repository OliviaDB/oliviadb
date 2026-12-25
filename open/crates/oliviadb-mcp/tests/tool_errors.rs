// SPDX-License-Identifier: Apache-2.0
//! Every refused or failed tool call has one form (docs/mcp.md, "Errors"): `isError`, the text
//! `<status> <kind>: <detail>`, and the problem document (RFC 9457) as `structuredContent`
//! (OliviaDB/oliviadb#417). The statuses are those of the HTTP routes (docs/network-api.md,
//! "Errors"): 404 not found, 409 a version that moved, 422 a request that is not one.

use oliviadb_mcp::{Profile, Server};
use oliviadb_memory::{Config, Memory};
use serde_json::{Value, json};
use std::sync::Arc;

fn rpc(srv: &Server, method: &str, mut params: Value) -> Value {
    params["_meta"] = json!({"io.modelcontextprotocol/protocolVersion": "2026-07-28"});
    srv.handle(&json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params})).pop().expect("a response")
}

fn server(name: &str) -> (Server, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("oliviadb-mcp-tool-errors-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mem = Arc::new(Memory::open(Config::new(&dir, oliviadb_testkit::key("master-errors"))).unwrap());
    (Server::new(mem, "acme", "ann", vec![], vec![Profile::Read, Profile::Memory, Profile::Admin]), dir)
}

fn assert_form(what: &str, r: &Value) {
    let p = &r["structuredContent"];
    let (status, detail) = (p["status"].as_u64().unwrap_or_else(|| panic!("{what}: no status: {r}")), p["detail"].as_str().unwrap_or_default());
    let kind = p["type"].as_str().and_then(|t| t.strip_prefix("https://olivia-db.com/problems/")).unwrap_or_else(|| panic!("{what}: no type: {r}"));
    assert!(p["retryable"].is_boolean() && !detail.is_empty(), "{what}: {r}");
    assert_eq!(r["content"][0]["text"], json!(format!("{status} {kind}: {detail}")), "{what}: {r}");
}

/// Every tool offered, each refused in several ways: a new tool is in the walk by being listed.
#[test]
fn every_tool_answers_a_refused_call_in_the_documented_form() {
    let (srv, dir) = server("walk");
    let tools = rpc(&srv, "tools/list", json!({}))["result"]["tools"].as_array().unwrap().clone();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    for (_, t) in Server::tool_catalogue() {
        let name = t["name"].as_str().unwrap().to_string();
        // Served only with what a server or an embedding application adds (data, the SQL engine,
        // a second operator's confirmation); the server's tests walk them.
        let elsewhere = matches!(name.as_str(), "memory_query" | "memory_erase_subject") || name.starts_with("data_");
        assert!(elsewhere || names.contains(&name.as_str()), "{name} is not walked");
    }
    for t in &tools {
        let name = t["name"].as_str().unwrap();
        let call = |args: Value| rpc(&srv, "tools/call", json!({"name": name, "arguments": args}))["result"].clone();
        let r = call(json!({"no_such_argument": 1}));
        assert_eq!(r["isError"], json!(true), "{name}: {r}");
        assert_form(name, &r);
        assert_eq!(r["structuredContent"]["status"], json!(422), "{name}: {r}");
        assert_eq!(r["structuredContent"]["unknown_arguments"], json!(["no_such_argument"]), "{name}: {r}");
        // Nothing, and each declared argument with a value of no type a tool takes.
        let mut tries = vec![json!({})];
        tries.extend(t["inputSchema"]["properties"].as_object().into_iter().flatten().map(|(k, _)| json!({k.as_str(): [[null]]})));
        for args in tries {
            let r = call(args.clone());
            if r["isError"] == json!(true) {
                assert_form(&format!("{name} {args}"), &r);
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The calls of the report, each with the status of the HTTP route: a version that moved (409),
/// a step id used for another request and a bad visibility (422), a team the caller is not in
/// (403), a document that is not there (404).
#[test]
fn memory_and_state_refusals_carry_the_status_and_the_versions() {
    let (srv, dir) = server("cases");
    let call = |name: &str, args: Value| rpc(&srv, "tools/call", json!({"name": name, "arguments": args}))["result"].clone();
    for (name, args) in [
        ("state_put", json!({"namespace": ["n"], "key": "k", "value": {}})),
        ("memory_remember", json!({"thread": "t", "step_id": "s1", "text": "Ann lives in Oslo"})),
    ] {
        let r = call(name, args);
        assert!(r["isError"].is_null(), "{name}: {r}");
    }
    for (name, args, status) in [
        ("state_put", json!({"namespace": ["n"], "key": "k", "value": {}, "expected_revision": 7}), 409),
        ("memory_assert", json!({"entity": "Ann", "attr": "city", "value": "Oslo", "evidence": "Ann said so", "expected_version": 3}), 409),
        ("memory_remember", json!({"thread": "t", "step_id": "s1", "text": "Ann lives in Rome"}), 422),
        ("memory_assert", json!({"entity": "Ann", "attr": "city", "value": "Oslo", "evidence": "x", "visibility": "team:beta"}), 403),
        ("state_put", json!({"namespace": ["n"], "key": "k", "value": {}, "visibility": "everyone"}), 422),
        ("state_update", json!({"namespace": ["n"], "key": "k", "ops": [{"op": "set", "path": "owner", "value": "y"}]}), 422),
        ("state_get", json!({"namespace": ["n"], "key": "nope"}), 404),
    ] {
        let r = call(name, args);
        assert_form(name, &r);
        let p = &r["structuredContent"];
        assert_eq!(p["status"], json!(status), "{name}: {r}");
        if status == 409 && name == "state_put" {
            assert_eq!((&p["expected_revision"], p["actual_revision"].is_string()), (&json!("7"), true), "{r}");
        }
        if status == 409 && name == "memory_assert" {
            assert_eq!((&p["expected_version"], &p["actual_version"]), (&json!("3"), &json!("0")), "{r}");
        }
    }
    // The same message without the status for the routes that build their own answer.
    let e = srv.call_tool("state_get", &json!({"namespace": ["n"], "key": "nope"})).unwrap_err().unwrap();
    assert!(!e.starts_with("404"), "{e}");
    let _ = std::fs::remove_dir_all(&dir);
}
