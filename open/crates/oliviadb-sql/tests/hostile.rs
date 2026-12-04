// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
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

/// A server on a free port from a configuration with `extra` added; its address.
fn server(tag: &str, extra: serde_json::Value) -> String {
    let d = dir(tag);
    let mut cfg = serde_json::json!({"replica": "replica", "library": "library", "users": []});
    for (k, v) in extra.as_object().unwrap() {
        cfg[k] = v.clone();
    }
    std::fs::write(d.join("sql.json"), cfg.to_string()).unwrap();
    let (s, _) = oliviadb_sql::server::from_config(&d.join("sql.json"), oliviadb_sql::server::single()).unwrap();
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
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
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => return got,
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
