// SPDX-License-Identifier: Apache-2.0
//! A graceful shutdown (OliviaDB/oliviadb#173) answers what arrives at its end (issue 292): a
//! request sent on a connection the server holds when the requests in work are done gets its 503
//! `shutting-down` (not done), not a dropped connection the client must report as outcome
//! unknown; and an open event stream ends cleanly with the retryable problem, its body
//! terminated, instead of being cut by the exit. Run against the server binary, with a real
//! SIGTERM.

#![cfg(unix)]

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("olv-linger-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

/// One request on a new connection that closes: (status line, body).
fn once(port: u16, path: &str) -> (String, String) {
    let Ok(mut s) = std::net::TcpStream::connect(("127.0.0.1", port)) else { return (String::new(), String::new()) };
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let _ = write!(s, "GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\nAuthorization: Bearer k\r\n\r\n");
    let mut got = String::new();
    let _ = s.read_to_string(&mut got);
    let (head, rest) = got.split_once("\r\n\r\n").unwrap_or((&got, ""));
    (head.lines().next().unwrap_or("").to_string(), rest.to_string())
}

fn start(d: &Path, port: u16) -> Child {
    let sha: String = oliviadb_server::auth::sha256(b"k").iter().map(|b| format!("{b:02x}")).collect();
    std::fs::write(
        d.join("config.json"),
        format!(
            r#"{{"listen": "127.0.0.1:{port}", "dir": "data", "shutdown_linger_ms": 5000,
 "api_keys": [{{"sha256": "{sha}", "tenant": "acme", "principal": "agent-a", "profiles": ["read", "memory"]}}]}}"#
        ),
    )
    .unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_oliviadb-server"))
        .arg("--config")
        .arg("config.json")
        .current_dir(d)
        .env("TMPDIR", d)
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let t0 = Instant::now();
    while !once(port, "/healthz").0.starts_with("HTTP/1.1 200") {
        assert!(child.try_wait().unwrap().is_none(), "the server ended before it was ready");
        assert!(t0.elapsed() < Duration::from_secs(60), "the server did not start");
        std::thread::sleep(Duration::from_millis(20));
    }
    child
}

/// SIGTERM, and wait until the server says it drains (readiness 503): the exit has not happened yet.
fn term_and_wait_until_draining(child: &Child, port: u16) {
    assert_eq!(unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) }, 0);
    let t0 = Instant::now();
    while !once(port, "/readyz").0.contains("503") {
        assert!(t0.elapsed() < Duration::from_secs(10), "the server did not begin to drain");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn finish(mut child: Child) -> String {
    let t0 = Instant::now();
    while child.try_wait().unwrap().is_none() {
        assert!(t0.elapsed() < Duration::from_secs(30), "the server did not exit");
        std::thread::sleep(Duration::from_millis(10));
    }
    let mut log = String::new();
    child.stderr.take().unwrap().read_to_string(&mut log).unwrap();
    log
}

/// Reads one response with a content length from a keep-alive connection.
fn read_response(s: &mut std::net::TcpStream) -> std::io::Result<String> {
    let mut got = Vec::new();
    let mut b = [0u8; 1];
    loop {
        if s.read(&mut b)? == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                format!("connection closed before an answer; got {:?}", String::from_utf8_lossy(&got)),
            ));
        }
        got.push(b[0]);
        if got.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    let head = String::from_utf8_lossy(&got).to_lowercase();
    let n: usize = head.lines().find_map(|l| l.strip_prefix("content-length: ")).and_then(|v| v.trim().parse().ok()).unwrap_or(0);
    let mut body = vec![0u8; n];
    s.read_exact(&mut body)?;
    Ok(format!("{head}{}", String::from_utf8_lossy(&body)))
}

#[test]
fn a_request_sent_on_an_open_connection_as_the_server_ends_is_answered_not_dropped() {
    let d = dir("keepalive");
    let port = free_port();
    let child = start(&d, port);
    // A keep-alive connection that has served a request, idle, when the signal comes.
    let mut c = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    write!(c, "GET /healthz HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer k\r\n\r\n").unwrap();
    assert!(read_response(&mut c).unwrap().starts_with("http/1.1 200"));
    term_and_wait_until_draining(&child, port);
    // The request goes out after the requests in work are done: it was not read when the exit began.
    let body = r#"{"query":"x"}"#;
    write!(
        c,
        "POST /v1/memory/recall HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer k\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let answer = read_response(&mut c).expect("the request is answered, not dropped with the connection");
    assert!(answer.starts_with("http/1.1 503"), "{answer}");
    assert!(answer.contains("shutting-down") && answer.contains("\"retryable\":true"), "{answer}");
    drop(c);
    let log = finish(child);
    assert!(log.contains("exiting:"), "{log}");
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn an_open_event_stream_ends_cleanly_with_the_retryable_problem() {
    let d = dir("sse");
    let port = free_port();
    let child = start(&d, port);
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    write!(s, "GET /v1/changes?path=MEMORY HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer k\r\nAccept: text/event-stream\r\n\r\n").unwrap();
    // The stream is open once its head has come.
    let mut head = Vec::new();
    let mut b = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        s.read_exact(&mut b).unwrap();
        head.push(b[0]);
    }
    assert!(String::from_utf8_lossy(&head).starts_with("HTTP/1.1 200"), "{}", String::from_utf8_lossy(&head));
    term_and_wait_until_draining(&child, port);
    // Read to the end of the body: the error event, then the chunked body's terminator.
    let mut rest = Vec::new();
    let r = s.read_to_end(&mut rest);
    let text = String::from_utf8_lossy(&rest).to_string();
    assert!(r.is_ok(), "the stream was cut: {r:?} after {text:?}");
    assert!(text.contains("event: error") && text.contains("shutting-down"), "{text:?}");
    assert!(text.ends_with("0\r\n\r\n"), "the body is terminated, not cut: {text:?}");
    finish(child);
    let _ = std::fs::remove_dir_all(d);
}
