// SPDX-License-Identifier: Apache-2.0
//! A credential that expires, or is removed, ends the connections and streams it opened:
//! the native protocol (requests and CHANGES streams), the Redis facade and the HTTP event
//! stream. A new request with the same key already got 401 (docs/operations.md, "Rotate keys
//! and certificates"); an open connection gets the same refusal (native `P12`/401, Redis
//! `NOAUTH`, an `error` event) and is closed. Each test waits on what it can observe, not on
//! a fixed time.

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

/// A native connection opened before the key expired is refused with 401 after it, and
/// closed; one with a key that does not expire is not.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_requests_stop_when_the_key_expires() {
    let app = app("native", 1500);
    let a = start_native(app).await;
    let mut soon = Client::ready(a, "k-soon").await;
    let mut always = Client::ready(a, "k-always").await;
    soon.request(3, route::GET, "Doc", &[]).await;
    let f = soon.recv().await.unwrap();
    assert_ne!(f.op, op::ERROR, "the key still works before its expiry");
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut stream = 5;
    let refused = loop {
        assert!(Instant::now() < deadline, "the connection still serves after the key expired");
        stream += 2;
        soon.request(stream, route::GET, "Doc", &[]).await;
        match soon.recv().await {
            None => break None,
            Some(f) if f.op == op::ERROR && error_status(&f) == 401 => break Some(f),
            Some(f) => assert_ne!(f.op, op::ERROR, "{f:?}"),
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    if let Some(f) = refused {
        assert!(String::from_utf8_lossy(&f.body).contains("P12"), "{f:?}");
        assert!(soon.recv().await.is_none(), "the connection is closed after the refusal");
    }
    always.request(3, route::GET, "Doc", &[]).await;
    assert_ne!(always.recv().await.unwrap().op, op::ERROR, "a key that does not expire goes on");
}

/// A native CHANGES stream ends with a 401 error frame when its key expires, with no
/// request from the client.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_change_streams_end_when_the_key_expires() {
    let app = app("native-stream", 1500);
    let a = start_native(app).await;
    let mut c = Client::ready(a, "k-soon").await;
    c.request(7, route::CHANGES, "", &[("path", "Doc/*"), ("from", "now")]).await;
    let ended = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            match c.recv().await {
                Some(f) if f.stream == 7 && f.op == op::ERROR => break error_status(&f),
                Some(_) => {}
                None => break 0,
            }
        }
    })
    .await
    .expect("the stream ends once the key expired");
    assert_eq!(ended, 401);
}

async fn resp_cmd(s: &mut TcpStream, args: &[&str]) -> String {
    let mut b = format!("*{}\r\n", args.len()).into_bytes();
    for a in args {
        b.extend_from_slice(format!("${}\r\n{a}\r\n", a.len()).as_bytes());
    }
    s.write_all(&b).await.unwrap();
    let mut out = vec![0u8; 4096];
    let n = s.read(&mut out).await.unwrap();
    String::from_utf8_lossy(&out[..n]).into_owned()
}

/// A Redis connection authenticated before the key expired gets NOAUTH after, and is closed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn redis_commands_stop_when_the_key_expires() {
    let app = app("resp", 1500);
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::resp::serve(app, l, None));
    let mut s = TcpStream::connect(a).await.unwrap();
    assert!(resp_cmd(&mut s, &["AUTH", "k-soon"]).await.starts_with("+OK"));
    assert!(!resp_cmd(&mut s, &["GET", "Doc/D1"]).await.starts_with("-NOAUTH"));
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        assert!(Instant::now() < deadline, "the connection still serves after the key expired");
        let r = resp_cmd(&mut s, &["HSET", "Doc/D1", "title", "late"]).await;
        if r.starts_with("-NOAUTH") {
            assert!(r.contains("expired"), "{r}");
            break;
        }
        assert!(!r.is_empty(), "closed without the refusal");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let mut rest = vec![0u8; 16];
    assert_eq!(s.read(&mut rest).await.unwrap_or(0), 0, "the connection is closed after the refusal");
}

/// An HTTP event stream of a key that expires ends with an `error` event.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn event_streams_end_when_the_key_expires() {
    let app = app("sse", 1500);
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(app, l, None));
    let mut s = TcpStream::connect(a).await.unwrap();
    s.write_all(b"GET /v1/changes?path=Doc/*&from=now HTTP/1.1\r\nhost: t\r\naccept: text/event-stream\r\nauthorization: Token k-soon\r\n\r\n").await.unwrap();
    let text = tokio::time::timeout(Duration::from_secs(20), async {
        let mut all = String::new();
        let mut chunk = [0u8; 4096];
        loop {
            let n = s.read(&mut chunk).await.unwrap_or(0);
            if n == 0 {
                break;
            }
            all.push_str(&String::from_utf8_lossy(&chunk[..n]));
            if all.contains("event: error") {
                break;
            }
        }
        all
    })
    .await
    .expect("the stream ends once the key expired");
    assert!(text.starts_with("HTTP/1.1 200"), "{text}");
    assert!(text.contains("event: error") && text.contains("expired"), "{text}");
    // The stream says where it started before anything else (OliviaDB/oliviadb#379).
    let (st, er) = (text.find("event: started"), text.find("event: error"));
    assert!(st.is_some() && st < er && text.contains("\"position\""), "{text}");
}
