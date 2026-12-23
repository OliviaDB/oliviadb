// SPDX-License-Identifier: Apache-2.0
//! A private value of a fact does not take the shared one out of `memory.facts`
//! (spec/memory-retrieval.md 2, "Current values of several scopes", OliviaDB/oliviadb#931):
//! SQL is a view of the caller's own and the shared records, one row per scope; recall and
//! search show the most specific value and the others with `alternatives`. Nobody sees another
//! principal's private value, nor another tenant's records.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::{App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn key(tenant: &str, principal: &str) -> ApiKey {
    ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(format!("key-{tenant}-{principal}").as_bytes()),
        identity: Identity { tenant: tenant.into(), principal: principal.into(), teams: vec!["sales".into()], profiles: vec![Profile::Read, Profile::Memory] },
        attrs: HashMap::new(),
        act_for: vec![],
    }
}

async fn post(a: std::net::SocketAddr, path: &str, who: &str, body: Value) -> Value {
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    let b = body.to_string();
    let r = format!(
        "POST {path} HTTP/1.0\r\nhost: t\r\nauthorization: Token key-{who}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{b}",
        b.len()
    );
    s.write_all(r.as_bytes()).await.unwrap();
    let mut out = vec![];
    s.read_to_end(&mut out).await.unwrap();
    let text = String::from_utf8_lossy(&out).into_owned();
    let (head, rest) = text.split_once("\r\n\r\n").unwrap();
    assert!(head.split(' ').nth(1) == Some("200"), "{path} {b}: {text}");
    serde_json::from_str(rest).unwrap_or_else(|e| panic!("{e}: {text}"))
}

async fn remember(a: std::net::SocketAddr, who: &str, step: &str, attr: &str, value: &str, visibility: &str) {
    post(
        a,
        "/v1/memory/remember",
        who,
        json!({"step_id": step, "thread": "t", "text": format!("Orion Ltd {attr} is {value}."), "entities": ["Orion Ltd"],
               "facts": [{"entity": "Orion Ltd", "attr": attr, "value": value}], "visibility": visibility}),
    )
    .await;
}

/// `(attr, value, visibility)` of `memory.facts`, sorted.
async fn sql(a: std::net::SocketAddr, who: &str) -> Vec<String> {
    let r = post(a, "/v1/memory/query", who, json!({"sql": "SELECT attr, value, visibility FROM memory.facts WHERE entity = 'Orion Ltd'"})).await;
    let mut rows: Vec<String> =
        r["rows"].as_array().unwrap().iter().map(|r| format!("{} {} {}", r[0].as_str().unwrap(), r[1].as_str().unwrap(), r[2].as_str().unwrap())).collect();
    rows.sort();
    rows
}

/// The fact hits of a search, `snippet` or `snippet [scope]`, sorted.
async fn search(a: std::net::SocketAddr, who: &str, alternatives: bool) -> Vec<String> {
    let mut body = json!({"query": "Orion Ltd plan", "kind": "facts"});
    if alternatives {
        body["alternatives"] = json!(true);
    }
    let r = post(a, "/v1/memory/search", who, body).await;
    let mut hits: Vec<String> = r["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| match h["scope"].as_str() {
            Some(s) => format!("{} [{s}]", h["snippet"].as_str().unwrap()),
            None => h["snippet"].as_str().unwrap().to_string(),
        })
        .collect();
    hits.sort();
    hits
}

#[tokio::test(flavor = "multi_thread")]
async fn a_private_value_hides_no_shared_row_and_shows_to_nobody_else() {
    let d = std::env::temp_dir().join(format!("oliviadb-server-shared-facts-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-shared"))).unwrap());
    let auth = AuthConfig { jwt: None, api_keys: vec![key("acme", "app"), key("acme", "out"), key("beta", "app")] };
    let app = App::new(Core::new(mem), auth, Arc::new(MemoryOnly));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));

    remember(a, "acme-out", "1", "plan", "gold", "tenant").await;
    remember(a, "acme-out", "2", "region", "north", "tenant").await;
    remember(a, "acme-out", "3", "plan", "tin", "private").await;
    remember(a, "acme-app", "4", "plan", "silver", "private").await;
    remember(a, "acme-app", "5", "plan", "bronze", "team:sales").await;
    remember(a, "beta-app", "6", "plan", "copper", "tenant").await;

    assert_eq!(sql(a, "acme-app").await, ["plan bronze team:sales", "plan gold tenant", "plan silver private", "region north tenant"]);
    assert_eq!(sql(a, "acme-out").await, ["plan bronze team:sales", "plan gold tenant", "plan tin private", "region north tenant"]);
    assert_eq!(sql(a, "beta-app").await, ["plan copper tenant"]);
    let count = post(a, "/v1/memory/query", "acme-app", json!({"sql": "SELECT count(*) FROM memory.facts WHERE visibility = 'tenant'"})).await;
    assert_eq!(count["rows"][0][0], json!(2), "{count}");

    // Search shows what a reader reads, the most specific value, and the rest when asked.
    assert_eq!(search(a, "acme-app", false).await, ["Orion Ltd plan: silver", "Orion Ltd region: north"]);
    assert_eq!(
        search(a, "acme-app", true).await,
        ["Orion Ltd plan: bronze [team:sales]", "Orion Ltd plan: gold [tenant]", "Orion Ltd plan: silver [private]", "Orion Ltd region: north [tenant]"]
    );
    let others = search(a, "acme-out", true).await;
    assert!(!others.iter().any(|h| h.contains("silver") || h.contains("copper")), "{others:?}");
    assert_eq!(search(a, "beta-app", true).await, ["Orion Ltd plan: copper [tenant]"]);
    let _ = std::fs::remove_dir_all(d);
}
