// SPDX-License-Identifier: Apache-2.0
//! A request nested too deeply for the JSON reader is refused like one that only passes the
//! document limit, with a message that names the limit (issue 1064).

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::{App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn key(k: &str, principal: &str) -> ApiKey {
    ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(k.as_bytes()),
        identity: Identity { tenant: "acme".into(), principal: principal.into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        attrs: HashMap::new(),
        act_for: vec![],
    }
}

async fn start() -> std::net::SocketAddr {
    let d = std::env::temp_dir().join(format!("oliviadb-deep-bodies-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-deep-bodies"))).unwrap());
    let auth = AuthConfig { jwt: None, api_keys: vec![key("key-alice", "alice")] };
    let app = App::new(Core::new(mem), auth, Arc::new(MemoryOnly));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));
    a
}

/// One request (`Authorization: Token <key>`): status and JSON body.
async fn send(a: std::net::SocketAddr, key: &str, method: &str, path: &str, b: String) -> (u16, Value) {
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    let r = format!(
        "{method} {path} HTTP/1.1\r\nhost: t\r\nconnection: close\r\nauthorization: Token {key}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{b}",
        b.len()
    );
    s.write_all(r.as_bytes()).await.unwrap();
    let mut out = vec![];
    s.read_to_end(&mut out).await.unwrap();
    let t = String::from_utf8_lossy(&out).into_owned();
    let (head, rest) = t.split_once("\r\n\r\n").unwrap();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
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

/// `levels` arrays around `1`, as text: no parser here builds it.
fn deep(levels: usize) -> String {
    format!("{}1{}", "[".repeat(levels), "]".repeat(levels))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_body_of_any_depth_is_refused_with_the_limit() {
    let a = start().await;
    let post = |path: &'static str, body: String| send(a, "key-alice", "POST", path, body);

    let put = |d: usize| format!(r#"{{"namespace":["x"],"key":"k{d}","value":{}}}"#, deep(d));
    let (st, r) = post("/v1/state/put", put(100)).await;
    assert_eq!(st, 200, "{r}");
    for d in [101, 126, 127, 128, 5000, 200_000] {
        let (st, r) = post("/v1/state/put", put(d)).await;
        assert_eq!((st, &r["limit"]), (422, &json!(100)), "{d}: {r}");
        assert!(r["detail"].as_str().unwrap().contains("more than 100 levels deep"), "{d}: {r}");
    }
    // A body that is not JSON and not deep is still malformed.
    let (st, r) = post("/v1/state/put", "{\"namespace\":".into()).await;
    assert_eq!(st, 400, "{r}");

    for path in ["/v1/memories/", "/v3/memories/add/"] {
        for d in [127, 5000] {
            let body = format!(r#"{{"user_id":"u","messages":[{{"role":"user","content":"hi"}}],"metadata":{{"m":{}}}}}"#, deep(d));
            let (st, r) = post(path, body).await;
            assert_eq!(st, 400, "{path} {d}: {r}");
            assert!(r["detail"].as_str().unwrap().contains("100 levels"), "{path} {d}: {r}");
        }
    }

    for d in [125, 1000, 100_000] {
        let body = format!(
            r#"{{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{{"name":"state_put","arguments":{{"namespace":["x"],"key":"k","value":{}}}}}}}"#,
            deep(d)
        );
        let (st, r) = post("/mcp", body).await;
        assert_eq!((st, &r["id"], &r["error"]["code"]), (400, &json!(7), &json!(-32602)), "{d}: {r}");
        assert!(r["error"]["message"].as_str().unwrap().contains("100 levels"), "{d}: {r}");
    }
    let (st, r) = post("/mcp", "{\"jsonrpc\":".into()).await;
    assert_eq!((st, &r["error"]["code"]), (400, &json!(-32700)), "{r}");
}
