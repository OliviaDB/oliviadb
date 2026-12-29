// SPDX-License-Identifier: Apache-2.0
//! The HTTP listener's connection limits and deadlines (spec/server-limits.md 8), as a slow or
//! hostile client meets them over real sockets: a TCP connection that never starts TLS, one
//! that sends nothing, a request head that trickles in, a body that never completes, and more
//! connections than the listener or one address may hold. Each case waits for the server to
//! close the connection (end of file), bounded far above the configured deadline, and
//! checks that a well-behaved client is still served.

// rustls 0.23.48 deprecates the ring provider constructor (no post-quantum key exchange); the
// ring provider is chosen on purpose, so the warning is allowed in this file.
#![allow(deprecated)]

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::limits::HttpLimits;
use oliviadb_server::{App, MemoryOnly};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// Far above every deadline these tests configure: a connection still open after it was
/// not closed by the server.
const BOUND: Duration = Duration::from_secs(10);

fn app(name: &str, limits: HttpLimits) -> Arc<App> {
    let d = std::env::temp_dir().join(format!("oliviadb-listener-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-9"))).unwrap());
    let auth = AuthConfig {
        jwt: None,
        api_keys: vec![ApiKey {
            id: None,
            expires_ms: None,
            sha256: sha256(b"key-a"),
            identity: Identity { tenant: "acme".into(), principal: "agent-a".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
            attrs: HashMap::new(),
            act_for: vec![],
        }],
    };
    let mut app = App::new(Core::new(mem), auth, Arc::new(MemoryOnly));
    app.http = limits;
    Arc::new(app)
}

async fn start(app: Arc<App>, tls: Option<Arc<rustls::ServerConfig>>) -> std::net::SocketAddr {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::serve(app, l, tls));
    a
}

/// Reads until the server closes the connection; how long that took. Panics past [`BOUND`].
async fn closed(s: &mut TcpStream) -> (Duration, Vec<u8>) {
    let t = Instant::now();
    let mut got = vec![];
    let mut buf = [0u8; 4096];
    loop {
        match tokio::time::timeout(BOUND, s.read(&mut buf)).await {
            Err(_) => panic!("the server kept the connection open for {BOUND:?}"),
            Ok(Ok(0)) | Ok(Err(_)) => return (t.elapsed(), got),
            Ok(Ok(n)) => got.extend_from_slice(&buf[..n]),
        }
    }
}

/// One `GET /healthz` on a connection of its own: its status.
async fn healthz(a: std::net::SocketAddr) -> u16 {
    let mut s = TcpStream::connect(a).await.unwrap();
    s.write_all(b"GET /healthz HTTP/1.1\r\nhost: t\r\nconnection: close\r\n\r\n").await.unwrap();
    let (_, out) = closed(&mut s).await;
    String::from_utf8_lossy(&out).split(' ').nth(1).and_then(|c| c.parse().ok()).unwrap_or(0)
}

fn fast() -> HttpLimits {
    HttpLimits {
        handshake_timeout: Duration::from_millis(300),
        header_timeout: Duration::from_millis(300),
        body_timeout: Duration::from_millis(300),
        idle_timeout: Duration::from_millis(300),
        ..HttpLimits::default()
    }
}

/// The TLS listener admits one refusal handshake beyond its capacity, and no more.
#[tokio::test(flavor = "multi_thread")]
async fn native_tls_capacity_has_one_bounded_refusal_slot() {
    use oliviadb_server::wire::{self, Limits, Rd, op, serve};
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    let tls = oliviadb_server::tls_config(cert.cert.pem().as_bytes(), cert.signing_key.serialize_pem().as_bytes()).unwrap();
    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert.cert.der().clone()).unwrap();
    let cc = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let connector = tokio_rustls::TlsConnector::from(Arc::new(cc));
    for (max_connections, max_connections_per_address) in [(1, 0), (10, 1)] {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let a = l.local_addr().unwrap();
        let limits = Limits { max_connections, max_connections_per_address, handshake_timeout: Duration::from_secs(10), ..Limits::default() };
        let server = tokio::spawn(serve(app(&format!("native-tls-capacity-{max_connections}"), fast()), l, Some(tls.clone()), limits.clone(), false));
        let first = TcpStream::connect(a).await.unwrap();
        let mut next = tokio::time::timeout(BOUND, connector.connect("localhost".try_into().unwrap(), TcpStream::connect(a).await.unwrap()))
            .await
            .expect("a bounded refusal handshake")
            .expect("the refusal slot still negotiates TLS");
        let mut excess = TcpStream::connect(a).await.unwrap();
        assert_eq!(tokio::time::timeout(BOUND, excess.read(&mut [0])).await.unwrap().unwrap(), 0);
        // READY, then a recognizable retryable refusal instead of a TLS error.
        next.write_all(&wire::frame(op::HELLO, 1, &[0, 1, 0, 1, 0])).await.unwrap();
        let mut bytes = vec![];
        tokio::time::timeout(BOUND, next.read_to_end(&mut bytes)).await.unwrap().unwrap();
        let (ready, used) = wire::parse(&bytes, limits.max_frame).unwrap().unwrap();
        assert_eq!(ready.op, op::READY);
        let (error, _) = wire::parse(&bytes[used..], limits.max_frame).unwrap().unwrap();
        assert_eq!(error.op, op::ERROR);
        let mut r = Rd::new(&error.body);
        assert_eq!(r.u16().unwrap(), 503);
        let p: serde_json::Value = serde_json::from_slice(r.lp().unwrap()).unwrap();
        assert_eq!(p["retryable"], true);
        drop(first);
        server.abort();
        let _ = server.await;
    }
}

#[tokio::test]
async fn a_connection_that_never_starts_tls_is_closed_at_the_handshake_deadline() {
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    let tls = oliviadb_server::tls_config(cert.cert.pem().as_bytes(), cert.signing_key.serialize_pem().as_bytes()).unwrap();
    let a = start(app("tls", fast()), Some(tls)).await;
    let mut silent = vec![];
    for _ in 0..16 {
        silent.push(TcpStream::connect(a).await.unwrap());
    }
    // A real TLS client still gets through while they wait.
    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert.cert.der().clone()).unwrap();
    let cc = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let mut s = tokio_rustls::TlsConnector::from(Arc::new(cc)).connect("localhost".try_into().unwrap(), TcpStream::connect(a).await.unwrap()).await.unwrap();
    s.write_all(b"GET /healthz HTTP/1.1\r\nhost: t\r\nconnection: close\r\n\r\n").await.unwrap();
    let mut out = vec![];
    s.read_to_end(&mut out).await.unwrap();
    assert!(out.starts_with(b"HTTP/1.1 200"), "{}", String::from_utf8_lossy(&out));
    for s in &mut silent {
        let (_, got) = closed(s).await;
        assert!(got.is_empty(), "nothing is sent to a client that never started TLS");
    }
}

/// A plain connection that sends nothing, and a keep-alive connection after its answer, are
/// closed once no request has been in flight for idle_timeout.
#[tokio::test(flavor = "multi_thread")]
async fn connections_without_a_request_in_flight_are_closed_when_idle() {
    let a = start(app("idle", fast()), None).await;
    let mut s = TcpStream::connect(a).await.unwrap();
    let (took, got) = closed(&mut s).await;
    assert!(got.is_empty() && took >= Duration::from_millis(250), "closed after {took:?}");
    let mut s = TcpStream::connect(a).await.unwrap();
    s.write_all(b"GET /healthz HTTP/1.1\r\nhost: t\r\n\r\n").await.unwrap();
    let (_, got) = closed(&mut s).await;
    let text = String::from_utf8_lossy(&got);
    assert!(text.starts_with("HTTP/1.1 200") && text.contains("\"ok\""), "{text}");
}

/// A connection that completes the TLS handshake and sends nothing is closed at
/// `header_timeout` (10 s default), not `idle_timeout` (60 s), regardless of hyper-util
/// version or ALPN (OliviaDB/oliviadb-enterprise#48).
#[tokio::test(flavor = "multi_thread")]
async fn a_silent_tls_connection_is_closed_at_header_timeout() {
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    let tls = oliviadb_server::tls_config(cert.cert.pem().as_bytes(), cert.signing_key.serialize_pem().as_bytes()).unwrap();
    let limits = HttpLimits { header_timeout: Duration::from_millis(300), idle_timeout: Duration::from_secs(30), ..fast() };
    let a = start(app("silent-tls-head", limits), Some(tls)).await;
    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert.cert.der().clone()).unwrap();
    let cc = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let mut s = tokio_rustls::TlsConnector::from(Arc::new(cc)).connect("localhost".try_into().unwrap(), TcpStream::connect(a).await.unwrap()).await.unwrap();
    let t = Instant::now();
    let mut buf = [0u8; 64];
    let r = tokio::time::timeout(Duration::from_secs(5), s.read(&mut buf)).await.expect("closed at header_timeout, not idle_timeout");
    let took = t.elapsed();
    assert!(matches!(r, Ok(0) | Err(_)), "expected EOF/close, got {r:?}");
    assert!(took >= Duration::from_millis(200) && took < Duration::from_secs(5), "closed after {took:?}");
}

/// A request head sent a byte at a time (slowloris) never completes it within header_timeout:
/// the connection is closed although bytes keep arriving.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_head_that_trickles_in_is_cut_off() {
    let limits = HttpLimits { idle_timeout: Duration::from_secs(30), ..fast() };
    let a = start(app("trickle", limits), None).await;
    let mut s = TcpStream::connect(a).await.unwrap();
    s.write_all(b"GET /healthz HTTP/1.1\r\n").await.unwrap();
    let t = Instant::now();
    let mut tick = tokio::time::interval(Duration::from_millis(50));
    let mut buf = [0u8; 1024];
    let closed_after = loop {
        tokio::select! {
            _ = tick.tick() => {
                if s.write_all(b"x").await.is_err() {
                    break t.elapsed();
                }
            }
            // Anything read (an error answer) or the end of the connection: the server cut it.
            _ = s.read(&mut buf) => break t.elapsed(),
        }
        assert!(t.elapsed() < BOUND, "the server kept reading a trickling head for {BOUND:?}");
    };
    assert!(closed_after < Duration::from_secs(5), "closed after {closed_after:?}");
    assert_eq!(healthz(a).await, 200);
}

/// A body that does not arrive within body_timeout: 408 `request-timeout`, and the
/// connection closes.
#[tokio::test(flavor = "multi_thread")]
async fn a_body_that_does_not_arrive_is_answered_408() {
    let limits = HttpLimits { idle_timeout: Duration::from_secs(30), ..fast() };
    let a = start(app("body", limits), None).await;
    let mut s = TcpStream::connect(a).await.unwrap();
    s.write_all(b"POST /v1/memory/remember HTTP/1.1\r\nhost: t\r\nauthorization: Bearer key-a\r\ncontent-type: application/json\r\ncontent-length: 100\r\n\r\n{\"text\":").await.unwrap();
    let mut buf = vec![0u8; 4096];
    let n = tokio::time::timeout(BOUND, s.read(&mut buf)).await.expect("an answer").unwrap();
    let text = String::from_utf8_lossy(&buf[..n]);
    assert!(text.starts_with("HTTP/1.1 408"), "{text}");
    assert!(text.contains("request-timeout"), "{text}");
}

/// More connections than one address may hold, or than the listener holds: the extra one is
/// closed at once (nothing read, nothing sent), and served again once a place is free.
#[tokio::test(flavor = "multi_thread")]
async fn connections_over_the_limits_are_closed_at_once() {
    for (name, limits) in [
        ("per-address", HttpLimits { max_connections: 100, max_connections_per_address: 2, idle_timeout: Duration::from_secs(30), ..fast() }),
        ("total", HttpLimits { max_connections: 2, max_connections_per_address: 0, idle_timeout: Duration::from_secs(30), ..fast() }),
    ] {
        let a = start(app(name, limits), None).await;
        let held = [TcpStream::connect(a).await.unwrap(), TcpStream::connect(a).await.unwrap()];
        let mut third = TcpStream::connect(a).await.unwrap();
        let (took, got) = closed(&mut third).await;
        assert!(got.is_empty() && took < Duration::from_secs(5), "{name}: closed after {took:?}");
        drop(held);
        // The server sees the two close and gives their places back: a request then succeeds.
        let t = Instant::now();
        while healthz(a).await != 200 {
            assert!(t.elapsed() < BOUND, "{name}: no place given back");
            tokio::task::yield_now().await;
        }
    }
}

/// The limits are read from the configuration file (`http_limits`); a wrong value is an
/// error that names the key.
#[test]
fn http_limits_in_the_configuration() {
    let d = std::env::temp_dir().join(format!("oliviadb-listener-cfg-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    let write = |v: serde_json::Value| {
        let p = d.join("server.json");
        std::fs::write(&p, v.to_string()).unwrap();
        oliviadb_server::config::Config::load(&p)
    };
    let base = serde_json::json!({"listen": "127.0.0.1:0", "dir": d.join("data"), "api_keys": []});
    let c = write(base.clone()).unwrap();
    assert_eq!(c.http_limits, HttpLimits::default());
    let mut v = base.clone();
    v["http_limits"] = serde_json::json!({"max_connections": 10, "max_connections_per_address": 0, "handshake_timeout_ms": 2000, "header_timeout_ms": 3000, "body_timeout_ms": 4000, "idle_timeout_ms": 5000,
        "requests_per_second_per_address": 0, "burst_per_address": 7, "requests_per_second_per_caller": 20, "burst_per_caller": 40, "max_blocking": 8, "blocking_wait_ms": 900});
    let c = write(v).unwrap();
    assert_eq!(
        c.http_limits,
        HttpLimits {
            max_connections: 10,
            max_connections_per_address: 0,
            max_unauthenticated_per_address: 0,
            handshake_timeout: Duration::from_secs(2),
            header_timeout: Duration::from_secs(3),
            body_timeout: Duration::from_secs(4),
            idle_timeout: Duration::from_secs(5),
            rate_per_address: oliviadb_server::limits::Rate { per_second: 0, burst: 7 },
            rate_per_caller: oliviadb_server::limits::Rate { per_second: 20, burst: 40 },
            max_blocking: 8,
            blocking_wait: Duration::from_millis(900),
        }
    );
    let mut v = base;
    v["http_limits"] = serde_json::json!({"idle_timeout_ms": 0});
    let e = write(v).err().expect("0 ms refused");
    assert!(e.contains("http_limits.idle_timeout_ms"), "{e}");
}

/// The Redis-protocol facade takes the same connection limits and TLS deadline: a connection
/// that never starts TLS is closed at the deadline, one over the per-address limit at once.
#[tokio::test(flavor = "multi_thread")]
async fn the_redis_facade_has_the_same_connection_limits() {
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    let tls = oliviadb_server::tls_config(cert.cert.pem().as_bytes(), cert.signing_key.serialize_pem().as_bytes()).unwrap();
    let limits = HttpLimits { max_connections_per_address: 2, ..fast() };
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::resp::serve(app("resp", limits), l, Some(tls)));
    let t0 = Instant::now();
    let mut silent = [TcpStream::connect(a).await.unwrap(), TcpStream::connect(a).await.unwrap()];
    let mut third = TcpStream::connect(a).await.unwrap();
    let (took, _) = closed(&mut third).await;
    assert!(took < Duration::from_millis(250), "over the per-address limit: closed at once, not at the deadline ({took:?})");
    for s in &mut silent {
        let (_, got) = closed(s).await;
        let took = t0.elapsed();
        assert!(got.is_empty() && took >= Duration::from_millis(250), "closed at the handshake deadline ({took:?})");
    }
}

/// What an unauthenticated Redis client may make the server hold is bounded: the length of a
/// line, the arguments and their size, the time to authenticate and the number of such
/// connections.
#[tokio::test]
async fn redis_before_authentication_is_bounded() {
    let limits = HttpLimits { handshake_timeout: Duration::from_secs(2), ..HttpLimits::default() };
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::resp::serve(app("resp-login", limits), l, None));
    // Each is refused long before the deadline, without the rest of it being read.
    let big = [vec![b'x'; 100_000], b"*10000\r\n".to_vec(), b"*2\r\n$4\r\nAUTH\r\n$1000000\r\n".to_vec(), [b"*1\r\n$".to_vec(), vec![b'1'; 100_000]].concat()];
    for b in big {
        let mut c = TcpStream::connect(a).await.unwrap();
        let t0 = Instant::now();
        let _ = c.write_all(&b).await;
        closed(&mut c).await;
        assert!(t0.elapsed() < Duration::from_secs(1), "refused at once, not at the deadline");
    }
    // Commands that do not authenticate do not move the deadline.
    let mut c = TcpStream::connect(a).await.unwrap();
    let t0 = Instant::now();
    while c.write_all(b"PING\r\n").await.is_ok() && t0.elapsed() < Duration::from_secs(5) {
        let mut buf = [0u8; 256];
        if !matches!(tokio::time::timeout(Duration::from_secs(1), c.read(&mut buf)).await, Ok(Ok(n)) if n > 0) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let took = t0.elapsed();
    assert!(took >= Duration::from_millis(1800) && took < Duration::from_secs(4), "closed at the deadline ({took:?})");
    // A hundred connections may be waiting to authenticate; one more of the same address waits
    // a moment for a place and is closed.
    let mut waiting = Vec::new();
    for _ in 0..100 {
        waiting.push(TcpStream::connect(a).await.unwrap());
    }
    let mut over = TcpStream::connect(a).await.unwrap();
    let (took, _) = closed(&mut over).await;
    assert!(took >= Duration::from_millis(1800) && took < Duration::from_secs(4), "{took:?}");
}

/// Ninety Redis clients of one address that authenticate at once are all answered.
#[tokio::test(flavor = "multi_thread")]
async fn redis_clients_reconnecting_at_once_are_not_refused() {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(oliviadb_server::resp::serve(app("resp-storm", HttpLimits::default()), l, None));
    let mut all = Vec::new();
    for _ in 0..90 {
        all.push(TcpStream::connect(a).await.unwrap());
    }
    for (i, c) in all.iter_mut().enumerate() {
        c.write_all(b"*2\r\n$4\r\nAUTH\r\n$5\r\nkey-a\r\n").await.unwrap();
        let mut ok = [0u8; 5];
        tokio::time::timeout(BOUND, c.read_exact(&mut ok)).await.unwrap().unwrap_or_else(|e| panic!("connection {i}: {e}"));
        assert_eq!(&ok, b"+OK\r\n", "connection {i}");
    }
}

/// Two hundred native connections of one address that have not authenticated yet are all kept:
/// there is room for them.
#[tokio::test]
async fn native_connections_of_one_address_are_not_refused_while_there_is_room() {
    use oliviadb_server::wire::{Limits, serve};
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(serve(app("native-storm", HttpLimits::default()), l, None, Limits::default(), false));
    let mut all = Vec::new();
    for _ in 0..200 {
        all.push(TcpStream::connect(a).await.unwrap());
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    for (i, c) in all.iter_mut().enumerate() {
        let r = tokio::time::timeout(Duration::from_millis(1), c.read(&mut [0])).await;
        assert!(r.is_err(), "connection {i} was closed: {r:?}");
    }
}

/// `[::]` on a free port, taking IPv4 too: Windows sockets take IPv6 only unless told otherwise.
fn dual_stack_socket() -> std::net::TcpListener {
    use socket2::{Domain, Socket, Type};
    let s = Socket::new(Domain::IPV6, Type::STREAM, None).unwrap();
    s.set_only_v6(false).unwrap();
    s.bind(&"[::]:0".parse::<std::net::SocketAddr>().unwrap().into()).unwrap();
    s.listen(128).unwrap();
    s.into()
}

/// A listener that takes IPv4 and IPv6, for two client addresses on one machine.
fn dual_stack() -> tokio::net::TcpListener {
    let l = dual_stack_socket();
    l.set_nonblocking(true).unwrap();
    tokio::net::TcpListener::from_std(l).unwrap()
}

/// With every place taken by silent connections of one address, another address gets in after
/// about a second and the oldest silent one is closed for it. (Native only here: the Redis facade takes no
/// plain-text listener that both loopback addresses reach.)
#[tokio::test]
async fn native_gives_a_place_to_another_address() {
    use oliviadb_server::wire::{Limits, serve};
    let l = dual_stack();
    let port = l.local_addr().unwrap().port();
    let limits = Limits { max_connections: 8, ..Limits::default() };
    tokio::spawn(serve(app("native-evict", HttpLimits::default()), l, None, limits, true));
    let mut idle = Vec::new();
    for _ in 0..6 {
        idle.push(TcpStream::connect(("127.0.0.1", port)).await.unwrap());
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let mut other = TcpStream::connect(("::1", port)).await.unwrap();
    let (took, _) = closed(&mut idle[0]).await;
    assert!(took >= Duration::from_millis(600) && took < Duration::from_millis(1600), "{took:?}");
    let r = tokio::time::timeout(Duration::from_millis(300), other.read(&mut [0])).await;
    assert!(r.is_err(), "{r:?}");
}
