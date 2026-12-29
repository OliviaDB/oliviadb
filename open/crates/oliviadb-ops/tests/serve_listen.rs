// SPDX-License-Identifier: Apache-2.0
//! What `oliviadb serve` accepts over TCP (docs/operations.md, "The DL/I server"): where it
//! listens, how long a request line may be, how many connections are open and how long one
//! may stay silent. Expected values are those the documentation states.

use oliviadb_ops::client::Client;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const LIMIT: usize = 4 * 1024 * 1024;
const LEVELS: usize = 15;
const SEGMENT: usize = 32_000;

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "olv-listen-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A hierarchy of DL/I's 15 levels, each segment near 32 KiB, and a PSB over all of it.
fn lib(root: &Path) -> PathBuf {
    let l = root.join("lib");
    std::fs::create_dir_all(&l).unwrap();
    let mut dbd = String::from("         DBD   NAME=DEEPDB,ACCESS=(HIDAM,VSAM)\n");
    let mut psb = String::from("         PCB   TYPE=DB,DBDNAME=DEEPDB,PROCOPT=AP,KEYLEN=60\n");
    for n in 1..=LEVELS {
        let parent = if n == 1 { "0".to_string() } else { format!("S{:02}", n - 1) };
        dbd += &format!("         SEGM  NAME=S{n:02},PARENT={parent},BYTES={SEGMENT}\n");
        dbd += &format!("         FIELD NAME=(K{n:02},SEQ,U),BYTES=4,START=1\n");
        psb += &format!("         SENSEG NAME=S{n:02},PARENT={parent}\n");
    }
    psb += "         PSBGEN LANG=COBOL,PSBNAME=DEEPPSB,CMPAT=YES\n";
    std::fs::write(l.join("deepdb.dbd"), dbd).unwrap();
    std::fs::write(l.join("deeppsb.psb"), psb).unwrap();
    l
}

struct Proc(Child);

impl Drop for Proc {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn serve(root: &Path, extra: &[&str]) -> Proc {
    let lib = lib(root);
    let mut c = Command::new(env!("CARGO_BIN_EXE_oliviadb"));
    c.args(["serve", "--store", root.join("store").to_str().unwrap(), "--lib", lib.to_str().unwrap(), "--ascii"]);
    c.args(extra).stdout(Stdio::piped()).stderr(Stdio::piped());
    Proc(c.spawn().unwrap())
}

/// The port of the listening line.
fn port(p: &mut Proc) -> u16 {
    let mut line = String::new();
    BufReader::new(p.0.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let addr = line.split("listening on ").nth(1).expect(&line).split_whitespace().next().unwrap();
    addr.rsplit(':').next().unwrap().parse().unwrap()
}

/// The exit code and standard error of a server that must not start.
fn refused_start(listen: &str) -> (Option<i32>, String, bool) {
    let root = tmp("off");
    let mut p = serve(&root, &["--listen", listen]);
    let t = Instant::now();
    let code = loop {
        if let Some(s) = p.0.try_wait().unwrap() {
            break s.code();
        }
        assert!(t.elapsed() < Duration::from_secs(20), "--listen {listen}: the server started");
        std::thread::sleep(Duration::from_millis(20));
    };
    let mut err = String::new();
    p.0.stderr.take().unwrap().read_to_string(&mut err).unwrap();
    let opened = root.join("store").exists();
    let _ = std::fs::remove_dir_all(&root);
    (code, err, opened)
}

#[test]
fn an_address_off_loopback_is_refused_without_the_option() {
    for listen in ["0.0.0.0:0", "[::]:0"] {
        let (code, err, opened) = refused_start(listen);
        assert_eq!(code, Some(3), "{listen}: {err}");
        for part in ["--allow-remote-unauthenticated", "no authentication", "oliviadb-server", "dli.programs"] {
            assert!(err.contains(part), "{listen}: {part}: {err}");
        }
        assert!(!opened, "{listen}: the store was opened");
    }
}

#[test]
fn with_the_option_it_listens_and_warns_once() {
    let root = tmp("opt");
    let mut p = serve(&root, &["--listen", "0.0.0.0:0", "--allow-remote-unauthenticated"]);
    let port = port(&mut p);
    Client::connect(&format!("127.0.0.1:{port}")).unwrap();
    let _ = p.0.kill();
    let mut err = String::new();
    p.0.stderr.take().unwrap().read_to_string(&mut err).unwrap();
    assert_eq!(err.matches("WARNING").count(), 1, "{err}");
    assert!(err.contains("without authentication"), "{err}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn loopback_names_and_addresses_need_no_option() {
    for listen in ["127.0.0.1:0", "localhost:0"] {
        let root = tmp("loop");
        let mut p = serve(&root, &["--listen", listen]);
        port(&mut p);
        let _ = p.0.kill();
        let mut err = String::new();
        p.0.stderr.take().unwrap().read_to_string(&mut err).unwrap();
        assert!(!err.contains("WARNING"), "{listen}: {err}");
        let _ = std::fs::remove_dir_all(&root);
    }
}

/// What the server answers to `send`, up to the end of the connection.
fn answer(port: u16, send: &[u8]) -> String {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    // The server may close before everything is written.
    let _ = s.write_all(send);
    let mut out = String::new();
    s.read_to_string(&mut out).expect("the connection is closed");
    out
}

#[test]
fn a_request_line_over_the_limit_ends_its_connection_only() {
    let root = tmp("line");
    let mut p = serve(&root, &[]);
    let port = port(&mut p);
    let mut other = Client::connect(&format!("127.0.0.1:{port}")).unwrap();
    // The longest line that is read: LIMIT bytes, the newline included.
    let mut at = br#"{"op":"hello","session":""#.to_vec();
    at.resize(LIMIT - 3, b'x');
    at.extend_from_slice(b"\"}\n");
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.write_all(&at).unwrap();
    let mut line = String::new();
    BufReader::new(&s).read_line(&mut line).unwrap();
    assert!(line.contains(r#""ok":true"#), "{line}");
    let got = answer(port, &vec![b'x'; LIMIT + 1]);
    assert!(got.contains(r#""ok":false"#) && got.contains("longer than 4194304 bytes"), "{got}");
    other.admin("status", vec![]).unwrap();
    Client::connect(&format!("127.0.0.1:{port}")).unwrap();
    let _ = std::fs::remove_dir_all(&root);
}

/// docs/limits.md: the connection is closed and an answer says why (OliviaDB/oliviadb#1098).
#[test]
fn a_request_line_that_is_not_json_is_answered() {
    let root = tmp("notjson");
    let mut p = serve(&root, &[]);
    let port = port(&mut p);
    let got = answer(port, b"GET / HTTP/1.1\n");
    assert!(got.contains(r#""ok":false"#) && got.contains("not valid JSON"), "{got}");
    Client::connect(&format!("127.0.0.1:{port}")).unwrap();
    let _ = std::fs::remove_dir_all(&root);
}

/// The largest call DL/I's shape allows: a path insert and a path get over 15 levels.
#[test]
fn a_path_call_over_fifteen_levels_passes() {
    let root = tmp("path");
    let mut p = serve(&root, &[]);
    let mut c = Client::connect(&format!("127.0.0.1:{}", port(&mut p))).unwrap();
    c.schedule("DEEPPSB").unwrap();
    let mut io = vec![];
    for n in 1..=LEVELS {
        let mut seg = format!("K{n:03}").into_bytes();
        seg.resize(SEGMENT, b'a' + n as u8);
        io.extend(seg);
    }
    let isrt: Vec<Vec<u8>> = (1..=LEVELS).map(|n| format!("S{n:02}     {}", "*D ").into_bytes()).collect();
    let refs: Vec<&[u8]> = isrt.iter().map(|v| v.as_slice()).collect();
    assert_eq!(c.call("ISRT", 1, &io, &refs).unwrap().status, "  ");
    c.sync().unwrap();
    let gu: Vec<Vec<u8>> = (1..=LEVELS).map(|n| format!("S{n:02}     *D(K{n:02}     = K{n:03})").into_bytes()).collect();
    let refs: Vec<&[u8]> = gu.iter().map(|v| v.as_slice()).collect();
    let r = c.call("GU", 1, &vec![0; io.len()], &refs).unwrap();
    assert_eq!(r.status, "  ");
    assert_eq!(r.io, io);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn one_connection_more_than_the_limit_is_told_so() {
    let root = tmp("max");
    let mut p = serve(&root, &["--max-connections", "2"]);
    let port = port(&mut p);
    let addr = format!("127.0.0.1:{port}");
    let a = Client::connect(&addr).unwrap();
    let _b = Client::connect(&addr).unwrap();
    let got = answer(port, b"");
    assert!(got.contains(r#""ok":false"#) && got.contains("--max-connections") && got.contains(r#""retryable":true"#), "{got}");
    drop(a);
    let t = Instant::now();
    while Client::connect(&addr).is_err() {
        assert!(t.elapsed() < Duration::from_secs(20), "the place was not given back");
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// A connection that sends no complete request is closed after 60 s; one that has sent a
/// request may stay silent.
#[test]
fn a_connection_that_sends_nothing_is_closed_after_the_deadline() {
    let root = tmp("idle");
    let lib = lib(&root);
    let mut cfg = oliviadb_ops::server::Config::new(root.join("store"));
    cfg.libs = vec![lib];
    assert_eq!(cfg.first_request_timeout, Duration::from_secs(60));
    cfg.first_request_timeout = Duration::from_millis(500);
    let srv = oliviadb_ops::server::start(&cfg).unwrap();
    let port = srv.addr.port();
    let mut idle = Client::connect(&format!("127.0.0.1:{port}")).unwrap();
    for send in [&b""[..], &br#"{"op":"#[..]] {
        let t = Instant::now();
        assert_eq!(answer(port, send), "");
        assert!(t.elapsed() >= Duration::from_millis(400), "{:?}", t.elapsed());
    }
    idle.admin("status", vec![]).unwrap();
    let _ = std::fs::remove_dir_all(&root);
}

/// With `--local` and no `--listen` there is no TCP listener: the socket, whose peers are
/// checked, is the only way in.
#[cfg(unix)]
#[test]
fn local_without_listen_opens_no_tcp_port() {
    let root = tmp("lo");
    // A short path: a Unix socket's address has a length limit.
    let sock = std::env::temp_dir().join(format!("olv-lo-{}", std::process::id()));
    let mut p = serve(&root, &["--local", sock.to_str().unwrap()]);
    let mut line = String::new();
    BufReader::new(p.0.stdout.take().unwrap()).read_line(&mut line).unwrap();
    assert!(line.contains("local calls on") && line.contains("no TCP listener"), "{line}");
    assert!(!line.contains("127.0.0.1"), "{line}");
    let listening = Command::new("lsof").args(["-nP", "-a", "-iTCP", "-sTCP:LISTEN", "-p", &p.0.id().to_string()]).output();
    if let Ok(o) = listening {
        assert_eq!(String::from_utf8_lossy(&o.stdout), "");
    }
    drop(p);
    let mut p = serve(&tmp("lo2"), &["--local", sock.to_str().unwrap(), "--listen", "127.0.0.1:0"]);
    Client::connect(&format!("127.0.0.1:{}", port(&mut p))).unwrap();
    drop(p);
    let _ = std::fs::remove_file(&sock);
    let _ = std::fs::remove_dir_all(sock.with_extension("slots"));
    let _ = std::fs::remove_dir_all(&root);
}

/// A store directory that others can open is said at start and left as it is; what the server
/// makes in it is owner-only.
#[cfg(unix)]
#[test]
fn an_open_store_directory_is_warned_about() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    let root = tmp("open");
    std::fs::create_dir(root.join("store")).unwrap();
    std::fs::set_permissions(root.join("store"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut p = serve(&root, &[]);
    port(&mut p);
    let _ = p.0.kill();
    let mut err = String::new();
    p.0.stderr.take().unwrap().read_to_string(&mut err).unwrap();
    assert!(err.contains("WARNING") && err.contains("chmod 700"), "{err}");
    assert_eq!(mode(&root.join("store")), 0o755);
    for e in std::fs::read_dir(root.join("store")).unwrap() {
        let e = e.unwrap().path();
        assert_eq!(mode(&e) & 0o077, 0, "{}", e.display());
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// OliviaDB/oliviadb#1042: `oliviadb serve` warns at start when a store holds a
/// `unit-not-backed-out` (`xsk:`) marker, naming the unit id, databases and stores.
#[test]
fn serve_warns_at_start_on_unit_not_backed_out() {
    let root = tmp("stale-uow");
    let lib_dir = root.join("lib");
    std::fs::create_dir_all(&lib_dir).unwrap();
    let dbd = |name: &str| {
        format!("         DBD   NAME={name},ACCESS=(HIDAM,VSAM)\n         SEGM  NAME=ITEM,PARENT=0,BYTES=12\n         FIELD NAME=(ID,SEQ,U),BYTES=4,START=1\n")
    };
    std::fs::write(lib_dir.join("stockdb.dbd"), dbd("STOCKDB")).unwrap();
    std::fs::write(lib_dir.join("stock2db.dbd"), dbd("STOCK2DB")).unwrap();
    let (s0, s1) = (root.join("s0"), root.join("s1"));
    // Create the two stores, assign STOCKDB/STOCK2DB namespaces, and plant a stale xsk: marker.
    {
        let mut sys = oliviadb_dli::System::open(oliviadb_core::vfs::OsVfs::arc(), s0.to_str().unwrap(), oliviadb_core::Options::default()).unwrap();
        sys.define_dbd(&dbd("STOCKDB")).unwrap();
        sys.define_dbd(&dbd("STOCK2DB")).unwrap();
        sys.map_database("STOCK2DB", s1.to_str().unwrap()).unwrap();
        let ns0 = sys.store("STOCKDB").unwrap().ns;
        let _ = sys.store("STOCK2DB").unwrap();
        drop(sys);
        // Undo entry encoding (system.rs encode_undo): 1 entry with key [ns0, "I001"] and no prev value.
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
        db.commit(&[([0u8, 0u8].into_iter().chain(*b"xsk:000001a20000000100000002").collect(), Some(undo))]).unwrap();
    }
    let mut c = Command::new(env!("CARGO_BIN_EXE_oliviadb"));
    c.args([
        "serve",
        "--store",
        s0.to_str().unwrap(),
        "--map",
        &format!("STOCK2DB={}", s1.display()),
        "--lib",
        lib_dir.to_str().unwrap(),
        "--ascii",
        "--listen",
        "127.0.0.1:0",
    ])
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    let mut p = Proc(c.spawn().unwrap());
    port(&mut p);
    let _ = p.0.kill();
    let mut err = String::new();
    p.0.stderr.take().unwrap().read_to_string(&mut err).unwrap();
    assert!(
        err.contains("oliviadb serve: warning: unit-not-backed-out")
            && err.contains("000001a20000000100000002")
            && err.contains("STOCKDB")
            && err.contains("1 record")
            && err.contains("STOCK2DB"),
        "{err}"
    );
    let _ = std::fs::remove_dir_all(&root);
}
