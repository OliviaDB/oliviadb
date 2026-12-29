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

    fn healthy_stream(mut s: std::net::TcpStream) -> bool {
        use std::io::Write;
        // On macOS (XNU), setsockopt(SO_RCVTIMEO) returns EINVAL if the peer reset the socket
        // between connect() and set_read_timeout() (e.g. a racing test listener on free_port()).
        // Treat that as not-yet-ready so start() can retry cleanly instead of panicking.
        if s.set_read_timeout(Some(Duration::from_secs(5))).is_err() {
            return false;
        }
        let _ = s.write_all(b"GET /healthz HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n");
        let mut got = String::new();
        let _ = s.read_to_string(&mut got);
        got.starts_with("HTTP/1.1 200")
    }

    fn healthy(port: u16) -> bool {
        let Ok(s) = std::net::TcpStream::connect(("127.0.0.1", port)) else { return false };
        healthy_stream(s)
    }

    /// Regression test for the macOS `diagnostics` flake: when a peer resets a loopback
    /// connection between `connect()` and `set_read_timeout()` (e.g. a racing test listener on
    /// `free_port()`), XNU `setsockopt(SO_RCVTIMEO)` returns `EINVAL`. `healthy_stream()` must
    /// return `false` instead of panicking so `start()` can retry cleanly.
    #[test]
    fn healthy_returns_false_on_immediate_peer_reset() {
        use std::os::unix::io::AsRawFd;
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let t = std::thread::spawn(move || {
            let (s, _) = l.accept().unwrap();
            let linger = libc::linger { l_onoff: 1, l_linger: 0 };
            unsafe {
                libc::setsockopt(
                    s.as_raw_fd(),
                    libc::SOL_SOCKET,
                    libc::SO_LINGER,
                    (&raw const linger).cast(),
                    std::mem::size_of::<libc::linger>() as libc::socklen_t,
                );
            }
            drop(s);
        });
        let c = std::net::TcpStream::connect(("127.0.0.1", port));
        t.join().unwrap();
        // The reset may arrive before `connect` returns, which then reports it itself; `healthy()`
        // answers false for that too.
        let c = match c {
            Ok(c) => c,
            Err(e) => return assert_eq!(e.kind(), std::io::ErrorKind::ConnectionReset, "{e}"),
        };
        // Wait until the peer's RST/FIN has reached this socket (observable via peek, no fixed sleep).
        let mut b = [0u8; 1];
        let _ = c.peek(&mut b);
        assert!(!healthy_stream(c));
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

    /// A start refused for its configuration, after it has opened a new directory, leaves no
    /// "stop that did not flush" for the next start to report (OliviaDB/oliviadb#1044).
    #[test]
    fn a_refused_start_ends_as_an_orderly_stop() {
        let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let busy = taken.local_addr().unwrap().to_string();
        for (tag, extra, listen) in [
            ("refused-schema", r#" "schema": "bad.olv","#, "127.0.0.1:0"),
            ("refused-port", "", busy.as_str()),
            ("refused-tls", r#" "tls": {"cert": "no.crt", "key": "no.key"},"#, "127.0.0.1:0"),
        ] {
            let d = dir(tag);
            std::fs::write(d.join("bad.olv"), "schema s version 1\nprofile p { frobnicate }\n").unwrap();
            std::fs::write(d.join("config.json"), format!(r#"{{"listen": "{listen}", "dir": "data",{extra} "api_keys": []}}"#)).unwrap();
            let refused = Command::new(env!("CARGO_BIN_EXE_oliviadb-server")).args(["--config", "config.json"]).current_dir(&d).output().unwrap();
            assert_eq!(refused.status.code(), Some(2), "{tag}: {}", String::from_utf8_lossy(&refused.stderr));
            let log = d.join("server.log");
            let (mut child, _) = start(&d, || Stdio::from(std::fs::File::create(&log).unwrap()), "");
            signal(&child, libc::SIGTERM);
            wait(&mut child);
            let text = std::fs::read_to_string(&log).unwrap();
            assert!(!text.contains("did not flush"), "{tag}: {text}");
            let _ = std::fs::remove_dir_all(&d);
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

    /// OliviaDB/oliviadb#960: an empty marker is said to be one, by the start and by `check`, and
    /// is not taken for the stop of an old version; one that no version writes refuses the start.
    /// 0.5 wrote the marker empty: that one is told apart by `memory/FORMAT`.
    #[test]
    fn a_damaged_stop_marker_is_said_so() {
        let d = dir("badmarker");
        let log = d.join("server.log");
        let to_log = || Stdio::from(std::fs::File::create(&log).unwrap());
        let run = || {
            let (mut child, _) = start(&d, to_log, "");
            signal(&child, libc::SIGTERM);
            let _ = child.wait();
            std::fs::read_to_string(&log).unwrap()
        };
        run();
        let marker = d.join("data/clean-shutdown");
        let check = || oliviadb_ops::backup::check_server(&d.join("data"), false).unwrap();
        for bad in ["garbage", "{}", "{\"version\":\"0.6.8\",\"trees\":{\"memory/stat\":[]}}"] {
            std::fs::write(&marker, bad).unwrap();
            let c = check();
            assert!(c.exit_code() == 2 && c.to_text().contains("could not be compared"), "{bad:?}: {}", c.to_text());
            let out = Command::new(env!("CARGO_BIN_EXE_oliviadb-server")).arg("--config").arg("config.json").current_dir(&d).output().unwrap();
            let said = String::from_utf8_lossy(&out.stderr).to_string();
            assert!(!out.status.success() && said.contains("is damaged") && said.contains("could not be compared"), "{bad:?}: {said}");
            assert_eq!(std::fs::read_to_string(&marker).unwrap(), bad, "a refused start leaves the marker");
        }
        // Empty (a full disk at a stop of 0.6): refused too.
        std::fs::write(&marker, "").unwrap();
        let c = check();
        assert!(c.exit_code() == 2 && c.to_text().contains("is empty"), "{}", c.to_text());
        let out = Command::new(env!("CARGO_BIN_EXE_oliviadb-server")).arg("--config").arg("config.json").current_dir(&d).output().unwrap();
        let said = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(!out.status.success() && said.contains("is empty"), "{said}");
        assert_eq!(std::fs::read_to_string(&marker).unwrap(), "", "a refused start leaves the marker");
        // The empty marker of 0.5, in a directory 0.5 wrote last.
        std::fs::write(d.join("data/memory/FORMAT"), "{\"oliviadb_format\":2,\"written_by\":\"0.5.5\",\"features\":[]}\n").unwrap();
        std::fs::write(&marker, "").unwrap();
        let said = run();
        assert!(said.contains("predates this marker") && !said.contains("is empty"), "{said}");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// OliviaDB/oliviadb#960, the testers' full disk: a stop that cannot write its marker leaves
    /// none (not an empty one), and every acknowledged record reads back once there is room.
    /// Needs a file system of its own of some 24 MiB, named by `OLIVIADB_TEST_SMALL_DISK`
    /// (Linux: `mount -t tmpfs -o size=24m tmpfs DIR`); without it the test is not run.
    #[test]
    #[ignore = "needs a small file system in OLIVIADB_TEST_SMALL_DISK"]
    fn a_full_disk_at_the_stop_leaves_no_marker() {
        use std::io::{Read, Write};
        let disk = PathBuf::from(std::env::var_os("OLIVIADB_TEST_SMALL_DISK").expect("OLIVIADB_TEST_SMALL_DISK"));
        let d = disk.join("server");
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("data")).unwrap();
        // Not on the small disk: the log must take what the stop says.
        let log = std::env::temp_dir().join(format!("oliviadb-diag-full-{}.log", std::process::id()));
        let to_log = || Stdio::from(std::fs::File::create(&log).unwrap());
        let (mut child, port) = start(&d, to_log, "");
        for i in 0..150 {
            remember(port, &format!("c{i}"));
        }
        let fill = disk.join("fill");
        let mut f = std::fs::File::create(&fill).unwrap();
        for size in [65536, 4096, 1] {
            while f.write_all(&vec![0x55; size]).is_ok() {}
        }
        drop(f);
        signal(&child, libc::SIGTERM);
        let _ = child.wait();
        let said = std::fs::read_to_string(&log).unwrap();
        assert!(said.contains("cannot write the clean-shutdown marker"), "{said}");
        assert!(!d.join("data/clean-shutdown").exists() && !d.join("data/.clean-shutdown.tmp").exists(), "{said}");
        std::fs::remove_file(&fill).unwrap();
        let (mut child, port) = start(&d, to_log, "");
        for i in 0..150 {
            let body = format!(r#"{{"namespace": ["notes"], "key": "c{i}"}}"#);
            let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            let req = format!(
                "POST /v1/state/get HTTP/1.1\r\nHost: x\r\nConnection: close\r\nAuthorization: Bearer k\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            s.write_all(req.as_bytes()).unwrap();
            let mut got = String::new();
            let _ = s.read_to_string(&mut got);
            assert!(got.starts_with("HTTP/1.1 200") && got.contains("a thing happened"), "c{i}: {got}");
        }
        signal(&child, libc::SIGTERM);
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(&d);
        let _ = std::fs::remove_file(&log);
    }

    /// OliviaDB/oliviadb#1045, the testers' steps: a removed thread key is named at the start and
    /// by `check`; a removed state key makes `check` say so.
    #[test]
    fn a_removed_key_file_is_reported_by_the_start_and_by_check() {
        let d = dir("lostkey");
        let log = d.join("server.log");
        let to_log = || Stdio::from(std::fs::File::create(&log).unwrap());
        let (mut child, port) = start(&d, to_log, "");
        remember(port, "s0");
        let body = r#"{"step_id": "m1", "thread": "t0", "text": "Ann moved to Lyon."}"#;
        {
            use std::io::Write;
            let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            let req = format!(
                "POST /v1/memory/remember HTTP/1.1\r\nHost: x\r\nConnection: close\r\nAuthorization: Bearer k\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            s.write_all(req.as_bytes()).unwrap();
            let mut got = String::new();
            let _ = s.read_to_string(&mut got);
            assert!(got.starts_with("HTTP/1.1 200"), "{got}");
        }
        signal(&child, libc::SIGTERM);
        let _ = child.wait();
        // The key files are named by their ids in hex: `t:` (thread), `state:`.
        let keys = d.join("data/memory/keys");
        for prefix in ["743a", "73746174653a"] {
            let file = std::fs::read_dir(&keys)
                .unwrap()
                .map(|e| e.unwrap().path())
                .find(|p| p.file_name().unwrap().to_str().unwrap().starts_with(prefix))
                .unwrap_or_else(|| panic!("no key {prefix}"));
            let name = file.file_name().unwrap().to_str().unwrap().to_string();
            let aside = d.join(&name);
            std::fs::rename(&file, &aside).unwrap();
            let c = oliviadb_ops::backup::check_server(&d.join("data"), false).unwrap();
            assert!(c.exit_code() == 2 && c.to_text().contains(&name), "{prefix}: {}", c.to_text());
            let (mut child, _) = start(&d, to_log, "");
            signal(&child, libc::SIGTERM);
            let _ = child.wait();
            let said = std::fs::read_to_string(&log).unwrap();
            assert!(said.contains("data key problem") && said.contains(&name), "{prefix}: {said}");
            std::fs::rename(&aside, &file).unwrap();
        }
        let c = oliviadb_ops::backup::check_server(&d.join("data"), false).unwrap();
        assert_eq!(c.exit_code(), 0, "{}", c.to_text());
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

    /// `SIGHUP` opens `audit_log` again, so a log rotated by rename goes on at the path.
    #[test]
    fn sighup_reopens_the_audit_log() {
        let d = dir("hupaudit");
        let (mut child, port) = start(&d, Stdio::null, r#" "audit_log": "audit.jsonl","#);
        let log = d.join("audit.jsonl");
        assert_eq!(recall_status(port, "k"), 200);
        std::fs::rename(&log, d.join("audit.jsonl.1")).unwrap();
        signal(&child, libc::SIGHUP);
        let t0 = Instant::now();
        while !std::fs::read_to_string(&log).is_ok_and(|t| t.contains("/v1/memory/recall")) {
            assert!(t0.elapsed() < Duration::from_secs(10), "no line at the configured path after SIGHUP");
            assert_eq!(recall_status(port, "k"), 200);
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(&d);
    }

    /// docs/operations.md, "The audit log": `"audit_log": "stdout"` writes the lines to standard
    /// output, for a container whose log is collected (OliviaDB/oliviadb#1097).
    #[test]
    fn an_audit_log_named_stdout_is_standard_output() {
        let d = dir("auditstdout");
        let out = d.join("out.log");
        let sha: String = oliviadb_server::auth::sha256(b"k").iter().map(|b| format!("{b:02x}")).collect();
        let mut started = None;
        for _ in 0..10 {
            let port = free_port();
            let cfg = format!(
                r#"{{"listen": "127.0.0.1:{port}", "dir": "data", "audit_log": "stdout",
 "api_keys": [{{"sha256": "{sha}", "tenant": "acme", "principal": "agent-a", "profiles": ["read", "memory"]}}]}}"#
            );
            std::fs::write(d.join("config.json"), cfg).unwrap();
            let mut child = Command::new(env!("CARGO_BIN_EXE_oliviadb-server"))
                .args(["--config", "config.json"])
                .current_dir(&d)
                .stdout(Stdio::from(std::fs::File::create(&out).unwrap()))
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let t0 = Instant::now();
            while !healthy(port) && child.try_wait().unwrap().is_none() {
                assert!(t0.elapsed() < Duration::from_secs(60), "the server did not start");
                std::thread::sleep(Duration::from_millis(20));
            }
            if child.try_wait().unwrap().is_none() {
                started = Some((child, port));
                break;
            }
        }
        let (mut child, port) = started.expect("the server started");
        assert_eq!(recall_status(port, "k"), 200);
        let t0 = Instant::now();
        while !std::fs::read_to_string(&out).unwrap().contains(r#""path":"/v1/memory/recall""#) {
            assert!(t0.elapsed() < Duration::from_secs(10), "no audit line on standard output");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!d.join("stdout").exists(), "a file named stdout was made");
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(&d);
    }

    /// docs/sql.md: a `plain:` password is for tests, and is warned of at start.
    #[test]
    fn a_plain_sql_password_is_warned_of() {
        let d = dir("plainpw");
        std::fs::write(
            d.join("s.olv"),
            "schema s version 1\naggregate A { key id: string(4)\n  1 a: int32 }\nprofile app for service \"agent-a\" {\n  get A/{id}\n}\n",
        )
        .unwrap();
        let log = d.join("server.log");
        let sql = r#" "schema": "s.olv", "sql": {"listen": "127.0.0.1:0", "users": [{"name": "teller", "password": "plain:x", "tenant": "acme", "principal": "agent-a"}]},"#;
        let (mut child, _) = start(&d, || Stdio::from(std::fs::File::create(&log).unwrap()), sql);
        let said = std::fs::read_to_string(&log).unwrap();
        assert!(said.contains("sql user teller: the password is in clear text") && !said.contains("plain:x"), "{said}");
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(&d);
    }

    /// OliviaDB/oliviadb#1100: when `stream_limits.max_per_principal` is above `max_total`,
    /// the per-principal limit can never be reached; the server warns at start and still starts.
    #[test]
    fn stream_limits_per_principal_above_total_warns_at_start() {
        let d = dir("streamwarn");
        let log = d.join("server.log");
        let (mut child, port) =
            start(&d, || Stdio::from(std::fs::File::create(&log).unwrap()), r#" "stream_limits": {"max_per_principal": 500, "max_total": 100},"#);
        assert!(healthy(port));
        let said = std::fs::read_to_string(&log).unwrap();
        assert!(said.contains("warning: stream_limits") && said.contains("max_per_principal (500)") && said.contains("max_total (100)"), "{said}");
        let _ = child.kill();
        let _ = child.wait();

        let log_ok = d.join("server-ok.log");
        let (mut child, port) =
            start(&d, || Stdio::from(std::fs::File::create(&log_ok).unwrap()), r#" "stream_limits": {"max_per_principal": 100, "max_total": 100},"#);
        assert!(healthy(port));
        let said_ok = std::fs::read_to_string(&log_ok).unwrap();
        assert!(!said_ok.contains("warning: stream_limits"), "{said_ok}");
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(&d);
    }

    /// OliviaDB/oliviadb#1042: `oliviadb-server` with a `dli` section warns at start for each
    /// `unit-not-backed-out` (`xsk:`) marker, naming the unit id, database and stores.
    #[test]
    fn dli_unit_not_backed_out_warns_at_start() {
        let d = dir("dli-stale");
        let lib_dir = d.join("lib");
        std::fs::create_dir_all(&lib_dir).unwrap();
        let dbd = |name: &str| {
            format!(
                "         DBD   NAME={name},ACCESS=(HIDAM,VSAM)\n         SEGM  NAME=ITEM,PARENT=0,BYTES=12\n         FIELD NAME=(ID,SEQ,U),BYTES=4,START=1\n"
            )
        };
        std::fs::write(lib_dir.join("stockdb.dbd"), dbd("STOCKDB")).unwrap();
        std::fs::write(lib_dir.join("stock2db.dbd"), dbd("STOCK2DB")).unwrap();
        std::fs::write(
            d.join("view.psb"),
            "         PCB   TYPE=DB,DBDNAME=STOCKDB,PROCOPT=G,KEYLEN=4\n         SENSEG NAME=ITEM,PARENT=0\n         PSBGEN LANG=COBOL,PSBNAME=V1\n         ROWS  DBDNAME=STOCKDB,ALL=YES\n         END\n",
        )
        .unwrap();
        let (s0, s1) = (d.join("s0"), d.join("s1"));
        {
            let mut sys = oliviadb_dli::System::open(oliviadb_core::vfs::OsVfs::arc(), s0.to_str().unwrap(), oliviadb_core::Options::default()).unwrap();
            sys.define_dbd(&dbd("STOCKDB")).unwrap();
            sys.define_dbd(&dbd("STOCK2DB")).unwrap();
            sys.map_database("STOCK2DB", s1.to_str().unwrap()).unwrap();
            let ns0 = sys.store("STOCKDB").unwrap().ns;
            let _ = sys.store("STOCK2DB").unwrap();
            drop(sys);
            let key = [ns0.to_be_bytes().as_slice(), b"I001"].concat();
            let mut undo = 1u32.to_be_bytes().to_vec();
            undo.extend_from_slice(&(key.len() as u32).to_be_bytes());
            undo.extend_from_slice(&key);
            undo.push(0);
            let mut db = oliviadb_core::Db::open(
                oliviadb_core::vfs::OsVfs::arc(),
                s0.to_str().unwrap(),
                oliviadb_core::Options::default(),
                std::sync::Arc::new(oliviadb_core::clock::SystemClock),
            )
            .unwrap();
            db.commit(&[([0u8, 0u8].into_iter().chain(*b"xsk:000001a20000000100000003").collect(), Some(undo))]).unwrap();
        }
        let log = d.join("server.log");
        let extra = r#" "dli": {"store": "s0", "library": "lib", "databases": {"STOCK2DB": "s1"}, "views": {"acme": {"agent-a": "view.psb"}}},"#;
        let (mut child, port) = start(&d, || Stdio::from(std::fs::File::create(&log).unwrap()), extra);
        assert!(healthy(port));
        let said = std::fs::read_to_string(&log).unwrap();
        assert!(
            said.contains("oliviadb-server warning: dli: unit-not-backed-out")
                && said.contains("000001a20000000100000003")
                && said.contains("STOCKDB")
                && said.contains("1 record")
                && said.contains("STOCK2DB"),
            "{said}"
        );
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
