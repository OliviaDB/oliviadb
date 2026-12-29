// SPDX-License-Identifier: Apache-2.0
//! The embedded database and the server work on the same directory, one after the other and
//! never both (OliviaDB/oliviadb#980; docs/embedded-database.md): what one wrote the other
//! reads, `oliviadb check`, backup and restore work on it.

use oliviadb_embedded::{Embedded, Mode};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

const SCHEMA: &str = r#"schema ledger version 1
aggregate Account {
  key id: string(8)
  1 balance: decimal(9,2)
}
aggregate Customer {
  key id: string(12)
  subject id
  1 name: string(40)
}
profile teller for service "svc" {
  txn scope cross
  get Account/{id}
  insert Account
  get Customer/{id}
  insert Customer
}
"#;

const KEY: &str = "interchange-key";

struct Server {
    child: Child,
    addr: SocketAddr,
}

impl Server {
    fn start(work: &Path, data: &Path) -> Server {
        let schema = work.join("ledger.olv");
        std::fs::write(&schema, SCHEMA).unwrap();
        let sha: String = oliviadb_server::auth::sha256(KEY.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
        let cfg = json!({"dir": data, "schema": schema, "listen": "127.0.0.1:0",
            "api_keys": [{"sha256": sha, "tenant": "t", "principal": "svc", "scopes": ["read", "write"]}]});
        let file = work.join("server.json");
        std::fs::write(&file, cfg.to_string()).unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_oliviadb-server")).arg("--config").arg(&file).stderr(Stdio::piped()).spawn().unwrap();
        let mut err = BufReader::new(child.stderr.take().unwrap());
        let mut log = String::new();
        let addr = loop {
            let mut line = String::new();
            assert!(err.read_line(&mut line).unwrap() > 0, "the server did not start:\n{log}");
            log.push_str(&line);
            if let Some(rest) = line.split_once("listening on ") {
                break rest.1.split_whitespace().next().unwrap().parse().unwrap();
            }
        };
        std::thread::spawn(move || std::io::copy(&mut err, &mut std::io::sink()));
        Server { child, addr }
    }

    fn call(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let mut s = TcpStream::connect(self.addr).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
        let body = body.map_or(String::new(), |b| b.to_string());
        let req = format!(
            "{method} {path} HTTP/1.1\r\nhost: x\r\nconnection: close\r\nauthorization: Bearer {KEY}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
            body.len()
        );
        s.write_all(req.as_bytes()).unwrap();
        let mut got = String::new();
        s.read_to_string(&mut got).unwrap();
        let status = got.split_whitespace().nth(1).unwrap().parse().unwrap();
        let body = got.split_once("\r\n\r\n").unwrap().1;
        (status, serde_json::from_str(body).unwrap_or(Value::Null))
    }

    /// An orderly stop (SIGTERM); on Windows the process is ended, which the next open recovers.
    fn stop(mut self) {
        #[cfg(unix)]
        // SAFETY: the child is ours and not yet waited for.
        unsafe {
            libc::kill(self.child.id() as libc::pid_t, libc::SIGTERM);
        }
        #[cfg(not(unix))]
        let _ = self.child.kill();
        self.child.wait().unwrap();
    }
}

fn write_embedded(e: &Embedded, n: u32) {
    let s = e.session("t", "svc");
    s.post(&format!("/v1/aggregates/Account/E{n}"), json!({"balance": "1.00"})).unwrap();
    s.post(&format!("/v1/aggregates/Customer/E{n}"), json!({"name": "Ann"})).unwrap();
    s.request("POST", "/v1/state/put", json!({"namespace": ["app"], "key": format!("e{n}"), "value": {"n": n}})).unwrap();
}

fn read_server(s: &Server, path: &str) -> Value {
    let (st, v) = s.call("GET", path, None);
    assert_eq!(st, 200, "{path}: {v}");
    v
}

#[test]
fn each_reads_what_the_other_wrote() {
    let work = tempfile::tempdir().unwrap();
    let data = work.path().join("data");

    // Embedded first: the server opens what it made.
    let e = Embedded::open_at(&data, SCHEMA, Mode::Create).unwrap();
    write_embedded(&e, 1);
    e.close().unwrap();
    let server = Server::start(work.path(), &data);
    assert_eq!(read_server(&server, "/v1/aggregates/Account/E1")["fields"]["balance"], "1.00");
    assert_eq!(read_server(&server, "/v1/aggregates/Customer/E1")["fields"]["name"], "Ann");
    let (st, v) = server.call("POST", "/v1/state/get", Some(json!({"namespace": ["app"], "key": "e1"})));
    assert!(st == 200 && v.to_string().contains(r#""n":1"#), "{st} {v}");

    // While the server runs, the embedded database is refused.
    let m = Embedded::open_at(&data, SCHEMA, Mode::Open).err().unwrap();
    assert!(m.contains("in use"), "{m}");

    let (st, v) = server.call("POST", "/v1/aggregates/Account/S1", Some(json!({"fields": {"balance": "2.00"}})));
    assert_eq!(st, 201, "{v}");
    let (st, v) = server.call("POST", "/v1/aggregates/Customer/S1", Some(json!({"fields": {"name": "Bo"}})));
    assert_eq!(st, 201, "{v}");
    // And a server is refused while the embedded database is open (below); first stop this one.
    server.stop();

    let e = Embedded::open_at(&data, SCHEMA, Mode::Open).unwrap();
    let s = e.session("t", "svc");
    assert_eq!(s.get("/v1/aggregates/Account/S1").unwrap()["fields"]["balance"], "2.00");
    assert_eq!(s.get("/v1/aggregates/Customer/S1").unwrap()["fields"]["name"], "Bo");
    write_embedded(&e, 2);

    // A server started on the directory while it is open ends with a refusal.
    let file = work.path().join("server.json");
    let out = Command::new(env!("CARGO_BIN_EXE_oliviadb-server")).arg("--config").arg(&file).output().unwrap();
    let log = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{log}");
    assert!(log.contains("in use"), "{log}");

    // Backup taken by the embedded database, restored by the library `oliviadb restore` uses.
    let backup = work.path().join("backup");
    e.admin().backup(&backup).unwrap();
    e.close().unwrap();
    let c = oliviadb_ops::backup::check_server(&data, false).unwrap();
    assert!(c.problems.is_empty(), "{:?}", c.problems);
    let restored = work.path().join("restored");
    oliviadb_ops::backup::restore_server(&backup, &restored, None).unwrap();
    let server = Server::start(work.path(), &restored);
    for p in ["/v1/aggregates/Account/E1", "/v1/aggregates/Account/E2", "/v1/aggregates/Account/S1", "/v1/aggregates/Customer/E2"] {
        read_server(&server, p);
    }
    server.stop();
}
