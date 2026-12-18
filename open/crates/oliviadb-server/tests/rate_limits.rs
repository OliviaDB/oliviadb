// SPDX-License-Identifier: Apache-2.0
//! Request rates and the bound on the blocking pool of the HTTP listener (spec
//! server-limits.md 8; security review SEC-04): a client address or a caller past its rate is
//! answered 429 with `Retry-After` (RFC 9110 10.2.3) while others are served; requests beyond
//! `max_blocking` wait up to `blocking_wait` and are then answered 503 `busy`, retryable,
//! instead of each starting a thread.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::text::{Embedder, HashEmbedder};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::limits::{HttpLimits, Rate};
use oliviadb_server::{App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// The hashing embedder, taking `delay` per text (a slow model).
struct Slow(Duration);
impl Embedder for Slow {
    fn embed(&self, s: &str) -> Vec<f32> {
        std::thread::sleep(self.0);
        HashEmbedder { dims: 32 }.embed(s)
    }
    fn model_id(&self) -> &str {
        "test-slow"
    }
    fn dims(&self) -> usize {
        32
    }
}

fn key(k: &str, principal: &str) -> ApiKey {
    ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(k.as_bytes()),
        identity: Identity { tenant: "acme".into(), principal: principal.into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        attrs: HashMap::new(),
        act_for: vec![],
    }
}

async fn start(name: &str, limits: HttpLimits, delay: Duration) -> std::net::SocketAddr {
    let d = std::env::temp_dir().join(format!("oliviadb-rates-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mut c = Config::new(&d, oliviadb_testkit::key("master-rates"));
    c.embedder = Arc::new(Slow(delay));
    let mem = Arc::new(Memory::open(c).unwrap());
    let auth = AuthConfig { jwt: None, api_keys: vec![key("key-a", "agent-a"), key("key-b", "agent-b")] };
    let mut app = App::new(Core::new(mem), auth, Arc::new(MemoryOnly));
    app.http = limits;
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(Arc::new(app), l, None));
    a
}

/// One request (Connection: close): status, head, JSON body.
async fn call(a: std::net::SocketAddr, path: &str, key: &str, body: &Value) -> (u16, String, Value) {
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    let b = body.to_string();
    s.write_all(
        format!("POST {path} HTTP/1.1\r\nhost: t\r\nconnection: close\r\nauthorization: Token {key}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{b}", b.len()).as_bytes(),
    )
    .await
    .unwrap();
    let mut out = vec![];
    s.read_to_end(&mut out).await.unwrap();
    let t = String::from_utf8_lossy(&out).into_owned();
    let (head, rest) = t.split_once("\r\n\r\n").unwrap();
    let json = rest.find('{').map_or("null", |i| &rest[i..rest.rfind('}').map_or(rest.len(), |j| j + 1)]);
    (head.split(' ').nth(1).unwrap().parse().unwrap(), head.to_ascii_lowercase(), serde_json::from_str(json).unwrap_or(Value::Null))
}

fn get_key() -> Value {
    json!({"namespace": ["n"]})
}

#[tokio::test(flavor = "multi_thread")]
async fn a_caller_past_its_rate_gets_429_and_others_are_served() {
    let limits = HttpLimits { rate_per_address: Rate { per_second: 0, burst: 0 }, rate_per_caller: Rate { per_second: 1, burst: 3 }, ..HttpLimits::default() };
    let a = start("caller", limits, Duration::ZERO).await;
    for _ in 0..3 {
        assert_eq!(call(a, "/v1/state/list", "key-a", &get_key()).await.0, 200);
    }
    let (st, head, p) = call(a, "/v1/state/list", "key-a", &get_key()).await;
    assert_eq!(st, 429, "{p}");
    assert!(head.contains("retry-after: 1"), "{head}");
    // The exact wait (1 token at 1/s is up to 1000 ms; never rounded up to a whole second more).
    let ms: u64 = head.lines().find_map(|l| l.strip_prefix("retry-after-ms: ")).expect(&head).trim().parse().unwrap();
    assert!((1..=1000).contains(&ms) && p["retry_after_ms"] == ms, "{head} {p}");
    assert_eq!((p["type"].as_str(), p["retryable"].as_bool()), (Some("https://olivia-db.com/problems/rate-limited"), Some(true)), "{p}");
    // Another caller from the same address is served.
    assert_eq!(call(a, "/v1/state/list", "key-b", &get_key()).await.0, 200);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_address_past_its_rate_gets_429_whatever_the_key() {
    let limits = HttpLimits { rate_per_address: Rate { per_second: 1, burst: 3 }, rate_per_caller: Rate { per_second: 0, burst: 0 }, ..HttpLimits::default() };
    let a = start("address", limits, Duration::ZERO).await;
    for k in ["key-a", "key-b", "key-a"] {
        assert_eq!(call(a, "/v1/state/list", k, &get_key()).await.0, 200);
    }
    let (st, head, _) = call(a, "/v1/state/list", "key-b", &get_key()).await;
    assert_eq!(st, 429);
    assert!(head.contains("retry-after:"), "{head}");
    // Not even a wrong key is looked at; health checks stay open.
    assert_eq!(call(a, "/v1/state/list", "no-such-key", &get_key()).await.0, 429);
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    s.write_all(b"GET /healthz HTTP/1.1\r\nhost: t\r\nconnection: close\r\n\r\n").await.unwrap();
    let mut out = vec![];
    s.read_to_end(&mut out).await.unwrap();
    assert!(out.starts_with(b"HTTP/1.1 200"), "{}", String::from_utf8_lossy(&out));
}

#[tokio::test(flavor = "multi_thread")]
async fn requests_beyond_max_blocking_wait_then_get_503_busy() {
    let limits = HttpLimits { max_blocking: 1, blocking_wait: Duration::from_millis(200), ..HttpLimits::default() };
    let a = start("blocking", limits, Duration::from_millis(1500)).await;
    // A recall holds the one place while the slow embedder works on its question.
    let first = tokio::spawn(async move { call(a, "/v1/memory/recall", "key-a", &json!({"query": "anything", "budget": 100})).await });
    // The second waits 200 ms for the place, then is refused; the first is not affected.
    let mut busy = None;
    for _ in 0..50 {
        let (st, head, p) = call(a, "/v1/state/list", "key-b", &get_key()).await;
        if st == 503 {
            busy = Some((head, p));
            break;
        }
        // The recall has not taken its place yet: observable as a request that got through.
        assert_eq!(st, 200);
    }
    let (head, p) = busy.expect("a request was refused while the pool's one place was held");
    assert!(head.contains("retry-after: 1"), "{head}");
    assert_eq!((p["type"].as_str(), p["retryable"].as_bool()), (Some("https://olivia-db.com/problems/busy"), Some(true)), "{p}");
    assert_eq!(first.await.unwrap().0, 200);
    // The place is back: served again.
    assert_eq!(call(a, "/v1/state/list", "key-b", &get_key()).await.0, 200);
}

/// Refs OliviaDB/oliviadb#319: out of the box one caller is not held to the 500 requests a
/// second that made every HTTP benchmark show p99 of one second, and a sub-second wait is
/// told in milliseconds.
#[test]
fn the_default_rates_do_not_throttle_an_ordinary_service_and_the_wait_is_precise() {
    let d = HttpLimits::default();
    assert!(d.rate_per_caller.per_second >= 5000 && d.rate_per_caller.burst >= d.rate_per_caller.per_second, "{:?}", d.rate_per_caller);
    assert!(d.rate_per_address.per_second >= d.rate_per_caller.per_second);
    assert!(d.rate_per_caller.per_second > 0 && d.rate_per_address.per_second > 0, "the abuse protection stays on");
    assert!(d.rates_line().contains("per caller 10000/s, burst 20000"), "{}", d.rates_line());
}
