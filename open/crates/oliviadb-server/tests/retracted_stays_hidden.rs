// SPDX-License-Identifier: Apache-2.0
//! A retracted fact or episode is in no answer, at whatever `known_at` a caller chooses, on any
//! route of the network API; its author and an administrator still see it in the audit
//! listings (docs/agent-memory.md, "Correcting your own memory"). Refs OliviaDB/oliviadb#1020.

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

async fn start() -> std::net::SocketAddr {
    let d = std::env::temp_dir().join(format!("oliviadb-retracted-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-9"))).unwrap());
    let all = || vec![Profile::Read, Profile::Memory];
    let auth = AuthConfig {
        jwt: None,
        api_keys: vec![key("k-a", "alice", all()), key("k-o", "other", all()), key("k-root", "root", vec![Profile::Read, Profile::Memory, Profile::Admin])],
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

async fn ok(a: std::net::SocketAddr, path: &str, key: &str, body: Value) -> Value {
    let (s, v) = call(a, "POST", path, key, Some(&body)).await;
    assert_eq!(s, 200, "{path}: {v}");
    v
}

async fn get(a: std::net::SocketAddr, path: &str, key: &str) -> String {
    let (s, v) = call(a, "GET", path, key, None).await;
    assert!(s == 200 || s == 404, "{path}: {s} {v}");
    v.to_string()
}

/// Every read of `who` at `known_at`, as (route, answer).
async fn reads(a: std::net::SocketAddr, who: &str, known_at: Option<&Value>) -> Vec<(&'static str, String)> {
    let with = |mut v: Value| {
        if let Some(k) = known_at {
            v["known_at"] = k.clone();
        }
        v
    };
    let mut out = vec![];
    for (route, path, body) in [
        ("recall", "/v1/memory/recall", json!({"query": "Ann lives asked", "budget": 2000})),
        ("recall alternatives", "/v1/memory/recall", json!({"query": "Ann lives asked", "budget": 2000, "alternatives": true})),
        ("search", "/v1/memory/search", json!({"query": "Ann lives asked"})),
        ("read", "/v1/memory/read", json!({"thread": "t"})),
        ("sql facts", "/v1/memory/query", json!({"sql": "select * from facts"})),
        ("sql episodes", "/v1/memory/query", json!({"sql": "select * from episodes"})),
    ] {
        out.push((route, ok(a, path, who, with(body)).await.to_string()));
    }
    out
}

const GONE: [&str; 2] = ["Paris", "refund"];

/// Every ref of `pack`, expanded by the reader it was made for.
async fn expanded(a: std::net::SocketAddr, pack: &Value) -> Vec<String> {
    let mut out = vec![];
    for r in pack["text"].as_str().unwrap().split('[').skip(1).filter_map(|x| x.split(']').next()) {
        let (_, v) = call(a, "POST", "/v1/memory/expand", "k-o", Some(&json!({"pack": pack["pack"], "ref": r}))).await;
        out.push(v.to_string());
    }
    out
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_retracted_is_readable_at_any_known_at() {
    let a = start().await;
    let remember = |step: &str, text: &str, claims: Value| json!({"thread": "t", "step_id": step, "text": text, "entities": ["Ann"], "facts": claims, "visibility": "tenant"});
    let claim = |city: &str| json!([{"entity": "Ann", "attr": "location", "value": city}]);
    let first = ok(a, "/v1/memory/remember", "k-a", remember("1", "Ann lives in Lyon.", claim("Lyon"))).await;
    let second = ok(a, "/v1/memory/remember", "k-a", remember("2", "Ann lives in Paris.", claim("Paris"))).await;
    let third = ok(a, "/v1/memory/remember", "k-a", remember("3", "Ann asked for a refund.", json!([]))).await;
    // What was handed out before the retraction: a pack whose refs are expanded afterwards.
    let pack = ok(a, "/v1/memory/recall", "k-o", json!({"query": "Ann lives asked", "budget": 2000})).await;
    // The test sees what it looks for: before the retraction the reads show both.
    assert!(GONE.iter().all(|g| pack["text"].as_str().unwrap().contains(g)), "{pack}");
    for (route, answer) in reads(a, "k-o", None).await {
        assert!(GONE.iter().any(|g| answer.contains(g)), "{route}: {answer}");
    }
    assert!(get(a, "/v1/path?p=ENTITY%3DAnn", "k-o").await.contains("Paris"));
    assert!(expanded(a, &pack).await.iter().any(|x| x.contains("Paris")));
    let listed = ok(a, "/v1/memory/facts/list", "k-a", json!({"status": "any"})).await;
    let fact = listed["facts"].as_array().unwrap().iter().find(|f| f["value"] == "Paris").unwrap()["id"].clone();
    ok(a, "/v1/memory/facts/retract", "k-a", json!({"fact_id": fact, "reason": "planted"})).await;
    for e in [&second, &third] {
        ok(a, "/v1/memory/episodes/retract", "k-a", json!({"episode_id": e["episode"], "reason": "private"})).await;
    }

    let mut times: Vec<Option<Value>> = vec![None, Some(json!("2099-01-01"))];
    times.extend([&first, &second, &third].map(|w| Some(w["wts"].clone())));
    let mut leaks = vec![];
    for who in ["k-a", "k-o", "k-root"] {
        for known_at in &times {
            for (route, answer) in reads(a, who, known_at.as_ref()).await {
                leaks.extend(GONE.iter().filter(|g| answer.contains(*g)).map(|g| format!("{who} {route} {known_at:?}: {g}")));
            }
        }
        for path in [
            "/v1/path?p=ENTITY%3DAnn",
            "/v1/path?p=ENTITY%3DAnn%3Fhistory%3Dtrue",
            "/v1/path?p=ENTITY%3DAnn%2FATTR%3Dlocation%3Fhistory%3Dtrue",
            "/v1/path?p=PRINCIPAL%3Dalice%2FTHREAD%3Dt",
        ] {
            let answer = get(a, path, who).await;
            leaks.extend(GONE.iter().filter(|g| answer.contains(*g)).map(|g| format!("{who} {path}: {g}")));
        }
    }
    for answer in expanded(a, &pack).await {
        leaks.extend(GONE.iter().filter(|g| answer.contains(*g)).map(|g| format!("expand: {g}")));
    }
    assert!(leaks.is_empty(), "{leaks:#?}");

    // Between the replaced and the retracted fact the answer is the one that stands.
    let then = ok(a, "/v1/memory/recall", "k-a", json!({"query": "Ann location", "budget": 2000, "known_at": first["wts"]})).await;
    assert!(then["text"].as_str().unwrap().contains("Lyon"), "{then}");

    // The audit listings: the author's own, with the reason.
    let facts = ok(a, "/v1/memory/facts/list", "k-a", json!({"status": "retracted"})).await.to_string();
    let episodes = ok(a, "/v1/memory/episodes/list", "k-a", json!({"status": "retracted"})).await.to_string();
    assert!(facts.contains("Paris") && facts.contains("planted"), "{facts}");
    assert!(episodes.contains("refund") && episodes.contains("private"), "{episodes}");
    let export = ok(a, "/v1/memory/export", "k-a", json!({})).await.to_string();
    assert!(export.contains("Paris") && export.contains("refund"), "{export}");
}
