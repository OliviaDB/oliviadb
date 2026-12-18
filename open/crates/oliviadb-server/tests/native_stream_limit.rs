// SPDX-License-Identifier: Apache-2.0
//! Native CHANGES streams count against the same per-principal and server-wide limits as the
//! HTTP event streams (`stream_limits`, spec/server-limits.md section 2): one stream more is
//! answered 429 `too-many-requests` on its own stream and the connection stays; streams that end
//! (CANCEL) or whose connection drops free their place. Each step waits on what it can observe.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::wire::{self, Frame, Limits, op, route};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};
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

struct Client {
    s: TcpStream,
    buf: Vec<u8>,
}

impl Client {
    async fn recv(&mut self) -> Option<Frame> {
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
    }
    async fn send(&mut self, op: u8, stream: u32, body: &[u8]) {
        let _ = self.s.write_all(&wire::frame(op, stream, body)).await;
    }
    async fn ready(a: std::net::SocketAddr, key: &str) -> Client {
        let mut c = Client { s: TcpStream::connect(a).await.unwrap(), buf: vec![] };
        let mut b = 1u16.to_be_bytes().to_vec();
        b.extend_from_slice(&1u16.to_be_bytes());
        wire::put_map(&mut b, &BTreeMap::new());
        c.send(op::HELLO, 1, &b).await;
        assert_eq!(c.recv().await.unwrap().op, op::READY);
        let mut b = vec![];
        wire::put_lp(&mut b, b"token");
        wire::put_lp(&mut b, key.as_bytes());
        c.send(op::AUTH, 1, &b).await;
        assert_eq!(c.recv().await.unwrap().op, op::AUTH_OK);
        c
    }
    async fn request(&mut self, stream: u32, rt: u8, path: &str, q: &[(&str, &str)]) {
        let mut b = vec![rt];
        wire::put_lp(&mut b, path.as_bytes());
        wire::put_map(&mut b, &q.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect());
        wire::put_lp(&mut b, b"");
        self.send(op::REQUEST, stream, &b).await;
    }
}

fn error_status(f: &Frame) -> u16 {
    u16::from_be_bytes([f.body[0], f.body[1]])
}

async fn start_native(app: Arc<App>) -> std::net::SocketAddr {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(wire::serve(app, l, None, Limits::default(), false));
    a
}

fn limited(name: &str, per_principal: usize) -> Arc<App> {
    let mut app = Arc::try_unwrap(app(name, 3_600_000)).ok().unwrap();
    app.streams = oliviadb_server::StreamLimits { max_total: 100, max_per_principal: per_principal };
    Arc::new(app)
}

async fn open_stream(c: &mut Client, stream: u32) {
    c.request(stream, route::CHANGES, "", &[("path", "Doc/*"), ("from", "now")]).await;
}

/// The next ERROR frame of `stream` (other frames are skipped), or None when closed first.
async fn error_of(c: &mut Client, stream: u32) -> Option<u16> {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            match c.recv().await {
                Some(f) if f.stream == stream && f.op == op::ERROR => break Some(error_status(&f)),
                Some(_) => {}
                None => break None,
            }
        }
    })
    .await
    .expect("an answer")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_principal_has_a_bounded_number_of_native_change_streams() {
    let app = limited("native-cap", 2);
    let a = start_native(app).await;
    let mut c = Client::ready(a, "k-always").await;
    open_stream(&mut c, 3).await;
    open_stream(&mut c, 5).await;
    open_stream(&mut c, 7).await;
    // The third is refused on its own stream with 429; the connection stays.
    assert_eq!(error_of(&mut c, 7).await, Some(429));
    // The same principal on another connection is counted too.
    let mut d = Client::ready(a, "k-soon").await;
    open_stream(&mut d, 3).await;
    assert_eq!(error_of(&mut d, 3).await, Some(429));
    // Ending one stream (CANCEL) frees its place.
    c.send(op::CANCEL, 0, &3u32.to_be_bytes()).await;
    loop {
        let f = c.recv().await.unwrap();
        if f.stream == 3 && f.op == op::END {
            break;
        }
    }
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut id = 9;
    loop {
        assert!(Instant::now() < deadline, "the place of the ended stream was not freed");
        open_stream(&mut d, id).await;
        // A refused stream is answered at once; an accepted one is silent until a change.
        match tokio::time::timeout(Duration::from_millis(300), error_of(&mut d, id)).await {
            Err(_) => break,
            Ok(Some(429)) => id += 2,
            Ok(other) => panic!("{other:?}"),
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn streams_of_a_dropped_connection_free_their_places() {
    let app = limited("native-drop", 2);
    let a = start_native(app.clone()).await;
    {
        let mut c = Client::ready(a, "k-always").await;
        open_stream(&mut c, 3).await;
        open_stream(&mut c, 5).await;
        // Both are in; drop the connection without CANCEL.
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        assert!(Instant::now() < deadline, "the dropped connection's streams still hold their places");
        let mut c = Client::ready(a, "k-always").await;
        open_stream(&mut c, 3).await;
        open_stream(&mut c, 5).await;
        let refused = tokio::time::timeout(Duration::from_millis(500), error_of(&mut c, 5)).await;
        if refused.is_err() {
            break;
        }
    }
}
