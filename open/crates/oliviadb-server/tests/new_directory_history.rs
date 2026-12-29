// SPDX-License-Identifier: Apache-2.0
//! A new data directory has no history older than its creation, and the server says so from
//! its first request (spec/server-limits.md 15): 410 with `oldest_version`, not the answer of
//! a node that was not there.

#![cfg(unix)]

use serde_json::Value;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

const SCHEMA: &str = r#"schema shop version 1
aggregate Customer {
  key id: string(12)
  1 region: string(4)
}
profile loader for service "loader" {
  consistency strong, as_of allowed
  insert Customer
  get Customer/{id}
  list Customer
  watch Customer/**
}
"#;

struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn http(port: u16, method: &str, path: &str, body: &str) -> (u16, Value) {
    let Ok(mut s) = std::net::TcpStream::connect(("127.0.0.1", port)) else { return (0, Value::Null) };
    write!(
        s,
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer k\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    let status = out.get(9..12).and_then(|x| x.parse().ok()).unwrap_or(0);
    let body = out.split_once("\r\n\r\n").map_or("", |x| x.1);
    let json = body.find('{').map_or("null", |i| &body[i..body.rfind('}').map_or(body.len(), |j| j + 1)]);
    (status, serde_json::from_str(json).unwrap_or(Value::Null))
}

fn start(d: &Path, port: u16) -> Server {
    let log = d.join("server.log");
    let child = Command::new(env!("CARGO_BIN_EXE_oliviadb-server"))
        .args(["--config", "config.json"])
        .current_dir(d)
        .env("TMPDIR", d)
        .stderr(std::fs::File::create(&log).unwrap())
        .spawn()
        .unwrap();
    let mut server = Server(child);
    let t0 = Instant::now();
    while http(port, "GET", "/healthz", "").0 != 200 {
        assert!(server.0.try_wait().unwrap().is_none(), "{}", std::fs::read_to_string(&log).unwrap_or_default());
        assert!(t0.elapsed() < Duration::from_secs(120), "the server did not start");
        std::thread::sleep(Duration::from_millis(5));
    }
    server
}

#[test]
fn a_new_directory_answers_410_before_its_creation_from_the_first_request() {
    let d = std::env::temp_dir().join(format!("olv-newhist-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("data")).unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    std::fs::write(d.join("shop.olv"), SCHEMA).unwrap();
    let sha: String = oliviadb_server::auth::sha256(b"k").iter().map(|b| format!("{b:02x}")).collect();
    std::fs::write(
        d.join("config.json"),
        format!(
            r#"{{"listen": "127.0.0.1:{port}", "dir": "data", "schema": "shop.olv", "api_keys": [{{"sha256": "{sha}", "tenant": "acme", "principal": "loader", "profiles": ["read", "memory"]}}]}}"#
        ),
    )
    .unwrap();
    // An hour before the server first starts: well within the 30 days that are kept, and older
    // than the directory. A version is milliseconds since 1970 << 16.
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
    let old = (now - 3_600_000) << 16;
    let gone = |path: &str| {
        let (st, v) = http(port, "GET", &format!("{path}?as_of={old}"), "");
        assert_eq!(st, 410, "{path}: {v}");
        assert!(v["oldest_version"].is_string(), "{v}");
        v["oldest_version"].as_str().unwrap().parse::<u64>().unwrap()
    };
    let server = start(&d, port);
    let first = gone("/v1/aggregates/Customer/C1");
    assert!(first >> 16 >= now, "the oldest version is the directory's creation: {first}");
    assert_eq!(gone("/v1/aggregates/Customer"), first);
    // What the directory has is read as before: at the oldest version, and after a write.
    let (st, v) = http(port, "GET", &format!("/v1/aggregates/Customer/C1?as_of={first}"), "");
    assert_eq!(st, 404, "{v}");
    let (st, v) = http(port, "POST", "/v1/aggregates/Customer/C1", r#"{"fields": {"region": "N"}}"#);
    assert_eq!(st, 201, "{v}");
    let (st, v) = http(port, "GET", "/v1/changes?path=Customer&from=start", "");
    assert_eq!(st, 200, "{v}");
    assert!(v.to_string().contains("C1"), "{v}");
    drop(server);
    let _server = start(&d, port);
    assert_eq!(gone("/v1/aggregates/Customer/C1"), first);
    let _ = std::fs::remove_dir_all(&d);
}
