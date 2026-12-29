// SPDX-License-Identifier: Apache-2.0
//! C ABI 14, client mode: the C programs of tests/c run unchanged against an oliviadb-server
//! that holds the store (spec/dli-programs.md, sections 2 and 5), with OLIVIADB_DLI_SERVER and
//! OLIVIADB_DLI_KEY in their environment; the server's library holds the definitions each
//! program defines (taken from the program's own source text, so the source hashes agree).
//! Programs that use local engine functions (exits, randomizers, data sets, mapping) are
//! not run here: in client mode those functions fail by design. client.c tests what client
//! mode adds. Skipped (with a message) without a C compiler.

// The server listens on a Unix socket: Unix only.
#![cfg(unix)]

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

#[path = "../../oliviadb-dli-ffi/tests/fresh/mod.rs"]
mod fresh;

const LIB: &str = if cfg!(target_os = "macos") { "liboliviadb_dli.dylib" } else { "liboliviadb_dli.so" };

fn lib_dir() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for d in exe.ancestors() {
        let mut cands = vec![d.join(LIB)];
        if let Ok(rd) = std::fs::read_dir(d.join("build").join("oliviadb-dli-lib")) {
            cands.extend(rd.filter_map(|e| e.ok()).map(|e| e.path().join("out").join(LIB)));
        }
        for c in cands {
            if let Ok(m) = std::fs::metadata(&c).and_then(|m| m.modified())
                && best.as_ref().is_none_or(|b| m > b.0)
            {
                best = Some((m, c.parent().unwrap().to_path_buf()));
            }
        }
    }
    let dir = best.unwrap_or_else(|| panic!("{LIB} not found near {}: build it first (cargo build --release -p oliviadb-dli-lib)", exe.display())).1;
    fresh::check(&dir.join(LIB), "oliviadb-dli-lib");
    dir
}

fn compile(src: &str, out: &Path) -> bool {
    let crate_dir = Path::new(oliviadb_dli_ffi::SOURCE_DIR);
    let lib = lib_dir();
    let cc = std::env::var("CC").unwrap_or_else(|_| "cc".into());
    let st = Command::new(&cc)
        .arg(crate_dir.join("tests/c").join(src))
        .arg("-I")
        .arg(crate_dir.join("include"))
        .arg("-L")
        .arg(&lib)
        .arg("-loliviadb_dli")
        .arg(format!("-Wl,-rpath,{}", lib.display()))
        .arg("-o")
        .arg(out)
        .status();
    match st {
        Ok(s) if s.success() => true,
        Ok(s) => panic!("{cc} failed for {src}: {s}"),
        Err(e) => {
            eprintln!("no C compiler ({cc}: {e}): C ABI test skipped");
            false
        }
    }
}

/// The definitions a C program defines: its `static const char *NAME = "..." "...";`
/// string constants that are DBDGEN or PSBGEN source, as the C compiler joins them.
fn c_sources(file: &str) -> Vec<String> {
    let text = std::fs::read_to_string(Path::new(oliviadb_dli_ffi::SOURCE_DIR).join("tests/c").join(file)).unwrap();
    let mut out = vec![];
    for part in text.split("static const char *").skip(1) {
        let Some(eq) = part.find('=') else { continue };
        let body = &part[eq + 1..part.find(';').unwrap()];
        let mut s = String::new();
        let mut chars = body.chars();
        let mut inside = false;
        while let Some(c) = chars.next() {
            match (inside, c) {
                (false, '"') => inside = true,
                (true, '"') => inside = false,
                (true, '\\') => match chars.next() {
                    Some('n') => s.push('\n'),
                    Some(o) => s.push(o),
                    None => {}
                },
                (true, c) => s.push(c),
                _ => {}
            }
        }
        if s.lines().any(|l| l.split_whitespace().any(|w| w == "DBD" || w == "PSBGEN")) {
            out.push(s);
        }
    }
    out
}

/// A server for one program: its library holds `sources` (one file each), the principal
/// `prog` may schedule every PSB of it, programs on the Unix socket `sock`.
struct Server {
    rt: Option<tokio::runtime::Runtime>,
    dir: PathBuf,
    sources: Vec<String>,
    /// Also the native protocol over TLS on TCP, with this certificate and key (PEM).
    tls: Option<(String, String)>,
    tcp: Option<std::net::SocketAddr>,
    app: Option<Arc<oliviadb_server::App>>,
    /// The server's `dli.randomizers`.
    randomizers: Vec<(String, PathBuf)>,
    /// The server's `dli.programs.lock_timeout_s`.
    lock_timeout: Option<std::time::Duration>,
    /// `native_limits.max_connections` of its Unix socket.
    max_connections: Option<usize>,
}

const KEY: &str = "k-prog";

impl Server {
    fn start(dir: &Path, sources: &[String]) -> Server {
        Server::start_with(dir, sources, None)
    }

    fn start_with(dir: &Path, sources: &[String], tls: Option<(String, String)>) -> Server {
        let mut s = Server {
            rt: None,
            dir: dir.to_path_buf(),
            sources: sources.to_vec(),
            tls,
            tcp: None,
            app: None,
            randomizers: vec![],
            lock_timeout: None,
            max_connections: None,
        };
        s.restart();
        s
    }

    fn start_limited(dir: &Path, sources: &[String], connections: usize) -> Server {
        std::fs::create_dir_all(dir).unwrap();
        let mut s = Server {
            rt: None,
            dir: dir.to_path_buf(),
            sources: sources.to_vec(),
            tls: None,
            tcp: None,
            app: None,
            randomizers: vec![],
            lock_timeout: None,
            max_connections: Some(connections),
        };
        s.restart();
        s
    }

    fn sock(&self) -> PathBuf {
        self.dir.join("s")
    }

    fn restart(&mut self) {
        let lib = self.dir.join("library");
        std::fs::create_dir_all(&lib).unwrap();
        let mut psbs = vec![];
        for (i, src) in self.sources.iter().enumerate() {
            let psb = src.lines().any(|l| l.split_whitespace().any(|w| w == "PSBGEN"));
            if psb {
                psbs.push(oliviadb_dli::psb::Psb::parse(src).unwrap().name);
            }
            std::fs::write(lib.join(format!("m{i}.{}", if psb { "psb" } else { "dbd" })), src).unwrap();
        }
        let mut grants = HashMap::new();
        grants.insert("prog".to_string(), psbs);
        let cfg = oliviadb_server::dli::DliConfig {
            store: self.dir.join("store"),
            store_name: "store".into(),
            library: lib,
            databases: vec![],
            runtime: oliviadb_dli::Runtime::ASCII_BE,
            tenant_views: vec![],
            views: vec![],
            randomizers: self.randomizers.clone(),
            mapping: None,
            programs: Some(oliviadb_server::dli_programs::ProgramsConfig { unix: None, lock_timeout: self.lock_timeout, grants, ..Default::default() }),
        };
        let dli = oliviadb_server::dli::Dli::open(&cfg).unwrap();
        let mem = Arc::new(oliviadb_memory::Memory::open(oliviadb_memory::Config::new(self.dir.join("mem"), oliviadb_testkit::key("master-4"))).unwrap());
        let id = oliviadb_mcp::Identity {
            tenant: "t".into(),
            principal: "prog".into(),
            teams: vec![],
            profiles: vec![oliviadb_mcp::Profile::Read, oliviadb_mcp::Profile::Memory],
        };
        let keys = vec![oliviadb_server::auth::ApiKey {
            id: None,
            expires_ms: None,
            sha256: oliviadb_server::auth::sha256(KEY.as_bytes()),
            identity: id,
            attrs: HashMap::new(),
            act_for: vec![],
        }];
        let mut app = oliviadb_server::App::new(
            oliviadb_mcp::Core::new(mem),
            oliviadb_server::auth::AuthConfig { jwt: None, api_keys: keys },
            Arc::new(oliviadb_server::MemoryOnly),
        );
        app.dli = Some(Arc::new(dli));
        let app = Arc::new(app);
        self.app = Some(app.clone());
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _ = std::fs::remove_file(self.sock());
        let l = rt.block_on(async { tokio::net::UnixListener::bind(self.sock()) }).unwrap();
        let mut limits = oliviadb_server::wire::Limits::default();
        limits.max_connections = self.max_connections.unwrap_or(limits.max_connections);
        rt.spawn(oliviadb_server::wire::serve_unix(app.clone(), l, limits));
        if let Some((cert, key)) = &self.tls {
            let cfg = oliviadb_server::tls_config(cert.as_bytes(), key.as_bytes()).unwrap();
            let l = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
            self.tcp = Some(l.local_addr().unwrap());
            rt.spawn(oliviadb_server::wire::serve(app, l, Some(cfg), oliviadb_server::wire::Limits::default(), false));
        }
        self.rt = Some(rt);
    }

    /// The server goes away: its connections end, the store is closed.
    fn stop(&mut self) {
        self.app = None;
        if let Some(rt) = self.rt.take() {
            rt.shutdown_timeout(std::time::Duration::from_secs(10));
        }
    }
}

fn tmp(tag: &str) -> PathBuf {
    // Short: Unix socket paths are limited to about 100 bytes.
    let d = std::env::temp_dir().join(format!("olv-cc-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Run a C program of tests/c unchanged in client mode.
fn unchanged(file: &str, tag: &str) {
    unchanged_with(file, tag, vec![]);
}

fn unchanged_with(file: &str, tag: &str, randomizers: Vec<(String, PathBuf)>) {
    unchanged_env(file, tag, randomizers, &[]);
}

fn unchanged_env(file: &str, tag: &str, randomizers: Vec<(String, PathBuf)>, env: &[(&str, &str)]) {
    let _ = counted(file, tag, randomizers, env, &[]);
}

/// What a run of a C program cost the server: DL/I requests received (round trips), results
/// it ran ahead, and of them the results its program was not given (`oliviadb_core::srvcount`).
#[derive(Debug)]
struct Counted {
    text: String,
    requests: u64,
    /// Bytes of the DL/I request and answer bodies the server received and sent.
    bytes: (u64, u64),
    ahead: u64,
    unused: u64,
    /// Call patterns the server was sent that were new, read-aheads run for a pattern, those
    /// the program was given in full, those it left in part, and the results of them it left.
    patterns: Patterns,
}

#[derive(Debug, Default, Clone, Copy)]
struct Patterns {
    learned: u64,
    aheads: u64,
    hits: u64,
    misses: u64,
    unused: u64,
}

fn pattern_counts() -> Patterns {
    use oliviadb_core::srvcount as sc;
    Patterns {
        learned: count(&sc::PATTERN_LEARNED),
        aheads: count(&sc::PATTERN_AHEADS),
        hits: count(&sc::PATTERN_HITS),
        misses: count(&sc::PATTERN_MISSES),
        unused: count(&sc::PATTERN_UNUSED),
    }
}

/// The restart of a program with GSAM data sets, against a server and in process: each phase is
/// a process of its own.
#[test]
fn gsam_restart_in_client_mode() {
    let _turn = serial();
    let d = tmp("gsam_restart");
    let exe = d.join("prog");
    if !compile("gsam_restart.c", &exe) {
        return;
    }
    let srv = Server::start(&d, &c_sources("gsam_restart.c"));
    for phase in ["1", "2", "3"] {
        let out = Command::new(&exe)
            .arg(d.join("unused"))
            .arg(phase)
            .env("OLIVIADB_DLI_SERVER", format!("unix:{}", srv.sock().display()))
            .env("OLIVIADB_DLI_KEY", KEY)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success() && text.ends_with("ok\n"), "phase {phase}: {}: {text}\n{}", out.status, String::from_utf8_lossy(&out.stderr));
    }
    assert!(!d.join("unused").exists());
    drop(srv);
    // And in process, on a store of its own.
    for phase in ["1", "2", "3"] {
        let out = Command::new(&exe).arg(d.join("local")).arg(phase).env_remove("OLIVIADB_DLI_SERVER").output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success() && text.ends_with("ok\n"), "local phase {phase}: {}: {text}", out.status);
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// The Q command code and DEQ (OliviaDB/oliviadb#1170; q_command.c says where each
/// expectation comes from), in process and against a server: an online program's
/// reservations, a batch program's ignored Q, and a client that is killed while it holds a
/// reservation.
#[test]
fn q_command_code_in_process_and_in_client_mode() {
    let _turn = serial();
    let d = tmp("q_command");
    let exe = d.join("prog");
    if !compile("q_command.c", &exe) {
        return;
    }
    let srv = Server::start(&d, &c_sources("q_command.c"));
    let server = format!("unix:{}", srv.sock().display());
    let run = |store: &str, phase: &str, remote: bool| {
        let mut c = Command::new(&exe);
        c.arg(d.join(store)).arg(phase);
        if remote {
            c.env("OLIVIADB_DLI_SERVER", &server).env("OLIVIADB_DLI_KEY", KEY);
        } else {
            c.env_remove("OLIVIADB_DLI_SERVER");
        }
        c
    };
    let check = |store: &str, phase: &str, remote: bool| {
        let out = run(store, phase, remote).output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success() && text.ends_with("ok\n"), "{phase}, remote {remote}: {}: {text}\n{}", out.status, String::from_utf8_lossy(&out.stderr));
    };
    for phase in ["online", "batch"] {
        check("local", phase, false);
        check("unused", phase, true);
    }
    // The client dies holding a reservation: the server ends its program.
    let mut held = run("unused", "hold", true).stdout(Stdio::piped()).spawn().unwrap();
    let mut line = String::new();
    BufReader::new(held.stdout.take().unwrap()).read_line(&mut line).unwrap();
    assert_eq!(line, "held\n");
    held.kill().unwrap();
    held.wait().unwrap();
    check("unused", "take", true);
    drop(srv);
    let _ = std::fs::remove_dir_all(&d);
}

/// Several programs on one system handle (two_programs.c; spec/dli-programs.md 2, "Programs
/// and connections"): while one waits for a lock the others call, commit, end and are
/// scheduled; one connection ending leaves the other programs as they are.
#[test]
fn programs_on_one_handle_do_not_wait_for_each_other() {
    let _turn = serial();
    let d = tmp("two_programs");
    let exe = d.join("prog");
    if !compile("two_programs.c", &exe) {
        return;
    }
    let srv = Server::start(&d, &c_sources("two_programs.c"));
    let run = |sock: &Path, phase: &str| {
        let mut c = Command::new(&exe);
        c.arg(d.join("unused")).arg(phase);
        c.env("OLIVIADB_DLI_SERVER", format!("unix:{}", sock.display())).env("OLIVIADB_DLI_KEY", KEY);
        c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        c
    };
    for phase in ["wait", "deadlock", "close", "many"] {
        let out = run(&srv.sock(), phase).output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success() && text == "ok\n", "{phase}: {}: {text}\n{}", out.status, String::from_utf8_lossy(&out.stderr));
    }
    // Through a relay that can end one connection. Without read-ahead a program has one
    // connection, so the second is B's.
    let relay = Relay::start(d.join("relay"), srv.sock());
    let mut child = run(&relay.sock, "cut").env("OLIVIADB_DLI_READ_AHEAD", "0").spawn().unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    out.read_line(&mut line).unwrap();
    assert_eq!(line, "cut\n");
    relay.cut(1);
    std::io::Write::write_all(child.stdin.as_mut().unwrap(), b"\n").unwrap();
    line.clear();
    out.read_line(&mut line).unwrap();
    assert_eq!(line, "cut\n");
    relay.cut_all();
    std::io::Write::write_all(child.stdin.as_mut().unwrap(), b"\n").unwrap();
    let mut rest = String::new();
    std::io::Read::read_to_string(&mut out, &mut rest).unwrap();
    assert!(child.wait().unwrap().success() && rest == "ok\n", "{rest}");
    // Two commit points lost at once: A's reaches the server and its answer is lost, B's
    // never arrives. Each is told its own (OliviaDB/oliviadb#1170, spec 3.4).
    for (i, phase) in ["lost", "refuse"].into_iter().enumerate() {
        let relay = Relay::start(d.join(format!("relay{i}")), srv.sock());
        let mut child = run(&relay.sock, phase).env("OLIVIADB_DLI_READ_AHEAD", "0").spawn().unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let mut said = |what: &str| {
            let mut line = String::new();
            out.read_line(&mut line).unwrap();
            assert_eq!(line, what, "{phase}");
        };
        said("cut\n");
        relay.mute(0, DOWN);
        relay.mute(1, UP);
        std::io::Write::write_all(child.stdin.as_mut().unwrap(), b"\n").unwrap();
        said("cut\n");
        relay.cut(0);
        relay.cut(1);
        said("ok\n");
        assert!(child.wait().unwrap().success());
    }
    drop(srv);
    // A server that takes three connections.
    let srv = Server::start_limited(&d.join("limited"), &c_sources("two_programs.c"), 3);
    let out = run(&srv.sock(), "limit").env("OLIVIADB_DLI_SCHEDULE_TIMEOUT_MS", "1500").output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success() && text == "ok\n", "limit: {}: {text}\n{}", out.status, String::from_utf8_lossy(&out.stderr));
    drop(srv);
    let _ = std::fs::remove_dir_all(&d);
}

/// What a [`Relay`] drops of a connection: what the client sends, or what the server does.
const UP: u8 = 1;
const DOWN: u8 = 2;

/// Passes a Unix socket's connections on to another, and ends one of them when told.
struct Relay {
    sock: PathBuf,
    conns: Arc<std::sync::Mutex<Vec<RelayConn>>>,
}

type RelayConn = (std::os::unix::net::UnixStream, Arc<std::sync::atomic::AtomicU8>);

impl Relay {
    fn start(sock: PathBuf, to: PathBuf) -> Relay {
        use std::os::unix::net::{UnixListener, UnixStream};
        let l = UnixListener::bind(&sock).unwrap();
        let conns: Arc<std::sync::Mutex<Vec<RelayConn>>> = Arc::default();
        let seen = conns.clone();
        std::thread::spawn(move || {
            for client in l.incoming() {
                let Ok(client) = client else { break };
                let server = UnixStream::connect(&to).unwrap();
                let muted: Arc<std::sync::atomic::AtomicU8> = Arc::default();
                seen.lock().unwrap().push((client.try_clone().unwrap(), muted.clone()));
                for (mut from, mut into, way) in [(client.try_clone().unwrap(), server.try_clone().unwrap(), UP), (server, client, DOWN)] {
                    let muted = muted.clone();
                    std::thread::spawn(move || {
                        let mut b = [0u8; 4096];
                        while let Ok(n @ 1..) = std::io::Read::read(&mut from, &mut b) {
                            let dropped = muted.load(std::sync::atomic::Ordering::SeqCst) == way;
                            if !dropped && std::io::Write::write_all(&mut into, &b[..n]).is_err() {
                                break;
                            }
                        }
                        let _ = from.shutdown(std::net::Shutdown::Both);
                        let _ = into.shutdown(std::net::Shutdown::Both);
                    });
                }
            }
        });
        Relay { sock, conns }
    }

    fn mute(&self, n: usize, way: u8) {
        self.conns.lock().unwrap()[n].1.store(way, std::sync::atomic::Ordering::SeqCst);
    }

    fn cut_all(&self) {
        for (c, _) in self.conns.lock().unwrap().iter() {
            let _ = c.shutdown(std::net::Shutdown::Both);
        }
    }

    /// Ends the `n`th connection accepted (from 0).
    fn cut(&self, n: usize) {
        self.conns.lock().unwrap()[n].0.shutdown(std::net::Shutdown::Both).unwrap();
    }
}

/// The counters are the process's: the tests that run a server take turns.
fn serial() -> std::sync::MutexGuard<'static, ()> {
    static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn count(c: &std::sync::atomic::AtomicU64) -> u64 {
    c.load(std::sync::atomic::Ordering::Relaxed)
}

/// [`unchanged_env`] with arguments after the store's, and the server's counters.
fn counted(file: &str, tag: &str, randomizers: Vec<(String, PathBuf)>, env: &[(&str, &str)], args: &[&str]) -> Counted {
    use oliviadb_core::srvcount as sc;
    let _turn = serial();
    let d = tmp(tag);
    let exe = d.join("prog");
    if !compile(file, &exe) {
        return Counted { text: "skipped ok".into(), requests: 0, bytes: (0, 0), ahead: 0, unused: 0, patterns: Patterns::default() };
    }
    let mut srv =
        Server { rt: None, dir: d.clone(), sources: c_sources(file), tls: None, tcp: None, app: None, randomizers, lock_timeout: None, max_connections: None };
    srv.restart();
    let bytes0 = (count(&sc::DLI_BYTES_IN), count(&sc::DLI_BYTES_OUT));
    let before = (count(&sc::REQUESTS), count(&sc::AHEAD_RESULTS), count(&sc::AHEAD_UNUSED), pattern_counts());
    let out = Command::new(&exe)
        .arg(d.join("unused"))
        .args(args)
        .env("OLIVIADB_DLI_SERVER", format!("unix:{}", srv.sock().display()))
        .env("OLIVIADB_DLI_KEY", KEY)
        // The suite may run with the global switch off; a test names the switch it wants in `env`.
        .env_remove("OLIVIADB_DLI_PATTERN")
        .envs(env.iter().copied())
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let after = (count(&sc::REQUESTS), count(&sc::AHEAD_RESULTS), count(&sc::AHEAD_UNUSED), pattern_counts());
    assert!(out.status.success() && text.contains("ok"), "{file}: {}: {text}\n{}", out.status, String::from_utf8_lossy(&out.stderr));
    // Nothing was stored where the program named its store.
    assert!(!d.join("unused").exists());
    drop(srv);
    let _ = std::fs::remove_dir_all(&d);
    let (a, b) = (after.3, before.3);
    let patterns = Patterns {
        learned: a.learned - b.learned,
        aheads: a.aheads - b.aheads,
        hits: a.hits - b.hits,
        misses: a.misses - b.misses,
        unused: a.unused - b.unused,
    };
    let bytes = (count(&sc::DLI_BYTES_IN) - bytes0.0, count(&sc::DLI_BYTES_OUT) - bytes0.1);
    Counted { text, requests: after.0 - before.0, bytes, ahead: after.1 - before.1, unused: after.2 - before.2, patterns }
}

#[test]
fn basic_c_in_client_mode() {
    unchanged("basic.c", "basic");
}

/// An HDAM database whose randomizing module only the server registers (its
/// `dli.randomizers`): the client schedules and calls without it. Before, scheduling failed
/// in the client's copy of the library, naming the module.
#[test]
fn path_insert_c_in_client_mode() {
    unchanged("path_insert.c", "pathins");
}

#[test]
fn path_inserts_in_call_groups_read_back_ahead() {
    unchanged("path_insert_group.c", "pathgrp");
}

#[test]
fn hdam_c_in_client_mode() {
    unchanged_with("hdam.c", "hdam", vec![("DFSHDC40".into(), PathBuf::from("OLVHASH1"))]);
}

#[test]
fn fixed_c_in_client_mode() {
    unchanged("fixed.c", "fixed");
}

/// The arguments a call only reads may be in read-only storage, as a COBOL literal is
/// (literals.c). Before, the library stored every area of the server's answer into the
/// program's arguments, and `CALL 'CBLTDLI' USING 'CHKP' IO-PCB 'LIT00001'` ended with a signal.
#[test]
fn literals_c_in_client_mode() {
    unchanged("literals.c", "literals");
}

/// The same with compact call frames, whose answers are rebuilt from the request.
#[test]
fn literals_c_in_client_mode_with_compact_frames() {
    unchanged_env("literals.c", "literals-c", vec![], &[("OLIVIADB_DLI_COMPACT", "1")]);
}

/// GN calls the server runs ahead of the program (spec/dli-programs.md 3.6): a sweep, the
/// program's own updates between its GNs, another program's update read only once
/// committed (read_ahead.c says where each expectation comes from).
#[test]
fn read_ahead_c_in_client_mode() {
    unchanged("read_ahead.c", "read_ahead");
}

/// GHN calls the server runs ahead and REPLs the read-ahead is carried on across (hold_walk.c
/// says where each expectation comes from).
#[test]
fn hold_walk_c_in_client_mode() {
    unchanged("hold_walk.c", "hold_walk");
}

/// Compact call frames (issue #202, spec/dli-programs.md 3.9): the library asks for them and the
/// server answers them, and the same program reads and writes the same data in fewer bytes: the
/// run's DL/I request and answer bytes are counted at the server for both. read_ahead.c, with its
/// own expectations (it says where each comes from), passes in both; the bytes with the frames off
/// are the old encoding's. The test connects over a Unix socket, where the library asks for them
/// only when told to (`OLIVIADB_DLI_COMPACT=1`, issue #625), so it says so.
#[test]
fn compact_frames_send_fewer_bytes_for_the_same_run() {
    let off = counted("read_ahead.c", "compact-off", vec![], &[("OLIVIADB_DLI_COMPACT", "0")], &[]);
    let on = counted("read_ahead.c", "compact-on", vec![], &[("OLIVIADB_DLI_COMPACT", "1")], &[]);
    if on.text.starts_with("skipped") {
        return;
    }
    assert_eq!(on.text, off.text, "the same program output");
    println!("read_ahead.c: {} requests; request bytes {} -> {}, answer bytes {} -> {}", on.requests, off.bytes.0, on.bytes.0, off.bytes.1, on.bytes.1);
    assert!(on.bytes.0 * 10 < off.bytes.0 * 7, "request bytes {} against {}", on.bytes.0, off.bytes.0);
    assert!(on.bytes.1 * 10 < off.bytes.1 * 8, "answer bytes {} against {}", on.bytes.1, off.bytes.1);
}

/// Issue #625: over a Unix socket (and loopback) the library does not ask for compact frames by
/// itself: a byte costs nothing there and finding the differing bytes cost 11,000 to 13,000
/// instructions on each side of a GU. Counted, not timed: with no setting the run sends exactly the
/// bytes of the standard frames (`OLIVIADB_DLI_COMPACT=0`), not the fewer bytes of compact frames.
#[test]
fn compact_frames_are_not_asked_for_on_a_unix_socket_unless_told_to() {
    let off = counted("read_ahead.c", "compact-local-off", vec![], &[("OLIVIADB_DLI_COMPACT", "0")], &[]);
    let default = counted("read_ahead.c", "compact-local-default", vec![], &[], &[]);
    if default.text.starts_with("skipped") {
        return;
    }
    assert_eq!(default.text, off.text, "the same program output");
    assert_eq!(default.bytes, off.bytes, "a Unix socket with no setting sends the standard frames");
}

/// What dossier.c prints: the digest of everything it read and how many segments.
fn digest_of(text: &str) -> (String, u64) {
    let l = text.lines().find(|l| l.starts_with("digest=")).unwrap_or_else(|| panic!("no digest in {text}"));
    let mut it = l.split_whitespace();
    let d = it.next().unwrap().trim_start_matches("digest=").to_string();
    let n = it.next().unwrap().trim_start_matches("segments=").parse().unwrap();
    (d, n)
}

/// Database records read as dossiers (a GU of a customer, then GNPs until GE; dossier.c says
/// where each expectation comes from): the program reads the same segments with every
/// read-ahead off, with the record prefetch off and with both on, and the server is asked far
/// less with them (spec/dli-programs.md 3.6).
#[test]
fn dossiers_read_the_same_with_the_record_prefetch_on_and_off_in_fewer_round_trips() {
    let load = counted("dossier.c", "dossier-load", vec![], &[], &["load"]);
    let none = counted("dossier.c", "dossier-none", vec![], &[("OLIVIADB_DLI_READ_AHEAD", "0")], &[]);
    // Pattern learning is off here: this test is about the record prefetch (patterns have their own).
    let walks = counted("dossier.c", "dossier-walks", vec![], &[("OLIVIADB_DLI_RECORD_PREFETCH", "0"), ("OLIVIADB_DLI_PATTERN", "0")], &[]);
    let on = counted("dossier.c", "dossier-on", vec![], &[("OLIVIADB_DLI_PATTERN", "0")], &[]);
    let (d_none, n_none) = digest_of(&none.text);
    assert_eq!(digest_of(&walks.text), (d_none.clone(), n_none), "record prefetch off");
    assert_eq!(digest_of(&on.text), (d_none, n_none), "record prefetch on");
    // 20 customers; each read is its GU, one GNP per dependent and the GNP that gives GE.
    let readers = 20;
    let calls = n_none + readers;
    let (r_none, r_walks, r_on) = (none.requests - load.requests, walks.requests - load.requests, on.requests - load.requests);
    // Without read-ahead every call is a request (and scheduling and ending the program).
    assert!(r_none >= calls && r_none <= calls + 4, "{r_none} requests for {calls} calls");
    assert_eq!(none.ahead, 0);
    // With walks only, the GNPs are read ahead in windows that grow; with the record
    // prefetch a dossier is one request once the library has seen the pattern and the
    // window covers the record (the records are of 2 to 118 segments).
    assert!(r_walks < r_none / 3, "walks only: {r_walks} of {r_none}");
    assert!(r_on <= readers + 14, "record prefetch: {r_on} requests for {readers} dossiers");
    assert!(r_on < r_walks, "{r_on} < {r_walks}");
    // The program reads every record to GE: nothing run ahead was left over.
    assert_eq!(on.unused, 0, "unused results of the record prefetch");
    assert!(on.ahead > n_none * 3 / 4, "results run ahead: {}", on.ahead);
    eprintln!("dossiers: {calls} calls; requests none {r_none}, walks {r_walks}, record prefetch {r_on}");
}

/// Call patterns (spec/dli-programs.md 3.6, "Patterns"): pattern.c reads a customer and its
/// accounts (GNPs of the ACCT type into an area of their own, until GE) 60 times, by GU and by
/// GN. It reads the same with learning on and off and with read-ahead off, and the server is
/// asked far less once the library has seen an occurrence twice.
#[test]
fn a_repeated_dossier_is_read_in_one_request_after_its_pattern_is_learned() {
    let load = counted("pattern.c", "pattern-load", vec![], &[], &["load"]).requests;
    for mode in ["gu", "gn"] {
        let none = counted("pattern.c", "pattern-none", vec![], &[("OLIVIADB_DLI_READ_AHEAD", "0")], &[mode, "60"]);
        let off = counted("pattern.c", "pattern-off", vec![], &[("OLIVIADB_DLI_PATTERN", "0")], &[mode, "60"]);
        let on = counted("pattern.c", "pattern-on", vec![], &[], &[mode, "60"]);
        let want = digest_of(&none.text);
        assert_eq!(digest_of(&off.text), want, "{mode}: learning off");
        assert_eq!(digest_of(&on.text), want, "{mode}: learning on");
        let (r_none, r_off, r_on) = (none.requests - load, off.requests - load, on.requests - load);
        eprintln!("pattern {mode}: requests call by call {r_none}, learning off {r_off}, on {r_on}; {:?}", on.patterns);
        assert_eq!(off.patterns.aheads, 0, "{mode}: the switch is off");
        assert!(on.patterns.learned >= 1 && on.patterns.aheads >= 1, "{mode}: {:?}", on.patterns);
        // A GU of a customer has a key the library cannot predict, so each of the 60 dossiers is
        // one request (the GU, with the accounts after it) once the pattern is learned, where
        // learning off takes two (the GU, then the window of GNPs); a GN walk repeats the same
        // calls, so one request holds many dossiers (at most 32 or four occurrences of calls: the window is capped, so the walk past the end the program stops at is short). The program's own requests (scheduling,
        // ending) are about 20.
        let bound = if mode == "gu" { 60 + 24 } else { 30 };
        assert!(r_on <= bound && r_on + 20 <= r_off, "{mode}: {r_on} requests with patterns, {r_off} without, {r_none} call by call");
        assert!(on.patterns.hits >= 1, "{mode}: {:?}", on.patterns);
        // A walk of 60 customers ends when the program stops: what a read-ahead ran past that is
        // about one result a customer at most, however far the walk would have gone.
        assert!(on.patterns.unused <= 60, "{mode}: {} results run ahead and not used: {:?}", on.patterns.unused, on.patterns);
    }
}

/// A program that stops reading the accounts the pattern says (pattern.c "shift") reads what
/// its own calls give: the pattern read-ahead is taken back at the first call that differs,
/// the results left are counted, and the pattern is learned again.
#[test]
fn a_program_that_leaves_its_pattern_still_reads_what_its_calls_give() {
    let load = counted("pattern.c", "pattern-load", vec![], &[], &["load"]).requests;
    let none = counted("pattern.c", "shift-none", vec![], &[("OLIVIADB_DLI_READ_AHEAD", "0")], &["shift", "100"]);
    let on = counted("pattern.c", "shift-on", vec![], &[], &["shift", "100"]);
    assert_eq!(digest_of(&on.text), digest_of(&none.text));
    assert!(on.patterns.misses >= 1, "{:?}", on.patterns);
    assert!(on.patterns.unused >= 1 && on.unused >= on.patterns.unused, "{:?} {}", on.patterns, on.unused);
    assert!(on.requests - load < none.requests - load, "requests {} against {}", on.requests - load, none.requests - load);
}

/// The C programs behave as they do with the defaults with pattern learning off.
#[test]
fn the_c_programs_check_the_same_with_pattern_learning_off() {
    for file in ["basic.c", "fixed.c", "read_ahead.c", "hold_walk.c"] {
        unchanged_env(file, "pattern-off", vec![], &[("OLIVIADB_DLI_PATTERN", "0")]);
    }
}

/// The C programs of the sweep behave as they do with the defaults when the record prefetch is
/// off, and when the library asks for 1, 2 or 5 calls at most ahead: every program checks its
/// own results against the data it loaded and the manuals' rules.
#[test]
fn the_c_programs_check_the_same_with_the_record_prefetch_off_and_small_windows() {
    for file in ["basic.c", "fixed.c", "read_ahead.c", "hold_walk.c"] {
        unchanged_env(file, "prefetch-off", vec![], &[("OLIVIADB_DLI_RECORD_PREFETCH", "0")]);
        for window in ["1", "2", "5"] {
            unchanged_env(file, "window", vec![], &[("OLIVIADB_DLI_READ_AHEAD", window)]);
        }
    }
}

/// The read-ahead window follows the program (sweep.c says where each expectation comes
/// from): a sweep of 3000 roots takes a few requests, walks of 10 calls ask for what they
/// use, with the library's own window and with a fixed one at the limit for comparison.
#[test]
fn the_read_ahead_window_grows_for_a_sweep_and_stays_small_for_short_walks() {
    let load = counted("sweep.c", "sweep-load", vec![], &[], &["load"]).requests;
    let sweep = counted("sweep.c", "sweep-sweep", vec![], &[], &["sweep"]);
    let r = sweep.requests - load;
    // 4, 8, ... 512 take 8 requests for 1020 calls; the 1024 after it two more, and the GB.
    assert!(r <= 8 + 3 + 3, "{r} requests for a sweep of 3000 roots");
    assert_eq!(sweep.unused, 0, "a sweep to GB leaves nothing over");
    let walks = 60;
    let none = counted("sweep.c", "sweep-none", vec![], &[("OLIVIADB_DLI_READ_AHEAD", "0")], &["short", "60"]);
    let short = counted("sweep.c", "sweep-short", vec![], &[("OLIVIADB_DLI_PATTERN", "0")], &["short", "60"]);
    let pat = counted("sweep.c", "sweep-short-pattern", vec![], &[], &["short", "60"]);
    // With a pattern each walk is one request (its first call carries the rest), and nothing is
    // run past the length the walks were seen to have: about one result a walk at most.
    assert!(pat.requests - load <= 63, "{} requests with patterns", pat.requests - load);
    assert!(pat.unused <= walks, "{} results run ahead and not used with patterns", pat.unused);
    eprintln!("short walks with pattern learning: {} requests, {} unused", pat.requests - load, pat.unused);
    assert_eq!(none.requests - load, 10 * walks, "call by call: one request each");
    let r = short.requests - load;
    // Each walk is a GU and one request for its 9 GNs once the window has learnt the length.
    assert!(r <= 2 * walks + 12, "{r} requests for {walks} walks of 10 calls");
    // 60 x 8 results is what a window that ends up at 16 would leave over; a window of 1024
    // leaves 1000 a walk.
    assert!(short.unused <= 8 * walks / 3, "{} results run ahead and not used", short.unused);
    eprintln!("sweep {} requests; short walks: call by call {}, adaptive {} with {} unused", sweep.requests - load, none.requests - load, r, short.unused);
}

/// `defer_repl`: a REPL after a hold call answers blank at once and goes with the next call
/// (defer.c says what is expected of the REPL and its status).
#[test]
fn deferred_repl_c_in_client_mode() {
    unchanged_env("defer.c", "defer", vec![], &[("OLIVIADB_DLI_DEFER_REPL", "1")]);
}

/// What client mode adds: oliviadb_connect, the library check, refused local functions,
/// OLIVIADB_LOST when the server goes away, oliviadb_outcome after it is back.
#[test]
fn client_mode() {
    let _turn = serial();
    let d = tmp("client");
    let exe = d.join("client");
    if !compile("client.c", &exe) {
        return;
    }
    let mut srv = Server::start(&d, &c_sources("client.c").into_iter().filter(|s| !s.contains("BYTES=16")).collect::<Vec<_>>()); // all but OTHER, the DBD the client must be refused
    // client.c's last part waits for a lock until the server's limit ends the wait.
    srv.lock_timeout = Some(std::time::Duration::from_secs(2));
    let mut child = Command::new(&exe)
        .arg(format!("unix:{}", srv.sock().display()))
        .arg(KEY)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let mut stdin = child.stdin.take().unwrap();
    let mut seen = String::new();
    let mut line = String::new();
    loop {
        line.clear();
        if out.read_line(&mut line).unwrap() == 0 {
            break;
        }
        seen.push_str(&line);
        match line.trim() {
            "STOP?" => {
                srv.stop();
                stdin.write_all(b"go\n").unwrap();
            }
            "STARTED?" => {
                srv.restart();
                stdin.write_all(b"go\n").unwrap();
            }
            _ => {}
        }
    }
    let st = child.wait().unwrap();
    let mut err = String::new();
    let _ = std::io::Read::read_to_string(&mut child.stderr.take().unwrap(), &mut err);
    assert!(st.success() && seen.contains("ok"), "{seen}\n{err}");
    srv.stop();
    let _ = std::fs::remove_dir_all(&d);
}

/// basic.c over TLS on TCP (`host:port`): the CA file and the server name; a CA that did not
/// sign the server's certificate fails the open.
#[test]
fn basic_c_over_tls() {
    let _turn = serial();
    let d = tmp("tls");
    let exe = d.join("prog");
    if !compile("basic.c", &exe) {
        return;
    }
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    let srv = Server::start_with(&d, &c_sources("basic.c"), Some((cert.cert.pem(), cert.signing_key.serialize_pem())));
    std::fs::write(d.join("ca.pem"), cert.cert.pem()).unwrap();
    let other = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    std::fs::write(d.join("wrong.pem"), other.cert.pem()).unwrap();
    let out = Command::new(&exe)
        .arg(d.join("unused"))
        .env("OLIVIADB_DLI_SERVER", srv.tcp.unwrap().to_string())
        .env("OLIVIADB_DLI_SERVER_NAME", "localhost")
        .env("OLIVIADB_DLI_CA_FILE", d.join("ca.pem"))
        .env("OLIVIADB_DLI_KEY", KEY)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success() && text.contains("ok"), "{text}\n{}", String::from_utf8_lossy(&out.stderr));
    // A CA that did not sign it: the open fails, naming TLS; nothing is opened locally.
    let probe = d.join("connect");
    assert!(compile("connect.c", &probe));
    let out = Command::new(&probe)
        .arg(d.join("unused"))
        .env("OLIVIADB_DLI_SERVER", srv.tcp.unwrap().to_string())
        .env("OLIVIADB_DLI_SERVER_NAME", "localhost")
        .env("OLIVIADB_DLI_CA_FILE", d.join("wrong.pem"))
        .env("OLIVIADB_DLI_KEY", KEY)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(!out.status.success() && text.starts_with("refused: ") && text.contains("TLS"), "{text}");
    assert!(!d.join("unused").exists());
    drop(srv);
    let _ = std::fs::remove_dir_all(&d);
}

/// A client killed in the middle of a unit of work (spec/dli-programs.md, section 5): its
/// connection ends, the server backs it out and releases its lock; a program waiting for the
/// record gets it, with its committed data.
#[test]
fn a_killed_client_is_backed_out() {
    let _turn = serial();
    let d = tmp("kill");
    let exe = d.join("hold");
    if !compile("hold.c", &exe) {
        return;
    }
    let srv = Server::start(&d, &c_sources("client.c")[..2]);
    let env = |c: &mut Command| {
        c.env("OLIVIADB_DLI_SERVER", format!("unix:{}", srv.sock().display())).env("OLIVIADB_DLI_KEY", KEY);
    };
    let waits = || srv.app.as_ref().unwrap().dli.as_ref().unwrap().engine().read_system(|s| s.locks().waits_seen());
    // K001 committed as AAAAAAAA.
    load_k001(&d, &srv);
    // A holder changes K001 and is killed before its commit point.
    let mut c = Command::new(&exe);
    env(&mut c);
    let mut holder = c.args(["hold", "K001", "ZZZZZZZZ"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let mut out = BufReader::new(holder.stdout.take().unwrap());
    let mut line = String::new();
    out.read_line(&mut line).unwrap();
    assert_eq!(line.trim(), "HELD", "{line}");
    // A reader waits for the record...
    let before = waits();
    let mut c = Command::new(&exe);
    env(&mut c);
    let reader = c.args(["read", "K001"]).stdout(Stdio::piped()).spawn().unwrap();
    let t0 = std::time::Instant::now();
    while waits() == before {
        assert!(t0.elapsed() < std::time::Duration::from_secs(30), "the reader did not wait");
        std::thread::yield_now();
    }
    // ... until the holder is killed: then it reads the committed data.
    holder.kill().unwrap();
    holder.wait().unwrap();
    // The reader's answer within 30 seconds (a reader never answered fails the test).
    let mut reader = reader;
    let t0 = std::time::Instant::now();
    while reader.try_wait().unwrap().is_none() {
        if t0.elapsed() > std::time::Duration::from_secs(30) {
            let _ = reader.kill();
            panic!("the reader was not answered after the holder was killed");
        }
        std::thread::yield_now();
    }
    let r = reader.wait_with_output().unwrap();
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stdout));
    assert_eq!(String::from_utf8_lossy(&r.stdout).trim(), "K001AAAAAAAA");
    drop(srv);
    let _ = std::fs::remove_dir_all(&d);
}

/// Insert K001 (data AAAAAAAA) into client.c's database through the server, and commit.
fn load_k001(d: &Path, srv: &Server) {
    let exe = d.join("load");
    std::fs::write(
        d.join("load.c"),
        "#include \"oliviadb_dli.h\"\n#include <stdio.h>\nint main(void) {\n\
         oliviadb_system *s = oliviadb_open(\"unused\", 1);\n\
         oliviadb_program *p = s ? oliviadb_schedule(s, \"CLIPSB\", OLIVIADB_RUNTIME_ASCII_BE) : 0;\n\
         if (!p) { printf(\"FAIL %s\\n\", oliviadb_last_error()); return 1; }\n\
         oliviadb_set_current(p);\n\
         char isrt[] = \"ISRT\", root[] = \"ROOT     \", io[] = \"K001AAAAAAAA\";\n\
         if (CBLTDLI(isrt, oliviadb_pcb_address(p, 1), io, root, NULL) != 0) { printf(\"FAIL ISRT\\n\"); return 1; }\n\
         return oliviadb_terminate(p) == 0 ? 0 : 1;\n}\n",
    )
    .unwrap();
    let crate_dir = Path::new(oliviadb_dli_ffi::SOURCE_DIR);
    let lib = lib_dir();
    let cc = std::env::var("CC").unwrap_or_else(|_| "cc".into());
    let st = Command::new(&cc)
        .arg(d.join("load.c"))
        .arg("-I")
        .arg(crate_dir.join("include"))
        .arg("-L")
        .arg(&lib)
        .arg("-loliviadb_dli")
        .arg(format!("-Wl,-rpath,{}", lib.display()))
        .arg("-o")
        .arg(&exe)
        .status()
        .unwrap();
    assert!(st.success());
    let out = Command::new(&exe).env("OLIVIADB_DLI_SERVER", format!("unix:{}", srv.sock().display())).env("OLIVIADB_DLI_KEY", KEY).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
}

/// What layout.c leaves in database LAYDB: the first two inserts record layout 1 in their
/// version headers (spec/schema.md 4.3: flags 1, then the number), the third none (flags 0,
/// the node type having no default); the registry holds the one layout, its source the
/// copybook ACCTREC, the text under its SHA-256 (4.2).
fn layout_c_store(sys: &mut oliviadb_dli::System) {
    let st = sys.store("LAYDB").unwrap();
    let mut it = sys.db_at(st.db_ix).iter(u64::MAX);
    it.seek(&st.prefix()).unwrap();
    let mut got = vec![];
    while it.valid() && it.key().starts_with(&st.prefix()) {
        got.push(it.value().to_vec());
        it.next().unwrap();
    }
    let want: Vec<Vec<u8>> = [(&[1u8, 1][..], "A00001100       "), (&[1, 1], "A00002200       "), (&[0], "A00003300       ")]
        .iter()
        .map(|(h, d)| [*h, d.as_bytes()].concat())
        .collect();
    assert_eq!(got, want);
    let copybook = "       01 ACCT-REC.\n          05 ACCTNO PIC X(6).\n          05 BAL    PIC X(10).\n";
    let all = sys.layouts(u64::MAX).unwrap();
    assert_eq!(all.len(), 1);
    let s = &all[0].1.sources[0];
    assert_eq!((s.kind.as_str(), s.name.as_str(), s.digest.clone()), ("copybook", "ACCTREC", Some(oliviadb_core::layout::text_digest(copybook))));
    assert_eq!(sys.layout_source_text(all[0].0, s.digest.as_deref().unwrap(), u64::MAX).unwrap().as_deref(), Some(copybook));
}

/// ABI 16, oliviadb_call_layout: layout.c in process and in client mode, with the same
/// outcome in the store (the server registers the layout and records it on the writes).
#[test]
fn call_layout_in_process_and_in_client_mode() {
    let _turn = serial();
    let d = tmp("calllayout");
    let exe = d.join("layout");
    if !compile("layout.c", &exe) {
        return;
    }
    let local = d.join("local");
    let out = Command::new(&exe).arg(&local).env_remove("OLIVIADB_DLI_SERVER").output().unwrap();
    assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let mut sys = oliviadb_dli::System::open(oliviadb_core::vfs::OsVfs::arc(), local.to_str().unwrap(), oliviadb_core::Options::default()).unwrap();
    sys.define_dbd(&c_sources("layout.c")[0]).unwrap();
    layout_c_store(&mut sys);
    drop(sys);
    let mut srv = Server::start(&d, &c_sources("layout.c"));
    let out = Command::new(&exe)
        .arg(d.join("unused"))
        .env("OLIVIADB_DLI_SERVER", format!("unix:{}", srv.sock().display()))
        .env("OLIVIADB_DLI_KEY", KEY)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    srv.app.as_ref().unwrap().dli.as_ref().unwrap().engine().with_system(layout_c_store);
    srv.stop();
    let _ = std::fs::remove_dir_all(&d);
}

/// A directory shared by several users holds more PSBs than one of them is granted: client mode loads it,
/// and scheduling a PSB the server does not give fails with one text (spec/dli-programs.md 2).
#[test]
fn a_shared_library_directory_loads_and_only_the_given_psbs_schedule() {
    use oliviadb_dli_ffi as ffi;
    use std::ffi::{CStr, CString};
    let _turn = serial();
    let d = tmp("granted");
    let dbd = "         DBD   NAME=ACCTDB,ACCESS=(HIDAM,VSAM)\n         SEGM  NAME=ACCT,PARENT=0,BYTES=16\n         FIELD NAME=(ACCTNO,SEQ,U),START=1,BYTES=6\n         DBDGEN\n         END\n";
    let psb = |n: &str| {
        format!(
            "         PCB   TYPE=DB,DBDNAME=ACCTDB,PROCOPT=G,KEYLEN=6\n         SENSEG NAME=ACCT,PARENT=0\n         PSBGEN LANG=COBOL,PSBNAME={n}\n         END\n"
        )
    };
    // The server holds and grants MINE only.
    let mut srv = Server::start(&d, &[dbd.to_string(), psb("MINE")]);
    let shared = d.join("shared");
    std::fs::create_dir_all(&shared).unwrap();
    std::fs::write(shared.join("acctdb.dbd"), dbd).unwrap();
    std::fs::write(shared.join("mine.psb"), psb("MINE")).unwrap();
    std::fs::write(shared.join("other.psb"), psb("OTHER")).unwrap();
    let c = |s: &str| CString::new(s).unwrap();
    let error = || unsafe { CStr::from_ptr(ffi::oliviadb_last_error()) }.to_string_lossy().into_owned();
    let address = c(&format!("unix:{}", srv.sock().display()));
    let options = c(&format!("{{\"key\": \"{KEY}\"}}"));
    let sys = unsafe { ffi::oliviadb_connect(address.as_ptr(), options.as_ptr()) };
    assert!(!sys.is_null(), "{}", error());
    let dir = c(&shared.display().to_string());
    assert_eq!(unsafe { ffi::oliviadb_load_library(sys, dir.as_ptr()) }, 0, "{}", error());
    let other = c("OTHER");
    assert!(unsafe { ffi::oliviadb_schedule(sys, other.as_ptr(), 1) }.is_null());
    assert!(error().ends_with("PSB OTHER is not on the server or not granted to this user"), "{}", error());
    let mine = c("MINE");
    let p = unsafe { ffi::oliviadb_schedule(sys, mine.as_ptr(), 1) };
    assert!(!p.is_null(), "{}", error());
    // A program that only reads and gives its call sites' layouts goes on: the server keeps none
    // and answers 0, also when the library has the number already (spec/dli-programs.md 3.5).
    let layout = r#"{"fields":[{"encoding":"char(819)","length":6,"name":"ACCTNO","number":1,"offset":0}],"length":16,"node_type":"ACCT","variants":[]}"#;
    for _ in 0..2 {
        assert_eq!(unsafe { ffi::oliviadb_call_layout(p, 1, layout.as_ptr().cast(), layout.len(), -1) }, 0, "{}", error());
    }
    assert_eq!(unsafe { ffi::oliviadb_terminate(p) }, 0);
    // A listed member that differs is still refused at load.
    std::fs::write(shared.join("mine.psb"), psb("MINE").replace("PROCOPT=G", "PROCOPT=A")).unwrap();
    assert_eq!(unsafe { ffi::oliviadb_load_library(sys, dir.as_ptr()) }, -1);
    assert!(error().contains("differs from the DL/I server's"), "{}", error());
    // One definition given alone: the same text as for scheduling.
    let source = psb("OTHER");
    let text = c(&source);
    assert_eq!(unsafe { ffi::oliviadb_define(sys, text.as_ptr(), source.len()) }, -1);
    assert!(error().ends_with("PSB OTHER is not on the server or not granted to this user"), "{}", error());
    unsafe { ffi::oliviadb_close(sys) };
    srv.stop();
    let _ = std::fs::remove_dir_all(&d);
}
