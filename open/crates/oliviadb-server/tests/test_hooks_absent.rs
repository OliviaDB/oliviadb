// SPDX-License-Identifier: Apache-2.0
//! A build without the cargo feature `test-hooks` (the default, and the images' and release
//! binaries') has no fault routes whatever a request asks (OliviaDB/oliviadb#651): they are
//! unknown routes, even for an admin, and a commit is answered as ever. The feature's own tests
//! are `test_hooks.rs`.
#![cfg(not(feature = "test-hooks"))]
use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::{App, MemoryOnly};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

async fn status(a: std::net::SocketAddr, method: &str, path: &str, body: &str) -> u16 {
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    let r = format!(
        "{method} {path} HTTP/1.1\r\nhost: test\r\nconnection: close\r\nauthorization: Token k-ops\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    );
    s.write_all(r.as_bytes()).await.unwrap();
    let mut out = vec![];
    s.read_to_end(&mut out).await.unwrap();
    String::from_utf8_lossy(&out).split(' ').nth(1).unwrap().parse().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_default_build_has_no_fault_routes() {
    let d = std::env::temp_dir().join(format!("oliviadb-server-hooks-absent-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-hooks-absent"))).unwrap());
    let k = ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(b"k-ops"),
        identity: Identity { tenant: "ops".into(), principal: "ops".into(), teams: vec![], profiles: vec![Profile::Admin] },
        attrs: HashMap::new(),
        act_for: vec![],
    };
    let app = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![k] }, Arc::new(MemoryOnly));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));
    let arm = r#"{"tenant": "t1", "fault": "lose-answer"}"#;
    assert_eq!(status(a, "POST", "/v1/admin/test/faults", arm).await, 404);
    assert_eq!(status(a, "GET", "/v1/admin/test/requests?tenant=t1", "").await, 404);
    assert_eq!(status(a, "DELETE", "/v1/admin/test/faults?tenant=t1", "").await, 404);
}
