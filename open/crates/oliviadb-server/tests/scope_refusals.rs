// SPDX-License-Identifier: Apache-2.0
//! A 403 for a missing scope names the scope, on every agent-memory route and over MCP, in the words of
//! the other refusals (`the data catalog needs the read scope (oliviadb.read)`; OliviaDB/oliviadb#1160).
//! The table: reads need `read`, writes `write`, the operator's routes and consolidation `admin`

use http_body_util::BodyExt;
use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, Caller, sha256};
use oliviadb_server::{App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// (route, tool, scope it needs)
const ROUTES: &[(&str, &str, &str)] = &[
    ("/v1/memory/remember", "memory_remember", "write"),
    ("/v1/memory/recall", "memory_recall", "read"),
    ("/v1/memory/search", "memory_search", "read"),
    ("/v1/memory/read", "memory_read", "read"),
    ("/v1/memory/query", "memory_query", "read"),
    ("/v1/memory/expand", "memory_expand", "read"),
    ("/v1/memory/feedback", "memory_feedback", "write"),
    ("/v1/memory/facts", "memory_assert", "write"),
    ("/v1/memory/facts/retract", "memory_retract", "write"),
    ("/v1/memory/attributes", "memory_attribute", "write"),
    ("/v1/admin/memory/aliases", "memory_add_alias", "admin"),
    ("/v1/admin/memory/aliases/remove", "memory_remove_alias", "admin"),
    ("/v1/memory/episodes/retract", "memory_episode_retract", "write"),
    ("/v1/memory/facts/list", "memory_list_facts", "read"),
    ("/v1/memory/episodes/list", "memory_list_episodes", "read"),
    ("/v1/memory/export", "memory_export", "read"),
    ("/v1/memory/consolidate", "memory_consolidate", "admin"),
    ("/v1/admin/subjects/export", "memory_export_subject", "admin"),
    ("/v1/admin/subjects/erase", "memory_erase_subject", "admin"),
    ("/v1/admin/memory/index/purge", "memory_index_purge", "admin"),
    ("/v1/data/recall", "data_recall", "read"),
    ("/v1/state/put", "state_put", "write"),
    ("/v1/state/update", "state_update", "write"),
    ("/v1/state/append", "state_append", "write"),
    ("/v1/state/delete", "state_delete", "write"),
    ("/v1/state/get", "state_get", "read"),
    ("/v1/state/get_many", "state_get_many", "read"),
    ("/v1/state/list", "state_list", "read"),
    ("/v1/state/namespaces", "state_namespaces", "read"),
    ("/v1/state/search", "state_search", "read"),
    ("/v1/swarm/claim", "swarm_claim", "write"),
    ("/v1/swarm/heartbeat", "swarm_heartbeat", "write"),
    ("/v1/swarm/release", "swarm_release", "write"),
];

fn identity(principal: &str, profile: Profile) -> Identity {
    Identity { tenant: "acme".into(), principal: principal.into(), teams: vec![], profiles: vec![profile] }
}

fn key(k: &str, profile: Profile) -> ApiKey {
    ApiKey { id: None, expires_ms: None, sha256: sha256(k.as_bytes()), identity: identity(k, profile), attrs: HashMap::new(), act_for: vec![] }
}

struct Fixture {
    addr: std::net::SocketAddr,
    dir: std::path::PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn app(name: &str) -> (App, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("oliviadb-scopes-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mem = Arc::new(Memory::open(Config::new(&dir, oliviadb_testkit::key("master-scopes"))).unwrap());
    let auth = AuthConfig { jwt: None, api_keys: vec![key("only-read", Profile::Read), key("only-write", Profile::Memory)] };
    (App::new(Core::new(mem), auth, Arc::new(MemoryOnly)), dir)
}
/// POST a JSON body with an API key; (status, body).
async fn post(f: &Fixture, api_key: &str, path: &str, body: &Value) -> (u16, Value) {
    let b = body.to_string();
    let mut s = tokio::net::TcpStream::connect(f.addr).await.unwrap();
    let r = format!(
        "POST {path} HTTP/1.1\r\nhost: test\r\nconnection: close\r\nauthorization: Bearer {api_key}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{b}",
        b.len()
    );
    s.write_all(r.as_bytes()).await.unwrap();
    let mut out = vec![];
    s.read_to_end(&mut out).await.unwrap();
    let text = String::from_utf8_lossy(&out).into_owned();
    let (head, rest) = text.split_once("\r\n\r\n").unwrap();
    let status: u16 = head.split(' ').nth(1).unwrap().parse().unwrap();
    let body = if head.to_ascii_lowercase().contains("transfer-encoding: chunked") {
        let (mut o, mut r) = (String::new(), rest);
        while let Some((n, tail)) = r.split_once("\r\n") {
            let n = usize::from_str_radix(n.trim(), 16).unwrap_or(0);
            if n == 0 {
                break;
            }
            o.push_str(&tail[..n]);
            r = &tail[n + 2..];
        }
        o
    } else {
        rest.to_string()
    };
    (status, serde_json::from_str(&body).unwrap_or(Value::String(body)))
}

#[tokio::test(flavor = "multi_thread")]
async fn every_memory_and_state_route_names_the_missing_scope() {
    let (app, dir) = app("http");
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let f = Fixture { addr: l.local_addr().unwrap(), dir };
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));
    let mut wrong = vec![];
    for (route, tool, scope) in ROUTES {
        for (k, has) in [("only-read", "read"), ("only-write", "write")] {
            if has == *scope {
                continue;
            }
            let (status, body) = post(&f, k, route, &json!({})).await;
            let want = format!("{tool} needs the {scope} scope (oliviadb.{scope})");
            if status != 403 || body["detail"] != json!(want) {
                wrong.push(format!("{route} with {k}: {status} {}", body["detail"]));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tool_call_over_mcp_names_the_missing_scope() {
    let (app, dir) = app("mcp");
    let app = Arc::new(app);
    let c = Caller { key_id: None, identity: identity("only-write", Profile::Memory), user: None, attrs: Default::default(), method: "api-key" };
    let v = oliviadb_server::mcp::PROTOCOL;
    let mut h = hyper::HeaderMap::new();
    h.insert("mcp-protocol-version", v.parse().unwrap());
    h.insert("mcp-method", "tools/call".parse().unwrap());
    h.insert("mcp-name", "state_get".parse().unwrap());
    let msg = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": "state_get", "arguments": {"namespace": ["a"], "key": "b"}, "_meta": {"io.modelcontextprotocol/protocolVersion": v}}});
    let r = oliviadb_server::mcp::post(&app, &c, &h, msg.to_string().as_bytes());
    let r: Value = serde_json::from_slice(&r.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(r["error"]["message"], json!("Unknown tool: state_get: state_get needs the read scope (oliviadb.read)"), "{r}");
    drop(std::fs::remove_dir_all(dir));
}
