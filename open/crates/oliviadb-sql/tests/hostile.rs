// SPDX-License-Identifier: Apache-2.0
//! Hostile clients of the SQL listener, before authentication: a declared message length it
//! does not send, a client that sends nothing, more connections than the limit. Each is cut
//! off by the server within a bounded time instead of holding a thread (and memory) forever.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("oliviadb-sql-hostile-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("library")).unwrap();
    d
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

/// A server on a free port from a configuration with `extra` added; its address.
fn server(tag: &str, extra: serde_json::Value) -> String {
    server_on(std::net::TcpListener::bind("127.0.0.1:0").unwrap(), tag, extra)
}

fn server_on(l: std::net::TcpListener, tag: &str, extra: serde_json::Value) -> String {
    let d = dir(tag);
    let mut cfg = serde_json::json!({"replica": "replica", "library": "library", "users": []});
    for (k, v) in extra.as_object().unwrap() {
        cfg[k] = v.clone();
    }
    std::fs::write(d.join("sql.json"), cfg.to_string()).unwrap();
    let (s, _) = oliviadb_sql::server::from_config(&d.join("sql.json"), oliviadb_sql::server::single()).unwrap();
    let addr = l.local_addr().unwrap().to_string();
    std::thread::spawn(move || Arc::new(s).serve(l));
    addr
}

/// A startup message (protocol 3.0) for `user`.
fn startup(user: &str) -> Vec<u8> {
    let mut body = 196608i32.to_be_bytes().to_vec();
    for p in ["user", user, ""] {
        body.extend(p.as_bytes());
        body.push(0);
    }
    let mut m = ((body.len() + 4) as i32).to_be_bytes().to_vec();
    m.extend(body);
    m
}

/// Reads until the server closes the connection; panics after `limit`. Returns what it sent.
fn until_closed(c: &mut TcpStream, limit: Duration) -> Vec<u8> {
    // macOS refuses socket options on a connection the peer has already reset.
    if c.set_read_timeout(Some(limit)).is_err() {
        return Vec::new();
    }
    let t = Instant::now();
    let mut got = Vec::new();
    let mut b = [0u8; 4096];
    loop {
        match c.read(&mut b) {
            Ok(0) => return got,
            Ok(n) => got.extend(&b[..n]),
            // Windows reports a connection the peer closed while this side still wrote as aborted, not reset.
            Err(e) if matches!(e.kind(), std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted) => return got,
            Err(e) => panic!("the server kept the connection open for {:?}: {e}", t.elapsed()),
        }
        assert!(t.elapsed() < limit, "the server kept the connection open");
    }
}

#[test]
fn a_huge_sasl_length_before_authentication_is_refused_at_once() {
    let addr = server("huge", serde_json::json!({}));
    let mut c = TcpStream::connect(&addr).unwrap();
    c.write_all(&startup("nobody")).unwrap();
    // The SASL request (R, 10) arrives; answer with a SASLInitialResponse header that
    // declares 64 MiB and send no body.
    let mut h = [0u8; 5];
    c.read_exact(&mut h).unwrap();
    assert_eq!(h[0], b'R');
    let mut rest = vec![0u8; i32::from_be_bytes([h[1], h[2], h[3], h[4]]) as usize - 4];
    c.read_exact(&mut rest).unwrap();
    let mut m = vec![b'p'];
    m.extend((64i32 << 20).to_be_bytes());
    c.write_all(&m).unwrap();
    until_closed(&mut c, Duration::from_secs(10));
}

#[test]
fn a_client_that_does_not_authenticate_in_time_is_disconnected() {
    let addr = server("slow", serde_json::json!({"auth_timeout_ms": 300}));
    // Nothing at all.
    let mut c = TcpStream::connect(&addr).unwrap();
    until_closed(&mut c, Duration::from_secs(10));
    // A byte now and then: each read is short, the deadline is not.
    let mut c = TcpStream::connect(&addr).unwrap();
    let s = startup("nobody");
    let t = Instant::now();
    for b in &s[..4] {
        if c.write_all(&[*b]).is_err() {
            break;
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    until_closed(&mut c, Duration::from_secs(10));
    assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
}

#[test]
fn connections_over_the_limit_are_refused_with_53300() {
    let addr = server("many", serde_json::json!({"max_connections": 2}));
    let _a = TcpStream::connect(&addr).unwrap();
    let _b = TcpStream::connect(&addr).unwrap();
    let mut c = TcpStream::connect(&addr).unwrap();
    let got = until_closed(&mut c, Duration::from_secs(10));
    assert_eq!(got.first(), Some(&b'E'), "{got:?}");
    assert!(got.windows(5).any(|w| w == b"53300"), "{}", String::from_utf8_lossy(&got));
    // A closed connection frees its place.
    drop(_a);
    let t = Instant::now();
    loop {
        let mut d = TcpStream::connect(&addr).unwrap();
        d.write_all(&startup("nobody")).unwrap();
        let mut h = [0u8; 1];
        d.read_exact(&mut h).unwrap();
        if h[0] == b'R' {
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(10), "the place of a closed connection was not freed");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// With a certificate configured, TLS is required by default (`require_tls`, issue 147): a
/// plaintext startup (libpq `sslmode=disable`, or a stripped negotiation) is refused with
/// FATAL 28000 before any authentication exchange, and `"require_tls": false` is the
/// documented way to admit plaintext beside TLS. The SSLRequest is still answered `S`.
/// Expected codes: PostgreSQL 16 documentation, Appendix A, 28000
/// invalid_authorization_specification; the answer to SSLRequest is "Frontend/Backend
/// Protocol", 53.2.10 "SSL Session Encryption" (`S`).
#[test]
fn plaintext_is_refused_when_tls_is_configured() {
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    let tls = serde_json::json!({"cert": "cert.pem", "key": "key.pem"});
    let write = |tag: &str, extra: serde_json::Value| -> String {
        let d = dir(tag);
        std::fs::write(d.join("cert.pem"), cert.cert.pem()).unwrap();
        std::fs::write(d.join("key.pem"), cert.signing_key.serialize_pem()).unwrap();
        let mut cfg = serde_json::json!({"replica": "replica", "library": "library", "users": [], "tls": tls});
        for (k, v) in extra.as_object().unwrap() {
            cfg[k] = v.clone();
        }
        std::fs::write(d.join("sql.json"), cfg.to_string()).unwrap();
        let (s, _) = oliviadb_sql::server::from_config(&d.join("sql.json"), oliviadb_sql::server::single()).unwrap();
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap().to_string();
        std::thread::spawn(move || Arc::new(s).serve(l));
        addr
    };
    // Default: required.
    let addr = write("tls-default", serde_json::json!({}));
    let mut c = TcpStream::connect(&addr).unwrap();
    c.write_all(&startup("nobody")).unwrap();
    let got = until_closed(&mut c, Duration::from_secs(10));
    assert_eq!(got.first(), Some(&b'E'), "{got:?}");
    assert!(got.windows(5).any(|w| w == b"28000"), "{}", String::from_utf8_lossy(&got));
    // The negotiation itself is accepted.
    let mut c = TcpStream::connect(&addr).unwrap();
    c.write_all(&[0, 0, 0, 8, 4, 210, 22, 47]).unwrap();
    let mut b = [0u8; 1];
    c.read_exact(&mut b).unwrap();
    assert_eq!(b[0], b'S');
    // Switched off: plaintext goes on to the SASL exchange.
    let addr = write("tls-off", serde_json::json!({"require_tls": false}));
    let mut c = TcpStream::connect(&addr).unwrap();
    c.write_all(&startup("nobody")).unwrap();
    let mut b = [0u8; 1];
    c.read_exact(&mut b).unwrap();
    assert_eq!(b[0], b'R');
}

/// Eighty clients of one address that log in at once (a pool after a restart) are all answered:
/// none is refused while there is room, and the few beyond it wait for a place.
#[test]
fn a_pool_of_one_address_reconnecting_at_once_is_not_refused() {
    let addr = server("storm", serde_json::json!({}));
    let mut all: Vec<TcpStream> = (0..80).map(|_| TcpStream::connect(&addr).unwrap()).collect();
    // They start the login together; each leaves after the server's first answer.
    let threads: Vec<_> = all
        .drain(..)
        .map(|mut d| {
            std::thread::spawn(move || {
                d.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
                d.write_all(&startup("nobody")).unwrap();
                let mut h = [0u8; 1];
                d.read_exact(&mut h).unwrap();
                h[0]
            })
        })
        .collect();
    let answers: Vec<u8> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    assert_eq!(answers.iter().filter(|a| **a == b'R').count(), 80, "{answers:?}");
}

/// Silent connections take no more than three quarters of `max_connections`, however many are
/// opened.
#[test]
fn silent_connections_of_one_address_are_bounded_for_the_server() {
    let addr = server("silent", serde_json::json!({"max_connections": 8}));
    let mut idle: Vec<TcpStream> = (0..6).map(|_| TcpStream::connect(&addr).unwrap()).collect();
    let mut over = TcpStream::connect(&addr).unwrap();
    let got = until_closed(&mut over, Duration::from_secs(8));
    assert_eq!(got.first(), Some(&b'E'), "{got:?}");
    assert!(got.windows(5).any(|w| w == b"53300"), "{}", String::from_utf8_lossy(&got));
    idle.clear();
}

/// With every place taken by silent connections of one address, a client from another address
/// gets in after about a second, and the oldest silent one is closed for it.
#[test]
fn another_address_takes_a_place_from_the_one_that_holds_most() {
    let bound = server_on(dual_stack_socket(), "evict", serde_json::json!({"max_connections": 8}));
    let port = bound.rsplit(':').next().unwrap();
    let mut idle: Vec<TcpStream> = (0..6).map(|_| TcpStream::connect(format!("127.0.0.1:{port}")).unwrap()).collect();
    std::thread::sleep(Duration::from_millis(200));
    let mut other = TcpStream::connect(format!("[::1]:{port}")).unwrap();
    other.set_read_timeout(Some(Duration::from_secs(8))).unwrap();
    let asked = std::time::Instant::now();
    other.write_all(&startup("nobody")).unwrap();
    let mut h = [0u8; 1];
    other.read_exact(&mut h).unwrap();
    assert_eq!(h[0], b'R');
    let took = asked.elapsed();
    assert!(took >= Duration::from_millis(900) && took < Duration::from_millis(1900), "{took:?}");
    assert!(until_closed(&mut idle[0], Duration::from_secs(2)).is_empty());
}

/// A client that asks for TLS and is over a limit gets `S`, the handshake, and then the 53300
/// after its start-up message (PostgreSQL 16 documentation, "Message Flow", SSL Session
/// Encryption: an ErrorResponse in place of `S` or `N` is not to be shown to the user).
#[test]
#[allow(deprecated)] // rustls' ring provider, chosen on purpose
fn a_refused_tls_client_is_told_53300_over_tls() {
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    let d = dir("refused-tls");
    std::fs::write(d.join("cert.pem"), cert.cert.pem()).unwrap();
    std::fs::write(d.join("key.pem"), cert.signing_key.serialize_pem()).unwrap();
    let cfg = serde_json::json!({"replica": "replica", "library": "library", "users": [],
        "tls": {"cert": "cert.pem", "key": "key.pem"}, "max_connections": 1});
    std::fs::write(d.join("sql.json"), cfg.to_string()).unwrap();
    let (s, _) = oliviadb_sql::server::from_config(&d.join("sql.json"), oliviadb_sql::server::single()).unwrap();
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap().to_string();
    std::thread::spawn(move || Arc::new(s).serve(l));
    let _held = TcpStream::connect(&addr).unwrap();
    let mut c = TcpStream::connect(&addr).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    c.write_all(&[0, 0, 0, 8, 4, 210, 22, 47]).unwrap();
    let mut b = [0u8; 1];
    c.read_exact(&mut b).unwrap();
    assert_eq!(b[0], b'S');
    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert.cert.der().clone()).unwrap();
    let cc = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let conn = rustls::ClientConnection::new(Arc::new(cc), "localhost".try_into().unwrap()).unwrap();
    let mut t = rustls::StreamOwned::new(conn, c);
    t.write_all(&startup("nobody")).unwrap();
    let mut h = [0u8; 5];
    t.read_exact(&mut h).unwrap();
    assert_eq!(h[0], b'E', "{h:?}");
    let mut body = vec![0u8; u32::from_be_bytes([h[1], h[2], h[3], h[4]]) as usize - 4];
    t.read_exact(&mut body).unwrap();
    assert!(body.windows(5).any(|w| w == b"53300"), "{}", String::from_utf8_lossy(&body));
}
