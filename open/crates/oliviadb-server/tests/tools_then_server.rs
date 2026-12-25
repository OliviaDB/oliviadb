// SPDX-License-Identifier: Apache-2.0
//! Every tool that can write a data directory before a server ever ran, on an empty directory:
//! the server then starts, what is written is readable, also after a restart, and without its
//! master key the start is refused (docs/operations.md, "the master key"). 0.6.9 refused to
//! start on what its offline `migrate`, `schema apply` and a store restore had left.
#![cfg(unix)]

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const SCHEMA: &str = "schema nft version 1
aggregate Item {
  key id: string(24)
  1 val: string(40)
}
profile app for service \"svc\" {
  get Item/{id}
  insert Item
}
";

struct Dir(PathBuf);

impl Dir {
    fn new(tag: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("oliviadb-tools-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("s.olv"), SCHEMA).unwrap();
        Dir(d)
    }

    fn at(&self, p: &str) -> String {
        self.0.join(p).to_str().unwrap().to_string()
    }

    /// Run the command line tool; it must succeed.
    fn tool(&self, args: &[&str]) {
        let argv: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let (mut out, mut err) = (vec![], vec![]);
        let code = oliviadb_ops::cli::run_capturing(&argv, &mut out, &mut err);
        assert_eq!(code, 0, "{args:?}: {}{}", String::from_utf8_lossy(&out), String::from_utf8_lossy(&err));
    }

    /// The server on `data`, or what it said when it did not start.
    fn server(&self, data: &str) -> Result<Server, String> {
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let sha: String = oliviadb_server::auth::sha256(b"k").iter().map(|b| format!("{b:02x}")).collect();
        let config = format!(
            r#"{{"listen": "127.0.0.1:{port}", "dir": "{data}", "schema": "s.olv",
 "api_keys": [{{"sha256": "{sha}", "tenant": "acme", "principal": "svc", "scopes": ["read", "memory", "admin"]}}]}}"#
        );
        std::fs::write(self.0.join("config.json"), config).unwrap();
        let log = self.0.join("server.log");
        let file = std::fs::File::create(&log).unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_oliviadb-server"))
            .args(["--config", "config.json"])
            .current_dir(&self.0)
            .stdout(Stdio::null())
            .stderr(Stdio::from(file))
            .spawn()
            .unwrap();
        let mut s = Server { child, port };
        let t0 = Instant::now();
        loop {
            if s.try_call("GET", "/healthz", "").is_some_and(|r| r.0 == 200) {
                return Ok(s);
            }
            if s.child.try_wait().unwrap().is_some() {
                return Err(std::fs::read_to_string(&log).unwrap());
            }
            assert!(t0.elapsed() < Duration::from_secs(60), "the server did not start");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// What every tool must leave behind.
    fn lives(&self, data: &str) {
        let s = self.server(data).unwrap_or_else(|e| panic!("start refused: {e}"));
        let r = s.call("POST", "/v1/aggregates/Item/after-the-tool", r#"{"fields": {"val": "kept"}}"#);
        assert!(r.0 == 200 || r.0 == 201, "{r:?}");
        s.reads();
        drop(s);
        self.server(data).unwrap_or_else(|e| panic!("restart refused: {e}")).reads();
        let key = self.0.join(data).join("master.key");
        std::fs::remove_file(&key).unwrap();
        match self.server(data) {
            Ok(_) => panic!("started without its master key"),
            Err(said) => assert!(said.contains("master key"), "{said}"),
        }
        assert!(!key.exists(), "a new key was made in the place of the lost one");
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Server {
    child: Child,
    port: u16,
}

impl Server {
    fn try_call(&self, method: &str, path: &str, body: &str) -> Option<(u16, String)> {
        let mut s = std::net::TcpStream::connect(("127.0.0.1", self.port)).ok()?;
        s.set_read_timeout(Some(Duration::from_secs(30))).ok()?;
        write!(
            s,
            "{method} {path} HTTP/1.1\r\nHost: x\r\nAuthorization: Token k\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .ok()?;
        let mut got = String::new();
        let _ = s.read_to_string(&mut got);
        Some((got.split(' ').nth(1)?.parse().ok()?, got))
    }

    fn call(&self, method: &str, path: &str, body: &str) -> (u16, String) {
        self.try_call(method, path, body).unwrap_or_else(|| panic!("{method} {path}: no answer"))
    }

    fn reads(&self) {
        let r = self.call("GET", "/v1/aggregates/Item/after-the-tool", "");
        assert!(r.0 == 200 && r.1.contains("kept"), "{r:?}");
    }
}

impl Drop for Server {
    /// An orderly stop, waited for.
    fn drop(&mut self) {
        // SAFETY: the process is ours and not yet waited for, so the id is still its own.
        unsafe { libc::kill(self.child.id() as i32, libc::SIGTERM) };
        let _ = self.child.wait();
    }
}

/// An offline schema step on an empty directory: the server's tree is made there.
fn apply(d: &Dir) {
    std::fs::create_dir_all(d.0.join("data")).unwrap();
    std::fs::create_dir_all(d.0.join("nolib")).unwrap();
    d.tool(&["schema", "apply", &d.at("s.olv"), "--store", &d.at("data"), "--lib", &d.at("nolib")]);
}

fn demo(d: &Dir, out: &str) {
    d.tool(&["demo", "--out", &d.at(out), "--customers", "2", "--days", "1"]);
}

#[test]
fn after_an_offline_migrate() {
    let d = Dir::new("migrate");
    std::fs::create_dir_all(d.0.join("mig")).unwrap();
    std::fs::write(d.0.join("mig/V001_init.olv"), SCHEMA).unwrap();
    d.tool(&["migrate", "--store", &d.at("data"), "--dir", &d.at("mig")]);
    d.lives("data");
}

#[test]
fn after_an_offline_schema_apply() {
    let d = Dir::new("apply");
    apply(&d);
    d.lives("data");
}

#[test]
fn after_an_offline_schema_apply_and_upgrade() {
    let d = Dir::new("upgrade");
    apply(&d);
    d.tool(&["upgrade", "--server-dir", &d.at("data"), "--no-backup"]);
    d.lives("data");
}

#[test]
fn after_a_store_restore_into_the_server_tree() {
    let d = Dir::new("restore-tree");
    apply(&d);
    d.tool(&["backup", "--store", &d.at("data/memory/state"), "--out", &d.at("bk")]);
    d.tool(&["restore", "--backup", &d.at("bk"), "--store", &d.at("restored/memory/state")]);
    // The restore wrote the format mark of the directory the tree came from, when it had one
    // (OliviaDB/oliviadb#1046): the server does not ask for `upgrade`.
    if !std::path::Path::new(&d.at("restored/memory/FORMAT")).exists() {
        d.tool(&["upgrade", "--server-dir", &d.at("restored"), "--no-backup"]);
    }
    d.lives("restored");
}

#[test]
fn after_a_server_restore() {
    let d = Dir::new("restore-server");
    drop(d.server("first").unwrap_or_else(|e| panic!("{e}")));
    d.tool(&["backup", "--server-dir", &d.at("first"), "--out", &d.at("bk")]);
    d.tool(&["restore", "--backup", &d.at("bk"), "--server-dir", &d.at("data")]);
    d.lives("data");
}

#[test]
fn after_a_dli_load() {
    let d = Dir::new("load");
    demo(&d, "bank");
    let (lib, ext) = (d.at("bank/library"), d.at("ext.txt"));
    d.tool(&["extract", "--store", &d.at("bank/replica"), "--lib", &lib, "--dbd", "BANKDB", "--out", &ext]);
    d.tool(&["load", "--store", &d.at("data"), "--lib", &lib, "--in", &ext]);
    d.lives("data");
}

#[test]
fn after_the_demo() {
    let d = Dir::new("demo");
    demo(&d, "data");
    d.lives("data");
}
