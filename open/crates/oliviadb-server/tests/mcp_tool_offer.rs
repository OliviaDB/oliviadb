// SPDX-License-Identifier: Apache-2.0
//! `tools/list` offers only the tools a caller can use (docs/mcp.md: "A caller is offered, and
//! may call, only the tools of its profiles"). Under access profiles, a caller whose profile
//! grants nothing is not offered the aggregate tools, and `mcp_data_off` (an API key's
//! `"mcp_data": false`) takes the data tools away from one principal. The schema and its
//! `teller` profile are the schema language's own example (`spec/schema/examples/bank.olv`).

use http_body_util::BodyExt;
use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{AuthConfig, Caller};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::sync::Arc;

const PROTOCOL: &str = oliviadb_server::mcp::PROTOCOL;

fn caller(principal: &str) -> Caller {
    Caller {
        key_id: None,
        identity: Identity { tenant: "bank".into(), principal: principal.into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        user: None,
        attrs: [("branch".to_string(), "B1".to_string())].into(),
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

async fn names(app: &Arc<App>, c: &Caller) -> Vec<String> {
    let r = rpc(app, c, "tools/list", json!({})).await;
    r["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect()
}

fn app(tag: &str, off: &[&str]) -> Arc<App> {
    let d = std::env::temp_dir().join(format!("oliviadb-server-offer-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-offer"))).unwrap());
    let schema = oliviadb_schema::load(include_str!("../../../../spec/schema/examples/bank.olv")).unwrap();
    let auth = AuthConfig { jwt: None, api_keys: vec![] };
    let mut app = App::new(Core::new(mem), auth, Arc::new(MemoryOnly)).with_profiles(AccessProfiles::new(schema, false).unwrap()).with_native_data().unwrap();
    app.mcp_data_off = off.iter().map(|p| ("bank".to_string(), p.to_string())).collect();
    Arc::new(app)
}

#[tokio::test(flavor = "multi_thread")]
async fn data_tools_are_offered_only_where_they_can_be_used() {
    let app = app("offer", &[]);
    let has = |v: &[String], n: &str| v.iter().any(|x| x == n);
    // The principal of a profile gets the data tools.
    let t = names(&app, &caller("teller-ui")).await;
    assert!(has(&t, "aggregate_read") && has(&t, "aggregate_txn") && has(&t, "memory_recall"), "{t:?}");
    // A key with no access profile: memory and state only; every data tool would be refused.
    let n = names(&app, &caller("nobody")).await;
    assert!(has(&n, "memory_recall") && has(&n, "state_put"), "{n:?}");
    assert!(!n.iter().any(|x| x.starts_with("aggregate_")), "{n:?}");
    let e = rpc(&app, &caller("nobody"), "tools/call", json!({"name": "aggregate_txn", "arguments": {"ops": []}})).await;
    assert_eq!(e["error"]["code"], -32602, "{e}");
    // A principal switched off by its key: the same, though its profile grants data.
    let off = self::app("off", &["teller-ui"]);
    let o = names(&off, &caller("teller-ui")).await;
    assert!(!o.iter().any(|x| x.starts_with("aggregate_")) && has(&o, "memory_recall"), "{o:?}");
}

/// Issue 1195: no description or instruction names a tool the caller is not offered, over every
/// combination of the key scopes, with the data tools of the server among them.
#[tokio::test(flavor = "multi_thread")]
async fn texts_name_only_offered_tools() {
    let app = app("names", &[]);
    let mut who = caller("teller-ui");
    who.identity.profiles = vec![Profile::Read, Profile::Memory, Profile::Admin];
    let all = names(&app, &who).await;
    assert!(all.iter().any(|n| n == "aggregate_txn") && all.iter().any(|n| n.starts_with("admin_")), "{all:?}");
    fn strings(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::String(s) => out.push(s.clone()),
            Value::Array(a) => a.iter().for_each(|x| strings(x, out)),
            Value::Object(o) => o.values().for_each(|x| strings(x, out)),
            _ => {}
        }
    }
    let mut bad = std::collections::BTreeSet::new();
    for mask in 0..8 {
        let scopes = [Profile::Read, Profile::Memory, Profile::Admin];
        who.identity.profiles = scopes.iter().enumerate().filter(|(i, _)| mask & (1 << i) != 0).map(|(_, p)| *p).collect();
        let listed = rpc(&app, &who, "tools/list", json!({})).await["result"]["tools"].clone();
        let instructions = rpc(&app, &who, "server/discover", json!({})).await["result"]["instructions"].clone();
        let offered = names(&app, &who).await;
        let mut texts = vec![];
        strings(&listed, &mut texts);
        strings(&instructions, &mut texts);
        for w in texts.iter().flat_map(|t| t.split(|c: char| !(c.is_ascii_lowercase() || c == '_'))) {
            if all.iter().any(|a| a == w) && !offered.iter().any(|o| o == w) {
                bad.insert(format!("{:?} names {w}", who.identity.profiles));
            }
        }
    }
    assert!(bad.is_empty(), "{bad:?}");
}

/// Issue 1195: `mcp_tools` limits `POST /mcp` only.
#[tokio::test(flavor = "multi_thread")]
async fn tool_groups_limit_mcp_sessions() {
    let mut a = Arc::into_inner(app("groups", &[])).unwrap();
    a.mcp_tools = Some(oliviadb_mcp::ToolGroups::parse(["memory-core"]).unwrap());
    let app = Arc::new(a);
    let who = caller("teller-ui");
    let n = names(&app, &who).await;
    assert!(n.iter().any(|x| x == "memory_recall") && n.iter().any(|x| x == "aggregate_read"), "{n:?}");
    assert!(!n.iter().any(|x| x.starts_with("state_") || x.starts_with("swarm_") || x == "memory_export"), "{n:?}");
    let r = rpc(&app, &who, "tools/call", json!({"name": "state_put", "arguments": {"namespace": ["a"], "key": "k", "value": 1}})).await;
    assert_eq!(r["error"]["code"], -32602, "{r}");
    // The session of the network API keeps the operation.
    assert!(app.session(&who).unwrap().may_call("state_put"));
}
