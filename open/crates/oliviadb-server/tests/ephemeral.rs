// SPDX-License-Identifier: Apache-2.0
//! The ephemeral mode of the server (`"dir": ":memory:"` with `"ephemeral": true` or
//! `--ephemeral`): refused unless asked for explicitly, a warning at start, data thrown away when
//! the server ends, and nothing of it in the next start.

#![cfg(unix)]

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("olv-eph-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn http(port: u16, method: &str, path: &str, body: &str) -> (String, String) {
    let Ok(mut s) = std::net::TcpStream::connect(("127.0.0.1", port)) else { return (String::new(), String::new()) };
    // Generous: under load a first write has taken more than ten seconds.
    s.set_read_timeout(Some(Duration::from_secs(120))).unwrap();
    let _ = write!(
        s,
        "{method} {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\nAuthorization: Bearer k\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let mut got = String::new();
    // A failed read is named with its time: a slow answer and a closed connection differ.
    let t0 = Instant::now();
    if let Err(e) = s.read_to_string(&mut got) {
        return (format!("no reply: {:?} after {:?}", e.kind(), t0.elapsed()), got);
    }
    if got.is_empty() {
        return (format!("no reply: closed after {:?}", t0.elapsed()), got);
    }
    let (head, rest) = got.split_once("\r\n\r\n").unwrap_or((&got, ""));
    (head.lines().next().unwrap_or("").to_string(), rest.to_string())
}

fn write_config(d: &Path, port: u16, dir_setting: &str, extra: &str) {
    let sha: String = oliviadb_server::auth::sha256(b"k").iter().map(|b| format!("{b:02x}")).collect();
    let cfg = format!(
        r#"{{"listen": "127.0.0.1:{port}", "dir": "{dir_setting}",{extra}
 "api_keys": [{{"sha256": "{sha}", "tenant": "acme", "principal": "agent-a", "profiles": ["read", "memory"]}}]}}"#
    );
    std::fs::write(d.join("config.json"), cfg).unwrap();
}

fn spawn(d: &Path, args: &[&str]) -> Child {
    Command::new(env!("CARGO_BIN_EXE_oliviadb-server"))
        .arg("--config")
        .arg("config.json")
        .args(args)
        .current_dir(d)
        .env("TMPDIR", d)
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

/// A running server, ended also when an assertion fails.
struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start(d: &Path, port: u16, args: &[&str]) -> Server {
    let mut server = Server(spawn(d, args));
    let child = &mut server.0;
    let t0 = Instant::now();
    while !http(port, "GET", "/healthz", "").0.starts_with("HTTP/1.1 200") {
        assert!(child.try_wait().unwrap().is_none(), "the server ended before it was ready");
        assert!(t0.elapsed() < Duration::from_secs(60), "the server did not start");
        std::thread::sleep(Duration::from_millis(20));
    }
    server
}

fn stop(mut server: Server) -> String {
    let child = &mut server.0;
    assert_eq!(unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) }, 0);
    let t0 = Instant::now();
    while child.try_wait().unwrap().is_none() {
        assert!(t0.elapsed() < Duration::from_secs(30), "the server did not exit");
        std::thread::sleep(Duration::from_millis(10));
    }
    let mut log = String::new();
    child.stderr.take().unwrap().read_to_string(&mut log).unwrap();
    log
}

/// What the server wrote, for a failure: it is ended first.
fn killed_log(child: &mut Child) -> String {
    let _ = child.kill();
    let _ = child.wait();
    let mut log = String::new();
    let _ = child.stderr.take().unwrap().read_to_string(&mut log);
    log
}

fn ephemeral_dirs(tmp: &Path) -> Vec<String> {
    std::fs::read_dir(tmp).unwrap().filter_map(|e| e.ok()?.file_name().into_string().ok()).filter(|n| n.starts_with("oliviadb-ephemeral-")).collect()
}

fn refused(d: &Path, args: &[&str]) -> String {
    let out =
        Command::new(env!("CARGO_BIN_EXE_oliviadb-server")).arg("--config").arg("config.json").args(args).current_dir(d).env("TMPDIR", d).output().unwrap();
    let log = String::from_utf8_lossy(&out.stderr).to_string();
    assert_eq!(out.status.code(), Some(2), "{log}");
    assert!(ephemeral_dirs(d).is_empty(), "a refused start leaves nothing behind");
    log
}

#[test]
fn memory_dir_without_the_switch_is_refused() {
    let d = dir("refuse");
    write_config(&d, free_port(), ":memory:", "");
    let log = refused(&d, &[]);
    assert!(log.contains("fatal: dir \":memory:\" is an ephemeral store") && log.contains("\"ephemeral\": true"), "{log}");
    assert!(!d.join(":memory:").exists(), "no directory named :memory: is made");
    // A real directory with the switch is refused as well: it would turn syncs off for kept data.
    write_config(&d, free_port(), "data", r#" "ephemeral": true,"#);
    let log = refused(&d, &[]);
    assert!(log.contains("ephemeral is for \"dir\": \":memory:\" only"), "{log}");
    write_config(&d, free_port(), "data", "");
    let log = refused(&d, &["--ephemeral"]);
    assert!(log.contains("ephemeral is for \"dir\": \":memory:\" only"), "{log}");
    assert!(!d.join("data").exists());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn data_is_gone_when_the_server_restarts() {
    let d = dir("gone");
    let port = free_port();
    // The switch in the configuration.
    write_config(&d, port, ":memory:", r#" "ephemeral": true,"#);
    let mut child = start(&d, port, &[]);
    assert_eq!(ephemeral_dirs(&d).len(), 1, "the store is a temporary directory under TMPDIR");
    let rem = r#"{"step_id": "s1", "thread": "t", "text": "Ann works at Acme.", "entities": ["Ann"], "facts": [{"entity": "Ann", "attr": "employer", "value": "Acme"}]}"#;
    let (st, body) = http(port, "POST", "/v1/memory/remember", rem);
    if !st.starts_with("HTTP/1.1 200") {
        panic!("remember: {st} {body}\nserver log:\n{}", killed_log(&mut child.0));
    }
    let (st, body) = http(port, "POST", "/v1/memory/recall", r#"{"query": "Ann employer", "budget": 300}"#);
    if !(st.starts_with("HTTP/1.1 200") && body.contains("Acme")) {
        panic!("recall: {st} {body}\nserver log:\n{}", killed_log(&mut child.0));
    }
    let log = stop(child);
    assert!(log.contains("WARNING: EPHEMERAL mode"), "the start is logged as a warning: {log}");
    assert!(ephemeral_dirs(&d).is_empty(), "the store is removed when the server ends");

    // The same configuration again: an empty store. Started with the flag instead of the setting.
    write_config(&d, port, ":memory:", "");
    let child = start(&d, port, &["--ephemeral"]);
    let (st, body) = http(port, "POST", "/v1/memory/recall", r#"{"query": "Ann employer", "budget": 300}"#);
    assert!(st.starts_with("HTTP/1.1 200"), "{st} {body}");
    assert!(!body.contains("Acme"), "the first run's data is gone: {body}");
    stop(child);
    assert!(ephemeral_dirs(&d).is_empty());
    let _ = std::fs::remove_dir_all(&d);
}
