// SPDX-License-Identifier: Apache-2.0
//! Proposals over MCP (`docs/mcp.md`, "Proposals"): the tools named after the operations of
//! `spec/oliviadb-api.openapi.json` (`proposal_submit`, `proposal_list`, `proposal_get`,
//! `proposal_withdraw`, `proposal_approve`, `proposal_reject`), offered per caller: an agent
//! with `propose` grants gets the author's tools, never approval; a profile that approves
//! proposals gets the approver's; others get none. Each call runs the route's handler.

use http_body_util::BodyExt;
use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{AuthConfig, Caller};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::sync::Arc;

const SCHEMA: &str = r#"schema shop version 1
aggregate Customer {
  key id: string(12)
  1 region: string(4)
}
profile loader for service "loader" {
  insert Customer
  get Customer/{id}
}
profile advisor for agent "advisor" {
  propose update Customer/{id} fields(region)
}
profile manager for service "manager" {
  approve proposals of advisor
  get Customer/{id}
}
profile clerk for service "clerk" {
  get Customer/{id}
}
"#;

const PROTOCOL: &str = oliviadb_server::mcp::PROTOCOL;

fn caller(principal: &str) -> Caller {
    Caller {
        key_id: None,
        identity: Identity { tenant: "acme".into(), principal: principal.into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        user: None,
        attrs: Default::default(),
        method: "api-key",
    }
}

async fn rpc(app: &Arc<App>, c: &Caller, method: &str, mut params: Value) -> Value {
    params["_meta"] = json!({"io.modelcontextprotocol/protocolVersion": PROTOCOL});
    let mut h = hyper::HeaderMap::new();
    h.insert("mcp-protocol-version", PROTOCOL.parse().unwrap());
    h.insert("mcp-method", method.parse().unwrap());
    if let Some(n) = params["name"].as_str() {
        h.insert("mcp-name", n.parse().unwrap());
    }
    let msg = json!({"jsonrpc": "2.0", "id": 7, "method": method, "params": params});
    let r = oliviadb_server::mcp::post(app, c, &h, msg.to_string().as_bytes());
    serde_json::from_slice(&r.into_body().collect().await.unwrap().to_bytes()).unwrap()
}

/// `Ok` the structured result of a tool, `Err` its status; a tool the caller is not offered
/// is a JSON-RPC error, returned as status 0.
async fn tool(app: &Arc<App>, c: &Caller, name: &str, args: Value) -> Result<Value, (u16, Value)> {
    let r = rpc(app, c, "tools/call", json!({"name": name, "arguments": args})).await;
    if r.get("error").is_some() {
        return Err((0, r["error"].clone()));
    }
    let res = &r["result"];
    if res["isError"] == true {
        return Err((res["structuredContent"]["status"].as_u64().unwrap_or(0) as u16, res["structuredContent"].clone()));
    }
    Ok(res["structuredContent"].clone())
}

async fn names(app: &Arc<App>, c: &Caller) -> Vec<String> {
    let r = rpc(app, c, "tools/list", json!({})).await;
    r["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).filter(|n| n.starts_with("proposal_")).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn proposal_tools_are_offered_to_authors_and_approvers_only() {
    let d = std::env::temp_dir().join(format!("oliviadb-server-mcp-proposals-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-9"))).unwrap());
    let ap = AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap();
    let app =
        Arc::new(App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly)).with_profiles(ap).with_native_data().unwrap());
    let (loader, advisor, manager, clerk) = (caller("loader"), caller("advisor"), caller("manager"), caller("clerk"));
    assert_eq!(
        names(&app, &advisor).await,
        ["proposal_submit", "proposal_list", "proposal_get", "proposal_withdraw"],
        "an agent proposes; approval is not its tool"
    );
    assert_eq!(names(&app, &manager).await, ["proposal_list", "proposal_get", "proposal_approve", "proposal_reject"]);
    assert!(names(&app, &clerk).await.is_empty() && names(&app, &loader).await.is_empty());
    // A tool a caller is not offered is not callable.
    assert_eq!(tool(&app, &advisor, "proposal_approve", json!({"id": "x"})).await.unwrap_err().0, 0);
    assert_eq!(tool(&app, &clerk, "proposal_submit", json!({"reason": "r", "ops": []})).await.unwrap_err().0, 0);

    tool(&app, &loader, "aggregate_txn", json!({"ops": [{"op": "insert", "path": "Customer/C1", "fields": {"region": "EU"}}]})).await.unwrap();
    let p = tool(&app, &advisor, "proposal_submit", json!({"reason": "moved", "ops": [{"op": "update", "path": "Customer/C1", "fields": {"region": "US"}}]}))
        .await
        .unwrap();
    assert_eq!(p["status"], "pending", "{p}");
    let id = p["id"].as_str().unwrap();
    let l = tool(&app, &manager, "proposal_list", json!({})).await.unwrap();
    assert_eq!(l["proposals"][0]["id"], id, "{l}");
    let g = tool(&app, &manager, "proposal_get", json!({"id": id})).await.unwrap();
    assert_eq!((&g["ops"][0]["changes"]["region"]["from"], &g["ops"][0]["changes"]["region"]["to"]), (&json!("EU"), &json!("US")), "{g}");
    assert_eq!(tool(&app, &manager, "proposal_reject", json!({"id": id})).await.unwrap_err().0, 422, "a rejection says why");
    let r = tool(&app, &manager, "proposal_approve", json!({"id": id, "reason": "ok"})).await.unwrap();
    assert_eq!(r["status"], "approved", "{r}");
    let c = tool(&app, &loader, "aggregate_read", json!({"path": "Customer/C1"})).await.unwrap();
    assert_eq!(c["fields"]["region"], "US");
    // Withdraw by the author, a second proposal.
    let p = tool(&app, &advisor, "proposal_submit", json!({"reason": "again", "ops": [{"op": "update", "path": "Customer/C1", "fields": {"region": "UK"}}]}))
        .await
        .unwrap();
    let w = tool(&app, &advisor, "proposal_withdraw", json!({"id": p["id"]})).await.unwrap();
    assert_eq!(w["status"], "withdrawn", "{w}");
    let _ = std::fs::remove_dir_all(d);
}
