// SPDX-License-Identifier: Apache-2.0

use std::process::Command;

#[test]
fn fatal_startup_error_is_logged_before_exit() {
    let output = Command::new(env!("CARGO_BIN_EXE_oliviadb-server")).output().unwrap();
    let log = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "{log}");
    assert!(log.contains("oliviadb-server: fatal: --config FILE is required"), "{log}");
}

#[cfg(unix)]
#[test]
fn panic_is_logged_with_a_backtrace_even_when_disabled_by_environment() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    // std::env::args panics on non-Unicode arguments. Exercise the hook in the real
    // process before opening any data, without introducing a crash switch.
    let output = Command::new(env!("CARGO_BIN_EXE_oliviadb-server")).env("RUST_BACKTRACE", "0").arg(OsStr::from_bytes(b"\xff")).output().unwrap();
    let log = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{log}");
    assert!(log.contains("oliviadb-server: panic"), "{log}");
    let (_, backtrace) = log.split_once("backtrace:\n").expect(&log);
    assert!(backtrace.lines().any(|line| line.trim_start().starts_with("0:")), "{log}");
}

#[cfg(unix)]
mod signals {
    use std::io::Read;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};

    fn dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("oliviadb-diag-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("data")).unwrap();
        d
    }

    fn free_port() -> u16 {
        std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
    }

    fn healthy(port: u16) -> bool {
        use std::io::Write;
        let Ok(mut s) = std::net::TcpStream::connect(("127.0.0.1", port)) else { return false };
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let _ = s.write_all(b"GET /healthz HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n");
        let mut got = String::new();
        let _ = s.read_to_string(&mut got);
        got.starts_with("HTTP/1.1 200")
    }

    /// The server on a plain loopback port, ready when /healthz answers. `free_port` only
    /// names a port that was free a moment ago: another test's client socket or server can take
    /// it before this server binds it, and the server then ends with "Address already in use".
    /// That is the test's race, not the product's, so a server that ends before it is ready is
    /// started again on a new port (up to 10 times; a server that never starts still fails).
    fn start(d: &Path, stderr: impl Fn() -> Stdio, extra: &str) -> (Child, u16) {
        let sha: String = oliviadb_server::auth::sha256(b"k").iter().map(|b| format!("{b:02x}")).collect();
        for attempt in 1.. {
            let port = free_port();
            let cfg = format!(
                r#"{{"listen": "127.0.0.1:{port}", "dir": "data",{extra}
 "api_keys": [{{"sha256": "{sha}", "tenant": "acme", "principal": "agent-a", "profiles": ["read", "memory"]}}]}}"#
            );
            std::fs::write(d.join("config.json"), cfg).unwrap();
            let mut child =
                Command::new(env!("CARGO_BIN_EXE_oliviadb-server")).arg("--config").arg("config.json").current_dir(d).stderr(stderr()).spawn().unwrap();
            let t0 = Instant::now();
            loop {
                if healthy(port) {
                    return (child, port);
                }
                if let Some(st) = child.try_wait().unwrap() {
                    assert!(attempt < 10, "the server ended before it was ready ({st}, port {port}, attempt {attempt})");
                    break;
                }
                assert!(t0.elapsed() < Duration::from_secs(60), "the server did not start");
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        unreachable!()
    }

    fn signal(child: &Child, sig: libc::c_int) {
        assert_eq!(unsafe { libc::kill(child.id() as libc::pid_t, sig) }, 0);
    }

    fn wait(child: &mut Child) -> std::process::ExitStatus {
        let t0 = Instant::now();
        loop {
            if let Some(st) = child.try_wait().unwrap() {
                return st;
            }
            assert!(t0.elapsed() < Duration::from_secs(30), "the server did not exit");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn sigterm_is_logged_before_exit() {
        let d = dir("term");
        let log = d.join("server.log");
        let (mut child, _) = start(&d, || Stdio::from(std::fs::File::create(&log).unwrap()), "");
        signal(&child, libc::SIGTERM);
        let st = wait(&mut child);
        let text = std::fs::read_to_string(&log).unwrap();
        assert_eq!(std::os::unix::process::ExitStatusExt::signal(&st), None, "{text}");
        assert_eq!(st.code(), Some(128 + libc::SIGTERM), "{text}");
        // The first line of the graceful shutdown (tests/shutdown.rs, docs/operations.md), then the
        // end of the wait: an idle server has nothing in work.
        assert!(text.contains("oliviadb-server: received SIGTERM: no new requests"), "{text}");
        assert!(text.contains("oliviadb-server: exiting: every request finished"), "{text}");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// POST /v1/state/put, so that the agent-state tree's write-ahead log holds commits (the
    /// recovery line reports that tree's replay).
    fn remember(port: u16, step: &str) {
        use std::io::Write;
        let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let body = format!(r#"{{"namespace": ["notes"], "key": "{step}", "value": {{"text": "a thing happened"}}}}"#);
        let req = format!(
            "POST /v1/state/put HTTP/1.1\r\nHost: x\r\nConnection: close\r\nAuthorization: Bearer k\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        s.write_all(req.as_bytes()).unwrap();
        let mut got = String::new();
        let _ = s.read_to_string(&mut got);
        assert!(got.starts_with("HTTP/1.1 200"), "{got}");
    }

    /// OliviaDB/oliviadb#296: the recovery line is for an unclean stop. After a SIGTERM that let
    /// the requests finish, the next start replays its log without the line; after kill -9 it
    /// prints it, and the marker of the orderly stop does not outlive the start that read it.
    #[test]
    fn the_recovery_line_is_printed_after_an_unclean_stop_only() {
        let d = dir("recovery");
        let run = |name: &str, stop: &dyn Fn(&mut Child)| -> String {
            let log = d.join(format!("{name}.log"));
            let (mut child, port) = start(&d, || Stdio::from(std::fs::File::create(&log).unwrap()), "");
            remember(port, name);
            stop(&mut child);
            let _ = child.wait();
            std::fs::read_to_string(&log).unwrap()
        };
        let term = |c: &mut Child| signal(c, libc::SIGTERM);
        let kill = |c: &mut Child| signal(c, libc::SIGKILL);
        let first = run("first", &term);
        assert!(first.contains("exiting: every request finished"), "{first}");
        assert!(d.join("data/clean-shutdown").exists());
        // Second start after the clean stop: the log is replayed, no line; then it is killed.
        let second = run("second", &kill);
        assert!(!second.contains("recovered"), "after an orderly stop: {second}");
        assert!(!d.join("data/clean-shutdown").exists(), "the marker outlives the start that read it");
        // Third start after kill -9: the line.
        let third = run("third", &term);
        assert!(third.contains("recovered") && third.contains("commits from the write-ahead log"), "after kill -9: {third}");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// OliviaDB/oliviadb#960: a log cut after an orderly stop is lost data, not a torn write. The
    /// start refuses, names the tree and the file, leaves it as it is, and starts again once the
    /// bytes are back.
    #[test]
    fn a_log_cut_after_an_orderly_stop_refuses_to_start() {
        let d = dir("cutlog");
        let log = d.join("server.log");
        let to_log = || Stdio::from(std::fs::File::create(&log).unwrap());
        let (mut child, port) = start(&d, to_log, "");
        remember(port, "one");
        remember(port, "two");
        signal(&child, libc::SIGTERM);
        let _ = child.wait();
        let state = d.join("data/memory/state");
        let wal = std::fs::read_dir(&state).unwrap().map(|e| e.unwrap().path()).find(|p| p.extension().is_some_and(|x| x == "log")).unwrap();
        let was = std::fs::read(&wal).unwrap();
        std::fs::write(&wal, &was[..5]).unwrap();
        let check = || oliviadb_ops::backup::check_server(&d.join("data"), false).unwrap();
        let problems = format!("{:?}", check().problems);
        assert!(problems.contains("memory/state") && problems.contains("since the last orderly stop"), "{problems}");
        let out = Command::new(env!("CARGO_BIN_EXE_oliviadb-server")).arg("--config").arg("config.json").current_dir(&d).output().unwrap();
        let said = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(!out.status.success() && said.contains("memory/state") && said.contains("since the last orderly stop"), "{said}");
        assert!(said.contains("whole") && said.contains("Restore from a backup") && said.contains("clean-shutdown"), "{said}");
        assert_eq!(std::fs::read(&wal).unwrap(), was[..5], "the start cut nothing");
        // The deliberate way on without a backup: the marker removed, the start opens what is left.
        let marker = d.join("data/clean-shutdown");
        let kept = std::fs::read(&marker).unwrap();
        std::fs::remove_file(&marker).unwrap();
        let (mut child, _) = start(&d, to_log, "");
        signal(&child, libc::SIGKILL);
        let _ = child.wait();
        std::fs::write(&marker, kept).unwrap();
        std::fs::write(&wal, &was).unwrap();
        assert!(check().problems.is_empty(), "{:?}", check().problems);
        let (mut child, _) = start(&d, to_log, "");
        signal(&child, libc::SIGTERM);
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(&d);
    }

    /// OliviaDB/oliviadb#296: the marker of an orderly stop names the version and the time; a
    /// start warns when another version stopped last, and when files changed after the stop
    /// (what a 0.4.0 run on the directory would do: it cannot refuse and does not touch the mark).
    #[test]
    fn the_start_warns_when_the_directory_changed_after_the_last_orderly_stop() {
        let d = dir("laststop");
        let run = |name: &str| -> String {
            let log = d.join(format!("{name}.log"));
            let (mut child, port) = start(&d, || Stdio::from(std::fs::File::create(&log).unwrap()), "");
            remember(port, name);
            signal(&child, libc::SIGTERM);
            let _ = child.wait();
            std::fs::read_to_string(&log).unwrap()
        };
        run("first");
        let marker = d.join("data/clean-shutdown");
        let text = std::fs::read_to_string(&marker).unwrap();
        assert!(text.contains(&format!("\"version\":\"{}\"", env!("CARGO_PKG_VERSION"))) && text.contains("stopped_unix_ms"), "{text}");
        let second = run("second");
        assert!(!second.contains("the last orderly stop") && !second.contains("changed after"), "plain restart: {second}");
        // Another version stopped last.
        std::fs::write(&marker, "{\"version\":\"0.0.1\",\"stopped_unix_ms\":9999999999999}\n").unwrap();
        let third = run("third");
        assert!(third.contains("the last orderly stop was by version 0.0.1"), "{third}");
        // A file written after the stop, as an older server would.
        let late = std::time::SystemTime::now() + Duration::from_secs(60);
        let f = std::fs::File::options().write(true).open(d.join("data/memory/FORMAT")).unwrap();
        f.set_modified(late).unwrap();
        drop(f);
        std::fs::write(&marker, format!("{{\"version\":\"{}\",\"stopped_unix_ms\":1000}}\n", env!("CARGO_PKG_VERSION"))).unwrap();
        let fourth = run("fourth");
        assert!(fourth.contains("files of the data directory changed after the last orderly stop"), "{fourth}");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A server started from a shell that then goes away: SIGHUP (the terminal closes),
    /// SIGPIPE, and a log pipe whose reader has closed must not end it or stop it serving.
    #[test]
    fn sighup_sigpipe_and_a_closed_log_pipe_do_not_end_the_server() {
        let d = dir("hup");
        let (mut child, port) = start(&d, Stdio::piped, "");
        // The reader of the log goes away: every later write to standard error is EPIPE.
        drop(child.stderr.take());
        for sig in [libc::SIGHUP, libc::SIGPIPE, libc::SIGHUP] {
            signal(&child, sig);
            std::thread::sleep(Duration::from_millis(200));
            assert!(child.try_wait().unwrap().is_none(), "signal {sig} ended the server");
            assert!(healthy(port), "the server stopped answering after signal {sig}");
        }
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The status of `POST /v1/memory/recall` with `Authorization: Bearer key`.
    fn recall_status(port: u16, key: &str) -> u16 {
        use std::io::Write;
        let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let body = r#"{"query": "x"}"#;
        let req = format!(
            "POST /v1/memory/recall HTTP/1.1\r\nHost: x\r\nConnection: close\r\nAuthorization: Bearer {key}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        s.write_all(req.as_bytes()).unwrap();
        let mut got = String::new();
        let _ = s.read_to_string(&mut got);
        got.split(' ').nth(1).unwrap().parse().unwrap()
    }

    /// SIGHUP is logged, does not end the server, and reads the API keys again (a key removed
    /// from the configuration is refused, one added is accepted) without a restart; a
    /// configuration that does not load leaves the keys as they were (security review SEC-13).
    #[test]
    fn sighup_is_logged_and_reloads_the_api_keys() {
        let d = dir("huplog");
        let log = d.join("server.log");
        let (mut child, port) = start(&d, || Stdio::from(std::fs::File::create(&log).unwrap()), "");
        let wait_for = |what: &str| {
            let t0 = Instant::now();
            while !std::fs::read_to_string(&log).unwrap().contains(what) {
                assert!(t0.elapsed() < Duration::from_secs(10), "no {what:?} in the log: {}", std::fs::read_to_string(&log).unwrap());
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        assert_eq!(recall_status(port, "k"), 200);
        let hash = |k: &str| -> String { oliviadb_server::auth::sha256(k.as_bytes()).iter().map(|b| format!("{b:02x}")).collect() };
        let cfg = |id: &str, k: &str| {
            format!(
                r#"{{"listen": "127.0.0.1:{port}", "dir": "data", "api_keys": [{{"id": "{id}", "sha256": "{}", "tenant": "acme", "principal": "agent-a", "profiles": ["read", "memory"]}}]}}"#,
                hash(k)
            )
        };
        std::fs::write(d.join("config.json"), cfg("second", "k2")).unwrap();
        signal(&child, libc::SIGHUP);
        wait_for("received SIGHUP, reloading the API keys");
        wait_for("reload of the API keys (SIGHUP): 1 keys, added [\"second\"]");
        assert_eq!(recall_status(port, "k"), 401, "the removed key is still accepted");
        assert_eq!(recall_status(port, "k2"), 200, "the added key is not accepted");
        // A configuration that does not load: refused, the keys stay.
        std::fs::write(d.join("config.json"), "{not json").unwrap();
        signal(&child, libc::SIGHUP);
        wait_for("refused, the keys stay as they were");
        assert_eq!(recall_status(port, "k2"), 200);
        // Another one that does not load, a value outside ASCII: the next SIGHUP still works.
        std::fs::write(d.join("config.json"), cfg("third", "k3").replace("\"tenant\"", "\"expires\": \"2026-01-01T10:00:0\u{e9}Z\", \"tenant\"")).unwrap();
        signal(&child, libc::SIGHUP);
        let refused = |n: usize| {
            let t0 = Instant::now();
            while std::fs::read_to_string(&log).unwrap().matches("refused, the keys stay as they were").count() < n {
                assert!(t0.elapsed() < Duration::from_secs(10), "reload {n} was not refused: {}", std::fs::read_to_string(&log).unwrap());
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        refused(2);
        std::fs::write(d.join("config.json"), cfg("third", "k3")).unwrap();
        signal(&child, libc::SIGHUP);
        wait_for("added [\"third\"]");
        assert_eq!(recall_status(port, "k2"), 401, "the removed key is still accepted");
        assert_eq!(recall_status(port, "k3"), 200);
        let text = std::fs::read_to_string(&log).unwrap();
        assert!(!text.contains(&hash("k2")) && !text.contains("\"k2\""), "key material in the log: {text}");
        assert!(child.try_wait().unwrap().is_none() && healthy(port));
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(&d);
    }

    /// No signal: the reader of the log goes away, then a request makes the server log a line
    /// from a request path (an unreadable JWKS file, read again at the first token). With
    /// `eprintln!` that line panics on EPIPE inside the request; the server must go on
    /// answering.
    #[test]
    fn a_log_line_from_a_request_with_a_closed_log_pipe_does_not_stop_the_server() {
        let d = dir("elog");
        std::fs::write(d.join("jwks.json"), r#"{"keys": []}"#).unwrap();
        let extra = r#" "jwt": {"issuer": "https://login.example", "audience": "https://api.example", "jwks_file": "jwks.json"},"#;
        let (mut child, port) = start(&d, Stdio::piped, extra);
        drop(child.stderr.take());
        std::fs::write(d.join("jwks.json"), "not json").unwrap();
        // A well-formed token (header {"alg":"EdDSA"}, payload {}) so that the keys are read.
        // Built from its parts at run time: a literal JWT shape reads as a credential to secret scanners.
        let token = ["eyJhbGciOiJFZERTQSJ9", "e30", "AAAA"].join(".");
        for _ in 0..3 {
            use std::io::Write;
            let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            let req = format!(
                "POST /v1/memory/recall HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
            );
            s.write_all(req.as_bytes()).unwrap();
            let mut got = String::new();
            let _ = s.read_to_string(&mut got);
            assert!(got.starts_with("HTTP/1.1 401"), "{got}");
            // The keys are read again when a second has passed: log on each round.
            std::thread::sleep(Duration::from_millis(1100));
        }
        assert!(child.try_wait().unwrap().is_none(), "the server ended");
        assert!(healthy(port), "the server stopped answering");
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(&d);
    }
}
