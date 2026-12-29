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
  consistency strong, as_of allowed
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

/// The server itself, over a directory in which an erasure of agent memory and one of a native
/// record were stopped (OliviaDB/oliviadb#1234).
#[cfg(unix)]
mod the_server {
    use super::*;
    use oliviadb_memory::{Durability, Remember, Visibility};
    use std::io::{BufRead, BufReader};
    use std::process::{Child, Command, Stdio};
    use std::sync::mpsc::{Receiver, channel};
    use std::time::Duration;

    /// Enough records for progress lines, and for the recovery to outlast a few requests.
    const EPISODES: usize = 1500;

    struct Running {
        child: Child,
        addr: std::net::SocketAddr,
        lines: Receiver<String>,
        before: Vec<String>,
        rt: tokio::runtime::Runtime,
    }

    impl Drop for Running {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    impl Running {
        /// Started, and listening.
        fn start(cfg: &Path) -> Running {
            let mut child = Command::new(env!("CARGO_BIN_EXE_oliviadb-server")).arg("--config").arg(cfg).stderr(Stdio::piped()).spawn().unwrap();
            let (tx, lines) = channel();
            let err = BufReader::new(child.stderr.take().unwrap());
            std::thread::spawn(move || err.lines().map_while(Result::ok).for_each(|l| drop(tx.send(l))));
            let mut before = vec![];
            let addr = loop {
                let l = lines.recv_timeout(Duration::from_secs(120)).unwrap_or_else(|e| panic!("{e}: {before:?}"));
                let addr = l.split_once(" listening on ").map(|x| x.1.split_whitespace().next().unwrap().parse().unwrap());
                before.push(l);
                if let Some(a) = addr {
                    break a;
                }
            };
            Running { child, addr, lines, before, rt: tokio::runtime::Runtime::new().unwrap() }
        }

        fn get(&self, path: &str, k: &str) -> (u16, Value) {
            self.rt.block_on(call(self.addr, "GET", path, k, None))
        }

        /// The log up to the first line with `what`.
        fn until(&self, what: &str) -> Vec<String> {
            let mut seen = vec![];
            loop {
                let l = self.lines.recv_timeout(Duration::from_secs(120)).unwrap_or_else(|e| panic!("{what}: {e}: {seen:?}"));
                assert!(!l.contains("Zoe Lang"), "a name in the log: {l}");
                let found = l.contains(what);
                seen.push(l);
                if found {
                    return seen;
                }
            }
        }

        /// Asked to stop, and gone.
        fn stop(mut self) -> Vec<String> {
            // SAFETY: a signal to the child started here, which has not been waited for.
            unsafe { libc::kill(self.child.id() as libc::pid_t, libc::SIGTERM) };
            let seen = self.until("exiting: every request finished");
            // The shell's convention, docs/operations.md: 128 plus the signal.
            assert_eq!(self.child.wait().unwrap().code(), Some(128 + libc::SIGTERM));
            seen
        }

        fn ready(&self) {
            while self.get("/readyz", "k").0 != 200 {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    fn remember(m: &Memory, i: usize, who: &str) {
        m.remember(&Remember {
            tenant: "acme".into(),
            principal: "agent".into(),
            thread: "th".into(),
            step_id: format!("{who}{i}"),
            text: format!("{who} met on March 10, 2025, note {i}"),
            at_ms: None,
            entities: vec![who.into()],
            claims: vec![],
            durability: Durability::Durable,
            visibility: Visibility::Tenant,
        })
        .unwrap();
    }

    /// A server's directory with both erasures stopped: the memory's at `point`, the native one
    /// before its key is destroyed. Returns the configuration and the native record's version.
    fn stopped(work: &Path, point: u8) -> (std::path::PathBuf, String) {
        let _ = std::fs::remove_dir_all(work);
        let data = work.join("data");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(work.join("bank.olv"), SCHEMA).unwrap();
        let keys: Vec<Value> = [("k-agent", "agent", "memory"), ("k-loader", "loader", "memory"), ("k-ops", "ops", "admin")]
            .iter()
            .map(|(k, p, s)| json!({"sha256": sha256(k.as_bytes()).iter().map(|b| format!("{b:02x}")).collect::<String>(), "tenant": "acme", "principal": p, "scopes": ["read", s]}))
            .collect();
        let cfg = work.join("server.json");
        std::fs::write(&cfg, json!({"dir": data, "listen": "127.0.0.1:0", "api_keys": keys, "schema": work.join("bank.olv")}).to_string()).unwrap();
        let version = {
            // The server makes its directory itself.
            let s = Running::start(&cfg);
            s.ready();
            let (st, v) = s.rt.block_on(call(s.addr, "POST", "/v1/aggregates/Customer/C1", "k-loader", Some(json!({"fields": {"name": "Zoe Lang"}}))));
            assert_eq!(st, 201, "{v}");
            let v = s.get("/v1/aggregates/Customer/C1", "k-loader").1["version"].as_str().unwrap().to_string();
            s.stop();
            v
        };
        let master = oliviadb_memory::crypto::KeyStore::master_from_file(&data.join("master.key")).unwrap();
        let mut c = Config::new(data.join("memory"), master);
        c.unsynced = true;
        c.erase_stop = Some(point);
        let mem = Arc::new(Memory::open(c).unwrap());
        for i in 0..EPISODES {
            remember(&mem, i, "Zoe Lang");
        }
        remember(&mem, 0, "Bob Stone");
        mem.state.put("acme", "agent", &["prefs".into()], "zoe", json!({"subject": "Zoe Lang", "theme": "dark"}), &Default::default()).unwrap();
        mem.erase_subject("acme", "Zoe Lang").unwrap_err();
        let auth = AuthConfig {
            jwt: None,
            api_keys: vec![key("k-ops", "ops", vec![Profile::Read, Profile::Admin]), key("k-ops2", "ops2", vec![Profile::Read, Profile::Admin])],
        };
        let ap = AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap();
        let app = Arc::new(App::new(Core::new(mem.clone()), auth, Arc::new(MemoryOnly)).with_profiles(ap).with_native_data().unwrap());
        let rt = tokio::runtime::Runtime::new().unwrap();
        let l = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
        let a = l.local_addr().unwrap();
        rt.spawn(oliviadb_server::serve(app.clone(), l, None));
        let s = Server { a, app, mem, rt };
        s.app.native.as_ref().unwrap().erase_stop.store(1, Ordering::SeqCst);
        let (st, v) = s.erase();
        assert_eq!(st, 503, "{v}");
        (cfg, version)
    }

    fn work(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("oliviadb-erserver-{tag}-{}", std::process::id()))
    }

    /// From its first answer the server gives nothing of either person; it is not ready until the
    /// rest is removed, and says why.
    #[test]
    fn serves_nothing_of_a_person_whose_erasure_it_still_finishes() {
        for point in [1, 3] {
            let w = work(&format!("first{point}"));
            let (cfg, version) = stopped(&w, point);
            let s = Running::start(&cfg);
            let (st, v) = s.get(&format!("/v1/aggregates/Customer/C1?as_of={version}"), "k-loader");
            assert_eq!(st, 404, "{v}");
            let ready = s.get("/readyz", "k-agent");
            let (st, v) = s.rt.block_on(call(s.addr, "POST", "/v1/state/list", "k-agent", Some(json!({"namespace": ["prefs"]}))));
            assert!(st == 200 && !v.to_string().contains("Zoe"), "{st} {v}");
            assert!(ready.0 == 200 || (ready.0 == 503 && ready.1.to_string().contains("finishing an interrupted erasure")), "{ready:?}");
            assert_eq!(s.get("/healthz", "k-agent").0, 200);
            assert!(s.before.iter().any(|l| l.contains("finishing an erasure that a stop had interrupted")), "{:?}", s.before);
            assert!(!s.before.iter().any(|l| l.contains("finished the erasure (tenant acme, subject id")), "the ports wait for the slow part: {:?}", s.before);
            s.until("finished the erasure (tenant acme, subject id");
            s.ready();
            drop(s);
            let _ = std::fs::remove_dir_all(&w);
        }
    }

    /// `kill -9` in the middle of the recovery, seen by its progress line: the next start goes on.
    #[test]
    fn killed_in_the_recovery_it_goes_on_at_the_next_start() {
        let mut went_on = 0;
        for point in [1, 6, 8] {
            let w = work(&format!("kill{point}"));
            let (cfg, _) = stopped(&w, point);
            let s = Running::start(&cfg);
            s.until("records removed");
            drop(s);
            let s = Running::start(&cfg);
            if s.before.iter().any(|l| l.contains("finishing an erasure that a stop had interrupted")) {
                went_on += 1;
                s.until("finished the erasure (tenant acme, subject id");
            }
            s.ready();
            s.stop();
            let master = oliviadb_memory::crypto::KeyStore::master_from_file(&w.join("data/master.key")).unwrap();
            let m = Memory::open(Config::new(w.join("data/memory"), master)).unwrap();
            assert!(!m.has_interrupted_erasures().unwrap());
            assert_eq!(m.len(), 1, "Bob's episode alone");
            drop(m);
            let _ = std::fs::remove_dir_all(&w);
        }
        assert!(went_on > 0, "no kill came before the end of a recovery");
    }

    /// A stop asked for while the recovery runs does not wait for the rest of it.
    #[test]
    fn a_stop_of_the_server_ends_the_recovery_between_two_steps() {
        // The recovery may be over before the signal arrives: again, until one is cut short.
        let cut_short = (0..10).any(|round| {
            let w = work(&format!("term{round}"));
            let (cfg, _) = stopped(&w, 1);
            let s = Running::start(&cfg);
            s.until("records removed");
            let end = s.stop();
            let cut = end.iter().any(|l| l.contains("the erasure goes on at the next start (tenant acme, subject id"));
            let s = Running::start(&cfg);
            assert!(!s.before.iter().any(|l| l.contains("recover")), "an orderly stop: {:?}", s.before);
            assert_eq!(s.before.iter().any(|l| l.contains("finishing an erasure that a stop had interrupted")), cut, "{end:?} {:?}", s.before);
            s.ready();
            drop(s);
            let _ = std::fs::remove_dir_all(&w);
            cut
        });
        assert!(cut_short, "every recovery went to its end before the server stopped");
    }
}
