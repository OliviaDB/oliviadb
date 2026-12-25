// SPDX-License-Identifier: Apache-2.0
//! Every tool `POST /mcp` offers, with a schema and without, answers a refused call in the
//! documented form (docs/mcp.md, "Errors"; OliviaDB/oliviadb#417): `isError`, the text
//! `<status> <kind>: <detail>` and the problem document as `structuredContent`.

use http_body_util::BodyExt;
use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{AuthConfig, Caller};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::sync::Arc;

async fn rpc(app: &Arc<App>, c: &Caller, method: &str, mut params: Value) -> Value {
    let version = oliviadb_server::mcp::PROTOCOL;
    params["_meta"] = json!({"io.modelcontextprotocol/protocolVersion": version});
    let mut h = hyper::HeaderMap::new();
    h.insert("mcp-protocol-version", version.parse().unwrap());
    h.insert("mcp-method", method.parse().unwrap());
    if let Some(n) = params["name"].as_str() {
        h.insert("mcp-name", n.parse().unwrap());
    }
    let msg = json!({"jsonrpc": "2.0", "id": 7, "method": method, "params": params});
    let r = oliviadb_server::mcp::post(app, c, &h, msg.to_string().as_bytes());
    let body = r.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&body).unwrap()
}

fn assert_form(what: &str, r: &Value) {
    let p = &r["structuredContent"];
    let (status, detail) = (p["status"].as_u64().unwrap_or_else(|| panic!("{what}: no status: {r}")), p["detail"].as_str().unwrap_or_default());
    let kind = p["type"].as_str().and_then(|t| t.strip_prefix("https://olivia-db.com/problems/")).unwrap_or_else(|| panic!("{what}: no type: {r}"));
    assert!(p["retryable"].is_boolean() && !detail.is_empty(), "{what}: {r}");
    assert_eq!(r["content"][0]["text"], json!(format!("{status} {kind}: {detail}")), "{what}: {r}");
}

#[tokio::test(flavor = "multi_thread")]
async fn every_tool_answers_a_refused_call_in_the_documented_form() {
    for with_schema in [true, false] {
        let d = std::env::temp_dir().join(format!("oliviadb-server-mcp-errors-{with_schema}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-errors"))).unwrap());
        let auth = AuthConfig { jwt: None, api_keys: vec![] };
        let mut app = App::new(Core::new(mem), auth, Arc::new(MemoryOnly));
        if with_schema {
            let walker = "profile walker for service \"walker\" {\n  get Customer/{id}\n  insert Customer\n}\n";
            let schema = oliviadb_schema::load(&format!("{}{walker}", include_str!("../../../../spec/schema/examples/bank.olv"))).unwrap();
            app = app.with_profiles(AccessProfiles::new(schema, false).unwrap()).with_native_data().unwrap();
        }
        let app = Arc::new(app);
        let c = Caller {
            key_id: None,
            identity: Identity {
                tenant: "bank".into(),
                principal: "walker".into(),
                teams: vec![],
                profiles: vec![Profile::Read, Profile::Memory, Profile::Admin],
            },
            user: None,
            attrs: Default::default(),
            method: "api-key",
        };
        let tools = rpc(&app, &c, "tools/list", json!({})).await["result"]["tools"].as_array().unwrap().clone();
        // What the memory server alone does not offer is walked here.
        for name in ["state_put", "memory_query", "memory_erase_subject"] {
            assert!(tools.iter().any(|t| t["name"] == name), "{name}: {tools:?}");
        }
        // The `data_*` tools of an embedding application are walked in `profiles.rs`.
        assert!(!with_schema || tools.iter().any(|t| t["name"] == "aggregate_txn"), "{tools:?}");
        for t in &tools {
            let name = t["name"].as_str().unwrap();
            let mut tries = vec![json!({"no_such_argument": 1}), json!({})];
            tries.extend(t["inputSchema"]["properties"].as_object().into_iter().flatten().map(|(k, _)| json!({k.as_str(): [[null]]})));
            for (i, args) in tries.into_iter().enumerate() {
                let r = rpc(&app, &c, "tools/call", json!({"name": name, "arguments": args.clone()})).await;
                let r = &r["result"];
                assert!(i > 0 || r["isError"] == json!(true), "{name} takes an argument it does not declare: {r}");
                if r["isError"] == json!(true) {
                    assert_form(&format!("{name} {args} (schema: {with_schema})"), r);
                }
            }
        }
        // The cases of the report, on both servers.
        let call = |name: &'static str, args: Value| {
            let (app, c) = (&app, &c);
            async move { rpc(app, c, "tools/call", json!({"name": name, "arguments": args})).await["result"].clone() }
        };
        for (name, args) in [
            ("state_put", json!({"namespace": ["n"], "key": "k", "value": {}})),
            ("memory_remember", json!({"thread": "t", "step_id": "s1", "text": "Ann lives in Oslo"})),
        ] {
            let r = call(name, args).await;
            assert!(r["isError"].is_null(), "{name}: {r}");
        }
        for (name, args, status) in [
            ("state_put", json!({"namespace": ["n"], "key": "k", "value": {}, "expected_revision": 7}), 409),
            ("memory_assert", json!({"entity": "Ann", "attr": "city", "value": "Oslo", "evidence": "Ann said so", "expected_version": 3}), 409),
            ("memory_remember", json!({"thread": "t", "step_id": "s1", "text": "Ann lives in Rome"}), 422),
            ("memory_assert", json!({"entity": "Ann", "attr": "city", "value": "Oslo", "evidence": "x", "visibility": "team:beta"}), 403),
            ("state_put", json!({"namespace": ["n"], "key": "k", "value": {}, "visibility": "everyone"}), 422),
            ("state_get", json!({"namespace": ["n"], "key": "nope"}), 404),
        ] {
            let r = call(name, args).await;
            assert_form(name, &r);
            assert_eq!(r["structuredContent"]["status"], json!(status), "{name} (schema: {with_schema}): {r}");
        }
        let _ = std::fs::remove_dir_all(&d);
    }
}
