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

    /// The server on a plain loopback port, ready when /healthz answers.
    fn start(d: &Path, stderr: Stdio, extra: &str) -> (Child, u16) {
        let port = free_port();
        let sha: String = oliviadb_server::auth::sha256(b"k").iter().map(|b| format!("{b:02x}")).collect();
        let cfg = format!(
            r#"{{"listen": "127.0.0.1:{port}", "dir": "data",{extra}
 "api_keys": [{{"sha256": "{sha}", "tenant": "acme", "principal": "agent-a", "profiles": ["read", "memory"]}}]}}"#
        );
        std::fs::write(d.join("config.json"), cfg).unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_oliviadb-server")).arg("--config").arg("config.json").current_dir(d).stderr(stderr).spawn().unwrap();
        let t0 = Instant::now();
        while !healthy(port) {
            assert!(child.try_wait().unwrap().is_none(), "the server ended before it was ready");
            assert!(t0.elapsed() < Duration::from_secs(60), "the server did not start");
            std::thread::sleep(Duration::from_millis(20));
        }
        (child, port)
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
        let (mut child, _) = start(&d, Stdio::from(std::fs::File::create(&log).unwrap()), "");
        signal(&child, libc::SIGTERM);
        let st = wait(&mut child);
        let text = std::fs::read_to_string(&log).unwrap();
        assert_eq!(std::os::unix::process::ExitStatusExt::signal(&st), None, "{text}");
        assert_eq!(st.code(), Some(128 + libc::SIGTERM), "{text}");
        assert!(text.contains("oliviadb-server: received SIGTERM, exiting"), "{text}");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A server started from a shell that then goes away: SIGHUP (the terminal closes),
    /// SIGPIPE, and a log pipe whose reader has closed must not end it or stop it serving.
    #[test]
    fn sighup_sigpipe_and_a_closed_log_pipe_do_not_end_the_server() {
        let d = dir("hup");
        let (mut child, port) = start(&d, Stdio::piped(), "");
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

    #[test]
    fn sighup_is_logged_and_ignored() {
        let d = dir("huplog");
        let log = d.join("server.log");
        let (mut child, port) = start(&d, Stdio::from(std::fs::File::create(&log).unwrap()), "");
        signal(&child, libc::SIGHUP);
        let t0 = Instant::now();
        while !std::fs::read_to_string(&log).unwrap().contains("received SIGHUP, ignored") {
            assert!(t0.elapsed() < Duration::from_secs(10), "no SIGHUP line in the log");
            std::thread::sleep(Duration::from_millis(10));
        }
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
        let (mut child, port) = start(&d, Stdio::piped(), extra);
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
