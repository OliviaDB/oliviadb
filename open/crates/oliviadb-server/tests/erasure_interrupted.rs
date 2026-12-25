// SPDX-License-Identifier: Apache-2.0
//! The erasure of a data subject that a stop interrupts after the record is deleted is
//! completed at the next start (OliviaDB/oliviadb#1052): the key is destroyed, the proposals
//! that name the subject are scrubbed, and repeating it instead answers that it did.

use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, sha256};
use oliviadb_server::{AccessProfiles, App, MemoryOnly};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const SCHEMA: &str = r#"schema bankx version 1
aggregate Customer {
  key id: string(12)
  subject id
  1 name: string(40)
}
profile loader for service "loader" {
  insert Customer
  get Customer/{id}
}
"#;

fn key(k: &str, principal: &str, profiles: Vec<Profile>) -> ApiKey {
    ApiKey {
        id: None,
        expires_ms: None,
        sha256: sha256(k.as_bytes()),
        identity: Identity { tenant: "acme".into(), principal: principal.into(), teams: vec![], profiles },
        attrs: HashMap::new(),
        act_for: vec![],
    }
}

/// A server over the files of `d`; dropping the runtime ends it.
struct Server {
    a: std::net::SocketAddr,
    app: Arc<App>,
    mem: Arc<Memory>,
    rt: tokio::runtime::Runtime,
}

impl Server {
    fn start(d: &Path) -> Server {
        Server::start_with(d, true)
    }

    fn start_with(d: &Path, native: bool) -> Server {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mem = Arc::new(Memory::open(Config::new(d, oliviadb_testkit::key("master-7"))).unwrap());
        let auth = AuthConfig {
            jwt: None,
            api_keys: vec![
                key("k-loader", "loader", vec![Profile::Read, Profile::Memory]),
                key("k-ops", "ops", vec![Profile::Read, Profile::Admin]),
                key("k-ops2", "ops2", vec![Profile::Read, Profile::Admin]),
            ],
        };
        let ap = AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap();
        let app = App::new(Core::new(mem.clone()), auth, Arc::new(MemoryOnly));
        let app = Arc::new(if native { app.with_profiles(ap).with_native_data().unwrap() } else { app });
        let l = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
        let a = l.local_addr().unwrap();
        rt.spawn(oliviadb_server::serve(app.clone(), l, None));
        Server { a, app, mem, rt }
    }

    fn call(&self, method: &str, path: &str, k: &str, body: Option<Value>) -> (u16, Value) {
        self.rt.block_on(call(self.a, method, path, k, body))
    }

    /// The erasure of `C1`, confirmed by a second administrator: the answer of the last call.
    fn erase(&self) -> (u16, Value) {
        let mut body = json!({"aggregate": "Customer", "subject": "C1"});
        let (st, v) = self.call("POST", "/v1/admin/aggregates/erase", "k-ops", Some(body.clone()));
        assert_eq!(st, 202, "{v}");
        let state = v["request_state"].as_str().unwrap().to_string();
        let (st, v) = self.call("POST", &format!("/v1/admin/confirmations/{}", state.strip_prefix("ae_").unwrap()), "k-ops2", None);
        assert_eq!(st, 200, "{v}");
        body["request_state"] = json!(state);
        self.call("POST", "/v1/admin/aggregates/erase", "k-ops", Some(body))
    }

    /// Finish what was interrupted, as a server does before it serves; the lines of the log.
    fn finish(&self) -> Vec<String> {
        let lines = Mutex::new(vec![]);
        self.app.finish_interrupted_erasures(&|l| lines.lock().unwrap().push(l.to_string())).unwrap();
        let lines = lines.into_inner().unwrap();
        assert!(lines.iter().all(|l| !l.contains("C1")), "{lines:?}");
        lines
    }

    fn key_destroyed(&self) -> bool {
        self.mem.keys.is_destroyed("n:acme:Customer:C1")
    }
}

async fn call(a: std::net::SocketAddr, method: &str, path: &str, k: &str, body: Option<Value>) -> (u16, Value) {
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    let b = body.map(|v| v.to_string()).unwrap_or_default();
    let r = format!(
        "{method} {path} HTTP/1.1\r\nhost: test\r\nconnection: close\r\nauthorization: Token {k}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{b}",
        b.len()
    );
    s.write_all(r.as_bytes()).await.unwrap();
    let mut out = vec![];
    s.read_to_end(&mut out).await.unwrap();
    let text = String::from_utf8_lossy(&out).into_owned();
    let (head, rest) = text.split_once("\r\n\r\n").unwrap();
    let status: u16 = head.split(' ').nth(1).unwrap().parse().unwrap();
    (status, serde_json::from_str(rest).unwrap_or(Value::String(rest.to_string())))
}

fn filled(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("oliviadb-erasure-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let s = Server::start(&d);
    for c in ["C1", "C2"] {
        let (st, v) = s.call("POST", &format!("/v1/aggregates/Customer/{c}"), "k-loader", Some(json!({"fields": {"name": "Ann"}})));
        assert_eq!(st, 201, "{v}");
    }
    assert!(!s.key_destroyed());
    d
}

/// Stop the erasure at `point`, and the server with it.
fn interrupted(d: &Path, point: u8) {
    let s = Server::start(d);
    s.app.native.as_ref().unwrap().erase_stop.store(point, Ordering::SeqCst);
    let (st, v) = s.erase();
    assert!(st == 503 && v.to_string().contains(&format!("erasure point {point}")), "{st} {v}");
}

fn complete(s: &Server) {
    assert!(s.key_destroyed());
    assert_eq!(s.call("GET", "/v1/aggregates/Customer/C1", "k-loader", None).0, 404);
    assert_eq!(s.call("GET", "/v1/aggregates/Customer/C2", "k-loader", None).0, 200);
    assert!(s.finish().is_empty());
}

#[test]
fn an_interrupted_erasure_of_a_data_subject_is_completed_at_start() {
    for point in 1..=3 {
        let d = filled(&format!("p{point}"));
        interrupted(&d, point);
        let s = Server::start(&d);
        assert_eq!(s.key_destroyed(), point > 1);
        // The recovery is stopped as well: the record stays, and the line says what to do.
        if point < 3 {
            s.app.native.as_ref().unwrap().erase_stop.store(point + 1, Ordering::SeqCst);
            let lines = s.finish();
            assert!(lines.len() == 2 && lines[1].contains("is not finished") && lines[1].contains("repeat the erasure"), "{lines:?}");
            s.app.native.as_ref().unwrap().erase_stop.store(0, Ordering::SeqCst);
        }
        let lines = s.finish();
        assert!(lines.len() == 2 && lines[1].starts_with("finished the erasure"), "{lines:?}");
        complete(&s);
        drop(s);
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[test]
fn repeating_an_interrupted_erasure_of_a_data_subject_says_that_it_finished_it() {
    let d = filled("again");
    interrupted(&d, 1);
    let s = Server::start(&d);
    let (st, v) = s.erase();
    assert!(st == 200 && v["finished_interrupted"] == true && v["key_destroyed"] == true, "{st} {v}");
    complete(&s);
    let (st, v) = s.erase();
    assert!(st == 200 && v["finished_interrupted"] == false, "{st} {v}");
    drop(s);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_start_without_native_data_keeps_the_record_and_says_so() {
    let d = filled("without");
    interrupted(&d, 1);
    let s = Server::start_with(&d, false);
    let lines = s.finish();
    assert!(
        lines.len() == 1 && lines[0].starts_with("warning") && lines[0].contains("is not finished") && lines[0].contains("aggregate Customer"),
        "{lines:?}"
    );
    assert!(!s.key_destroyed());
    drop(s);
    let s = Server::start(&d);
    let lines = s.finish();
    assert!(lines.len() == 2 && lines[1].starts_with("finished the erasure"), "{lines:?}");
    complete(&s);
    drop(s);
    let _ = std::fs::remove_dir_all(&d);
}
