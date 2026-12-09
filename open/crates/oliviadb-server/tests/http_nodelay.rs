// SPDX-License-Identifier: Apache-2.0
//! Every HTTP connection the listener accepts has TCP_NODELAY set. Without it a response
//! written as head and body waits for the ACK of the head, which a peer delays up to 40 ms
//! (Linux tcp(7), TCP_NODELAY): the whole-customer read of the benchmark had its p99 at 44 ms
//! on a keep-alive connection and 11.7 ms with the option. The server counts the connections
//! it accepted with the option set; this test (its own process, so the count is exact) opens
//! some and checks the count.

use oliviadb_mcp::Core;
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::AuthConfig;
use oliviadb_server::{App, MemoryOnly};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[tokio::test]
async fn accepted_http_connections_have_nodelay() {
    let d = std::env::temp_dir().join(format!("oliviadb-server-nodelay-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-9"))).unwrap());
    let app = Arc::new(App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly)));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(app, l, None));
    assert_eq!(oliviadb_server::nodelay_connections(), 0);
    for n in 1..=3u64 {
        let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
        s.write_all(b"GET /healthz HTTP/1.1\r\nhost: t\r\nconnection: close\r\n\r\n").await.unwrap();
        let mut out = vec![];
        s.read_to_end(&mut out).await.unwrap();
        assert!(String::from_utf8_lossy(&out).starts_with("HTTP/1.1 200"));
        assert_eq!(oliviadb_server::nodelay_connections(), n);
    }
}
