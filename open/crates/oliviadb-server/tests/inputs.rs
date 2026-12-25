// SPDX-License-Identifier: Apache-2.0
//! No input is ignored: a query parameter a route does not take, and a member of a wrong shape,
//! are refused and named.
mod common;
use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::{AccessProfiles, App, MemoryOnly, openapi};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

async fn start(name: &str) -> (std::net::SocketAddr, std::path::PathBuf) {
    let schema = common::SCHEMA;
    let d = std::env::temp_dir().join(format!("oliviadb-server-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-bm"))).unwrap());
    let k = ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(b"key-a"),
        identity: Identity { tenant: "t".into(), principal: "svc".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory, Profile::Admin] },
        attrs: HashMap::new(),
        act_for: vec![],
    };
    let app = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![k] }, Arc::new(MemoryOnly))
        .with_profiles(AccessProfiles::new(oliviadb_schema::load(schema).unwrap(), false).unwrap())
        .with_native_data()
        .unwrap();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));
    (a, d)
}

/// One request with extra headers: the status, the response head and the JSON body.
async fn req(a: std::net::SocketAddr, method: &str, path: &str, headers: &[(&str, &str)], body: Option<&Value>) -> (u16, String, Value) {
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    let b = body.map(|b| b.to_string()).unwrap_or_default();
    let extra: String = headers.iter().map(|(k, v)| format!("{k}: {v}\r\n")).collect();
    let r = format!(
        "{method} {path} HTTP/1.1\r\nhost: t\r\nconnection: close\r\nauthorization: Token key-a\r\ncontent-type: application/json\r\n{extra}content-length: {}\r\n\r\n{b}",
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
    (status, head.to_string(), serde_json::from_str(&body).unwrap_or(Value::String(body)))
}

/// Every operation the server describes refuses a query parameter it does not list, with 400 and
/// its name. The probes and `/metrics` are configured into load balancers and scrapers, which may
/// add to the address; `/mcp` follows MCP.
#[tokio::test(flavor = "multi_thread")]
async fn every_described_route_refuses_an_unknown_query_parameter() {
    let (a, _d) = start("inputs-query").await;
    let doc = openapi::document();
    let mut wrong = vec![];
    let mut asked = 0;
    for (path, item) in doc["paths"].as_object().unwrap() {
        if matches!(path.as_str(), "/healthz" | "/readyz" | "/metrics" | "/mcp") {
            continue;
        }
        let concrete = path.split('/').map(|s| if s.starts_with('{') { "x" } else { s }).collect::<Vec<_>>().join("/");
        for method in item.as_object().unwrap().keys() {
            let m = method.to_uppercase();
            let body = json!({});
            let (st, _, v) = req(a, &m, &format!("{concrete}?zzz_unknown=1"), &[], (m != "GET").then_some(&body)).await;
            asked += 1;
            if st != 400 || !v.to_string().contains("zzz_unknown") {
                wrong.push(format!("{m} {path}: {st} {v}"));
            }
        }
    }
    assert!(asked > 80, "{asked}");
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    for p in ["/healthz?t=1", "/readyz?t=1"] {
        assert_eq!(req(a, "GET", p, &[], None).await.0, 200, "{p}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_member_of_the_wrong_shape_is_refused() {
    let (a, _d) = start("inputs-members").await;
    let index = json!({"zz": 1});
    for (path, body, member) in [
        ("/v1/state/put", json!({"namespace": ["n"], "key": "k", "value": 1, "index": index}), "index"),
        ("/v1/state/append", json!({"namespace": ["n"], "value": 1, "index": index}), "index"),
        ("/v1/admin/subjects/erase", json!({"entity": "person:x", "request_state": index}), "request_state"),
        ("/v1/watches", json!({"entities": ["a:b"], "zzz": 1}), "zzz"),
    ] {
        let (st, _, v) = req(a, "POST", path, &[], Some(&body)).await;
        assert!(st == 422 && v.to_string().contains(member), "{path}: {st} {v}");
    }
    for ok in [json!(["a"]), json!(false), Value::Null] {
        let (st, _, v) = req(a, "POST", "/v1/state/append", &[], Some(&json!({"namespace": ["n"], "value": 1, "index": ok}))).await;
        assert_eq!(st, 200, "{ok}: {v}");
    }
}
