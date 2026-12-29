// SPDX-License-Identifier: Apache-2.0
//! How far each asynchronous index is behind, on `/metrics` (`docs/observability.md`,
//! "Asynchronous indexes"; OliviaDB/oliviadb#1022). The server here runs no maintenance of its
//! own, so the worker is stopped until the test runs a pass.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const SCHEMA: &str = r#"schema lag version 1
aggregate Item {
  key id: string(8)
  1 label: string(32)
  2 tag: string(32)
}
index item_by_tag on Item(tag) async
index item_by_label on Item(label)
index item_vec vector on Item(label) using lexical
profile ops for service "ops" {
  get Item/{id}
  insert Item
}
"#;

async fn call(a: std::net::SocketAddr, method: &str, path: &str, body: &str) -> (u16, String) {
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    let r = format!(
        "{method} {path} HTTP/1.1\r\nhost: test\r\nconnection: close\r\nauthorization: Token k\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    );
    s.write_all(r.as_bytes()).await.unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    let (head, body) = out.split_once("\r\n\r\n").unwrap();
    (head.split(' ').nth(1).unwrap().parse().unwrap(), body.to_string())
}

/// The value of the series `metric{index="..",kind=".."}`.
fn value(scrape: &str, metric: &str, index: &str, kind: &str) -> f64 {
    let series = format!("{metric}{{index=\"{index}\",kind=\"{kind}\"}} ");
    let line = scrape.lines().find_map(|l| l.strip_prefix(&series)).unwrap_or_else(|| panic!("no series {series}in\n{scrape}"));
    line.parse().unwrap()
}

/// `(commits, seconds, building)` of both asynchronous indexes, the secondary and the vector one.
async fn lag(a: std::net::SocketAddr) -> [(f64, f64, f64); 2] {
    let (st, m) = call(a, "GET", "/metrics", "").await;
    assert_eq!(st, 200, "{m}");
    // Only the asynchronous indexes have series: the other one is in the writing transaction.
    assert!(!m.contains("index=\"item_by_label\",kind="), "{m}");
    [("item_by_tag", "secondary"), ("item_vec", "vector")].map(|(ix, kind)| {
        (value(&m, "oliviadb_index_lag_commits", ix, kind), value(&m, "oliviadb_index_lag_seconds", ix, kind), value(&m, "oliviadb_index_building", ix, kind))
    })
}

async fn insert(a: std::net::SocketAddr, id: &str) {
    let (st, v) = call(a, "POST", &format!("/v1/aggregates/Item/{id}"), &json!({"fields": {"label": "red", "tag": "t"}}).to_string()).await;
    assert_eq!(st, 201, "{v}");
}

fn app(d: &std::path::Path, schema: &str) -> Arc<App> {
    let mem = Arc::new(Memory::open(Config::new(d, oliviadb_testkit::key("index-lag"))).unwrap());
    let identity = Identity { tenant: "acme".into(), principal: "ops".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory, Profile::Admin] };
    let key = ApiKey { id: None, expires_ms: None, sha256: sha256(b"k"), identity, attrs: HashMap::new(), act_for: vec![] };
    Arc::new(
        App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![key] }, Arc::new(MemoryOnly))
            .with_profiles(AccessProfiles::new(oliviadb_schema::load(schema).unwrap(), false).unwrap())
            .with_native_data()
            .unwrap(),
    )
}

async fn listen(app: Arc<App>) -> (std::net::SocketAddr, tokio::task::JoinHandle<()>) {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    let serving = tokio::spawn(async move {
        let _ = oliviadb_server::serve(app, l, None).await;
    });
    (a, serving)
}

/// Wait until only this reference to the application is left, then drop it: its store is free.
async fn wait_released(app: Arc<App>) {
    for _ in 0..500 {
        if Arc::strong_count(&app) == 1 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the server did not let go of the application");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stopped_index_worker_shows_as_growing_lag_and_a_pass_brings_it_to_zero() {
    let d = std::env::temp_dir().join(format!("oliviadb-index-lag-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let app = app(&d, SCHEMA);
    let a = listen(app.clone()).await.0;
    let pass = || {
        let app = app.clone();
        tokio::task::spawn_blocking(move || app.native.as_ref().unwrap().maintain().unwrap())
    };

    pass().await.unwrap();
    assert_eq!(lag(a).await, [(0.0, 0.0, 0.0); 2], "nothing to do");

    for id in ["a", "b", "c"] {
        insert(a, id).await;
    }
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let first = lag(a).await;
    for (commits, seconds, building) in first {
        assert_eq!((commits, building), (3.0, 0.0), "{first:?}");
        assert!(seconds >= 1.0, "{first:?}");
    }
    insert(a, "d").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let second = lag(a).await;
    for ((commits, seconds, _), (_, before, _)) in second.into_iter().zip(first) {
        assert_eq!(commits, 4.0, "{second:?}");
        assert!(seconds > before, "the oldest commit not applied ages: {first:?} {second:?}");
    }

    pass().await.unwrap();
    assert_eq!(lag(a).await, [(0.0, 0.0, 0.0); 2], "caught up");
    let (st, v) = call(a, "GET", "/v1/lookup/item_by_tag?key=t", "").await;
    let v: Value = serde_json::from_str(&v).unwrap();
    assert!(st != 200 || v["pending"] == json!(false), "{v}");
}

/// An index that has not been built yet says so: its lag is not zero by being unknown. Here
/// both are added to a store that already has data, and no maintenance has run.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_index_not_built_yet_is_marked_building() {
    let d = std::env::temp_dir().join(format!("oliviadb-index-lag-new-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let without: String = SCHEMA.lines().filter(|l| !l.starts_with("index ")).map(|l| format!("{l}\n")).collect();
    let first = app(&d, &without);
    let http = listen(first.clone()).await;
    insert(http.0, "a").await;
    insert(http.0, "b").await;
    // The server lets go of the store before the second one opens it.
    http.1.abort();
    let _ = http.1.await;
    wait_released(first).await;
    let a = listen(app(&d, &SCHEMA.replace("version 1", "version 2"))).await.0;
    for (commits, _, building) in lag(a).await {
        assert_eq!(building, 1.0);
        assert!(commits >= 2.0, "nothing of the two commits is applied: {commits}");
    }
}
