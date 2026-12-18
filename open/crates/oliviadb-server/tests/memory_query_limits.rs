// SPDX-License-Identifier: Apache-2.0
//! The limits of `memory_query` are the server's: `App::memory_query` (the `memory_query`
//! configuration section) bounds the records a statement reads, for the network route and the
//! MCP tool alike.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::{App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn key(k: &str, principal: &str, profiles: Vec<Profile>) -> ApiKey {
    ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(k.as_bytes()),
        identity: Identity { tenant: "acme".into(), principal: principal.into(), teams: vec![], profiles },
        attrs: HashMap::new(),
        act_for: vec![],
    }
}

async fn start(name: &str, rows: Option<u64>) -> (std::net::SocketAddr, std::path::PathBuf) {
    let d = std::env::temp_dir().join(format!("oliviadb-server-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-memq"))).unwrap());
    let auth = AuthConfig { jwt: None, api_keys: vec![key("key-a", "agent-a", vec![Profile::Read, Profile::Memory])] };
    let mut app = App::new(Core::new(mem), auth, Arc::new(MemoryOnly));
    if let Some(rows) = rows {
        app.memory_query.scan_rows = Some(rows);
    }
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));
    (a, d)
}

async fn post(a: std::net::SocketAddr, path: &str, who: &str, body: &Value) -> (u16, Value) {
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    let b = body.to_string();
    let r = format!(
        "POST {path} HTTP/1.1\r\nhost: t\r\nconnection: close\r\nauthorization: Token {who}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{b}",
        b.len()
    );
    s.write_all(r.as_bytes()).await.unwrap();
    let mut out = vec![];
    s.read_to_end(&mut out).await.unwrap();
    let text = String::from_utf8_lossy(&out).into_owned();
    let (head, rest) = text.split_once("\r\n\r\n").unwrap();
    let status: u16 = head.split(' ').nth(1).unwrap().parse().unwrap();
    let body = if head.to_ascii_lowercase().contains("transfer-encoding: chunked") {
        let mut o = String::new();
        let mut r = rest;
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

async fn remember(a: std::net::SocketAddr, n: usize) {
    for i in 0..n {
        let (st, r) =
            post(a, "/v1/memory/remember", "key-a", &json!({"step_id": format!("s{i}"), "thread": format!("t{i}"), "text": format!("episode number {i}")}))
                .await;
        assert_eq!(st, 200, "{r}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_servers_row_limit_bounds_a_memory_query() {
    let count = json!({"sql": "SELECT count(*) AS n FROM memory.episodes"});
    let (a, d) = start("memq-default", None).await;
    remember(a, 8).await;
    let (st, r) = post(a, "/v1/memory/query", "key-a", &count).await;
    assert_eq!((st, &r["rows"][0][0]), (200, &json!(8)), "{r}");
    let _ = std::fs::remove_dir_all(d);

    let (a, d) = start("memq-limited", Some(5)).await;
    remember(a, 8).await;
    let (st, r) = post(a, "/v1/memory/query", "key-a", &count).await;
    assert_ne!(st, 200, "{r}");
    assert!(r.to_string().contains("54000"), "{r}");
    // A statement that reads within the limit is unaffected.
    let (st, r) = post(a, "/v1/memory/query", "key-a", &json!({"sql": "SELECT count(*) AS n FROM memory.episodes WHERE thread = 't3'"})).await;
    assert_eq!((st, &r["rows"][0][0]), (200, &json!(1)), "{r}");
    let _ = std::fs::remove_dir_all(d);
}

/// `trust` is single precision. The other tools show `0.6`; the SQL path showed the widened
/// `0.6000000238418579`, so that `WHERE trust = 0.6` (the value the agent saw) selected nothing
/// (issue 96). The SQL column is the number the float32 prints as, the same as the lists show.
#[tokio::test(flavor = "multi_thread")]
async fn trust_in_sql_is_the_number_the_other_tools_show() {
    let (a, d) = start("memq-trust", None).await;
    let (st, r) = post(a, "/v1/memory/facts", "key-a", &json!({"entity": "svc", "attr": "owner", "value": "ann", "evidence": "test"})).await;
    assert_eq!(st, 200, "{r}");
    let (st, l) = post(a, "/v1/memory/facts/list", "key-a", &json!({})).await;
    assert_eq!(st, 200, "{l}");
    let shown = l["facts"][0]["trust"].clone();
    assert!(shown.is_number(), "{l}");
    let (st, q) = post(a, "/v1/memory/query", "key-a", &json!({"sql": "SELECT trust, confidence FROM memory.facts"})).await;
    assert_eq!(st, 200, "{q}");
    assert_eq!(q["rows"][0][0], shown, "{q}");
    let (_, q) = post(a, "/v1/memory/query", "key-a", &json!({"sql": format!("SELECT count(*) FROM memory.facts WHERE trust = {shown}")})).await;
    assert_eq!(q["rows"][0][0], json!(1), "{q}");
    let _ = std::fs::remove_dir_all(d);
}

/// Issue 283: a scan of `memory.facts` pays only for facts; the episodes of the same store do
/// not count against `scan_rows`.
#[tokio::test(flavor = "multi_thread")]
async fn a_facts_scan_does_not_count_episodes() {
    let (a, d) = start("memq-facts", Some(5)).await;
    remember(a, 8).await;
    let (st, r) = post(a, "/v1/memory/facts", "key-a", &json!({"entity": "svc", "attr": "owner", "value": "ann", "evidence": "test"})).await;
    assert_eq!(st, 200, "{r}");
    let (st, q) = post(a, "/v1/memory/query", "key-a", &json!({"sql": "SELECT entity, attr FROM memory.facts"})).await;
    assert_eq!((st, &q["rows"][0][0]), (200, &json!("svc")), "{q}");
    let _ = std::fs::remove_dir_all(d);
}
