// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! DL/I programs through the server (spec/dli-programs.md): the frames 0x30 to 0x38 on the
//! native protocol, over TCP and on the Unix socket, driven by a client written here from the
//! spec. Each outcome comes from the spec's rules and the DBD below, never from an earlier
//! answer of the server:
//!
//! * calls behave as in process: statuses, the PCB mask (level, segment name, key feedback),
//!   the I/O area; a principal schedules only the PSBs of its grant;
//! * the library's members come with the source hashes their definitions have;
//! * a commit point's sequence number answers DLI_OUTCOME on a new connection of the session;
//! * a program waits for a record another program changed until that one's commit point
//!   (program isolation, IMS 15 Database Administration, SC27-6784-00, chapter 15, PDF
//!   p.191); the requester of a deadlock without INIT STATUS GROUPB ends with U0777;
//! * a connection that ends backs its program out and releases its locks, also while one of
//!   its calls waits;
//! * the read-only view sees a unit of work only once it committed.

use oliviadb_core::Options;
use oliviadb_core::vfs::OsVfs;
use oliviadb_dli::System;
use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::{ApiKey, AuthConfig, Caller, sha256};
use oliviadb_server::dli::{Dli, DliConfig};
use oliviadb_server::dli_programs::{ProgramsConfig, op as dop};
use oliviadb_server::wire::{self, op};
use oliviadb_server::{App, MemoryOnly};
use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

const DBD: &str = "         DBD   NAME=ACCTDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=ACCT,PARENT=0,BYTES=16
         FIELD NAME=(ACCTNO,SEQ,U),BYTES=6,START=1,TYPE=C
         FIELD NAME=BAL,BYTES=10,START=7,TYPE=C
         DBDGEN
         FINISH
         END
";
const PSB: &str = "         PCB   TYPE=DB,DBDNAME=ACCTDB,PROCOPT=A,KEYLEN=6
         SENSEG NAME=ACCT,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=ACCTPSB
         END
";
const OTHER: &str = "         PCB   TYPE=DB,DBDNAME=ACCTDB,PROCOPT=G,KEYLEN=6
         SENSEG NAME=ACCT,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=READPSB
         END
";
const VIEW: &str = "         PCB   TYPE=DB,DBDNAME=ACCTDB,PROCOPT=G,KEYLEN=6
         SENSEG NAME=ACCT,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=ALLVIEW
         ROWS  DBDNAME=ACCTDB,ALL=YES
         END
";

fn tmp(tag: &str) -> PathBuf {
    // Short: a Unix socket path is limited to about 100 bytes.
    let d = std::env::temp_dir().join(format!("olv-dp-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("library")).unwrap();
    std::fs::write(d.join("library/acctdb.dbd"), DBD).unwrap();
    std::fs::write(d.join("library/acctpsb.psb"), PSB).unwrap();
    std::fs::write(d.join("library/readpsb.psb"), OTHER).unwrap();
    std::fs::write(d.join("view.psb"), VIEW).unwrap();
    d
}

fn identity(p: &str) -> Identity {
    Identity { tenant: "t".into(), principal: p.into(), teams: vec![], profiles: vec![Profile::Read] }
}

/// The server on `d`: principal `batch` may schedule ACCTPSB, `viewer` reads the view.
fn app(d: &Path, lock_timeout: Option<Duration>) -> Arc<App> {
    let mut grants = HashMap::new();
    grants.insert("batch".to_string(), vec!["ACCTPSB".to_string()]);
    let cfg = DliConfig {
        store: d.join("system"),
        store_name: "dli/system".into(),
        library: d.join("library"),
        databases: vec![],
        runtime: oliviadb_dli::Runtime::ASCII_BE,
        views: vec![("viewer".into(), d.join("view.psb"))],
        randomizers: vec![],
        programs: Some(ProgramsConfig { unix: None, lock_timeout, grants }),
    };
    let dli = Dli::open(&cfg).unwrap();
    let mem = Arc::new(Memory::open(Config::new(d.join("mem"), oliviadb_testkit::key("master-4"))).unwrap());
    let key = |k: &[u8], p: &str| ApiKey { id: None, expires_ms: None, sha256: sha256(k), identity: identity(p), attrs: HashMap::new() };
    let keys = vec![key(b"k-batch", "batch"), key(b"k-viewer", "viewer")];
    let mut a = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: keys }, Arc::new(MemoryOnly));
    a.dli = Some(Arc::new(dli));
    Arc::new(a)
}

/// Serve the native protocol on TCP (and on a Unix socket) from a runtime of its own.
fn serve(app: Arc<App>, unix: Option<PathBuf>) -> std::net::SocketAddr {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let l = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let a = l.local_addr().unwrap();
    let u = unix.map(|p| rt.block_on(async { tokio::net::UnixListener::bind(p) }).unwrap());
    std::thread::spawn(move || {
        rt.block_on(async move {
            if let Some(u) = u {
                tokio::spawn(wire::serve_unix(app.clone(), u, wire::Limits::default()));
            }
            let _ = wire::serve(app, l, None, wire::Limits::default(), false).await;
        })
    });
    a
}

trait Io: Read + Write + Send {}
impl<T: Read + Write + Send> Io for T {}

/// A client of the native protocol's DL/I frames, written from spec/dli-programs.md 3.
struct Client {
    s: Box<dyn Io>,
    buf: Vec<u8>,
    stream: u32,
    /// The Unix socket, for its timeouts.
    unix: Option<std::os::unix::net::UnixStream>,
}

/// A DLI_RESULT.
#[derive(Debug)]
struct Res {
    rc: i32,
    abend: String,
    mask: Vec<u8>,
    areas: Vec<(u64, Vec<u8>)>,
}

impl Client {
    fn tcp(a: std::net::SocketAddr, key: &str, session: &str) -> Client {
        let s = std::net::TcpStream::connect(a).unwrap();
        Client::start(Box::new(s), key, session)
    }

    fn unix(p: &Path, key: &str, session: &str) -> Client {
        let u = std::os::unix::net::UnixStream::connect(p).unwrap();
        let mut c = Client::start(Box::new(u.try_clone().unwrap()), key, session);
        c.unix = Some(u);
        c
    }

    fn start(s: Box<dyn Io>, key: &str, session: &str) -> Client {
        let mut c = Client { s, buf: vec![], stream: 1, unix: None };
        let mut b = 1u16.to_be_bytes().to_vec();
        b.extend_from_slice(&1u16.to_be_bytes());
        let mut o = BTreeMap::new();
        o.insert("dli_session".to_string(), session.to_string());
        wire::put_map(&mut b, &o);
        assert_eq!(c.ask(op::HELLO, &b).0, op::READY);
        let mut b = vec![];
        wire::put_lp(&mut b, b"token");
        wire::put_lp(&mut b, key.as_bytes());
        assert_eq!(c.ask(op::AUTH, &b).0, op::AUTH_OK);
        c
    }

    fn ask(&mut self, o: u8, body: &[u8]) -> (u8, Vec<u8>) {
        self.stream += 2;
        self.s.write_all(&wire::frame(o, self.stream, body)).unwrap();
        loop {
            if let Some((f, n)) = wire::parse(&self.buf, 1 << 24).unwrap() {
                self.buf.drain(..n);
                return (f.op, f.body);
            }
            let mut c = [0u8; 8192];
            let n = self.s.read(&mut c).unwrap();
            assert!(n > 0, "the server closed the connection");
            self.buf.extend_from_slice(&c[..n]);
        }
    }

    /// An ERROR's status.
    fn refused(&mut self, o: u8, body: &[u8]) -> u16 {
        let (got, b) = self.ask(o, body);
        assert_eq!(got, op::ERROR, "{}", String::from_utf8_lossy(&b));
        u16::from_be_bytes([b[0], b[1]])
    }

    /// Schedule `psb` (ASCII, big-endian binary): the program number and its masks.
    fn schedule(&mut self, psb: &str) -> (u32, Vec<Vec<u8>>) {
        let (o, b) = self.ask(dop::DLI_SCHEDULE, &schedule_body("dli/system", psb));
        assert_eq!(o, dop::DLI_SCHEDULED, "{}", String::from_utf8_lossy(&b));
        let mut r = wire::Rd::new(&b);
        let n = r.u32().unwrap();
        let k = r.varint().unwrap();
        let masks = (0..k).map(|_| (r.u8().unwrap(), r.lp().unwrap().to_vec()).1).collect();
        (n, masks)
    }

    fn call(&mut self, prog: u32, pcb: u16, func: &[u8; 4], seq: u64, mask: &[u8], areas: &[&[u8]]) -> Res {
        let mut b = prog.to_be_bytes().to_vec();
        b.extend_from_slice(&pcb.to_be_bytes());
        b.extend_from_slice(func);
        b.extend_from_slice(&seq.to_be_bytes());
        wire::put_lp(&mut b, mask);
        wire::put_varint(&mut b, areas.len() as u64);
        for a in areas {
            wire::put_lp(&mut b, a);
        }
        let (o, body) = self.ask(dop::DLI_CALL, &b);
        assert_eq!(o, dop::DLI_RESULT, "{}", String::from_utf8_lossy(&body));
        let mut r = wire::Rd::new(&body);
        let rc = r.u32().unwrap() as i32;
        let abend = String::from_utf8(r.lp().unwrap().to_vec()).unwrap();
        let _used = r.varint().unwrap();
        let mask = r.lp().unwrap().to_vec();
        let n = r.varint().unwrap();
        let areas = (0..n).map(|_| (r.varint().unwrap(), r.lp().unwrap().to_vec())).collect();
        Res { rc, abend, mask, areas }
    }

    fn end(&mut self, prog: u32, how: u8, seq: u64) -> u8 {
        let mut b = prog.to_be_bytes().to_vec();
        b.push(how);
        b.extend_from_slice(&seq.to_be_bytes());
        let (o, body) = self.ask(dop::DLI_END, &b);
        assert_eq!(o, dop::DLI_DONE, "{}", String::from_utf8_lossy(&body));
        body[0]
    }

    fn layout_body(prog: u32, pcb: u16, variant: i32, json: &str) -> Vec<u8> {
        let mut b = prog.to_be_bytes().to_vec();
        b.extend_from_slice(&pcb.to_be_bytes());
        b.extend_from_slice(&variant.to_be_bytes());
        wire::put_lp(&mut b, json.as_bytes());
        b
    }

    fn layout(&mut self, prog: u32, pcb: u16, variant: i32, json: &str) -> u32 {
        let (o, body) = self.ask(dop::DLI_LAYOUT, &Client::layout_body(prog, pcb, variant, json));
        assert_eq!(o, dop::DLI_LAYOUT_NUMBER, "{}", String::from_utf8_lossy(&body));
        u32::from_be_bytes(body[..4].try_into().unwrap())
    }

    fn outcome(&mut self, seq: u64) -> u8 {
        let (o, body) = self.ask(dop::DLI_OUTCOME, &seq.to_be_bytes());
        assert_eq!(o, dop::DLI_DONE, "{}", String::from_utf8_lossy(&body));
        body[0]
    }
}

fn schedule_body(store: &str, psb: &str) -> Vec<u8> {
    let mut b = vec![];
    wire::put_lp(&mut b, store.as_bytes());
    wire::put_lp(&mut b, psb.as_bytes());
    b.push(1);
    wire::put_map(&mut b, &BTreeMap::new());
    b
}

fn rc(s: &[u8; 2]) -> i32 {
    ((s[0] as i32) << 8) | s[1] as i32
}

fn q(k: &str) -> Vec<u8> {
    format!("ACCT    (ACCTNO  = {k})").into_bytes()
}

/// Insert accounts and commit, through the server.
fn load(c: &mut Client, accts: &[(&str, &str)]) {
    let (p, masks) = c.schedule("ACCTPSB");
    for (k, v) in accts {
        let io = format!("{k}{v:<10}");
        assert_eq!(c.call(p, 1, b"ISRT", 0, &masks[1], &[io.as_bytes(), b"ACCT     "]).rc, 0);
    }
    assert_eq!(c.end(p, 0, 0), 0);
}

/// Hold-read and replace account `k` with `v` (no commit): the program holds the record.
fn update(c: &mut Client, p: u32, mask: &[u8], k: &str, v: &str) {
    let r = c.call(p, 1, b"GHU ", 0, mask, &[&[0u8; 16], &q(k)]);
    assert_eq!(r.rc, 0, "{r:?}");
    let io = format!("{k}{v:<10}");
    assert_eq!(c.call(p, 1, b"REPL", 0, mask, &[io.as_bytes()]).rc, 0);
}

fn read(c: &mut Client, p: u32, mask: &[u8], k: &str) -> (i32, String) {
    let r = c.call(p, 1, b"GU  ", 0, mask, &[&[0u8; 16], &q(k)]);
    (r.rc, r.areas.first().map(|(_, a)| String::from_utf8_lossy(&a[6..]).trim_end().to_string()).unwrap_or_default())
}

fn waits(app: &App) -> u64 {
    app.dli.as_ref().unwrap().engine().read_system(|s| s.locks.waits_seen)
}

fn until_waits(app: &App, n: u64) {
    let t0 = Instant::now();
    while waits(app) < n {
        assert!(t0.elapsed() < Duration::from_secs(30), "no call waited");
        std::thread::yield_now();
    }
}

/// The answer of a thread, within 30 seconds.
fn answer<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> std::sync::mpsc::Receiver<T> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx
}

fn within<T>(rx: &std::sync::mpsc::Receiver<T>) -> T {
    rx.recv_timeout(Duration::from_secs(30)).expect("the call was not answered")
}

#[test]
fn programs_run_through_the_server() {
    let d = tmp("run");
    let app = app(&d, None);
    let a = serve(app.clone(), None);
    let mut c = Client::tcp(a, "k-batch", "S-RUN");
    // The library: every member with the source hash its definition has.
    let mut b = vec![];
    wire::put_lp(&mut b, b"dli/system");
    let (o, body) = c.ask(dop::DLI_LIBRARY, &b);
    assert_eq!(o, dop::DLI_MEMBERS);
    let mut r = wire::Rd::new(&body);
    let mut got = BTreeMap::new();
    for _ in 0..r.varint().unwrap() {
        let kind = r.u8().unwrap();
        let name = r.str().unwrap().to_string();
        let hash = u64::from_be_bytes(r.take(8).unwrap().try_into().unwrap());
        let src = String::from_utf8(r.lp().unwrap().to_vec()).unwrap();
        got.insert(name, (kind, hash, src));
    }
    let dbd = oliviadb_dli::dbd::Dbd::parse(DBD).unwrap();
    let psb = oliviadb_dli::psb::Psb::parse(PSB).unwrap();
    assert_eq!(got["ACCTDB"], (0, dbd.source_hash, DBD.to_string()));
    assert_eq!(got["ACCTPSB"], (1, psb.source_hash, PSB.to_string()));
    load(&mut c, &[("A00001", "100"), ("A00002", "200")]);
    let (p, masks) = c.schedule("ACCTPSB");
    // The masks as the program starts: the DB PCB's names its DBD.
    assert_eq!(&masks[1][..8], b"ACCTDB  ");
    let r = c.call(p, 1, b"GU  ", 0, &masks[1], &[&[0u8; 16], &q("A00002")]);
    assert_eq!(r.rc, 0);
    assert_eq!(r.areas, vec![(0, b"A00002200       ".to_vec())]);
    // The mask: level 01, segment name ACCT, key feedback A00002.
    assert_eq!((&r.mask[8..10], &r.mask[20..28], &r.mask[36..42]), (&b"01"[..], &b"ACCT    "[..], &b"A00002"[..]));
    // Not found: GE in the return value and in the mask.
    let r = c.call(p, 1, b"GU  ", 0, &masks[1], &[&[0u8; 16], &q("A00009")]);
    assert_eq!((r.rc, &r.mask[10..12]), (rc(b"GE"), &b"GE"[..]));
    // A commit point with sequence number 4 (a basic CHKP on the I/O PCB).
    update(&mut c, p, &masks[1], "A00001", "150");
    let r = c.call(p, 0, b"CHKP", 4, &masks[0], &[b"CHKP0001"]);
    assert_eq!(r.rc, 0, "{r:?}");
    drop(c);
    // A new connection of the same session asks for the outcome: 4 committed, 5 did not.
    let mut c = Client::tcp(a, "k-batch", "S-RUN");
    assert_eq!((c.outcome(4), c.outcome(5)), (1, 0));
    let (p, masks) = c.schedule("ACCTPSB");
    assert_eq!(read(&mut c, p, &masks[1], "A00001"), (0, "150".into()));
    // A sync point that goes on (how 2), then a backout that goes on (how 3).
    update(&mut c, p, &masks[1], "A00002", "222");
    assert_eq!(c.end(p, 2, 6), 0);
    update(&mut c, p, &masks[1], "A00002", "999");
    assert_eq!(c.end(p, 3, 0), 0);
    assert_eq!(read(&mut c, p, &masks[1], "A00002"), (0, "222".into()));
    assert_eq!(c.outcome(6), 1);
    assert_eq!(c.end(p, 0, 0), 0);
    // The program is gone after its end.
    assert_eq!(c.refused(dop::DLI_END, &[0, 0, 0, p as u8, 0, 0, 0, 0, 0, 0, 0, 0, 0]), 404);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn grants_stores_and_programs_are_checked() {
    let d = tmp("grant");
    let app = app(&d, None);
    let a = serve(app, None);
    let mut c = Client::tcp(a, "k-batch", "S-G");
    // READPSB is not in the grant of `batch`; `viewer` has no grant.
    assert_eq!(c.refused(dop::DLI_SCHEDULE, &schedule_body("", "READPSB")), 403);
    let mut v = Client::tcp(a, "k-viewer", "S-V");
    assert_eq!(v.refused(dop::DLI_SCHEDULE, &schedule_body("", "ACCTPSB")), 403);
    // A store the server does not serve.
    assert_eq!(c.refused(dop::DLI_SCHEDULE, &schedule_body("other", "ACCTPSB")), 404);
    // Another connection's program (or none) cannot be called.
    let (p, _) = c.schedule("ACCTPSB");
    let mut b = p.to_be_bytes().to_vec();
    b.extend_from_slice(&1u16.to_be_bytes());
    b.extend_from_slice(b"GU  ");
    b.extend_from_slice(&0u64.to_be_bytes());
    wire::put_lp(&mut b, &[0; 42]);
    wire::put_varint(&mut b, 0);
    assert_eq!(v.refused(dop::DLI_CALL, &b), 404);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn programs_on_two_connections_wait_and_deadlock() {
    let d = tmp("lock");
    let app = app(&d, None);
    let a = serve(app.clone(), None);
    let mut c1 = Client::tcp(a, "k-batch", "S1");
    load(&mut c1, &[("A00001", "100"), ("A00002", "200")]);
    let (p1, m1) = c1.schedule("ACCTPSB");
    update(&mut c1, p1, &m1[1], "A00001", "111");
    // Another program reads the same record: it waits until the commit point.
    let t = answer(move || {
        let mut c2 = Client::tcp(a, "k-batch", "S2");
        let (p2, m2) = c2.schedule("ACCTPSB");
        let r = read(&mut c2, p2, &m2[1], "A00001");
        // It now holds A00002 and asks for A00001 again below.
        update(&mut c2, p2, &m2[1], "A00002", "222");
        (r, c2, p2, m2)
    });
    until_waits(&app, 1);
    assert!(t.try_recv().is_err(), "the reader did not wait");
    assert_eq!(c1.end(p1, 2, 0), 0);
    let (r, mut c2, p2, m2) = within(&t);
    assert_eq!(r, (0, "111".into()));
    // A deadlock: program 1 holds A00001 and waits for A00002, program 2 asks for A00001.
    update(&mut c1, p1, &m1[1], "A00001", "112");
    let before = waits(&app);
    let t = answer(move || {
        let r = c1.call(p1, 1, b"GHU ", 0, &m1[1], &[&[0u8; 16], &q("A00002")]);
        (r.rc, c1, p1)
    });
    until_waits(&app, before + 1);
    let r = c2.call(p2, 1, b"GHU ", 0, &m2[1], &[&[0u8; 16], &q("A00001")]);
    // The requester, without INIT STATUS GROUPB, ends abnormally (U0777), backed out.
    assert_eq!((r.rc, r.abend.as_str()), (-2, "U0777"));
    let (rc1, mut c1, p1) = within(&t);
    assert_eq!(rc1, 0);
    assert_eq!(c1.end(p1, 0, 0), 0);
    let (p, m) = c1.schedule("ACCTPSB");
    assert_eq!((read(&mut c1, p, &m[1], "A00001"), read(&mut c1, p, &m[1], "A00002")), ((0, "112".into()), (0, "200".into())));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_connection_that_ends_is_backed_out() {
    let d = tmp("gone");
    let app = app(&d, None);
    let a = serve(app.clone(), None);
    let mut c1 = Client::tcp(a, "k-batch", "S1");
    load(&mut c1, &[("A00001", "100"), ("A00002", "200"), ("A00003", "300")]);
    let (p1, m1) = c1.schedule("ACCTPSB");
    update(&mut c1, p1, &m1[1], "A00001", "111");
    // Program 2 holds A00002 and waits for A00001.
    let mut c2 = Client::tcp(a, "k-batch", "S2");
    let (p2, m2) = c2.schedule("ACCTPSB");
    update(&mut c2, p2, &m2[1], "A00002", "222");
    let m2c = m2.clone();
    let t = answer(move || {
        let r = c2.call(p2, 1, b"GU  ", 0, &m2c[1], &[&[0u8; 16], &q("A00001")]);
        (r, c2)
    });
    until_waits(&app, 1);
    // Program 1's connection ends: backed out, its lock released, program 2's call answered
    // with the committed record.
    drop(c1);
    let (r, mut c2) = within(&t);
    assert_eq!((r.rc, &r.areas[0].1[6..9]), (0, &b"100"[..]));
    // Program 2's connection ends while one of its calls waits: a third program holds
    // A00003, program 2 waits for it, its connection goes; its A00002 change is backed out.
    // (Program 2's position on A00001 keeps a share lock there: the third program takes
    // another record.)
    let mut c3 = Client::tcp(a, "k-batch", "S3");
    let (p3, m3) = c3.schedule("ACCTPSB");
    update(&mut c3, p3, &m3[1], "A00003", "333");
    let before = waits(&app);
    let s = c2.s.as_mut();
    let mut b = p2.to_be_bytes().to_vec();
    b.extend_from_slice(&1u16.to_be_bytes());
    b.extend_from_slice(b"GHU ");
    b.extend_from_slice(&0u64.to_be_bytes());
    wire::put_lp(&mut b, &m2[1]);
    wire::put_varint(&mut b, 2);
    wire::put_lp(&mut b, &[0u8; 16]);
    wire::put_lp(&mut b, &q("A00003"));
    s.write_all(&wire::frame(dop::DLI_CALL, 99, &b)).unwrap();
    until_waits(&app, before + 1);
    drop(c2);
    // A00002 is free again (program 3 gets it) and holds its committed value.
    let t = answer(move || {
        let r = read(&mut c3, p3, &m3[1], "A00002");
        assert_eq!(c3.end(p3, 0, 0), 0);
        r
    });
    assert_eq!(within(&t), (0, "200".into()));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn the_view_sees_committed_units_of_work_only() {
    let d = tmp("view");
    let app = app(&d, None);
    let a = serve(app.clone(), None);
    let mut c = Client::tcp(a, "k-batch", "S1");
    load(&mut c, &[("A00001", "100")]);
    let viewer = Caller { identity: identity("viewer"), user: None, attrs: HashMap::new(), method: "api-key", key_id: None };
    let bal = || -> String {
        let r = oliviadb_server::dli::handle(&app, &viewer, "GET", "/v1/dli/ACCTDB/ACCT/A00001", &BTreeMap::new()).unwrap();
        let (status, v) = r.unwrap();
        assert_eq!(status, 200);
        v["fields"]["BAL"].as_str().unwrap().to_string()
    };
    let (p, m) = c.schedule("ACCTPSB");
    update(&mut c, p, &m[1], "A00001", "555");
    assert_eq!(bal(), "100");
    assert_eq!(c.end(p, 0, 0), 0);
    assert_eq!(bal(), "555");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn programs_on_the_unix_socket() {
    let d = tmp("unix");
    let app = app(&d, None);
    let sock = d.join("s");
    serve(app, Some(sock.clone()));
    let mut c = Client::unix(&sock, "k-batch", "S-U");
    load(&mut c, &[("A00001", "100")]);
    let (p, m) = c.schedule("ACCTPSB");
    assert_eq!(read(&mut c, p, &m[1], "A00001"), (0, "100".into()));
    assert_eq!(c.end(p, 0, 0), 0);
    let _ = std::fs::remove_dir_all(&d);
}

/// The store is opened by the server alone: a DL/I program in process cannot open it.
#[test]
fn the_server_holds_the_store() {
    let d = tmp("hold");
    let _app = app(&d, None);
    let e = System::open(OsVfs::arc(), d.join("system").to_str().unwrap(), Options::default()).err().expect("held");
    assert!(e.to_string().contains("held") || e.to_string().contains("in use") || e.to_string().contains("lock"), "{e}");
    let _ = std::fs::remove_dir_all(&d);
}

/// The server process, from its binary, on store `d` with programs on the Unix socket
/// `d/s`; `abort` the test hook OLIVIADB_SERVE_ABORT.
struct Proc(std::process::Child);

impl Drop for Proc {
    /// A test that fails leaves no server behind.
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn server_process(d: &Path, abort: Option<&str>) -> Proc {
    let key = sha256(b"k-batch").iter().map(|b| format!("{b:02x}")).collect::<String>();
    let cfg = format!(
        r#"{{"listen": "127.0.0.1:0", "dir": "data",
 "api_keys": [{{"sha256": "{key}", "tenant": "t", "principal": "batch", "profiles": ["read"]}}],
 "dli": {{"store": "dli/system", "library": "library", "runtime": "ascii-be",
          "programs": {{"unix": "s", "grants": {{"batch": ["ACCTPSB"]}}}}}}}}"#
    );
    std::fs::write(d.join("config.json"), cfg).unwrap();
    let _ = std::fs::remove_file(d.join("s"));
    let mut c = std::process::Command::new(env!("CARGO_BIN_EXE_oliviadb-server"));
    c.arg("--config").arg("config.json").current_dir(d).stderr(std::fs::File::create(d.join("server.log")).unwrap());
    if let Some(a) = abort {
        c.env("OLIVIADB_SERVE_ABORT", a);
    }
    let child = c.spawn().unwrap();
    // Ready when the socket answers.
    let t0 = Instant::now();
    while std::os::unix::net::UnixStream::connect(d.join("s")).is_err() {
        assert!(t0.elapsed() < Duration::from_secs(60), "the server did not start: {}", std::fs::read_to_string(d.join("server.log")).unwrap_or_default());
        std::thread::yield_now();
    }
    Proc(child)
}

/// A server killed at a commit point (spec/dli-programs.md 3.4): the client's call ends with
/// the connection; after the restart DLI_OUTCOME says whether the commit point committed, and
/// the store holds exactly the committed units of work: committed when the server died after
/// the commit, not when it died before.
#[test]
fn a_server_that_dies_at_a_commit_point() {
    for (abort, committed) in [("after-commit", true), ("before-commit", false)] {
        let d = tmp(&format!("die{}", committed as u8));
        let srv = server_process(&d, None);
        let mut c = Client::unix(&d.join("s"), "k-batch", "S-DIE");
        load(&mut c, &[("A00001", "100")]);
        drop(c);
        drop(srv);
        let mut srv = server_process(&d, Some(abort));
        let mut c = Client::unix(&d.join("s"), "k-batch", "S-DIE");
        let (p, m) = c.schedule("ACCTPSB");
        update(&mut c, p, &m[1], "A00001", "777");
        // The commit point with sequence number 1: the server ends before answering.
        let mut b = p.to_be_bytes().to_vec();
        b.extend_from_slice(&0u16.to_be_bytes());
        b.extend_from_slice(b"CHKP");
        b.extend_from_slice(&1u64.to_be_bytes());
        wire::put_lp(&mut b, &m[0]);
        wire::put_varint(&mut b, 1);
        wire::put_lp(&mut b, b"CHKP0001      ");
        c.s.write_all(&wire::frame(dop::DLI_CALL, 1001, &b)).unwrap();
        // A server that does not end answers within the limit, and the test fails.
        c.unix.as_ref().unwrap().set_read_timeout(Some(Duration::from_secs(30))).unwrap();
        let mut rest = vec![];
        let _ = c.s.read_to_end(&mut rest);
        assert!(wire::parse(&rest, 1 << 24).unwrap().is_none_or(|(f, _)| f.op != dop::DLI_RESULT), "{abort}: answered");
        let st = srv.0.wait().unwrap();
        assert!(!st.success(), "{abort}: the server ended by the hook");
        let srv = server_process(&d, None);
        let mut c = Client::unix(&d.join("s"), "k-batch", "S-DIE");
        assert_eq!(c.outcome(1), committed as u8, "{abort}");
        let (p, m) = c.schedule("ACCTPSB");
        assert_eq!(read(&mut c, p, &m[1], "A00001"), (0, if committed { "777" } else { "100" }.into()), "{abort}");
        assert_eq!(c.end(p, 0, 0), 0);
        drop(c);
        drop(srv);
        let _ = std::fs::remove_dir_all(&d);
    }
}

/// A call site's layout (spec/dli-programs.md 3.5): DLI_LAYOUT registers the layout the host
/// knows for the I/O area, with its copybook text, in the PCB's database (spec/schema.md 4.2:
/// local numbers from 1, the same layout keeps its number, the text kept under its SHA-256),
/// and the program's next write of that segment records it in the version header (4.3: flags
/// 1 then the number; a write without one, the node type having no default, flags 0). A PCB
/// the PSB does not have, a layout that does not parse and a segment the database does not
/// have are refused (422), and the program goes on.
#[test]
fn call_site_layouts_are_registered() {
    let d = tmp("layout");
    let app = app(&d, None);
    let a = serve(app.clone(), None);
    let mut c = Client::tcp(a, "k-batch", "S-LAYOUT");
    let (p, masks) = c.schedule("ACCTPSB");
    let copybook = "       01 ACCT-REC.\n          05 ACCTNO PIC X(6).\n          05 BAL    PIC X(10).\n";
    let layout = |seg: &str| {
        format!(
            r#"{{"fields":[{{"encoding":"char(819)","length":6,"name":"ACCTNO","number":1,"offset":0}},{{"encoding":"char(819)","length":10,"name":"BAL","number":2,"offset":6}}],"length":16,"node_type":"{seg}","source":{{"kind":"copybook","name":"ACCTREC","text":{}}},"variants":[]}}"#,
            serde_json::to_string(copybook).unwrap()
        )
    };
    assert_eq!(c.layout(p, 1, -1, &layout("ACCT")), 1);
    assert_eq!(c.call(p, 1, b"ISRT", 0, &masks[1], &[b"A00001100       ", b"ACCT     "]).rc, 0);
    assert_eq!(c.call(p, 1, b"ISRT", 0, &masks[1], &[b"A00002200       ", b"ACCT     "]).rc, 0);
    assert_eq!(c.layout(p, 1, -1, &layout("ACCT")), 1, "the same layout keeps its number");
    assert_eq!(c.refused(dop::DLI_LAYOUT, &Client::layout_body(p, 2, -1, &layout("ACCT"))), 422);
    assert_eq!(c.refused(dop::DLI_LAYOUT, &Client::layout_body(p, 1, -1, "{")), 422);
    assert_eq!(c.refused(dop::DLI_LAYOUT, &Client::layout_body(p, 1, -1, &layout("NOSUCH"))), 422);
    assert_eq!(c.end(p, 0, 0), 0);
    let engine = app.dli.as_ref().unwrap().engine();
    engine.with_system(|sys| {
        let st = sys.store("ACCTDB").unwrap();
        let mut it = sys.db_at(st.db_ix).iter(u64::MAX);
        it.seek(&st.prefix()).unwrap();
        let mut heads = vec![];
        while it.valid() && it.key().starts_with(&st.prefix()) {
            heads.push(it.value().to_vec());
            it.next().unwrap();
        }
        assert_eq!(heads, vec![[&[1u8, 1][..], b"A00001100       "].concat(), [&[0u8][..], b"A00002200       "].concat()]);
        let all = sys.layouts(u64::MAX).unwrap();
        assert_eq!(all.len(), 1);
        let src = &all[0].1.sources[0];
        assert_eq!((src.kind.as_str(), src.name.as_str()), ("copybook", "ACCTREC"));
        let digest = src.digest.clone().unwrap();
        assert_eq!(digest, oliviadb_core::layout::text_digest(copybook));
        assert_eq!(sys.layout_source_text(all[0].0, &digest, u64::MAX).unwrap().as_deref(), Some(copybook));
    });
}
