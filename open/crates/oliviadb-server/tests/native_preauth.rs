// SPDX-License-Identifier: Apache-2.0
//! Before `AUTH_OK` a connection has not said who it is: its frames are bounded at 16 KiB
//! (spec/native-protocol.md, section 3), whatever `max_frame` allows afterwards.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::wire::{self, Frame, Limits, op, route};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const SCHEMA: &str = r#"schema w version 1
aggregate Doc {
  key id: string(4)
  1 title: string(20)
}
profile w for service "svc" {
  get Doc/{id}/**
  list Doc limit 100
  insert Doc
  update Doc/{id}
  watch Doc/**
}
"#;

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64
}

fn app(name: &str, expires_in_ms: i64) -> Arc<App> {
    let d = std::env::temp_dir().join(format!("oliviadb-expiry-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-4"))).unwrap());
    let key = |label: &str, expires_ms| ApiKey {
        id: Some(label.into()),
        expires_ms,
        sha256: sha256(label.as_bytes()),
        identity: Identity { tenant: "t".into(), principal: "svc".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        attrs: HashMap::new(),
        act_for: vec![],
    };
    let auth = AuthConfig { jwt: None, api_keys: vec![key("k-soon", Some(now_ms() + expires_in_ms)), key("k-always", None)] };
    Arc::new(
        App::new(Core::new(mem), auth, Arc::new(MemoryOnly))
            .with_profiles(AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap())
            .with_native_data()
            .unwrap(),
    )
}

async fn start_native(app: Arc<App>) -> std::net::SocketAddr {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(wire::serve(app, l, None, Limits::default(), false));
    a
}

struct Client {
    s: TcpStream,
    buf: Vec<u8>,
}

impl Client {
    async fn recv(&mut self) -> Option<Frame> {
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                if let Some((f, n)) = wire::parse(&self.buf, 1 << 24).unwrap() {
                    self.buf.drain(..n);
                    return Some(f);
                }
                let mut c = [0u8; 8192];
                match self.s.read(&mut c).await {
                    Ok(0) | Err(_) => return None,
                    Ok(n) => self.buf.extend_from_slice(&c[..n]),
                }
            }
        })
        .await
        .expect("an answer")
    }
    async fn send(&mut self, op: u8, stream: u32, body: &[u8]) {
        let _ = self.s.write_all(&wire::frame(op, stream, body)).await;
    }
}

fn hello(pad: usize) -> Vec<u8> {
    let mut b = 1u16.to_be_bytes().to_vec();
    b.extend_from_slice(&1u16.to_be_bytes());
    wire::put_map(&mut b, &BTreeMap::from([("pad".to_string(), "x".repeat(pad))]));
    b
}

fn auth(token: &str) -> Vec<u8> {
    let mut b = vec![];
    wire::put_lp(&mut b, b"token");
    wire::put_lp(&mut b, token.as_bytes());
    b
}

/// The frame is refused from its header: an ERROR that names the limit, then the end.
async fn refused(c: &mut Client) {
    let f = c.recv().await.expect("an ERROR frame");
    let text = String::from_utf8_lossy(&f.body);
    assert!(f.op == op::ERROR && text.contains("16384"), "{} {text}", f.op);
    assert!(c.recv().await.is_none(), "the connection is closed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_frame_before_authentication_is_at_most_16_kib() {
    let a = start_native(app("preauth", 3_600_000)).await;
    let open = async || Client { s: TcpStream::connect(a).await.unwrap(), buf: vec![] };
    // HELLO of more than 16 KiB.
    let mut c = open().await;
    c.send(op::HELLO, 1, &hello(17_000)).await;
    refused(&mut c).await;
    // AUTH of more than 16 KiB.
    let mut c = open().await;
    c.send(op::HELLO, 1, &hello(0)).await;
    assert_eq!(c.recv().await.unwrap().op, op::READY);
    c.send(op::AUTH, 1, &auth(&"k".repeat(17_000))).await;
    refused(&mut c).await;
    // Only the header is needed: nothing of an announced mebibyte is waited for.
    let mut c = open().await;
    c.s.write_all(&1_000_000u32.to_be_bytes()).await.unwrap();
    refused(&mut c).await;
    // Under the bound it is read, and after AUTH_OK a larger frame is, also one sent without
    // waiting for the answers.
    let mut c = open().await;
    let mut all = wire::frame(op::HELLO, 1, &hello(15_000));
    all.extend(wire::frame(op::AUTH, 1, &auth("k-always")));
    let mut req = vec![route::GET];
    wire::put_lp(&mut req, b"Doc/d1");
    wire::put_map(&mut req, &BTreeMap::from([("pad".to_string(), "x".repeat(100_000))]));
    wire::put_lp(&mut req, b"");
    all.extend(wire::frame(op::REQUEST, 3, &req));
    c.s.write_all(&all).await.unwrap();
    assert_eq!(c.recv().await.unwrap().op, op::READY);
    assert_eq!(c.recv().await.unwrap().op, op::AUTH_OK);
    let f = c.recv().await.unwrap();
    assert_eq!(f.stream, 3, "the large request is answered on its stream");
}
