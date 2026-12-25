// SPDX-License-Identifier: Apache-2.0
//! The local call path of the DL/I server (shared-memory call slots, docs/operations.md
//! "The local call path"), in both modes: calls and their statuses (the statuses of a
//! duplicate insert, II, and of a key that is not there, GE: Application Programming,
//! "DL/I status codes"), a lock wait that does not hold up other programs, a program that
//! dies (backed out, its lock released), the server that dies (seen at once, the unit of
//! work reported lost), and a slot a program corrupts (refused, the server goes on).
#![cfg(unix)] // the local call path is Unix only (src/lib.rs)

use oliviadb_dli::Runtime;
use oliviadb_ops::client::{Client, ClientError, LocalMode, Lost};
use oliviadb_ops::server;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const DBD: &str = "         DBD   NAME=SRVDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=ROOT,PARENT=0,BYTES=20
         FIELD NAME=(RK,SEQ,U),BYTES=6,START=1
         SEGM  NAME=KID,PARENT=ROOT,BYTES=10
         FIELD NAME=(KK,SEQ,U),BYTES=2,START=1
";
const PSB: &str = "         PCB   TYPE=DB,DBDNAME=SRVDB,PROCOPT=A,KEYLEN=8
         SENSEG NAME=ROOT,PARENT=0
         SENSEG NAME=KID,PARENT=ROOT
         PSBGEN LANG=COBOL,PSBNAME=SRVPSB,CMPAT=YES
";

/// A short directory: Unix socket paths are limited to about 100 bytes.
fn tmp(tag: &str) -> PathBuf {
    let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos() % 1_000_000_000;
    let d = std::env::temp_dir().join(format!("olv-{tag}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn lib(root: &Path) -> PathBuf {
    let l = root.join("lib");
    std::fs::create_dir_all(&l).unwrap();
    std::fs::write(l.join("srvdb.dbd"), DBD).unwrap();
    std::fs::write(l.join("srvpsb.psb"), PSB).unwrap();
    l
}

fn root_data(key: &str) -> Vec<u8> {
    let mut d = format!("{key:<6}").into_bytes();
    d.resize(20, b'.');
    d
}

fn ssa(key: &str) -> Vec<u8> {
    format!("ROOT    (RK      = {key:<6})").into_bytes()
}

fn isrt(c: &mut Client, key: &str) -> Result<String, ClientError> {
    c.call("ISRT", 1, &root_data(key), &[b"ROOT     "]).map(|r| r.status)
}

fn start(root: &Path) -> (server::Server, PathBuf) {
    let sock = root.join("s");
    let mut cfg = server::Config::new(root.join("store"));
    cfg.libs = vec![lib(root)];
    cfg.runtime = Runtime::ASCII_BE;
    cfg.local = Some(sock.clone());
    cfg.lock_wait = Duration::from_secs(20);
    (server::start(&cfg).unwrap(), sock)
}

#[test]
fn calls_through_the_slot_in_both_modes() {
    let root = tmp("calls");
    let (srv, sock) = start(&root);
    for (mode, key) in [(LocalMode::Poll, "P"), (LocalMode::Wake, "W")] {
        let mut c = Client::connect_local(&sock, mode).unwrap();
        assert_eq!(c.instance, srv.instance);
        assert_eq!(c.schedule("SRVPSB").unwrap(), vec!["SRVDB".to_string()]);
        let (k1, k2) = (format!("{key}1"), format!("{key}2"));
        assert_eq!(isrt(&mut c, &k1).unwrap(), "  ");
        assert_eq!(isrt(&mut c, &k2).unwrap(), "  ");
        assert_eq!(isrt(&mut c, &k1).unwrap(), "II", "a root with that key exists");
        let r = c.call("GU", 1, &[0u8; 20], &[&ssa(&k2)]).unwrap();
        assert_eq!(r.status, "  ");
        assert_eq!(r.io, root_data(&k2));
        // DB PCB mask (Application Programming, "Specifying the DB PCB mask"): level "01",
        // segment name, key feedback length 6, the key.
        assert_eq!(&r.mask[8..10], b"01");
        assert_eq!(&r.mask[20..28], b"ROOT    ");
        assert_eq!(u32::from_be_bytes(r.mask[28..32].try_into().unwrap()), 6);
        assert_eq!(&r.mask[36..42], format!("{k2:<6}").as_bytes());
        assert_eq!(c.call("GU", 1, &[0u8; 20], &[&ssa("NOSUCH")]).unwrap().status, "GE");
        assert_eq!(c.sync().unwrap(), 1);
        // Requests other than calls go through the slot as well.
        let st = c.admin("status", vec![]).unwrap();
        assert_eq!(st.get("instance").and_then(|v| v.as_str()), Some(srv.instance.as_str()));
        match c.call("GU", 9, &[0u8; 20], &[]) {
            Err(ClientError::Refused { error, retryable: false, .. }) => assert!(error.contains("no PCB 9"), "{error}"),
            x => panic!("{x:?}"),
        }
        c.term().unwrap();
    }
    // Both modes' roots are there, read over TCP.
    let mut t = Client::connect(&srv.addr.to_string()).unwrap();
    t.schedule("SRVPSB").unwrap();
    let mut seen = vec![];
    loop {
        let r = t.call("GN", 1, &[0u8; 20], &[b"ROOT     "]).unwrap();
        if r.status != "  " {
            assert_eq!(r.status, "GB");
            break;
        }
        seen.push(String::from_utf8_lossy(&r.io[..6]).trim_end().to_string());
    }
    assert_eq!(seen, ["P1", "P2", "W1", "W2"]);
}

#[test]
fn a_lock_wait_does_not_hold_up_other_programs() {
    let root = tmp("lock");
    let (_srv, sock) = start(&root);
    let mut a = Client::connect_local(&sock, LocalMode::Poll).unwrap();
    a.schedule("SRVPSB").unwrap();
    assert_eq!(isrt(&mut a, "L1").unwrap(), "  ");
    assert_eq!(isrt(&mut a, "L2").unwrap(), "  ");
    a.sync().unwrap();
    // A updates L1 and holds it until its sync point.
    assert_eq!(a.call("GHU", 1, &[0u8; 20], &[&ssa("L1")]).unwrap().status, "  ");
    let mut upd = root_data("L1");
    upd[10] = b'U';
    assert_eq!(a.call("REPL", 1, &upd, &[]).unwrap().status, "  ");
    // B wants L1 for update: it waits, in the poller's queue.
    let s2 = sock.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    let b = std::thread::spawn(move || {
        let mut b = Client::connect_local(&s2, LocalMode::Poll).unwrap();
        b.schedule("SRVPSB").unwrap();
        tx.send(()).unwrap();
        b.call("GHU", 1, &[0u8; 20], &[&ssa("L1")]).unwrap()
    });
    rx.recv().unwrap();
    // C, also polled, reads L2 meanwhile.
    let mut c = Client::connect_local(&sock, LocalMode::Poll).unwrap();
    c.schedule("SRVPSB").unwrap();
    for _ in 0..50 {
        assert_eq!(c.call("GU", 1, &[0u8; 20], &[&ssa("L2")]).unwrap().status, "  ");
    }
    assert!(!b.is_finished(), "B got L1 while A held it");
    a.sync().unwrap();
    let r = b.join().unwrap();
    assert_eq!(r.status, "  ");
    assert_eq!(r.io, upd, "B reads what A committed");
}

#[test]
fn a_program_that_dies_is_backed_out() {
    let root = tmp("die");
    let (_srv, sock) = start(&root);
    for mode in [LocalMode::Poll, LocalMode::Wake] {
        let key = if mode == LocalMode::Poll { "D1" } else { "D2" };
        let mut a = Client::connect_local(&sock, mode).unwrap();
        a.schedule("SRVPSB").unwrap();
        assert_eq!(isrt(&mut a, key).unwrap(), "  ");
        drop(a); // the program ends without a sync point
        let mut b = Client::connect_local(&sock, mode).unwrap();
        b.schedule("SRVPSB").unwrap();
        // The insert is gone once the server has seen the end (a read that finds A's lock
        // waits for the backout).
        assert_eq!(b.call("GU", 1, &[0u8; 20], &[&ssa(key)]).unwrap().status, "GE");
        assert_eq!(isrt(&mut b, key).unwrap(), "  ", "the key is free");
        b.sync().unwrap();
    }
    // The slot files of programs that ended are removed.
    let slots = PathBuf::from(format!("{}.slots", sock.display()));
    let t0 = Instant::now();
    while std::fs::read_dir(&slots).unwrap().count() > 0 {
        assert!(t0.elapsed() < Duration::from_secs(10), "slot files left behind");
        std::thread::yield_now();
    }
}

struct Proc(Child);

impl Drop for Proc {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn the_server_s_death_is_seen_at_once() {
    for mode in [LocalMode::Poll, LocalMode::Wake] {
        let root = tmp("kill");
        let sock = root.join("s");
        let mut child = Command::new(env!("CARGO_BIN_EXE_oliviadb"))
            .args(["serve", "--store", root.join("store").to_str().unwrap(), "--lib", lib(&root).to_str().unwrap(), "--ascii"])
            .args(["--listen", "127.0.0.1:0", "--local", sock.to_str().unwrap()])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
        assert!(line.contains("local calls on"), "{line}");
        let mut proc = Proc(child);
        let mut c = Client::connect_local(&sock, mode).unwrap();
        c.reconnect_timeout = Duration::from_millis(200);
        c.schedule("SRVPSB").unwrap();
        assert_eq!(isrt(&mut c, "K1").unwrap(), "  ");
        proc.0.kill().unwrap(); // SIGKILL
        proc.0.wait().unwrap();
        let t0 = Instant::now();
        match isrt(&mut c, "K2") {
            Err(ClientError::ServerLost { lost: Lost::UnitOfWork { updates: true }, .. }) => {}
            x => panic!("{mode:?}: {x:?}"),
        }
        assert!(t0.elapsed() < Duration::from_secs(5), "{mode:?}: the death took {:?} to see", t0.elapsed());
    }
}

#[test]
fn a_corrupted_slot_is_refused_and_the_server_goes_on() {
    use std::io::Write;
    let root = tmp("bad");
    let (_srv, sock) = start(&root);
    let mut s = std::os::unix::net::UnixStream::connect(&sock).unwrap();
    writeln!(s, r#"{{"mode":"wake","op":"attach","session":"x"}}"#).unwrap();
    let mut line = String::new();
    BufReader::new(&mut s).read_line(&mut line).unwrap();
    let path = line.split("\"slot\":\"").nth(1).unwrap().split('"').next().unwrap().to_string();
    let slot = oliviadb_shm::Slot::open(Path::new(&path)).unwrap();
    // A call request whose lengths do not add up.
    let mut req = vec![];
    oliviadb_shm::encode_call(&mut req, b"GU  ", 1, b"0123", &[]).unwrap();
    req.truncate(req.len() - 2);
    let seq = slot.put_request(&req).unwrap();
    s.write_all(&[1]).unwrap();
    let mut b = [0u8; 1];
    std::io::Read::read_exact(&mut s, &mut b).unwrap();
    assert!(slot.response_ready(seq));
    let mut resp = vec![];
    slot.take_response(&mut resp).unwrap();
    match oliviadb_shm::decode_response(&resp).unwrap() {
        oliviadb_shm::Response::Control(t) => {
            let t = String::from_utf8_lossy(t);
            assert!(t.contains("malformed") && t.contains("\"ok\":false"), "{t}");
        }
        x => panic!("{x:?}"),
    }
    // Others are served.
    let mut c = Client::connect_local(&sock, LocalMode::Wake).unwrap();
    c.schedule("SRVPSB").unwrap();
    assert_eq!(isrt(&mut c, "OK").unwrap(), "  ");
}

/// The socket, the slot directory and the slots are the server user's alone, whatever the
/// umask: under umask 000 a program of another user could otherwise attach and call, or
/// write into another program's slot.
#[test]
fn the_socket_and_slots_are_private_under_any_umask() {
    use std::os::unix::fs::PermissionsExt;
    // SAFETY: umask has no preconditions; this test binary's other tests do not depend on it.
    let old = unsafe { libc::umask(0) };
    let root = tmp("mode");
    let (_srv, sock) = start(&root);
    let mut c = Client::connect_local(&sock, LocalMode::Wake).unwrap();
    c.schedule("SRVPSB").unwrap();
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    let slots = PathBuf::from(format!("{}.slots", sock.display()));
    assert_eq!(mode(&sock), 0o600, "socket");
    assert_eq!(mode(&slots), 0o700, "slot directory");
    let files: Vec<PathBuf> = std::fs::read_dir(&slots).unwrap().map(|e| e.unwrap().path()).collect();
    assert!(!files.is_empty());
    for f in files {
        assert_eq!(mode(&f), 0o600, "{}", f.display());
    }
    // SAFETY: as above.
    unsafe { libc::umask(old) };
}

/// OliviaDB/oliviadb#960: SIGTERM and SIGINT end `oliviadb serve` in order: it records what its
/// store's logs hold and exits 0 (docs/upgrade-0.7.md).
#[test]
fn a_stop_signal_ends_serve_with_the_record_of_its_store() {
    use std::os::unix::process::CommandExt as _;
    for signal in [libc::SIGTERM, libc::SIGINT] {
        let root = tmp("stop");
        let sock = root.join("s");
        let mut serve = Command::new(env!("CARGO_BIN_EXE_oliviadb"));
        serve
            .args(["serve", "--store", root.join("store").to_str().unwrap(), "--lib", lib(&root).to_str().unwrap(), "--ascii"])
            .args(["--listen", "127.0.0.1:0", "--local", sock.to_str().unwrap()])
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        // A test run started in the background of a shell inherits SIGINT ignored: the server
        // would rightly keep ignoring it, and the wait below would never end.
        // SAFETY: signal() is async-signal-safe, so it may run between fork and exec.
        unsafe {
            serve.pre_exec(|| {
                libc::signal(libc::SIGINT, libc::SIG_DFL);
                Ok(())
            })
        };
        let mut proc = Proc(serve.spawn().unwrap());
        let mut line = String::new();
        BufReader::new(proc.0.stdout.take().unwrap()).read_line(&mut line).unwrap();
        let mut c = Client::connect_local(&sock, LocalMode::Wake).unwrap();
        c.schedule("SRVPSB").unwrap();
        assert_eq!(isrt(&mut c, "K1").unwrap(), "  ");
        c.sync().unwrap();
        // SAFETY: the process is ours and not yet waited for, so the id is still its own.
        unsafe { libc::kill(proc.0.id() as i32, signal) };
        let st = proc.0.wait().unwrap();
        assert_eq!(st.code(), Some(0), "signal {signal}: {st}");
        assert!(root.join("store/CLOSED").is_file(), "signal {signal}: no record of the close");
        let _ = std::fs::remove_dir_all(&root);
    }
}
