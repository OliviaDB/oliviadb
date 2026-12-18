// SPDX-License-Identifier: Apache-2.0
//! Team visibility through the network API (docs/agent-memory.md, "Swarm memory"): a record
//! written with `"visibility": "team:<name>"` is read by the principals whose key lists that
//! team, and by nobody else of the tenant. The model (`Visibility::Team`) already did this;
//! the write calls turned every value but "tenant" into private, so a team record could not
//! be written at all.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::{App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn key(k: &str, principal: &str, teams: &[&str]) -> ApiKey {
    ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(k.as_bytes()),
        identity: Identity {
            tenant: "acme".into(),
            principal: principal.into(),
            teams: teams.iter().map(|t| t.to_string()).collect(),
            profiles: vec![Profile::Read, Profile::Memory],
        },
        attrs: HashMap::new(),
        act_for: vec![],
    }
}

async fn start(name: &str) -> std::net::SocketAddr {
    let d = std::env::temp_dir().join(format!("oliviadb-team-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-9"))).unwrap());
    let auth = AuthConfig {
        jwt: None,
        api_keys: vec![key("k-a1", "agent-1", &["ops"]), key("k-a2", "agent-2", &["ops"]), key("k-out", "outsider", &["sales"]), key("k-plain", "plain", &[])],
    };
    let app = App::new(Core::new(mem), auth, Arc::new(MemoryOnly));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));
    a
}

async fn call(a: std::net::SocketAddr, method: &str, path: &str, key: &str, body: Option<&Value>) -> (u16, Value) {
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    let b = body.map(|v| v.to_string()).unwrap_or_default();
    let r = format!(
        "{method} {path} HTTP/1.1\r\nhost: t\r\nconnection: close\r\nauthorization: Token {key}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{b}",
        b.len()
    );
    s.write_all(r.as_bytes()).await.unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    let (head, rest) = out.split_once("\r\n\r\n").unwrap();
    let status: u16 = head.split(' ').nth(1).unwrap().parse().unwrap();
    let mut body = String::new();
    if head.to_ascii_lowercase().contains("transfer-encoding: chunked") {
        let mut r = rest;
        while let Some((n, tail)) = r.split_once("\r\n") {
            let n = usize::from_str_radix(n.trim(), 16).unwrap_or(0);
            if n == 0 {
                break;
            }
            body.push_str(&tail[..n]);
            r = &tail[n + 2..];
        }
    } else {
        body = rest.to_string();
    }
    (status, serde_json::from_str(&body).unwrap_or(Value::String(body)))
}

/// What `who` finds of Ann's card by recall, search and the path language.
async fn sees(a: std::net::SocketAddr, who: &str) -> [bool; 3] {
    let (_, r) = call(a, "POST", "/v1/memory/recall", who, Some(&json!({"query": "Ann courier card", "budget": 400}))).await;
    let recall = r["text"].as_str().unwrap_or("").contains("courier");
    let (_, r) = call(a, "POST", "/v1/memory/search", who, Some(&json!({"query": "courier"}))).await;
    let search = !r["hits"].as_array().map(|h| h.is_empty()).unwrap_or(true);
    let (_, r) = call(a, "GET", "/v1/path?p=ENTITY%3DAnn", who, None).await;
    let path = r["facts"].as_array().is_some_and(|f| f.iter().any(|x| x["value"] == "courier"));
    [recall, search, path]
}

#[tokio::test(flavor = "multi_thread")]
async fn a_team_record_is_written_and_read_by_the_team_only() {
    let a = start("team").await;
    let rem = json!({"step_id": "s1", "thread": "t1", "text": "Ann's card ships by courier.", "entities": ["Ann"],
        "facts": [{"entity": "Ann", "attr": "shipping", "value": "courier"}], "visibility": "team:ops"});
    let (st, r) = call(a, "POST", "/v1/memory/remember", "k-a1", Some(&rem)).await;
    assert_eq!(st, 200, "{r}");
    assert_eq!(sees(a, "k-a1").await, [true; 3], "the author");
    assert_eq!(sees(a, "k-a2").await, [true; 3], "another member of the team");
    assert_eq!(sees(a, "k-out").await, [false; 3], "a principal of another team");
    assert_eq!(sees(a, "k-plain").await, [false; 3], "a principal without teams");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_visibility_that_is_not_understood_or_not_allowed_is_refused() {
    let a = start("refuse").await;
    let base = |v: &str| json!({"step_id": format!("s-{v}"), "thread": "t", "text": "Ann's card ships by courier.", "entities": ["Ann"], "visibility": v});
    // Not private: a typo or an unknown form is an error, never a silent private write.
    for v in ["team", "team:", "teams:ops", "everyone"] {
        let (st, r) = call(a, "POST", "/v1/memory/remember", "k-a1", Some(&base(v))).await;
        assert!((400..500).contains(&st), "{v}: {st} {r}");
    }
    // A principal writes for teams it belongs to.
    let (st, r) = call(a, "POST", "/v1/memory/remember", "k-out", Some(&base("team:ops"))).await;
    assert!((400..500).contains(&st), "{st} {r}");
    // Direct facts: the same rules.
    let fact = |v: &str| json!({"entity": "Ann", "attr": "shipping", "value": "courier", "evidence": "told so", "visibility": v});
    assert_eq!(call(a, "POST", "/v1/memory/facts", "k-a1", Some(&fact("team:ops"))).await.0, 200);
    assert!((400..500).contains(&call(a, "POST", "/v1/memory/facts", "k-out", Some(&fact("team:ops"))).await.0));
    assert!((400..500).contains(&call(a, "POST", "/v1/memory/facts", "k-a1", Some(&fact("team"))).await.0));
    assert!(sees(a, "k-a2").await[2]);
    assert_eq!(sees(a, "k-out").await, [false; 3]);
}

#[tokio::test(flavor = "multi_thread")]
async fn agent_state_is_private_or_tenant_never_a_silent_private_team() {
    let a = start("state").await;
    let put = |v: &str| json!({"namespace": ["notes"], "key": "k", "value": {"x": 1}, "visibility": v});
    let (st, r) = call(a, "POST", "/v1/state/put", "k-a1", Some(&put("team:ops"))).await;
    assert!((400..500).contains(&st), "{st} {r}");
    assert_eq!(call(a, "POST", "/v1/state/put", "k-a1", Some(&put("tenant"))).await.0, 200);
}
