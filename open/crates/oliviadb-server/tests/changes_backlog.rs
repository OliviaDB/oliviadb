// SPDX-License-Identifier: Apache-2.0
//! A change stream that starts behind (`GET /v1/changes`, server-sent events) delivers what
//! is there without waiting for another write: after a full batch the next one follows at
//! once, not at the keep-alive (15 s).

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory, SourceKind};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::{App, MemoryOnly};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_backlog_is_delivered_without_new_writes() {
    let d = std::env::temp_dir().join(format!("oliviadb-backlog-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-4"))).unwrap());
    for i in 0..100 {
        mem.assert_fact("t", "svc", &format!("E{i}"), "city", "Rome", "s", SourceKind::System, None).unwrap();
    }
    let key = ApiKey {
        id: Some("k".into()),
        expires_ms: None,
        sha256: sha256(b"k"),
        identity: Identity { tenant: "t".into(), principal: "svc".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        attrs: HashMap::new(),
        act_for: vec![],
    };
    let app = Arc::new(App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![key] }, Arc::new(MemoryOnly)));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(app, l, None));
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    s.write_all(b"GET /v1/changes?path=MEMORY&from=start&limit=5 HTTP/1.1\r\nhost: t\r\naccept: text/event-stream\r\nauthorization: Token k\r\n\r\n")
        .await
        .unwrap();
    // 20 batches: with one batch per keep-alive the last would come after several minutes.
    let mut all = String::new();
    let got = tokio::time::timeout(Duration::from_secs(10), async {
        let mut chunk = [0u8; 4096];
        while all.matches("event: change").count() < 100 {
            let n = s.read(&mut chunk).await.unwrap();
            assert!(n > 0, "closed");
            all.push_str(&String::from_utf8_lossy(&chunk[..n]));
        }
    })
    .await;
    assert!(got.is_ok(), "{} of 100 events after 10 s", all.matches("event: change").count());
}
