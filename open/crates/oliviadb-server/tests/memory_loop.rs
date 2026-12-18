// SPDX-License-Identifier: Apache-2.0
//! Closed-loop memory tools over the network API: search, windows and SQL over the caller's
//! memory, isolation between principals, profiles, refusal of writes.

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

async fn start(name: &str) -> (std::net::SocketAddr, std::path::PathBuf) {
    let d = std::env::temp_dir().join(format!("oliviadb-server-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-loop"))).unwrap());
    let auth = AuthConfig {
        jwt: None,
        api_keys: vec![
            key("key-a", "agent-a", vec![Profile::Read, Profile::Memory]),
            key("key-b", "agent-b", vec![Profile::Read, Profile::Memory]),
            key("key-ro", "agent-ro", vec![Profile::Read]),
        ],
    };
    let app = App::new(Core::new(mem), auth, Arc::new(MemoryOnly));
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

#[tokio::test(flavor = "multi_thread")]
async fn search_read_and_query_over_http() {
    let (a, d) = start("loop").await;
    let rem = |step: &str, text: &str, extra: Value| {
        let mut v = json!({"step_id": step, "thread": "t1", "text": text});
        for (k, x) in extra.as_object().unwrap() {
            v[k] = x.clone();
        }
        v
    };
    // The episode is stored verbatim although both facts are bad (one empty, one absent
    // from the text); the decisions say so.
    let (st, r) = post(
        a,
        "/v1/memory/remember",
        "key-a",
        &rem(
            "s1",
            "Ann lives in Oslo and keeps a gecko.",
            json!({"entities": ["Ann"], "facts": [{"entity": "Ann", "attr": "pet", "value": "dog"}, {"entity": "", "attr": "", "value": ""}]}),
        ),
    )
    .await;
    assert_eq!(st, 200, "{r}");
    assert!(r["decisions"].as_array().unwrap().iter().all(|d| d.get("Rejected").is_some()), "{r}");
    let ep = r["episode"].clone();
    post(a, "/v1/memory/remember", "key-a", &rem("s2", "Ann also said the gecko is called Gus.", json!({"visibility": "tenant"}))).await;
    post(a, "/v1/memory/remember", "key-b", &rem("s1", "Ben diary: the gecko plan is secret.", json!({}))).await;
    // Search: ranked hits with ids; agent-b sees the shared note and its own, not agent-a's private one.
    let (st, h) = post(a, "/v1/memory/search", "key-a", &json!({"query": "gecko", "kind": "episodes"})).await;
    assert_eq!(st, 200, "{h}");
    assert_eq!(h["hits"].as_array().unwrap().len(), 2, "{h}");
    let (_, hb) = post(a, "/v1/memory/search", "key-b", &json!({"query": "gecko"})).await;
    let texts: Vec<&str> = hb["hits"].as_array().unwrap().iter().map(|x| x["snippet"].as_str().unwrap()).collect();
    assert!(
        texts.iter().any(|t| t.contains("called Gus")) && texts.iter().any(|t| t.contains("Ben diary")) && !texts.iter().any(|t| t.contains("keeps a gecko")),
        "{texts:?}"
    );
    // The window reads the original text and its neighbour.
    let (st, w) = post(a, "/v1/memory/read", "key-a", &json!({"thread": "t1", "around": ep, "before": 0, "after": 1})).await;
    assert_eq!(st, 200, "{w}");
    assert_eq!(w["episodes"][0]["text"], "Ann lives in Oslo and keeps a gecko.");
    assert_eq!(w["episodes"][1]["text"], "Ann also said the gecko is called Gus.");
    // Issue 257: `before_count` and `after_count` are the names (`before` and `after` the deprecated aliases).
    let (st, w2) = post(a, "/v1/memory/read", "key-a", &json!({"thread": "t1", "around": ep, "before_count": 0, "after_count": 1})).await;
    assert_eq!((st, &w2["episodes"]), (200, &w["episodes"]), "{w2}");
    let (st, both) = post(a, "/v1/memory/read", "key-a", &json!({"thread": "t1", "around": ep, "after": 1, "after_count": 1})).await;
    assert_ne!(st, 200, "{both}");
    let (st, _) = post(a, "/v1/memory/read", "key-b", &json!({"thread": "t1", "around": ep})).await;
    assert_eq!(st, 404);
    // SQL over the same memory, the read-only profile included; the other principal's rows never appear.
    let (st, q) = post(a, "/v1/memory/query", "key-ro", &json!({"sql": "SELECT count(*) FROM memory.episodes"})).await;
    assert_eq!(st, 200, "{q}");
    assert_eq!(q["rows"][0][0], 1, "agent-ro owns nothing and sees only the shared episode: {q}");
    let (_, q) =
        post(a, "/v1/memory/query", "key-a", &json!({"sql": "SELECT principal, count(*) AS n FROM memory.episodes GROUP BY principal ORDER BY principal"}))
            .await;
    assert_eq!(q["rows"], json!([["agent-a", 2]]), "{q}");
    assert_eq!(q["columns"][0]["name"], "principal");
    // Writes and DDL are refused; nothing changes.
    for sql in ["DELETE FROM memory.episodes", "INSERT INTO memory.facts (id) VALUES (1)", "DROP TABLE memory.episodes"] {
        let (st, p) = post(a, "/v1/memory/query", "key-a", &json!({"sql": sql})).await;
        assert!((400..500).contains(&st), "{sql}: {st} {p}");
    }
    let (_, q) = post(a, "/v1/memory/query", "key-a", &json!({"sql": "SELECT count(*) FROM memory.episodes"})).await;
    assert_eq!(q["rows"][0][0], 2);
    // The read-only profile cannot write memory.
    let (st, _) = post(a, "/v1/memory/remember", "key-ro", &rem("x", "x", json!({}))).await;
    assert_eq!(st, 403);
    let _ = std::fs::remove_dir_all(d);
}
