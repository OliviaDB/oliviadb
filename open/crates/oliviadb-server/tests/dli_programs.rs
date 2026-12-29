// SPDX-License-Identifier: Apache-2.0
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
// The client below speaks over TCP and the Unix socket alike and the server processes use the
// socket: Unix only for now (Windows: TCP only, not yet covered here).
#![cfg(unix)]

#[path = "support/collector.rs"]
mod collector;

use oliviadb_core::Options;
use oliviadb_core::vfs::OsVfs;
use oliviadb_dli::System;
use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::crypto::b64url;
use oliviadb_memory::{Config, Memory};
use oliviadb_observe::otlp::{Config as OtlpConfig, Otlp, Transport};
use oliviadb_server::auth::{ApiKey, AuthConfig, Caller, JwtConfig, sha256};
use oliviadb_server::dli::{Dli, DliConfig};
use oliviadb_server::dli_programs::{ProgramsConfig, op as dop};
use oliviadb_server::wire::{self, op};
use oliviadb_server::{App, MemoryOnly};
use ring::signature::KeyPair;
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
    std::fs::write(d.join("library/loadpsb.psb"), PSB.replace("ACCTPSB", "LOADPSB").replace("PROCOPT=A", "PROCOPT=L")).unwrap();
    std::fs::write(d.join("library/readpsb.psb"), OTHER).unwrap();
    std::fs::write(d.join("view.psb"), VIEW).unwrap();
    d
}

fn identity(p: &str) -> Identity {
    Identity { tenant: "t".into(), principal: p.into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] }
}

/// The line a key is told to take must let the program schedule: the key's scopes, `read` and
/// `write` (OliviaDB/oliviadb#1145).
#[test]
fn the_suggested_scopes_let_the_program_schedule() {
    use Profile::{Admin, Memory as Write, Read};
    let d = tmp("sg");
    let who = [("none", vec![]), ("adm", vec![Admin]), ("ro", vec![Read]), ("wo", vec![Write]), ("both", vec![Read, Write])];
    let grants = HashMap::from([("batch".to_string(), vec!["ACCTPSB".to_string()])]);
    let cfg = DliConfig {
        store: d.join("system"),
        store_name: "dli/system".into(),
        library: d.join("library"),
        databases: vec![],
        runtime: oliviadb_dli::Runtime::ASCII_BE,
        tenant_views: vec![],
        views: vec![],
        randomizers: vec![("*".into(), "OLVHASH1".into())],
        mapping: None,
        programs: Some(ProgramsConfig { grants, ..Default::default() }),
    };
    let dli = Dli::open(&cfg).unwrap();
    let mem = Arc::new(Memory::open(Config::new(d.join("mem"), oliviadb_testkit::key("master-4"))).unwrap());
    let keys = who
        .iter()
        .map(|(id, p)| ApiKey {
            id: Some(id.to_string()),
            expires_ms: None,
            sha256: sha256(id.as_bytes()),
            identity: Identity { profiles: p.clone(), ..identity("batch") },
            attrs: HashMap::new(),
            act_for: vec![],
        })
        .collect();
    let mut a = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: keys }, Arc::new(MemoryOnly));
    a.dli = Some(Arc::new(dli));
    let out = notices(&Arc::new(a));
    let lines: Vec<&str> = out.lines().filter(|l| l.contains("is granted ACCTPSB")).collect();
    for (id, missing, scopes) in [
        ("none", "no read and no write scope", r#"["read","write"]"#),
        ("adm", "no read and no write scope", r#"["read","write","admin"]"#),
        ("ro", "no write scope", r#"["read","write"]"#),
        ("wo", "no read scope", r#"["read","write"]"#),
    ] {
        let l = lines.iter().find(|l| l.contains(id)).unwrap_or_else(|| panic!("{id}: {out}"));
        assert!(l.contains(missing) && l.ends_with(&format!("give the key \"scopes\": {scopes}")), "{l}");
    }
    assert_eq!(lines.len(), 4, "{out}");
    let _ = std::fs::remove_dir_all(&d);
}

/// The server on `d`: principal `batch` may schedule ACCTPSB, `viewer` reads the view.
fn app(d: &Path, lock_timeout: Option<Duration>) -> Arc<App> {
    app_pattern(d, lock_timeout, None)
}

/// [`app`] with `programs.pattern_bytes` set.
fn app_pattern(d: &Path, lock_timeout: Option<Duration>, pattern_bytes: Option<usize>) -> Arc<App> {
    let mut grants = HashMap::new();
    let mut own = vec!["ACCTPSB".to_string(), "LOADPSB".to_string()];
    // A grant names a PSB of the library: the test that writes DEEPP gets its grant.
    if d.join("library/deepp.psb").exists() {
        own.push("DEEPP".to_string());
    }
    grants.insert("batch".to_string(), own);
    grants.insert("other".to_string(), vec!["ACCTPSB".to_string()]);
    let cfg = DliConfig {
        store: d.join("system"),
        store_name: "dli/system".into(),
        library: d.join("library"),
        databases: vec![],
        runtime: oliviadb_dli::Runtime::ASCII_BE,
        tenant_views: vec![],
        views: vec![("viewer".into(), d.join("view.psb"))],
        // The HDAM databases of these tests hash with OliviaDB's own module.
        randomizers: vec![("*".into(), "OLVHASH1".into())],
        mapping: None,
        programs: Some(ProgramsConfig { unix: None, lock_timeout, grants, pattern_bytes, ..Default::default() }),
    };
    let dli = Dli::open(&cfg).unwrap();
    let mem = Arc::new(Memory::open(Config::new(d.join("mem"), oliviadb_testkit::key("master-4"))).unwrap());
    let key = |k: &[u8], p: &str| ApiKey { id: None, expires_ms: None, sha256: sha256(k), identity: identity(p), attrs: HashMap::new(), act_for: vec![] };
    let keys = vec![key(b"k-batch", "batch"), key(b"k-viewer", "viewer"), key(b"k-other", "other")];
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

type GroupMember<'a> = (&'a [u8; 4], &'a [&'a [u8]]);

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
        Client::start_with(s, key, session, &[]).0
    }

    /// Connect with more HELLO options: the client and READY's options.
    fn start_with(s: Box<dyn Io>, key: &str, session: &str, more: &[(&str, &str)]) -> (Client, BTreeMap<String, String>) {
        let mut c = Client { s, buf: vec![], stream: 1, unix: None };
        let mut b = 1u16.to_be_bytes().to_vec();
        b.extend_from_slice(&1u16.to_be_bytes());
        let mut o = BTreeMap::new();
        o.insert("dli_session".to_string(), session.to_string());
        for (k, v) in more {
            o.insert(k.to_string(), v.to_string());
        }
        wire::put_map(&mut b, &o);
        let (got, body) = c.ask(op::HELLO, &b);
        assert_eq!(got, op::READY);
        let mut r = wire::Rd::new(&body);
        r.u16().unwrap();
        r.str().unwrap();
        r.u32().unwrap();
        let ready = r.map().unwrap();
        let mut b = vec![];
        wire::put_lp(&mut b, if key.contains('.') { b"bearer" } else { b"token" });
        wire::put_lp(&mut b, key.as_bytes());
        assert_eq!(c.ask(op::AUTH, &b).0, op::AUTH_OK);
        (c, ready)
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
        Self::result(&body)
    }

    fn result(body: &[u8]) -> Res {
        let mut r = wire::Rd::new(body);
        let rc = r.u32().unwrap() as i32;
        let abend = String::from_utf8(r.lp().unwrap().to_vec()).unwrap();
        let _used = r.varint().unwrap();
        let mask = r.lp().unwrap().to_vec();
        let n = r.varint().unwrap();
        let areas = (0..n).map(|_| (r.varint().unwrap(), r.lp().unwrap().to_vec())).collect();
        Res { rc, abend, mask, areas }
    }

    fn group_body(p: u32, mask: &[u8], calls: &[GroupMember<'_>]) -> Vec<u8> {
        let mut b = p.to_be_bytes().to_vec();
        b.extend_from_slice(&1u16.to_be_bytes());
        b.extend_from_slice(&u16::MAX.to_be_bytes());
        wire::put_lp(&mut b, mask);
        wire::put_varint(&mut b, calls.len() as u64);
        for (f, args) in calls {
            b.extend_from_slice(*f);
            wire::put_varint(&mut b, args.len() as u64);
            for a in *args {
                wire::put_lp(&mut b, a);
            }
        }
        b
    }

    fn group(&mut self, p: u32, mask: &[u8], calls: &[GroupMember<'_>]) -> Vec<Res> {
        let (o, b) = self.ask(dop::DLI_CALL_GROUP, &Self::group_body(p, mask, calls));
        assert_eq!(o, dop::DLI_GROUP_RESULT, "{}", String::from_utf8_lossy(&b));
        let mut r = wire::Rd::new(&b);
        let got = (0..r.varint().unwrap()).map(|_| Self::result(r.lp().unwrap())).collect();
        r.end().unwrap();
        got
    }

    /// DLI_CALL_GROUP_SYNC (spec 3.7): the group's results and whether the commit point was made.
    fn group_sync(&mut self, p: u32, mask: &[u8], calls: &[GroupMember<'_>], seq: u64) -> (Vec<Res>, u8) {
        let mut b = Self::group_body(p, mask, calls);
        b.extend_from_slice(&seq.to_be_bytes());
        let (o, b) = self.ask(dop::DLI_CALL_GROUP_SYNC, &b);
        assert_eq!(o, dop::DLI_GROUP_SYNC_RESULT, "{}", String::from_utf8_lossy(&b));
        let mut r = wire::Rd::new(&b);
        let got = (0..r.varint().unwrap()).map(|_| Self::result(r.lp().unwrap())).collect();
        let committed = r.u8().unwrap();
        r.end().unwrap();
        (got, committed)
    }

    /// DLI_CALL_AHEAD (spec 3.6): the call's result and the results run ahead of it, each
    /// as (return code, I/O area).
    #[allow(clippy::too_many_arguments)]
    fn call_ahead(&mut self, prog: u32, pcb: u16, func: &[u8; 4], mask: &[u8], areas: &[&[u8]], served: u16, ahead: u16) -> Vec<(i32, Vec<u8>)> {
        let mut b = prog.to_be_bytes().to_vec();
        b.extend_from_slice(&pcb.to_be_bytes());
        b.extend_from_slice(func);
        b.extend_from_slice(&0u64.to_be_bytes());
        wire::put_lp(&mut b, mask);
        wire::put_varint(&mut b, areas.len() as u64);
        for a in areas {
            wire::put_lp(&mut b, a);
        }
        b.extend_from_slice(&served.to_be_bytes());
        b.extend_from_slice(&ahead.to_be_bytes());
        let (o, body) = self.ask(dop::DLI_CALL_AHEAD, &b);
        assert_eq!(o, dop::DLI_RESULTS, "{}", String::from_utf8_lossy(&body));
        let mut r = wire::Rd::new(&body);
        let one = |x: &[u8]| {
            let mut r = wire::Rd::new(x);
            let rc = r.u32().unwrap() as i32;
            r.lp().unwrap();
            r.varint().unwrap();
            r.lp().unwrap();
            let io = if r.varint().unwrap() > 0 { (r.varint().unwrap(), r.lp().unwrap().to_vec()).1 } else { vec![] };
            (rc, io)
        };
        let mut out = vec![one(r.lp().unwrap())];
        for _ in 0..r.varint().unwrap() {
            out.push(one(r.lp().unwrap()));
        }
        out
    }

    /// DLI_CALL_AHEAD with a call pattern after `ahead` (spec 3.6, Patterns): the opcode and body of the answer.
    #[allow(clippy::too_many_arguments)]
    fn call_pattern(&mut self, prog: u32, pcb: u16, func: &[u8; 4], mask: &[u8], areas: &[&[u8]], ahead: u16, pattern: &[u8]) -> (u8, Vec<u8>) {
        let mut b = prog.to_be_bytes().to_vec();
        b.extend_from_slice(&pcb.to_be_bytes());
        b.extend_from_slice(func);
        b.extend_from_slice(&0u64.to_be_bytes());
        wire::put_lp(&mut b, mask);
        wire::put_varint(&mut b, areas.len() as u64);
        for a in areas {
            wire::put_lp(&mut b, a);
        }
        b.extend_from_slice(&0xFFFFu16.to_be_bytes());
        b.extend_from_slice(&ahead.to_be_bytes());
        b.push(1);
        wire::put_lp(&mut b, pattern);
        self.ask(dop::DLI_CALL_AHEAD, &b)
    }

    /// DLI_CALL_AHEAD with `ahead` 0xFFFF on a REPL (spec 3.6, "A read-ahead across a REPL"): the
    /// call's return code and whether the server kept the read-ahead.
    fn repl_keep(&mut self, prog: u32, pcb: u16, mask: &[u8], io: &[u8], served: u16) -> (i32, bool) {
        let mut b = prog.to_be_bytes().to_vec();
        b.extend_from_slice(&pcb.to_be_bytes());
        b.extend_from_slice(b"REPL");
        b.extend_from_slice(&0u64.to_be_bytes());
        wire::put_lp(&mut b, mask);
        wire::put_varint(&mut b, 1);
        wire::put_lp(&mut b, io);
        b.extend_from_slice(&served.to_be_bytes());
        b.extend_from_slice(&0xFFFFu16.to_be_bytes());
        let (o, body) = self.ask(dop::DLI_CALL_AHEAD, &b);
        assert_eq!(o, dop::DLI_RESULTS, "{}", String::from_utf8_lossy(&body));
        let mut r = wire::Rd::new(&body);
        let first = r.lp().unwrap().to_vec();
        assert_eq!(r.varint().unwrap(), 0, "no results ahead");
        let kept = r.u8().unwrap() == 1;
        r.end().unwrap();
        (wire::Rd::new(&first).u32().unwrap() as i32, kept)
    }

    fn settle(&mut self, prog: u32, served: u16) {
        let mut b = prog.to_be_bytes().to_vec();
        b.extend_from_slice(&served.to_be_bytes());
        let (o, body) = self.ask(dop::DLI_SETTLE, &b);
        assert_eq!(o, dop::DLI_DONE, "{}", String::from_utf8_lossy(&body));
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

    /// DLI_WATCH: this connection is the session's control connection (spec 3.6); a PING
    /// answered after it shows the server has it.
    fn watch(&mut self) {
        self.stream += 2;
        self.s.write_all(&wire::frame(dop::DLI_WATCH, self.stream, &[])).unwrap();
        assert_eq!(self.ask(op::PING, b"w").0, op::PONG);
    }

    /// The next frame the server sends: opcode, stream, body.
    fn next(&mut self) -> (u8, u32, Vec<u8>) {
        loop {
            if let Some((f, n)) = wire::parse(&self.buf, 1 << 24).unwrap() {
                self.buf.drain(..n);
                return (f.op, f.stream, f.body);
            }
            let mut c = [0u8; 8192];
            let n = self.s.read(&mut c).unwrap();
            assert!(n > 0, "the server closed the connection");
            self.buf.extend_from_slice(&c[..n]);
        }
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
    app.dli.as_ref().unwrap().engine().read_system(|s| s.locks().waits_seen())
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
fn retrieval_diagnostics_are_admin_only_and_do_not_return_data() {
    // GU on an exact key uses one target segment (Application Programming APIs,
    // "GU/GHU call", Usage); the diagnostic must not return that segment's I/O bytes.
    let d = tmp("profile");
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
    let (endpoint, rx) = rt.block_on(collector::start(true));
    let otlp =
        Otlp::start(&OtlpConfig { transport: Some(Transport::Http), endpoint: Some(endpoint), metrics: false, ..OtlpConfig::default() }, "dli-test").unwrap();
    let app = Arc::into_inner(app(&d, None)).unwrap_or_else(|| panic!("the app is not yet shared"));
    let mut app = Arc::new(app.with_observability(&otlp));
    let auth = &mut Arc::get_mut(&mut app).unwrap().auth;
    for (token, principal) in [(b"fixture-batch-admin".as_slice(), "batch"), (b"fixture-view-admin".as_slice(), "viewer")] {
        let mut identity = identity(principal);
        identity.profiles.push(Profile::Admin);
        auth.api_keys.push(ApiKey { id: None, expires_ms: None, sha256: sha256(token), identity, attrs: HashMap::new(), act_for: vec![] });
    }
    let at = serve(app.clone(), None);
    let mut reader = Client::tcp(at, "k-batch", "PROFILE-READER");
    load(&mut reader, &[("A00001", "678")]);
    let (scheduled, masks) = reader.schedule("ACCTPSB");
    let explain_body = |p: u32, func: &[u8; 4], mask: &[u8]| {
        let mut b = p.to_be_bytes().to_vec();
        b.extend_from_slice(&1u16.to_be_bytes());
        b.extend_from_slice(func);
        b.extend_from_slice(&0u64.to_be_bytes());
        wire::put_lp(&mut b, mask);
        wire::put_varint(&mut b, 2);
        wire::put_lp(&mut b, &[0; 16]);
        wire::put_lp(&mut b, &q("A00001"));
        b
    };
    assert_eq!(reader.refused(dop::DLI_EXPLAIN, &explain_body(scheduled, b"GU  ", &masks[1])), 403);
    let mut admin = Client::tcp(at, "fixture-batch-admin", "PROFILE-ADMIN");
    let (scheduled, masks) = admin.schedule("ACCTPSB");
    assert_eq!(admin.refused(dop::DLI_EXPLAIN, &explain_body(scheduled, b"DLET", &masks[1])), 400);
    let (opcode, b) = admin.ask(dop::DLI_EXPLAIN, &explain_body(scheduled, b"GU  ", &masks[1]));
    assert_eq!(opcode, op::JSON);
    let mut r = wire::Rd::new(&b);
    assert_eq!(r.u16().unwrap(), 200);
    let data: serde_json::Value = serde_json::from_slice(r.lp().unwrap()).unwrap();
    assert_eq!(data["plan"], serde_json::json!({"path":["ACCT"], "access":"point", "index":"primary", "segments_visited":1}));
    assert_eq!(data["abended"], false);
    assert!(data["stats"]["reads"].as_u64().unwrap() >= 1);
    // Issue 434: the block counters of the call are reported. The fixture's data is still in the
    // memtable, so no block is looked up (the counts themselves are tested in oliviadb-dli,
    // `block_counters.rs`, on flushed tables).
    let blocks = &data["stats"]["blocks"];
    for k in ["data_blocks", "cache_hits", "cache_misses", "disk_reads", "tables", "index_partitions", "filter_partitions", "block_span"] {
        assert!(blocks[k].as_u64().is_some(), "{k}: {blocks}");
    }
    assert_eq!(blocks["disk_reads"], blocks["cache_misses"], "{blocks}");
    let rendered = data.to_string();
    assert!(!rendered.contains("A00001") && !rendered.contains("\"678\""));

    let caller = app.auth.authenticate(Some("Token fixture-view-admin")).unwrap();
    let (st, plan) = oliviadb_server::dli::handle(&app, &caller, "GET", "/v1/dli/ACCTDB/ACCT/A00001", &BTreeMap::from([("profile".into(), "explain".into())]))
        .unwrap()
        .unwrap();
    assert_eq!(st, 200);
    assert_eq!(plan["plan"], serde_json::json!({"path":"ACCTDB/ACCT", "access":"point", "index":"primary", "segments_visited":1}));
    assert!(!plan.to_string().contains("A00001"));
    // CHKP of a nonempty unit of work in one store uses group commit; end syncs inline.
    update(&mut admin, scheduled, &masks[1], "A00001", "679");
    assert_eq!(admin.call(scheduled, 0, b"CHKP", 1, &masks[0], &[b"CHKP0001"]).rc, 0);
    assert_eq!(admin.end(scheduled, 0, 0), 0);
    otlp.flush().unwrap();
    let (traces, _) = collector::collected(&rx);
    assert!(traces.iter().any(|span| span.name == "dli.explain"
        && span.parent_span_id.is_empty()
        && traces.iter().any(|child| child.parent_span_id == span.span_id && child.name == "storage.read")));
    assert!(traces.iter().any(|s| s.name == "storage.group_commit_wait"));
    assert!(!format!("{traces:?}").contains("A00001"));
    drop((admin, reader));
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
    // Until program 2 is backed out: only program 3's A00003 is locked (else program 3's
    // read of A00002 could meet program 2 still waiting for A00003, a deadlock).
    let t0 = Instant::now();
    while app.dli.as_ref().unwrap().engine().read_system(|s| s.locks().locked()) != 1 {
        assert!(t0.elapsed() < Duration::from_secs(30), "program 2 was not backed out");
        std::thread::yield_now();
    }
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
 "api_keys": [{{"sha256": "{key}", "tenant": "t", "principal": "batch", "profiles": ["read", "write"]}}],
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

/// A session name belongs to the caller that uses it: what another principal commits under the
/// same name is not an answer about this one's commit points (spec/dli-programs.md 3.4).
#[test]
fn a_session_name_of_another_principal_says_nothing() {
    let d = tmp("owner");
    let a = serve(app(&d, None), None);
    let mut mine = Client::tcp(a, "k-batch", "S-SHARED");
    load(&mut mine, &[("A00001", "100")]);
    // A unit of work records its number only when it changed something.
    let (p, masks) = mine.schedule("ACCTPSB");
    update(&mut mine, p, &masks[1], "A00001", "150");
    assert_eq!(mine.end(p, 2, 5), 0);
    let mut other = Client::tcp(a, "k-other", "S-SHARED");
    let (p, masks) = other.schedule("ACCTPSB");
    update(&mut other, p, &masks[1], "A00001", "175");
    assert_eq!(other.end(p, 0, 1000), 0);
    assert_eq!((mine.outcome(5), mine.outcome(6)), (1, 0));
    assert_eq!(other.outcome(1000), 1);
    drop((mine, other));
    let _ = std::fs::remove_dir_all(&d);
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

/// A layout only says what ISRT and REPL record (spec/dli-programs.md 3.5): for a PCB that
/// cannot change data, and for a key without the write scope, the server stores nothing and
/// answers 0, and the program goes on. A database takes a bounded number of call-site layouts;
/// one it has keeps its number.
#[test]
fn a_reading_program_stores_no_layout() {
    let d = tmp("layout-ro");
    let pcb = |o: &str| format!("         PCB   TYPE=DB,DBDNAME=ACCTDB,PROCOPT={o},KEYLEN=6\n         SENSEG NAME=ACCT,PARENT=0\n");
    let mixed = format!("{}{}         PSBGEN LANG=COBOL,PSBNAME=MIXPSB\n         END\n", pcb("G"), pcb("A"));
    std::fs::write(d.join("library/mixpsb.psb"), mixed).unwrap();
    let mut inner = Arc::into_inner(app(&d, None)).unwrap();
    let mut ro = inner.auth.api_keys[0].clone();
    ro.sha256 = sha256(b"k-ro");
    ro.identity.profiles = vec![Profile::Read];
    inner.auth.api_keys.push(ro);
    let mut dli = Arc::into_inner(inner.dli.take().unwrap()).unwrap();
    let grants = ["ACCTPSB", "READPSB", "MIXPSB"].map(String::from).to_vec();
    dli.programs.as_mut().unwrap().grants.insert("batch".into(), grants);
    inner.dli = Some(Arc::new(dli));
    let app = Arc::new(inner);
    let a = serve(app.clone(), None);
    let layout = |name: &str| {
        format!(r#"{{"fields":[{{"encoding":"char(819)","length":6,"name":"{name}","number":1,"offset":0}}],"length":16,"node_type":"ACCT","variants":[]}}"#)
    };
    let stored = || app.dli.as_ref().unwrap().engine().with_system(|sys| sys.layouts(u64::MAX).unwrap().len());

    for key in ["k-ro", "k-batch"] {
        let mut c = Client::tcp(a, key, &format!("S-{key}"));
        let (p, masks) = c.schedule("READPSB");
        assert_eq!(c.layout(p, 1, -1, &layout("ACCTNO")), 0, "{key}");
        assert_eq!(c.refused(dop::DLI_LAYOUT, &Client::layout_body(p, 2, -1, &layout("ACCTNO"))), 422);
        assert_eq!(
            c.call(p, 1, b"GU  ", 0, &masks[1], &[b"                ", b"ACCT     "]).rc,
            i32::from(u16::from_be_bytes(*b"GE")),
            "the program goes on: GE, the database is empty"
        );
        assert_eq!(c.end(p, 0, 0), 0);
    }
    assert_eq!(stored(), 0);

    // The PCB named in the request decides, not the PSB.
    let mut c = Client::tcp(a, "k-batch", "S-MIX");
    let (p, masks) = c.schedule("MIXPSB");
    assert_eq!(c.layout(p, 1, -1, &layout("ACCTNO")), 0);
    assert_eq!(c.layout(p, 2, -1, &layout("ACCTNO")), 1);
    app.dli.as_ref().unwrap().engine().with_system(|sys| sys.call_layout_limit = 1);
    assert_eq!(c.refused(dop::DLI_LAYOUT, &Client::layout_body(p, 2, -1, &layout("NUMBER"))), 422);
    // Issue 1176: one "layout:" and no kind inside the text, which the client adds.
    let (_, why) = c.ask(dop::DLI_LAYOUT, &Client::layout_body(p, 2, -1, "{}"));
    let why = String::from_utf8_lossy(&why);
    assert!(why.contains("layout: ") && !why.contains("invalid: layout") && why.matches("layout: ").count() == 1, "{why}");
    assert_eq!(c.layout(p, 2, -1, &layout("ACCTNO")), 1, "a layout that is there keeps its number");
    assert_eq!(
        c.call(p, 2, b"GU  ", 0, &masks[2], &[b"                ", b"ACCT     "]).rc,
        i32::from(u16::from_be_bytes(*b"GE")),
        "the program goes on: GE, the database is empty"
    );
    assert_eq!(c.end(p, 0, 0), 0);
    assert_eq!(stored(), 1);
}

/// The `sql` section beside DL/I programs (docs/sql.md, "Beside DL/I programs"): a user with an
/// agent PSB reads the databases the server holds for its programs. Each statement reads one
/// committed version: a program's changes appear only once its unit of work reached its sync
/// point (IMS 15 Database Administration, SC27-6784-00, chapter 15, program isolation: the
/// changes of a program are not available to others until it commits, PDF p.191), all of them
/// in one statement; a statement does not wait for the records the program holds.
#[test]
fn sql_reads_committed_versions_beside_programs() {
    let d = tmp("sql");
    let app = app(&d, None);
    let a = serve(app.clone(), None);
    let mut c = Client::tcp(a, "k-batch", "S-SQL");
    load(&mut c, &[("A00001", "100"), ("A00002", "200")]);
    let cfg = oliviadb_server::sql::SqlConfig::from_json_at(
        &serde_json::json!({"listen": "127.0.0.1:0", "users": [{"name": "auditor", "password": "plain:change-me", "psb": "view.psb"}]}),
        &d,
    )
    .unwrap();
    let p = std::sync::Arc::new(oliviadb_server::sql::provider(&app, &cfg).unwrap());
    let rows = {
        let p = p.clone();
        move || {
            let p = p.clone();
            // Answered within 30 seconds, while the program holds what it changed.
            within(&answer(move || {
                use oliviadb_sql::data::Provider;
                let (limits, (tables, data)) = (p.user("auditor").unwrap().1, p.open("auditor", [0; 32], None).unwrap());
                let mut s = oliviadb_sql::exec::Session::with_data(tables, data, limits);
                let rs = s.query("SELECT acctno, bal FROM acctdb.acct ORDER BY acctno").unwrap();
                oliviadb_sql::server::text_rows(&rs)
                    .into_iter()
                    .map(|r| format!("{}={}", r[0].clone().unwrap(), r[1].clone().unwrap().trim_end()))
                    .collect::<Vec<_>>()
            }))
        }
    };
    assert_eq!(rows(), ["A00001=100", "A00002=200"]);
    let (pp, m) = c.schedule("ACCTPSB");
    update(&mut c, pp, &m[1], "A00001", "555");
    assert_eq!(c.call(pp, 1, b"ISRT", 0, &m[1], &[b"A00003300       ", b"ACCT     "]).rc, 0);
    assert_eq!(rows(), ["A00001=100", "A00002=200"], "the unit of work has not committed");
    assert_eq!(c.end(pp, 0, 0), 0);
    assert_eq!(rows(), ["A00001=555", "A00002=200", "A00003=300"]);
    // The section's users must be known to the server: one with a PSB needs the dli section.
    let bare = App::new(
        Core::new(Arc::new(Memory::open(Config::new(d.join("mem2"), oliviadb_testkit::key("master-5"))).unwrap())),
        AuthConfig { jwt: None, api_keys: vec![] },
        Arc::new(MemoryOnly),
    );
    let e = oliviadb_server::sql::provider(&Arc::new(bare), &cfg).err().unwrap();
    assert!(e.contains("dli section"), "{e}");
    let _ = std::fs::remove_dir_all(&d);
}

/// A load-mode group still enforces the original insert ordering and stops at LB.
#[test]
fn grouped_load_returns_the_failing_member_and_does_not_run_the_rest() {
    let d = tmp("group-load");
    let a = serve(app(&d, None), None);
    let mut c = Client::tcp(a, "k-batch", "S-LOAD");
    let (p, masks) = c.schedule("LOADPSB");
    let row: &[&[u8]] = &[b"0000011         ", b"ACCT     "];
    let later: &[&[u8]] = &[b"0000033         ", b"ACCT     "];
    let bad = Client::group_body(p, &masks[1], &[(b"ISRT", row), (b"SYNC", &[&[0; 16]])]);
    assert_eq!(c.refused(dop::DLI_CALL_GROUP, &bad), 400);
    let bad = Client::group_body(p, &masks[1], &[(b"ISRT", row), (b"ISRT", &[&vec![0; 1 << 19]])]);
    assert_eq!(c.refused(dop::DLI_CALL_GROUP, &bad), 400);
    let r = c.group(p, &masks[1], &[(b"ISRT", row), (b"ISRT", row), (b"ISRT", later)]);
    assert_eq!(r.iter().map(|x| x.rc).collect::<Vec<_>>(), [0, rc(b"LB")]);
    assert_eq!(&r[1].mask[10..12], b"LB");
    c.end(p, 0, 0);
    let (p, masks) = c.schedule("ACCTPSB");
    assert_eq!(read(&mut c, p, &masks[1], "000001"), (0, "1".into()));
    assert_eq!(read(&mut c, p, &masks[1], "000003").0, rc(b"GE"));
    c.end(p, 0, 0);
    let _ = std::fs::remove_dir_all(&d);
}

/// The two calls run in order, not as a speculative read and not as a commit point.
#[test]
fn grouped_replace_and_delete_run_before_the_next_hold_without_releasing_update_locks() {
    let d = tmp("group-update");
    let app = app(&d, None);
    let a = serve(app.clone(), None);
    let (mut c, ready) = Client::start_with(Box::new(std::net::TcpStream::connect(a).unwrap()), "k-batch", "S-GROUP", &[("dli_call_group", "1")]);
    assert_eq!(ready.get("dli_call_group").map(String::as_str), Some("1"));
    load(&mut c, &[("000001", "1"), ("000003", "3"), ("000005", "5")]);
    let (p, m) = c.schedule("ACCTPSB");
    let next: &[&[u8]] = &[&[0; 16], b"ACCT     "];
    let repl: &[&[u8]] = &[b"0000019         "];
    let failed = c.group(p, &m[1], &[(b"REPL", repl), (b"GHN ", next)]);
    assert_eq!(failed.iter().map(|x| x.rc).collect::<Vec<_>>(), [rc(b"DJ")]);
    // A DLET without a get hold before it is refused as a REPL is (DJ, Messages and Codes,
    // Volume 4, GC19-4243-03, "DJ"): its own status, and the GHN after it does not run (#201).
    let failed = c.group(p, &m[1], &[(b"DLET", &[&[b' '; 8]]), (b"GHN ", next)]);
    assert_eq!(failed.iter().map(|x| x.rc).collect::<Vec<_>>(), [rc(b"DJ")]);
    let held = c.call(p, 1, b"GHN ", 0, &m[1], next);
    assert_eq!(&held.areas[0].1[..6], b"000001");
    let replaced = c.group(p, &held.mask, &[(b"REPL", repl), (b"GHN ", next)]);
    assert_eq!(replaced.iter().map(|x| x.rc).collect::<Vec<_>>(), [0, 0]);
    assert_eq!(&replaced[1].areas[0].1[..6], b"000003");
    let deleted = c.group(p, &replaced[1].mask, &[(b"DLET", &[&replaced[1].areas[0].1]), (b"GHN ", next)]);
    assert_eq!(deleted.iter().map(|x| x.rc).collect::<Vec<_>>(), [0, 0]);
    assert_eq!(&deleted[1].areas[0].1[..6], b"000005");
    let before = waits(&app);
    let reader = answer(move || {
        let mut other = Client::tcp(a, "k-batch", "S-GROUP-OTHER");
        let (p, m) = other.schedule("ACCTPSB");
        let updated = read(&mut other, p, &m[1], "000001");
        let deleted = read(&mut other, p, &m[1], "000003");
        (updated, deleted)
    });
    until_waits(&app, before + 1);
    assert!(matches!(reader.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)));
    c.end(p, 0, 0);
    let (updated, deleted) = reader.recv_timeout(Duration::from_secs(30)).unwrap();
    assert_eq!(updated, (0, "9".into()));
    assert_eq!(deleted.0, rc(b"GE"));
    let _ = std::fs::remove_dir_all(&d);
}

/// A group closed by a commit point (spec/dli-programs.md 3.7): the same statuses and data as
/// the separate calls and the sync point, in one request. The expected values are the
/// documented ones: a REPL without a get hold is status DJ (Messages and Codes, Volume 4,
/// GC19-4243-03, "DJ"), a commit point releases the program's locks and makes its changes
/// visible to other programs, and DLI_OUTCOME says the commit point committed.
#[test]
fn a_group_closed_by_a_commit_point_commits_only_when_every_member_was_blank() {
    let d = tmp("group-sync");
    let app = app(&d, None);
    let a = serve(app.clone(), None);
    let (mut c, ready) = Client::start_with(Box::new(std::net::TcpStream::connect(a).unwrap()), "k-batch", "S-GSYNC", &[("dli_call_group", "2")]);
    assert_eq!(ready.get("dli_call_group").map(String::as_str), Some("2"));
    let (_, ready1) = Client::start_with(Box::new(std::net::TcpStream::connect(a).unwrap()), "k-batch", "S-GSYNC1", &[("dli_call_group", "1")]);
    assert_eq!(ready1.get("dli_call_group").map(String::as_str), Some("1"), "the version asked for is the one offered");
    load(&mut c, &[("000001", "1"), ("000003", "3")]);
    let (p, m) = c.schedule("ACCTPSB");
    // A replacement and its commit point in one request.
    let held = c.call(p, 1, b"GHU ", 0, &m[1], &[&[0u8; 16], &q("000001")]);
    assert_eq!(held.rc, 0);
    let repl: &[&[u8]] = &[b"0000019         "];
    let (r, committed) = c.group_sync(p, &held.mask, &[(b"REPL", repl)], 1);
    assert_eq!((r.iter().map(|x| x.rc).collect::<Vec<_>>(), committed), (vec![0], 1));
    assert_eq!(c.outcome(1), 1, "the commit point committed");
    // Another program reads it at once: the locks are gone and the change is committed.
    let mut other = Client::tcp(a, "k-batch", "S-GSYNC-OTHER");
    let (po, mo) = other.schedule("ACCTPSB");
    assert_eq!(read(&mut other, po, &mo[1], "000001"), (0, "9".into()));
    // A member that ends with a nonblank status stops the group: nothing is committed.
    let (r, committed) = c.group_sync(p, &r[0].mask, &[(b"REPL", &[b"0000039         "])], 2);
    assert_eq!((r.iter().map(|x| x.rc).collect::<Vec<_>>(), committed), (vec![rc(b"DJ")], 0));
    assert_eq!(c.outcome(2), 0, "no commit point was made");
    // Inserts and their commit point; the second fails (a duplicate): the first stays in the
    // unit of work, uncommitted, and the program decides.
    let row: &[&[u8]] = &[b"0000051         ", b"ACCT     "];
    let dup: &[&[u8]] = &[b"0000011         ", b"ACCT     "];
    let (r, committed) = c.group_sync(p, &r[0].mask, &[(b"ISRT", row), (b"ISRT", dup)], 3);
    assert_eq!((r.iter().map(|x| x.rc).collect::<Vec<_>>(), committed), (vec![0, rc(b"II")], 0));
    // (Another program would wait for the uncommitted insert: program isolation.)
    assert_eq!(c.end(p, 1, 0), 0, "the program backs out");
    assert_eq!(read(&mut other, po, &mo[1], "000005").0, rc(b"GE"), "never committed");
    let (p, m) = c.schedule("ACCTPSB");
    let (r, committed) = c.group_sync(p, &m[1], &[(b"ISRT", row)], 4);
    assert_eq!((r.iter().map(|x| x.rc).collect::<Vec<_>>(), committed), (vec![0], 1));
    assert_eq!(read(&mut other, po, &mo[1], "000005"), (0, "1".into()));
    // The shapes and the number are checked before anything runs.
    let bad = Client::group_body(p, &m[1], &[(b"REPL", repl), (b"GHN ", &[&[0; 16], b"ACCT     "])]);
    let mut with_seq = bad.clone();
    with_seq.extend_from_slice(&5u64.to_be_bytes());
    assert_eq!(c.refused(dop::DLI_CALL_GROUP_SYNC, &with_seq), 400);
    let mut zero = Client::group_body(p, &m[1], &[(b"ISRT", row)]);
    zero.extend_from_slice(&0u64.to_be_bytes());
    assert_eq!(c.refused(dop::DLI_CALL_GROUP_SYNC, &zero), 400);
    let _ = std::fs::remove_dir_all(&d);
}

/// GN through DLI_CALL_AHEAD (spec/dli-programs.md 3.6). Offered in READY when HELLO asks
/// for it; the results are the roots in key sequence and GB after the last (Application
/// Programming APIs, SC19-3647-04, "GN/GHN call", PDF p.29; Messages and Codes, Volume 4,
/// GC19-4243-03, "GB", PDF p.146); a read-ahead the program was given part of puts the
/// program after the last result it was given, whether DLI_SETTLE or the next
/// DLI_CALL_AHEAD says so.
#[test]
fn gn_read_ahead_frames() {
    let d = tmp("ahead");
    let app = app(&d, None);
    let a = serve(app.clone(), None);
    let (_, ready) = Client::start_with(Box::new(std::net::TcpStream::connect(a).unwrap()), "k-batch", "S-AHEAD0", &[]);
    assert!(!ready.contains_key("dli_read_ahead"), "not offered unless asked for");
    let (mut c, ready) = Client::start_with(Box::new(std::net::TcpStream::connect(a).unwrap()), "k-batch", "S-AHEAD", &[("dli_read_ahead", "8")]);
    assert_eq!(ready.get("dli_read_ahead").map(String::as_str), Some(oliviadb_dli_serve::MAX_READ_AHEAD.to_string().as_str()));
    let keys = ["000001", "000003", "000005", "000007", "000009"];
    load(&mut c, &keys.iter().map(|k| (*k, "1")).collect::<Vec<_>>());
    let gb = rc(b"GB");
    let (p, masks) = c.schedule("ACCTPSB");
    // Without the session's control connection nothing is run ahead (the server could not
    // ask for the results back).
    let r = c.call_ahead(p, 1, b"GN  ", &masks[1], &[&[0u8; 16], b"ACCT     "], 0xFFFF, 8);
    assert_eq!(r.len(), 1);
    let r = c.call_ahead(p, 1, b"GU  ", &masks[1], &[&[0u8; 16], &q("000001")], 0xFFFF, 0);
    assert_eq!(r[0].0, 0);
    let mut w = Client::tcp(a, "k-batch", "S-AHEAD");
    w.watch();
    c.call_ahead(p, 1, b"GU  ", &masks[1], &[&[0u8; 16], &q("000000")], 0xFFFF, 0);
    let ssa: &[u8] = b"ACCT     ";
    let r = c.call_ahead(p, 1, b"GN  ", &masks[1], &[&[0u8; 16], ssa], 0xFFFF, 8);
    let got: Vec<(i32, String)> =
        r.iter().map(|(rc, io)| (*rc, if *rc == 0 { String::from_utf8_lossy(&io[..6]).to_string() } else { String::new() })).collect();
    let mut want: Vec<(i32, String)> = keys.iter().map(|k| (0, k.to_string())).collect();
    want.push((gb, String::new()));
    assert_eq!(got, want);
    // From 000001 the GN gets 000003 and four results ahead (000005, 000007, 000009, GB).
    // Given two of them: DLI_SETTLE, then a DLI_CALL gets 000009.
    let r = c.call_ahead(p, 1, b"GU  ", &masks[1], &[&[0u8; 16], &q("000001")], 0xFFFF, 0);
    assert_eq!(r.len(), 1, "no read-ahead asked for");
    let r = c.call_ahead(p, 1, b"GN  ", &masks[1], &[&[0u8; 16], ssa], 0xFFFF, 8);
    assert_eq!(r.len(), 5);
    c.settle(p, 2);
    let n = c.call(p, 1, b"GN  ", 0, &masks[1], &[&[0u8; 16], ssa]);
    assert_eq!((n.rc, &n.areas[0].1[..6]), (0, &b"000009"[..]));
    // The same, said in the next DLI_CALL_AHEAD: 000003 and two ahead (000005, 000007);
    // given one, the next GN with another SSA (qualified, >= 000000, so not served ahead)
    // gets 000007.
    let r = c.call_ahead(p, 1, b"GU  ", &masks[1], &[&[0u8; 16], &q("000001")], 0xFFFF, 0);
    assert_eq!(r[0].0, 0);
    let r = c.call_ahead(p, 1, b"GN  ", &masks[1], &[&[0u8; 16], ssa], 0xFFFF, 2);
    assert_eq!(r.len(), 3, "at most the read-ahead asked for");
    let r = c.call_ahead(p, 1, b"GN  ", &masks[1], &[&[0u8; 16], b"ACCT    (ACCTNO  >=000000)"], 1, 0);
    assert_eq!((r[0].0, &r[0].1[..6]), (0, &b"000007"[..]));
    assert_eq!(c.end(p, 0, 0), 0);
}

/// Another program updates a record a read-ahead locked beyond the program's position: the
/// server asks the program's client on its control connection to take the read-ahead back
/// (DLI_TAKE_BACK, spec dli-programs.md 3.6) instead of making the other program wait for
/// the program; the client answers how many results it gave, and the update goes on while
/// the program makes no call. Under program isolation a program holds a lock only on the
/// record it is on ("If no updates are performed, the lock is released when the application
/// moves to another database record": Application Programming, IMS 15.1, "Preventing a
/// program from updating data: processing options",
/// https://www.ibm.com/docs/en/SSEPH2_15.1.0/com.ibm.ims15.doc.apg/ims_processingoptions.htm).
#[test]
fn a_read_ahead_is_taken_back_for_another_programs_update() {
    let d = tmp("takeback");
    let app = app(&d, None);
    let a = serve(app.clone(), None);
    let (mut c, _) = Client::start_with(Box::new(std::net::TcpStream::connect(a).unwrap()), "k-batch", "S-TB", &[("dli_read_ahead", "64")]);
    let keys = ["000001", "000003", "000005", "000007", "000009"];
    load(&mut c, &keys.iter().map(|k| (*k, "1")).collect::<Vec<_>>());
    let mut ctl = Client::tcp(a, "k-batch", "S-TB");
    ctl.watch();
    let (p, masks) = c.schedule("ACCTPSB");
    let ssa: &[u8] = b"ACCT     ";
    // 000001, then 000003 ... 000009 and GB ahead.
    let r = c.call_ahead(p, 1, b"GN  ", &masks[1], &[&[0u8; 16], ssa], 0xFFFF, 64);
    assert_eq!(r.len(), 6);
    // W, on its own connection, updates 000007 (ahead of the program, which was given 000003).
    let t = std::thread::spawn(move || {
        let mut w = Client::tcp(a, "k-batch", "S-TB-W");
        let (pw, mw) = w.schedule("ACCTPSB");
        update(&mut w, pw, &mw[1], "000007", "7");
        assert_eq!(w.end(pw, 0, 0), 0);
    });
    let (o, _, b) = ctl.next();
    assert_eq!(o, dop::DLI_TAKE_BACK);
    assert_eq!(b, [p.to_be_bytes(), 1u32.to_be_bytes()].concat(), "program {p}, its first read-ahead");
    let mut ans = b.clone();
    ans.extend_from_slice(&1u16.to_be_bytes());
    ctl.stream += 2;
    ctl.s.write_all(&wire::frame(dop::DLI_TAKE_BACK, ctl.stream, &ans)).unwrap();
    // W ends while the program has made no call.
    t.join().unwrap();
    // The program, given 000003 only, reads on with its own calls: W's committed 000007.
    let r = c.call_ahead(p, 1, b"GN  ", &masks[1], &[&[0u8; 16], b"ACCT    (ACCTNO  >=000000)"], 1, 0);
    assert_eq!((r[0].0, &r[0].1[..6]), (0, &b"000005"[..]));
    let n = c.call(p, 1, b"GN  ", 0, &masks[1], &[&[0u8; 16], ssa]);
    assert_eq!((n.rc, &n.areas[0].1[..7]), (0, &b"0000077"[..]));
    assert_eq!(c.end(p, 0, 0), 0);
}

/// A call body as `Client::call` writes it.
fn call_body(prog: u32, func: &[u8; 4], mask: &[u8], areas: &[&[u8]]) -> Vec<u8> {
    let mut b = prog.to_be_bytes().to_vec();
    b.extend_from_slice(&1u16.to_be_bytes());
    b.extend_from_slice(func);
    b.extend_from_slice(&0u64.to_be_bytes());
    wire::put_lp(&mut b, mask);
    wire::put_varint(&mut b, areas.len() as u64);
    for a in areas {
        wire::put_lp(&mut b, a);
    }
    b
}

/// Retrievals that need no lock wait are answered on the connection's task; one that must
/// wait goes on on the blocking pool and stays the program's call in flight: a second call
/// of the program meanwhile is refused (409), other programs are answered, and the waiting
/// call ends as it did on the pool alone (the committed value, after the holder's commit
/// point; spec/dli-programs.md 3.4).
#[test]
fn a_retrieval_that_waits_stays_in_flight_while_others_are_answered() {
    retrieval_that_waits(false);
}

/// The same with DLI_CALL_AHEAD frames that ask for no read-ahead, as the library sends every
/// call once the server offers read-ahead (spec/dli-programs.md 3.6): answered with
/// DLI_RESULTS holding the call's result and none ahead.
#[test]
fn a_retrieval_ahead_frame_that_waits_stays_in_flight_while_others_are_answered() {
    retrieval_that_waits(true);
}

fn retrieval_that_waits(ahead: bool) {
    // A DLI_CALL, or a DLI_CALL_AHEAD with all of the last read-ahead given and none asked.
    let (cop, rop) = if ahead { (dop::DLI_CALL_AHEAD, dop::DLI_RESULTS) } else { (dop::DLI_CALL, dop::DLI_RESULT) };
    let body = |p: u32, f: &[u8; 4], m: &[u8], a: &[&[u8]]| {
        let mut b = call_body(p, f, m, a);
        if ahead {
            b.extend_from_slice(&[0xFF, 0xFF, 0, 0]);
        }
        b
    };
    let d = tmp(if ahead { "inline-ahead" } else { "inline" });
    let app = app(&d, None);
    let a = serve(app.clone(), None);
    let mut c1 = Client::tcp(a, "k-batch", "S1");
    load(&mut c1, &[("A00001", "100"), ("A00002", "200")]);
    let (p1, m1) = c1.schedule("ACCTPSB");
    update(&mut c1, p1, &m1[1], "A00001", "111");
    let mut c2 = Client::tcp(a, "k-batch", "S2");
    let (p2, m2) = c2.schedule("ACCTPSB");
    // Program 2: GU of A00001 (waits for program 1), then at once a second call of it.
    let before = waits(&app);
    c2.s.write_all(&wire::frame(cop, 101, &body(p2, b"GU  ", &m2[1], &[&[0u8; 16], &q("A00001")]))).unwrap();
    until_waits(&app, before + 1);
    c2.s.write_all(&wire::frame(cop, 103, &body(p2, b"GU  ", &m2[1], &[&[0u8; 16], &q("A00002")]))).unwrap();
    let next = |c: &mut Client| loop {
        if let Some((f, n)) = wire::parse(&c.buf, 1 << 24).unwrap() {
            c.buf.drain(..n);
            return (f.stream, f.op, f.body);
        }
        let mut b = [0u8; 8192];
        let n = c.s.read(&mut b).unwrap();
        assert!(n > 0, "the server closed the connection");
        c.buf.extend_from_slice(&b[..n]);
    };
    let (s, o, b) = next(&mut c2);
    assert_eq!((s, o), (103, op::ERROR), "{}", String::from_utf8_lossy(&b));
    assert_eq!(u16::from_be_bytes([b[0], b[1]]), 409);
    // Another connection's program is answered meanwhile, inline.
    let mut c3 = Client::tcp(a, "k-batch", "S3");
    let (p3, m3) = c3.schedule("ACCTPSB");
    assert_eq!(read(&mut c3, p3, &m3[1], "A00002"), (0, "200".into()));
    assert_eq!(c3.end(p3, 0, 0), 0);
    // Program 1's commit point: program 2's call ends with the committed value.
    assert_eq!(c1.end(p1, 0, 0), 0);
    let (s, o, b) = next(&mut c2);
    assert_eq!((s, o), (101, rop), "{}", String::from_utf8_lossy(&b));
    let first;
    let b = if ahead {
        let mut r = wire::Rd::new(&b);
        first = r.lp().unwrap().to_vec();
        assert_eq!(r.varint().unwrap(), 0, "no results ahead");
        &first[..]
    } else {
        &b[..]
    };
    let mut r = wire::Rd::new(b);
    assert_eq!(r.u32().unwrap(), 0);
    let _ = (r.lp().unwrap(), r.varint().unwrap(), r.lp().unwrap(), r.varint().unwrap(), r.varint().unwrap());
    assert_eq!(String::from_utf8_lossy(&r.lp().unwrap()[6..]).trim_end(), "111");
    // The program is free again.
    assert_eq!(read(&mut c2, p2, &m2[1], "A00002"), (0, "200".into()));
    assert_eq!(c2.end(p2, 0, 0), 0);
    let _ = std::fs::remove_dir_all(&d);
}

/// A REPL of the segment a hold walk's last given result returned, sent with `ahead` 0xFFFF
/// (spec/dli-programs.md 3.6, "A read-ahead across a REPL"): the server carries the
/// read-ahead on, answers the REPL's own status, and the program's next GHNs are the results
/// already read, with the REPL in effect for the segment it replaced (IMS 15 Application
/// Programming APIs, "REPL call": a get hold call first; "GN/GHN call": the sequence).
#[test]
fn a_repl_keeps_the_read_ahead_of_a_hold_walk() {
    let d = tmp("keep");
    let app = app(&d, None);
    let a = serve(app.clone(), None);
    let (mut c, _) = Client::start_with(Box::new(std::net::TcpStream::connect(a).unwrap()), "k-batch", "S-KEEP", &[("dli_read_ahead", "64")]);
    let keys = ["000001", "000003", "000005", "000007", "000009"];
    load(&mut c, &keys.iter().map(|k| (*k, "1")).collect::<Vec<_>>());
    let mut ctl = Client::tcp(a, "k-batch", "S-KEEP");
    ctl.watch();
    let (p, masks) = c.schedule("ACCTPSB");
    let ssa: &[u8] = b"ACCT     ";
    // 000001 and 000003 .. 000009, GB ahead; the program was given 000003 and 000005.
    let r = c.call_ahead(p, 1, b"GHN ", &masks[1], &[&[0u8; 16], ssa], 0xFFFF, 64);
    assert_eq!(r.len(), 6);
    let mut io = r[2].1.clone();
    assert_eq!(&io[..6], b"000005");
    io[6] = b'9';
    let (rc0, kept) = c.repl_keep(p, 1, &masks[1], &io, 2);
    assert_eq!((rc0, kept), (0, true));
    // Another REPL, of 000007 after one more result given.
    let mut io = r[3].1.clone();
    io[6] = b'8';
    assert_eq!(c.repl_keep(p, 1, &masks[1], &io, 3), (0, true));
    // The program makes another call: GHN is the next after 000007: 000009.
    let n = c.call_ahead(p, 1, b"GHN ", &masks[1], &[&[0u8; 16], ssa], 3, 0);
    assert_eq!((n[0].0, &n[0].1[..6]), (0, &b"000009"[..]));
    assert_eq!(c.end(p, 0, 0), 0);
    // Committed: both replaced segments have their new data.
    let mut v = Client::tcp(a, "k-batch", "S-KEEP-V");
    let (pv, mv) = v.schedule("ACCTPSB");
    assert_eq!(read(&mut v, pv, &mv[1], "000005"), (0, "9".to_string()));
    assert_eq!(read(&mut v, pv, &mv[1], "000007"), (0, "8".to_string()));
    assert_eq!(v.end(pv, 0, 0), 0);
    drop(ctl);
}

/// CPU time of this thread and of the process, in nanoseconds.
fn cpu_ns() -> (u64, u64) {
    let get = |clock| {
        let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        // SAFETY: `ts` is a valid timespec the call fills.
        unsafe { libc::clock_gettime(clock, &mut ts) };
        ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
    };
    (get(libc::CLOCK_THREAD_CPUTIME_ID), get(libc::CLOCK_PROCESS_CPUTIME_ID))
}

/// The bench's batch-update through the server's frames, to see what a warm update costs the
/// server beyond the engine: GHN walks run ahead, each REPL a DLI_CALL_AHEAD with the count of
/// results given, a commit point every 100. Prints the process's CPU minus the client thread's,
/// per update (the server's runtime and engine; plain TCP, no TLS). For profiling:
/// `BATCH_ACCTS=30000 BATCH_PASSES=4 cargo test --release -p oliviadb-server --test dli_programs
/// batch_update_server_cost -- --ignored --nocapture`.
#[test]
#[ignore = "profiling: BATCH_ACCTS, BATCH_PASSES; prints"]
fn batch_update_server_cost() {
    let env = |k: &str, d: usize| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
    let (n, passes) = (env("BATCH_ACCTS", 30000), env("BATCH_PASSES", 4));
    let d = tmp("batchcost");
    let app = app(&d, None);
    let a = serve(app.clone(), None);
    let (mut c, _) = Client::start_with(Box::new(std::net::TcpStream::connect(a).unwrap()), "k-batch", "S-COST", &[("dli_read_ahead", "99")]);
    let keys: Vec<String> = (0..n).map(|i| format!("{:06}", i * 2 + 1)).collect();
    for ch in keys.chunks(5000) {
        load(&mut c, &ch.iter().map(|k| (k.as_str(), "1")).collect::<Vec<_>>());
    }
    // The read-ahead runs only while the session has a control connection that watches.
    let mut ctl = Client::tcp(a, "k-batch", "S-COST");
    ctl.watch();
    let ssa: &[u8] = b"ACCT     ";
    let mut seq = 0u64;
    for pass in 0..passes {
        let (p, masks) = c.schedule("ACCTPSB");
        let (t0, p0) = cpu_ns();
        let w0 = Instant::now();
        let mut done = 0usize;
        let mut buf: Vec<(i32, Vec<u8>)> = vec![];
        let mut given = 0usize;
        let mut from: Option<String> = None;
        while done < n {
            if given >= buf.len() {
                buf = match &from {
                    None => c.call_ahead(p, 1, b"GHN ", &masks[1], &[&[0u8; 16], ssa], 0xFFFF, 99),
                    Some(k) => {
                        let r = c.call(p, 1, b"GU  ", 0, &masks[1], &[&[0u8; 16], &q(k)]);
                        assert_eq!(r.rc, 0);
                        c.call_ahead(p, 1, b"GHN ", &masks[1], &[&[0u8; 16], ssa], 0xFFFF, 99)
                    }
                };
                given = 0;
                from = None;
            }
            let (rc0, io) = &buf[given];
            if *rc0 != 0 {
                break;
            }
            given += 1;
            let mut io = io.clone();
            io[6] = b'0' + (done % 10) as u8;
            let (r, _) = c.repl_keep(p, 1, &masks[1], &io, (given - 1) as u16);
            assert_eq!(r, 0);
            done += 1;
            if done.is_multiple_of(100) {
                seq += 1;
                assert_eq!(c.end(p, 2, seq), 0);
                from = Some(String::from_utf8_lossy(&io[..6]).to_string());
                buf.clear();
            }
        }
        let (t1, p1) = cpu_ns();
        let us = |x: u64| x as f64 / 1000.0 / done as f64;
        eprintln!(
            "pass {pass}: {done} updates, {:.1} us wall, client thread {:.1} us, server (process minus client) {:.1} us CPU per update",
            w0.elapsed().as_micros() as f64 / done as f64,
            us(t1 - t0),
            us((p1 - p0).saturating_sub(t1 - t0))
        );
        assert_eq!(c.end(p, 0, 0), 0);
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// OliviaDB/oliviadb#288: a pattern run that its own byte cap (`pattern_bytes`) cut short is
/// not answered; the ordinary read-ahead of the call is, so the program does not pay a second
/// request for the rest. The expected count is the ordinary read-ahead's: after a GN, the GNs
/// the program makes next (000005, 000007, 000009 and GB; the keys are those loaded below).
#[test]
fn a_pattern_cut_by_its_byte_cap_gives_way_to_the_ordinary_read_ahead() {
    use oliviadb_dli::pattern::{Call, Pattern, Step};
    let d = tmp("pattern-cut");
    let app = app_pattern(&d, None, Some(1));
    let a = serve(app, None);
    let (mut c, ready) =
        Client::start_with(Box::new(std::net::TcpStream::connect(a).unwrap()), "k-batch", "S-PATC", &[("dli_read_ahead", "8"), ("dli_pattern", "1")]);
    assert_eq!(ready.get("dli_pattern").map(String::as_str), Some("1"));
    let keys = ["000001", "000003", "000005", "000007", "000009"];
    load(&mut c, &keys.iter().map(|k| (*k, "1")).collect::<Vec<_>>());
    let (p, masks) = c.schedule("ACCTPSB");
    // The revoking connection read-ahead needs (the pattern test above does the same).
    let mut w = Client::tcp(a, "k-batch", "S-PATC");
    w.watch();
    let gn: &[u8] = b"ACCT     ";
    let step = |repeat| Step { call: Call { func: *b"GN  ", io_len: 16, ssas: vec![gn.to_vec()] }, repeat, times: 0 };
    let pt = Pattern { steps: vec![step(false), step(true)], cycle: false };
    let gu = q("000001");
    let first = c.call(p, 1, b"GU  ", 0, &masks[1], &[&[0u8; 16], &gu]);
    assert_eq!(first.rc, 0);
    let (o, body) = c.call_pattern(p, 1, b"GN  ", &masks[1], &[&[0u8; 16], gn], 8, &pt.encode());
    assert_eq!(o, dop::DLI_RESULTS, "{}", String::from_utf8_lossy(&body));
    let mut r = wire::Rd::new(&body);
    r.lp().unwrap();
    assert_eq!(r.varint().unwrap(), 4, "the whole run, not the one result the pattern's cap allows");
    let _ = std::fs::remove_dir_all(&d);
}

/// A call pattern (spec 3.6, Patterns): offered in READY when asked for and not switched off
/// (`programs.pattern_bytes` 0), run after a call, and a malformed one refused. The results
/// are those of the same calls made one by one.
#[test]
fn call_pattern_frames() {
    use oliviadb_dli::pattern::{Call, Pattern, Step};
    let d = tmp("pattern-wire");
    let off = tmp("pattern-wire-off");
    let app_off = app_pattern(&off, None, Some(0));
    let a_off = serve(app_off, None);
    let (_, ready) =
        Client::start_with(Box::new(std::net::TcpStream::connect(a_off).unwrap()), "k-batch", "S-PAT0", &[("dli_read_ahead", "8"), ("dli_pattern", "1")]);
    assert!(!ready.contains_key("dli_pattern"), "pattern_bytes 0: not offered");
    let app = app(&d, None);
    let a = serve(app.clone(), None);
    let (_, ready) = Client::start_with(Box::new(std::net::TcpStream::connect(a).unwrap()), "k-batch", "S-PAT1", &[("dli_read_ahead", "8")]);
    assert!(!ready.contains_key("dli_pattern"), "not offered unless asked for");
    let (mut c, ready) =
        Client::start_with(Box::new(std::net::TcpStream::connect(a).unwrap()), "k-batch", "S-PAT", &[("dli_read_ahead", "8"), ("dli_pattern", "1")]);
    assert_eq!(ready.get("dli_pattern").map(String::as_str), Some("1"));
    let keys = ["000001", "000003", "000005", "000007", "000009"];
    load(&mut c, &keys.iter().map(|k| (*k, "1")).collect::<Vec<_>>());
    let (p, masks) = c.schedule("ACCTPSB");
    let mut w = Client::tcp(a, "k-batch", "S-PAT");
    w.watch();
    let step =
        |f: &[u8; 4], ssas: &[&[u8]], repeat| Step { call: Call { func: *f, io_len: 16, ssas: ssas.iter().map(|s| s.to_vec()).collect() }, repeat, times: 0 };
    let gn: &[u8] = b"ACCT     ";
    let pt = Pattern { steps: vec![step(b"GU  ", &[&q("000001")], false), step(b"GN  ", &[gn], true)], cycle: false };
    let gu = q("000001");
    let (o, body) = c.call_pattern(p, 1, b"GU  ", &masks[1], &[&[0u8; 16], &gu], 8, &pt.encode());
    assert_eq!(o, dop::DLI_RESULTS, "{}", String::from_utf8_lossy(&body));
    let mut r = wire::Rd::new(&body);
    r.lp().unwrap();
    let n = r.varint().unwrap();
    // 000003, 000005, 000007, 000009 and GB: the GNs the program makes next.
    assert_eq!(n, 5);
    c.settle(p, 0);
    let n1 = c.call(p, 1, b"GN  ", 0, &masks[1], &[&[0u8; 16], gn]);
    assert_eq!((n1.rc, &n1.areas[0].1[..6]), (0, &b"000003"[..]));
    // A pattern with a step that holds is not run, and a malformed one is refused.
    let hold = Pattern { steps: vec![step(b"GU  ", &[&gu], false), step(b"GHN ", &[gn], true)], cycle: false };
    let c0 = c.call_ahead(p, 1, b"GU  ", &masks[1], &[&[0u8; 16], &gu], 0xFFFF, 0);
    assert_eq!(c0.len(), 1);
    let (o, body) = c.call_pattern(p, 1, b"GU  ", &masks[1], &[&[0u8; 16], &gu], 8, &hold.encode());
    assert_eq!(o, dop::DLI_RESULTS);
    let mut r = wire::Rd::new(&body);
    r.lp().unwrap();
    assert_eq!(r.varint().unwrap(), 0, "a step that holds is not run ahead");
    let (o, _) = c.call_pattern(p, 1, b"GU  ", &masks[1], &[&[0u8; 16], &gu], 8, &[7, 7, 7]);
    assert_ne!(o, dop::DLI_RESULTS, "a malformed pattern is refused");
    let _ = std::fs::remove_dir_all(&d);
    let _ = std::fs::remove_dir_all(&off);
}

/// A field as the compact frames carry it against nothing (spec/dli-programs.md 3.9): its
/// length, one run from offset 0 holding all of it.
fn delta_full(b: &[u8]) -> Vec<u8> {
    let mut o = vec![];
    wire::put_varint(&mut o, b.len() as u64);
    if b.is_empty() {
        wire::put_varint(&mut o, 0);
    } else {
        wire::put_varint(&mut o, 1);
        wire::put_varint(&mut o, 0);
        wire::put_lp(&mut o, b);
    }
    o
}

/// A field that equals what the other end holds: its length and no run.
fn delta_same(b: &[u8]) -> Vec<u8> {
    let mut o = vec![];
    wire::put_varint(&mut o, b.len() as u64);
    wire::put_varint(&mut o, 0);
    o
}

/// DLI_CALL_C's body written from spec 3.9: program, PCB, function, sequence number, then the
/// mask and the areas, each as the delta bytes given.
fn compact_body(prog: u64, pcb: u64, func: &[u8; 4], mask: &[u8], areas: &[Vec<u8>]) -> Vec<u8> {
    let mut b = vec![];
    wire::put_varint(&mut b, prog);
    wire::put_varint(&mut b, pcb);
    b.extend_from_slice(func);
    wire::put_varint(&mut b, 0);
    b.extend_from_slice(mask);
    wire::put_varint(&mut b, areas.len() as u64);
    for a in areas {
        b.extend_from_slice(a);
    }
    b
}

/// Compact call frames (issue #202, spec/dli-programs.md 3.9): offered only when HELLO asks;
/// a call that repeats the program's last call on the PCB is the bytes of its header and one
/// length and zero runs per field, and its answer says what changed; the answers carry what the
/// standard ones do. Sizes are counted from the frame layout the spec gives.
#[test]
fn compact_call_frames_carry_the_difference_from_the_last_call() {
    let d = tmp("compact");
    let app = app(&d, None);
    let a = serve(app.clone(), None);
    let (_, ready) = Client::start_with(Box::new(std::net::TcpStream::connect(a).unwrap()), "k-batch", "S-CMP0", &[]);
    assert!(!ready.contains_key("dli_compact"), "not offered unless asked for");
    let (mut c, ready) = Client::start_with(Box::new(std::net::TcpStream::connect(a).unwrap()), "k-batch", "S-CMP", &[("dli_compact", "1")]);
    assert_eq!(ready.get("dli_compact").map(String::as_str), Some("1"));
    load(&mut c, &[("000001", "10"), ("000002", "20")]);
    let (p, masks) = c.schedule("ACCTPSB");
    let io0 = [0u8; 16];
    let ssa = q("000001");
    // The standard call, for what the compact ones must answer the same.
    let std_req = call_body(p, b"GU  ", &masks[1], &[&io0, &ssa]);
    let (o, std_ans) = c.ask(dop::DLI_CALL, &std_req);
    assert_eq!(o, dop::DLI_RESULT);
    // First compact call: nothing is held yet, so every field goes whole.
    let req1 = compact_body(p.into(), 1, b"GU  ", &delta_full(&masks[1]), &[delta_full(&io0), delta_full(&ssa)]);
    let (o, ans1) = c.ask(dop::DLI_CALL_C, &req1);
    assert_eq!(o, dop::DLI_RESULT_C, "{}", String::from_utf8_lossy(&ans1));
    let areas = vec![io0.to_vec(), ssa.clone()];
    let (expanded, shadow) = oliviadb_dli::compact::expand_result(&ans1, (&masks[1], &areas), 1 << 20).unwrap();
    assert_eq!(expanded, std_ans, "the compact answer says what the standard one does");
    // The program's buffers now hold what the call returned: the same call again is a call whose
    // fields all equal what both ends hold.
    let req2 = compact_body(p.into(), 1, b"GU  ", &delta_same(&shadow.mask), &[delta_same(&shadow.areas[0]), delta_same(&shadow.areas[1])]);
    let (o, ans2) = c.ask(dop::DLI_CALL_C, &req2);
    assert_eq!(o, dop::DLI_RESULT_C, "{}", String::from_utf8_lossy(&ans2));
    // Request: prog 1, pcb 1, function 4, sequence number 1, then a length and a run count (1 byte
    // each below 128) for the mask and each area, and the area count.
    let len = |n: usize| if n < 128 { 1 } else { 2 };
    let want_req = 1 + 1 + 4 + 1 + (len(shadow.mask.len()) + 1) + 1 + 2 * 2;
    assert_eq!(req2.len(), want_req);
    // Answer: return code, abend text and bytes used (1 byte each), the mask as a delta, the area
    // count, one area (index and delta: 1 byte, length and run count), the update count and the
    // error text (1 byte each).
    let want_ans = 3 + (len(shadow.mask.len()) + 1) + 1 + 1 + 2 + 2;
    assert_eq!(ans2.len(), want_ans);
    let std2 = c.ask(dop::DLI_CALL, &call_body(p, b"GU  ", &shadow.mask, &[&shadow.areas[0], &shadow.areas[1]])).1;
    println!(
        "compact GU: request {} against {} bytes, answer {} against {}",
        req2.len(),
        call_body(p, b"GU  ", &shadow.mask, &[&shadow.areas[0], &shadow.areas[1]]).len(),
        ans2.len(),
        std2.len()
    );
    assert!(req2.len() * 4 < std_req.len() + 20 && ans2.len() * 2 < std2.len(), "{} {} {} {}", req2.len(), std_req.len(), ans2.len(), std2.len());
    // A call with another key is the bytes that changed: one SSA byte.
    let mut ssa2 = ssa.clone();
    let at = ssa2.len() - 2;
    ssa2[at] = b'2';
    let (_, st) = oliviadb_dli::compact::expand_result(&ans2, (&shadow.mask, &shadow.areas), 1 << 20).unwrap();
    let mut b3 = vec![];
    oliviadb_dli::compact::put_call(
        &mut b3,
        &oliviadb_dli::compact::Call { prog: p, pcb: 1, func: *b"GU  ", seq: 0, mask: st.mask.clone(), areas: vec![st.areas[0].clone(), ssa2.clone()] },
        Some(&st),
    );
    let (o, ans3) = c.ask(dop::DLI_CALL_C, &b3);
    assert_eq!(o, dop::DLI_RESULT_C);
    let (full3, _) = oliviadb_dli::compact::expand_result(&ans3, (&st.mask, &[st.areas[0].clone(), ssa2.clone()]), 1 << 20).unwrap();
    let std3 = c.ask(dop::DLI_CALL, &call_body(p, b"GU  ", &st.mask, &[&st.areas[0], &ssa2])).1;
    assert_eq!(full3, std3);
    assert!(b3.len() < want_req + 8, "{} bytes for one changed key", b3.len());
    // The ahead frame answers as DLI_RESULTS does, compact.
    let mut b4 = vec![];
    let ssa_all = b"ACCT     ".to_vec();
    oliviadb_dli::compact::put_call(
        &mut b4,
        &oliviadb_dli::compact::Call { prog: p, pcb: 1, func: *b"GN  ", seq: 0, mask: st.mask.clone(), areas: vec![st.areas[0].clone(), ssa_all.clone()] },
        None,
    );
    b4.extend_from_slice(&0xFFFFu16.to_be_bytes());
    b4.extend_from_slice(&0u16.to_be_bytes());
    let (o, ans4) = c.ask(dop::DLI_CALL_AHEAD_C, &b4);
    assert_eq!(o, dop::DLI_RESULTS_C, "{}", String::from_utf8_lossy(&ans4));
    let (full4, _) = oliviadb_dli::compact::expand_results(&ans4, (&st.mask, &[st.areas[0].clone(), ssa_all.clone()]), 1 << 20).unwrap();
    let mut r = wire::Rd::new(&full4);
    let first = Client::result(r.lp().unwrap());
    assert_eq!(r.varint().unwrap(), 0);
    assert!(first.rc == 0 || first.rc == rc(b"GB"), "{first:?}");
    // A malformed compact frame is refused, not run.
    assert_eq!(c.refused(dop::DLI_CALL_C, &[1, 1, b'G']), 400);
    assert_eq!(c.end(p, 0, 0), 0);
    // Without HELLO's option the frames are refused (the connection ends).
    let mut c0 = Client::start_with(Box::new(std::net::TcpStream::connect(a).unwrap()), "k-batch", "S-CMP1", &[]).0;
    let (o, _) = c0.ask(dop::DLI_CALL_C, &req1);
    assert_eq!(o, op::ERROR);
}

/// ISRT with command code U through the server, where the lowest of these levels has no
/// position: the levels that have one keep it (Application Programming APIs, IMS 15.5, "U
/// command code", https://www.ibm.com/docs/en/SSEPH2_15.5.0/com.ibm.ims155.doc.apr/ims_ucmdcode.htm;
/// OliviaDB/oliviadb#911).
#[test]
fn isrt_with_u_through_the_server_keeps_the_positions_it_has() {
    for (tag, access) in [("u911h", "(HIDAM,VSAM)"), ("u911d", "(HDAM,VSAM),RMNAME=(OLVHASH1,2,40)")] {
        let d = tmp(tag);
        std::fs::write(
            d.join("library/deepdb.dbd"),
            format!(
                "         DBD   NAME=DEEPDB,ACCESS={access}
         SEGM  NAME=ROOT,PARENT=0,BYTES=8
         FIELD NAME=(RKEY,SEQ,U),BYTES=6,START=1,TYPE=C
         SEGM  NAME=PAR,PARENT=ROOT,BYTES=8
         SEGM  NAME=MID,PARENT=PAR,BYTES=8
         DBDGEN
         FINISH
         END
"
            ),
        )
        .unwrap();
        std::fs::write(
            d.join("library/deepp.psb"),
            "         PCB   TYPE=DB,DBDNAME=DEEPDB,PROCOPT=A,KEYLEN=6
         SENSEG NAME=ROOT,PARENT=0
         SENSEG NAME=PAR,PARENT=ROOT
         SENSEG NAME=MID,PARENT=PAR
         PSBGEN LANG=COBOL,PSBNAME=DEEPP
         END
",
        )
        .unwrap();
        let a = app(&d, None);
        let mut c = Client::tcp(serve(a, None), "k-batch", tag);
        let (p, m) = c.schedule("DEEPP");
        let mask = m[1].clone();
        let mut call = |func: &[u8; 4], areas: &[&[u8]]| {
            let r = c.call(p, 1, func, 0, &mask, areas);
            let io = String::from_utf8_lossy(&r.areas.first().map(|a| a.1.clone()).unwrap_or_default()).trim_end().to_string();
            assert_eq!(r.rc, 0, "{} {r:?}", String::from_utf8_lossy(func));
            io
        };
        let io = [b' '; 8];
        let (r1, r2): (&[u8], &[u8]) = (b"ROOT    (RKEY    = R00001)", b"ROOT    (RKEY    = R00002)");
        for (root, key, pars) in [(r1, "R00001  ", ["P1a     ", "P2b     "]), (r2, "R00002  ", ["Q1x     ", "Q2y     "])] {
            call(b"ISRT", &[key.as_bytes(), b"ROOT     "]);
            for par in pars {
                call(b"ISRT", &[par.as_bytes(), root, b"PAR      "]);
            }
        }
        call(b"GU  ", &[&io, r2]);
        call(b"ISRT", &[b"new     ", b"ROOT    *U ", b"PAR     *U ", b"MID      "]);
        call(b"GU  ", &[&io, r2]);
        call(b"GNP ", &[&io, b"PAR      "]);
        // The MID is under the first PAR of R00002, the root of the position.
        assert_eq!(call(b"GNP ", &[&io, b"MID      "]), "new", "{access}");
    }
}

/// OliviaDB/oliviadb#960: an orderly stop of the server records what the logs of its DL/I store
/// hold (docs/operations.md, CLOSED); a server that is killed leaves no record.
#[test]
fn an_orderly_stop_records_the_dli_store() {
    for (signal, recorded) in [(libc::SIGKILL, false), (libc::SIGTERM, true)] {
        let d = tmp(&format!("closed{signal}"));
        let mut srv = server_process(&d, None);
        let mut c = Client::unix(&d.join("s"), "k-batch", "S-CLOSED");
        load(&mut c, &[("A00001", "100")]);
        drop(c);
        // SAFETY: the process is ours and not yet waited for, so the id is still its own.
        unsafe { libc::kill(srv.0.id() as i32, signal) };
        let _ = srv.0.wait().unwrap();
        assert_eq!(d.join("dli/system/CLOSED").is_file(), recorded, "signal {signal}");
        let _ = std::fs::remove_dir_all(&d);
    }
}

/// The members DLI_LIBRARY gives the holder of `cred`.
fn listing(a: std::net::SocketAddr, cred: &str) -> std::collections::BTreeSet<String> {
    let mut c = Client::tcp(a, cred, "S-LIB");
    let mut b = vec![];
    wire::put_lp(&mut b, b"dli/system");
    let (o, body) = c.ask(dop::DLI_LIBRARY, &b);
    assert_eq!(o, dop::DLI_MEMBERS, "{}", String::from_utf8_lossy(&body));
    let mut r = wire::Rd::new(&body);
    (0..r.varint().unwrap())
        .map(|_| {
            r.u8().unwrap();
            let name = r.str().unwrap().to_string();
            r.take(8).unwrap();
            r.lp().unwrap();
            name
        })
        .collect()
}

/// DLI_LIBRARY gives a principal the PSBs of its grant and the DBDs they use, and scheduling says one text for
/// a PSB that is not granted and one that is not there (spec/dli-programs.md 3).
#[test]
fn the_library_listing_holds_only_what_the_grant_reaches() {
    let d = tmp("granted");
    let app = app(&d, None);
    let a = serve(app.clone(), None);
    let listed = |key: &str| listing(a, key);
    assert_eq!(listed("k-batch"), ["ACCTDB", "ACCTPSB", "LOADPSB"].map(String::from).into());
    assert!(listed("k-viewer").is_empty());
    let mut c = Client::tcp(a, "k-batch", "S-LIB2");
    for psb in ["READPSB", "NOSUCH"] {
        let (o, b) = c.ask(dop::DLI_SCHEDULE, &schedule_body("dli/system", psb));
        assert_eq!(o, op::ERROR);
        let said = String::from_utf8_lossy(&b).into_owned();
        assert!(said.contains(&format!("PSB {psb} is not on the server or not granted to this user")), "{said}");
    }
}

// Whom an entry of `dli.views` and `dli.programs.grants` is for (docs/dli-quickstart.md): the
// principal of its tenant. An entry that names no tenant is for the one tenant the configuration
// names (every API key, and jwt.default_tenant when there is a jwt block), else for nobody.

const ISSUER: &str = "https://login.example";
const AUDIENCE: &str = "https://oliviadb.example";

struct Who {
    keys: Vec<(&'static str, &'static str, &'static str)>,
    jwt: Option<Option<&'static str>>,
    old: bool,
    new: Vec<&'static str>,
}

fn signer() -> ring::signature::Ed25519KeyPair {
    ring::signature::Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap()
}

/// A signed token of principal `batch`; `tenant` none: without the tenant claim.
fn token(tenant: Option<&str>) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let mut claims = serde_json::json!({"iss": ISSUER, "aud": AUDIENCE, "exp": now + 300, "sub": "batch", "scope": "oliviadb.read oliviadb.write"});
    if let Some(t) = tenant {
        claims["oliviadb_tenant"] = t.into();
    }
    let part = |v: &serde_json::Value| b64url(v.to_string().as_bytes());
    let head = part(&serde_json::json!({"alg": "EdDSA", "kid": "k1", "typ": "JWT"}));
    let body = part(&claims);
    let sig = signer().sign(format!("{head}.{body}").as_bytes());
    format!("{head}.{body}.{}", b64url(sig.as_ref()))
}

/// A server with `who.keys` (key, tenant, principal) and principal `batch` in the old-form
/// entries (`who.old`) and in those of the tenants `who.new`, for programs and for a view.
fn tenants(d: &Path, who: &Who) -> Arc<App> {
    let psbs = || vec!["ACCTPSB".to_string(), "LOADPSB".to_string()];
    let mut grants = HashMap::new();
    if who.old {
        grants.insert("batch".to_string(), psbs());
    }
    let tenant_grants = who.new.iter().map(|t| ((t.to_string(), "batch".to_string()), psbs())).collect();
    let cfg = DliConfig {
        store: d.join("system"),
        store_name: "dli/system".into(),
        library: d.join("library"),
        databases: vec![],
        runtime: oliviadb_dli::Runtime::ASCII_BE,
        views: if who.old { vec![("batch".into(), d.join("view.psb"))] } else { vec![] },
        tenant_views: who.new.iter().map(|t| (t.to_string(), "batch".to_string(), d.join("view.psb"))).collect(),
        randomizers: vec![("*".into(), "OLVHASH1".into())],
        mapping: None,
        programs: Some(ProgramsConfig { grants, tenant_grants, ..Default::default() }),
    };
    let dli = Dli::open(&cfg).unwrap();
    let mem = Arc::new(Memory::open(Config::new(d.join("mem"), oliviadb_testkit::key("master-4"))).unwrap());
    let keys = who
        .keys
        .iter()
        .map(|(k, t, p)| ApiKey {
            id: None,
            expires_ms: None,
            sha256: sha256(k.as_bytes()),
            identity: Identity { tenant: t.to_string(), ..identity(p) },
            attrs: HashMap::new(),
            act_for: vec![],
        })
        .collect();
    let jwt = who.jwt.map(|default| JwtConfig {
        issuer: ISSUER.into(),
        audience: AUDIENCE.into(),
        jwks: serde_json::json!({"keys": [{"kty": "OKP", "crv": "Ed25519", "kid": "k1", "x": b64url(signer().public_key().as_ref())}]}),
        tenant_claim: "oliviadb_tenant".into(),
        default_tenant: default.map(String::from),
        teams_claim: "groups".into(),
        ..Default::default()
    });
    let mut a = App::new(Core::new(mem), AuthConfig { jwt, api_keys: keys }, Arc::new(MemoryOnly));
    a.dli = Some(Arc::new(dli));
    Arc::new(a)
}

/// Whether `cred` schedules ACCTPSB, reads the view's listing over native and over `/v1/dli/`:
/// all three must agree.
fn allowed(app: &Arc<App>, a: std::net::SocketAddr, cred: &str, tenant: &str) -> bool {
    let mut c = Client::tcp(a, cred, "S-T");
    let (op_, b) = c.ask(dop::DLI_SCHEDULE, &schedule_body("", "ACCTPSB"));
    let program = op_ == dop::DLI_SCHEDULED;
    if !program {
        assert_eq!((op_, u16::from_be_bytes([b[0], b[1]])), (op::ERROR, 403));
    }
    let mut get = vec![wire::route::DLI];
    wire::put_lp(&mut get, b"ACCTDB/ACCT");
    wire::put_map(&mut get, &BTreeMap::new());
    wire::put_lp(&mut get, b"");
    let (op_, b) = c.ask(op::REQUEST, &get);
    let native = op_ != op::ERROR;
    if !native {
        assert_eq!(u16::from_be_bytes([b[0], b[1]]), 403, "{}", String::from_utf8_lossy(&b));
    }
    let caller = Caller { identity: Identity { tenant: tenant.into(), ..identity("batch") }, user: None, attrs: HashMap::new(), method: "key", key_id: None };
    let http = match oliviadb_server::dli::handle(app, &caller, "GET", "/v1/dli/ACCTDB/ACCT", &BTreeMap::new()).unwrap() {
        Ok((200, _)) => true,
        Err(p) if p.status == 403 => false,
        other => panic!("{:?}", other.map(|x| x.0).map_err(|p| p.status)),
    };
    assert_eq!((native, http), (program, program), "tenant {tenant}: the program, the native read and the HTTP read differ");
    program
}

fn notices(app: &Arc<App>) -> String {
    app.dli.as_ref().unwrap().notices(app).into_iter().map(|n| n.1).collect::<Vec<_>>().join("\n")
}

#[test]
fn a_grant_is_for_the_principal_of_its_tenant() {
    let d = tmp("tn");
    let app = tenants(&d, &Who { keys: vec![("k-t", "t", "batch"), ("k-u", "u", "batch")], jwt: None, old: false, new: vec!["t"] });
    let a = serve(app.clone(), None);
    assert!(allowed(&app, a, "k-t", "t"));
    assert!(!allowed(&app, a, "k-u", "u"));
    assert!(listing(a, "k-t").contains("ACCTPSB"));
    assert!(listing(a, "k-u").is_empty(), "the library listing is for the principal of its tenant too");
    // Told as information only: the key of tenant u gets nothing (OliviaDB/oliviadb#1065).
    let told = app.dli.as_ref().unwrap().notices(&app);
    assert!(!told.is_empty() && told.iter().all(|(w, m)| !w && m.contains("nothing for tenant u, principal batch")), "{told:?}");
    let _ = std::fs::remove_dir_all(&d);
}

/// A tenant no key and no default_tenant names is most often a typo (OliviaDB/oliviadb#1065).
#[test]
fn an_entry_for_a_tenant_nothing_names_is_told() {
    for (jwt, warning) in [(None, true), (Some(Some("t")), false)] {
        let d = tmp(if warning { "ghost" } else { "ghost-jwt" });
        let app = tenants(&d, &Who { keys: vec![("k-t", "t", "batch")], jwt, old: false, new: vec!["t", "ghost"] });
        let told = app.dli.as_ref().unwrap().notices(&app);
        let about: Vec<_> = told.iter().filter(|(_, m)| m.contains("tenant ghost")).collect();
        assert_eq!(about.len(), 2, "one for dli.views, one for dli.programs.grants: {told:?}");
        assert!(about.iter().all(|(w, m)| *w == warning && m.contains("they name: t")), "{told:?}");
        assert!(!told.iter().any(|(_, m)| m.contains("tenant t,")), "{told:?}");
        let _ = std::fs::remove_dir_all(&d);
    }
}

/// A key whose principal has entries for other tenants only gets nothing from them: told as
/// information, for the database view and the program grants alike (OliviaDB/oliviadb#1065).
#[test]
fn a_key_left_out_of_the_entries_of_its_principal_is_told() {
    let d = tmp("left-out");
    let app = tenants(&d, &Who { keys: vec![("k-t", "t", "batch"), ("k-u", "u", "batch"), ("k-o", "u", "other")], jwt: None, old: false, new: vec!["t"] });
    let told = app.dli.as_ref().unwrap().notices(&app);
    let about: Vec<_> = told.iter().filter(|(_, m)| m.contains("tenant u, principal batch")).collect();
    assert_eq!(about.len(), 2, "one for dli.views, one for dli.programs.grants: {told:?}");
    assert!(about.iter().all(|(w, m)| !*w && m.contains("for tenant t only")), "{told:?}");
    assert!(!told.iter().any(|(_, m)| m.contains("tenant t, principal") || m.contains("principal other")), "{told:?}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn an_entry_without_a_tenant_needs_one_tenant_in_the_configuration() {
    let d = tmp("old2");
    let app = tenants(&d, &Who { keys: vec![("k-t", "t", "batch"), ("k-u", "u", "other")], jwt: None, old: true, new: vec![] });
    let a = serve(app.clone(), None);
    assert!(!allowed(&app, a, "k-t", "t"));
    let n = notices(&app);
    assert!(n.contains("dli.programs.grants.batch names no tenant: grants nothing, because API keys name tenants t and u"), "{n}");
    // The line names the image's variable too (OliviaDB/oliviadb#1107).
    assert!(n.contains("set OLIVIADB_DLI_TENANT"), "{n}");
    assert!(n.contains(r#"write "grants": {"TENANT": {"batch": ["ACCTPSB","LOADPSB"]}}"#), "{n}");
    assert!(n.contains(r#"dli.views.batch names no tenant: grants nothing"#) && n.contains(r#"write "views": {"TENANT": {"batch": ""#), "{n}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn with_tokens_an_entry_without_a_tenant_is_for_the_default_tenant() {
    let d = tmp("jwt");
    let app = tenants(&d, &Who { keys: vec![], jwt: Some(Some("t")), old: true, new: vec![] });
    let a = serve(app.clone(), None);
    assert!(allowed(&app, a, &token(Some("t")), "t"));
    assert!(allowed(&app, a, &token(None), "t"));
    assert!(!allowed(&app, a, &token(Some("u")), "u"));
    let n = notices(&app);
    assert!(n.contains("dli.programs.grants.batch names no tenant: bound to tenant t, because every API key and jwt.default_tenant name it"), "{n}");
    assert!(n.contains(r#"write "grants": {"t": {"batch": ["ACCTPSB","LOADPSB"]}}"#), "{n}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn tokens_without_a_default_tenant_leave_an_entry_without_a_tenant_to_nobody() {
    let d = tmp("jwtn");
    let app = tenants(&d, &Who { keys: vec![("k-t", "t", "batch")], jwt: Some(None), old: true, new: vec![] });
    let a = serve(app.clone(), None);
    assert!(!allowed(&app, a, &token(Some("t")), "t"));
    assert!(!allowed(&app, a, "k-t", "t"));
    assert!(notices(&app).contains("grants nothing, because jwt has no default_tenant"));
    let _ = std::fs::remove_dir_all(&d);
}

/// A reload of the API keys that brings a second tenant takes the entries without a tenant away,
/// and one that takes it out again gives them back.
#[test]
fn a_reload_of_the_keys_binds_entries_without_a_tenant_again() {
    let d = tmp("reload");
    let file = d.join("config.json");
    let keys = |tenants: &[&str]| {
        let list: Vec<_> = tenants
            .iter()
            .map(|t| serde_json::json!({"sha256": sha256(format!("k-{t}").as_bytes()).iter().map(|b| format!("{b:02x}")).collect::<String>(), "tenant": t, "principal": "batch", "profiles": ["read", "write"]}))
            .collect();
        std::fs::write(&file, serde_json::json!({"listen": "127.0.0.1:0", "dir": "data", "api_keys": list}).to_string()).unwrap();
    };
    keys(&["t"]);
    let app = tenants(&d, &Who { keys: vec![("k-t", "t", "batch")], jwt: None, old: true, new: vec![] });
    let app = Arc::new(Arc::into_inner(app).unwrap().with_config_path(file.clone()));
    let a = serve(app.clone(), None);
    assert!(allowed(&app, a, "k-t", "t"));
    keys(&["t", "u"]);
    app.reload_api_keys("test", None).unwrap();
    assert!(!allowed(&app, a, "k-t", "t"));
    assert!(!allowed(&app, a, "k-u", "u"));
    assert!(notices(&app).contains("grants nothing, because API keys name tenants t and u"));
    keys(&["t"]);
    app.reload_api_keys("test", None).unwrap();
    assert!(allowed(&app, a, "k-t", "t"));
    let _ = std::fs::remove_dir_all(&d);
}

/// Both forms of the configuration file, and the line a server writes about an old one at start.
#[test]
fn the_server_reads_both_forms_and_says_what_an_old_entry_is_bound_to() {
    let d = tmp("form");
    let key = sha256(b"k-batch").iter().map(|b| format!("{b:02x}")).collect::<String>();
    let cfg = format!(
        r#"{{"listen": "127.0.0.1:0", "dir": "data",
 "api_keys": [{{"sha256": "{key}", "tenant": "t", "principal": "batch", "profiles": ["read", "write"]}}],
 "dli": {{"store": "dli/system", "library": "library", "runtime": "ascii-be",
          "views": {{"t": {{"batch": "view.psb"}}}},
          "programs": {{"unix": "s", "grants": {{"batch": ["ACCTPSB"], "t": {{"other": ["READPSB"]}}}}}}}}}}"#
    );
    std::fs::write(d.join("config.json"), cfg).unwrap();
    let mut c = std::process::Command::new(env!("CARGO_BIN_EXE_oliviadb-server"));
    c.arg("--config").arg("config.json").current_dir(&d).stderr(std::fs::File::create(d.join("server.log")).unwrap());
    let _server = Proc(c.spawn().unwrap());
    let t0 = Instant::now();
    while std::os::unix::net::UnixStream::connect(d.join("s")).is_err() {
        assert!(t0.elapsed() < Duration::from_secs(60), "the server did not start");
        std::thread::yield_now();
    }
    let mut c = Client::unix(&d.join("s"), "k-batch", "S-F");
    c.schedule("ACCTPSB");
    let log = std::fs::read_to_string(d.join("server.log")).unwrap();
    assert!(
        log.contains(
            r#"dli.programs.grants.batch names no tenant: bound to tenant t, because every API key names it; write "grants": {"t": {"batch": ["ACCTPSB"]}}"#
        ),
        "{log}"
    );
    assert!(log.contains("other of tenant t: READPSB"), "{log}");
    let _ = std::fs::remove_dir_all(&d);
}

/// `GET /v1/admin/check` names each entry without a tenant, what became of it, and what to write.
#[test]
fn the_check_names_an_entry_without_a_tenant() {
    let d = tmp("check");
    let app = tenants(&d, &Who { keys: vec![("k-t", "t", "batch"), ("k-u", "u", "admin")], jwt: None, old: true, new: vec![] });
    let mut keys = app.auth.api_keys.clone();
    keys[1].identity.profiles = vec![Profile::Admin];
    let mut inner = Arc::into_inner(app).unwrap();
    inner.auth.api_keys = keys;
    let app = Arc::new(inner);
    let rt = tokio::runtime::Runtime::new().unwrap();
    let l = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let a = l.local_addr().unwrap();
    rt.spawn(oliviadb_server::serve(app, l, None));
    let mut s = std::net::TcpStream::connect(a).unwrap();
    s.write_all(b"GET /v1/admin/check HTTP/1.1\r\nhost: test\r\nauthorization: Token k-u\r\nconnection: close\r\n\r\n").unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    assert!(out.starts_with("HTTP/1.1 200"), "{out}");
    assert!(out.contains("dli-access") && out.contains("dli.views.batch names no tenant: grants nothing, because API keys name tenants t and u"), "{out}");
    let _ = std::fs::remove_dir_all(&d);
}

/// A key without the write scope reads through a PSB that only reads, and does not schedule one
/// that can change data, though it is granted it; the start and the check name the key and the
/// scopes to give it. Which PROCOPT changes data: IMS 15.5 System Utilities, PSB generation,
/// PCB statement (A, I, R, D, L and LS; G and GO do not).
#[test]
fn a_key_that_only_reads_schedules_no_psb_that_changes_data() {
    let d = tmp("scope");
    for (name, procopt) in [("gopsb", "GO"), ("apsb", "A"), ("ipsb", "I"), ("rpsb", "R"), ("dpsb", "D")] {
        let text = PSB.replace("ACCTPSB", &name.to_ascii_uppercase()).replace("PROCOPT=A", &format!("PROCOPT={procopt}"));
        std::fs::write(d.join(format!("library/{name}.psb")), text).unwrap();
    }
    // The PCB only reads; a sensitive segment of it replaces.
    let seg = OTHER.replace("READPSB", "SEGPSB").replace("NAME=ACCT,PARENT=0", "NAME=ACCT,PARENT=0,PROCOPT=R");
    std::fs::write(d.join("library/segpsb.psb"), seg).unwrap();
    let names = ["READPSB", "GOPSB", "ACCTPSB", "LOADPSB", "APSB", "IPSB", "RPSB", "DPSB", "SEGPSB"];
    let app = tenants(&d, &Who { keys: vec![("k-ro", "t", "batch"), ("k-rw", "t", "batch")], jwt: None, old: false, new: vec!["t"] });
    let mut inner = Arc::into_inner(app).unwrap();
    inner.auth.api_keys[0].identity.profiles = vec![Profile::Read];
    let mut dli = Arc::into_inner(inner.dli.take().unwrap()).unwrap();
    dli.programs.as_mut().unwrap().tenant_grants.insert(("t".into(), "batch".into()), names.map(String::from).to_vec());
    inner.dli = Some(Arc::new(dli));
    let app = Arc::new(inner);
    let a = serve(app.clone(), None);
    let mut ro = Client::tcp(a, "k-ro", "S-RO");
    let mut rw = Client::tcp(a, "k-rw", "S-RW");
    for psb in names {
        let (o, b) = ro.ask(dop::DLI_SCHEDULE, &schedule_body("", psb));
        if matches!(psb, "READPSB" | "GOPSB") {
            assert_eq!(o, dop::DLI_SCHEDULED, "{psb}: {}", String::from_utf8_lossy(&b));
        } else {
            let text = String::from_utf8_lossy(&b).into_owned();
            assert_eq!((o, u16::from_be_bytes([b[0], b[1]])), (op::ERROR, 403), "{psb}: {text}");
            assert!(text.contains("needs the write scope (oliviadb.write)"), "{psb}: {text}");
            rw.schedule(psb);
        }
    }
    let n = notices(&app);
    assert!(n.contains("(tenant t, principal batch) is granted ACCTPSB APSB DPSB IPSB LOADPSB RPSB SEGPSB, which can change data"), "{n}");
    assert!(n.contains(r#"give the key "scopes": ["read","write"]"#), "{n}");
    let _ = std::fs::remove_dir_all(&d);
}

/// oliviadb-server with `schema` in its configuration: the profiles `for program` hold for the
/// programs, as under `oliviadb serve --schema` (docs/operations.md, "Programs under access
/// profiles"). `profile` is the body of ACCTPSB's; READPSB has none.
fn profiled_server(d: &Path, environment: &str, profile: &str) -> Proc {
    let dbd = std::sync::Arc::new(oliviadb_dli::dbd::Dbd::parse(DBD).unwrap());
    let aggregate = oliviadb_schema::fmt::format(&oliviadb_dli::ir::library("t", 1, &[dbd], &[]));
    std::fs::write(d.join("schema.olv"), format!("{aggregate}\nprofile ACCTPSB for program \"ACCTPSB\" {{\n{profile}}}\n")).unwrap();
    let key = sha256(b"k-batch").iter().map(|b| format!("{b:02x}")).collect::<String>();
    let cfg = format!(
        r#"{{"listen": "127.0.0.1:0", "dir": "data", "schema": "schema.olv", "environment": "{environment}",
 "api_keys": [{{"sha256": "{key}", "tenant": "t", "principal": "batch", "profiles": ["read", "write"]}}],
 "dli": {{"store": "dli/system", "library": "library", "runtime": "ascii-be",
          "programs": {{"unix": "s", "grants": {{"batch": ["ACCTPSB", "READPSB"]}}}}}}}}"#
    );
    std::fs::write(d.join("config.json"), cfg).unwrap();
    let mut c = std::process::Command::new(env!("CARGO_BIN_EXE_oliviadb-server"));
    c.arg("--config").arg("config.json").current_dir(d).stderr(std::fs::File::create(d.join("server.log")).unwrap());
    let child = c.spawn().unwrap();
    let t0 = Instant::now();
    while std::os::unix::net::UnixStream::connect(d.join("s")).is_err() {
        assert!(t0.elapsed() < Duration::from_secs(60), "the server did not start: {}", std::fs::read_to_string(d.join("server.log")).unwrap_or_default());
        std::thread::yield_now();
    }
    Proc(child)
}

/// A profile that grants get, list and insert leaves a PCB with PROCOPT GI: REPL and DLET get
/// AM (IMS 15 DL/I status codes, AM: the call function is not compatible with the PROCOPT).
const NO_CHANGE: &str = "  get ACCTDB/{ACCTNO}\n  list ACCTDB\n  insert ACCTDB\n";

#[test]
fn a_program_runs_under_the_profile_of_its_psb() {
    let d = tmp("profile");
    let _srv = profiled_server(&d, "production", NO_CHANGE);
    let mut c = Client::unix(&d.join("s"), "k-batch", "S-PROF");
    load(&mut c, &[("A00001", "100")]);
    let (p, m) = c.schedule("ACCTPSB");
    for (func, io) in [(b"REPL", Some("A00001999       ")), (b"DLET", None)] {
        let r = c.call(p, 1, b"GHU ", 0, &m[1], &[&[0u8; 16], &q("A00001")]);
        assert_eq!(r.rc, 0, "{r:?}");
        let held = r.areas[0].1.clone();
        let area = io.map_or(held, |io| io.as_bytes().to_vec());
        let r = c.call(p, 1, func, 0, &m[1], &[&area]);
        assert_eq!(r.rc, rc(b"AM"), "{r:?}");
    }
    assert_eq!(c.end(p, 0, 0), 0);
    let (p, m) = c.schedule("ACCTPSB");
    assert_eq!(read(&mut c, p, &m[1], "A00001"), (0, "100".to_string()));
    // A production server schedules no program without a profile.
    let (o, b) = c.ask(dop::DLI_SCHEDULE, &schedule_body("", "READPSB"));
    assert_eq!(o, op::ERROR);
    // The problem document is JSON: its quotes are escaped.
    let why = String::from_utf8_lossy(&b).replace("\\\"", "\"");
    assert!(why.contains("program READPSB has no access profile"), "{why}");
    // The next step, and nothing of the schema but the caller's own PSB (OliviaDB/oliviadb#1146).
    for step in [r#"profile NAME for program "READPSB""#, "oliviadb schema export --lib", r#""environment": "staging""#] {
        assert!(why.contains(step), "{step}: {why}");
    }
    assert!(!why.contains("ACCTPSB"), "{why}");
}

#[test]
fn a_staging_server_records_what_the_program_profile_would_refuse() {
    let d = tmp("observe");
    let _srv = profiled_server(&d, "staging", &format!("  mode observe\n{NO_CHANGE}"));
    let mut c = Client::unix(&d.join("s"), "k-batch", "S-OBS");
    load(&mut c, &[("A00001", "100")]);
    let (p, m) = c.schedule("ACCTPSB");
    update(&mut c, p, &m[1], "A00001", "777");
    assert_eq!(c.end(p, 0, 0), 0);
    let log = std::fs::read_to_string(d.join("server.log")).unwrap();
    assert!(log.lines().any(|l| l.contains("\"observe\":true") && l.contains("ACCTPSB")), "{log}");
}

/// A key with only the write scope reads nothing: it schedules no PSB, not one that only reads,
/// and is not given the library's sources (docs/glossary.md, "Key scope": `read` reads).
#[test]
fn a_key_without_the_read_scope_uses_no_dli_frame() {
    let d = tmp("write-only");
    let app = tenants(&d, &Who { keys: vec![("k-wo", "t", "batch")], jwt: None, old: false, new: vec!["t"] });
    let mut inner = Arc::into_inner(app).unwrap();
    inner.auth.api_keys[0].identity.profiles = vec![Profile::Memory];
    let a = serve(Arc::new(inner), None);
    let mut c = Client::tcp(a, "k-wo", "S-WO");
    for psb in ["ACCTPSB", "LOADPSB"] {
        assert_eq!(c.refused(dop::DLI_SCHEDULE, &schedule_body("", psb)), 403, "{psb}");
    }
    let mut b = vec![];
    wire::put_lp(&mut b, b"");
    assert_eq!(c.refused(dop::DLI_LIBRARY, &b), 403);
}

/// A grant that names a PSB the library does not hold stops the start: the library is read
/// then, and a program that scheduled it would only be refused later (OliviaDB/oliviadb#1101).
#[test]
fn a_grant_of_a_psb_that_is_not_in_the_library_is_refused_at_the_start() {
    let d = std::env::temp_dir().join(format!("oliviadb-dlip-grant-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("library")).unwrap();
    let grants = HashMap::from([("batch".to_string(), vec!["NOPSB".to_string()])]);
    let tenant_grants = HashMap::from([(("t".to_string(), "other".to_string()), vec!["GONEPSB".to_string()])]);
    for (programs, psb, who) in
        [(ProgramsConfig { grants, ..Default::default() }, "NOPSB", "batch"), (ProgramsConfig { tenant_grants, ..Default::default() }, "GONEPSB", "t.other")]
    {
        let cfg = DliConfig {
            store: d.join("system"),
            store_name: "dli/system".into(),
            library: d.join("library"),
            databases: vec![],
            runtime: oliviadb_dli::Runtime::ASCII_BE,
            tenant_views: vec![],
            views: vec![],
            randomizers: vec![],
            mapping: None,
            programs: Some(programs),
        };
        let e = match Dli::open(&cfg) {
            Ok(_) => panic!("{psb}: started"),
            Err(e) => e,
        };
        assert!(e.contains(&format!("dli.programs.grants.{who}: PSB {psb} is not in the library")), "{e}");
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// `native_socket_group` and `dli.programs.unix_group` let a group in: 0660 and that group;
/// without them a socket is its owner's alone (OliviaDB/oliviadb#1149).
#[test]
fn the_operator_may_name_a_group_for_the_sockets() {
    use std::os::unix::fs::MetadataExt;
    let d = tmp("sgrp");
    // SAFETY: getegid has no preconditions.
    let gid = unsafe { libc::getegid() };
    let key = sha256(b"k-batch").iter().map(|b| format!("{b:02x}")).collect::<String>();
    let config = |native: &str, programs: &str| {
        format!(
            r#"{{"listen": "127.0.0.1:0", "dir": "data", "native_socket": "n"{native},
 "api_keys": [{{"sha256": "{key}", "tenant": "t", "principal": "batch", "scopes": ["read", "write"]}}],
 "dli": {{"store": "dli/system", "library": "library", "runtime": "ascii-be",
          "programs": {{"unix": "s"{programs}, "grants": {{"batch": ["ACCTPSB"]}}}}}}}}"#
        )
    };
    let run = |text: String| {
        std::fs::write(d.join("config.json"), text).unwrap();
        let mut c = std::process::Command::new(env!("CARGO_BIN_EXE_oliviadb-server"));
        c.arg("--config").arg("config.json").current_dir(&d).stderr(std::fs::File::create(d.join("server.log")).unwrap());
        Proc(c.spawn().unwrap())
    };
    let log = || std::fs::read_to_string(d.join("server.log")).unwrap_or_default();
    for (native, programs, mode) in
        [(format!(r#", "native_socket_group": {gid}"#), format!(r#", "unix_group": {gid}"#), 0o660), (String::new(), String::new(), 0o600)]
    {
        let srv = run(config(&native, &programs));
        let t0 = Instant::now();
        while !log().contains("listening on") {
            assert!(t0.elapsed() < Duration::from_secs(60), "the server did not start: {}", log());
            std::thread::yield_now();
        }
        for s in ["n", "s"] {
            let m = std::fs::metadata(d.join(s)).unwrap();
            assert_eq!(m.mode() & 0o777, mode, "{s}: {}", log());
            if mode == 0o660 {
                assert_eq!(m.gid(), gid, "{s}");
            }
        }
        drop(srv);
    }
    for (native, programs, says) in [
        (r#", "native_socket_group": "staff""#.to_string(), String::new(), "native_socket_group"),
        (String::new(), r#", "unix_group": -1"#.to_string(), "dli.programs.unix_group"),
    ] {
        let mut p = run(config(&native, &programs));
        assert!(!p.0.wait().unwrap().success(), "{}", log());
        assert!(log().contains(says), "{says}: {}", log());
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// [`tmp`] with a child segment under the account: a database record of several segments.
fn tree_dir(tag: &str) -> PathBuf {
    let d = tmp(tag);
    let child = "         SEGM  NAME=ITEM,PARENT=ACCT,BYTES=16
         FIELD NAME=(ITEMNO,SEQ,U),BYTES=6,START=1,TYPE=C
         FIELD NAME=GEN,BYTES=10,START=7,TYPE=C
         DBDGEN";
    std::fs::write(d.join("library/acctdb.dbd"), DBD.replace("         DBDGEN", child)).unwrap();
    let senseg = |psb: &str| {
        psb.replace("KEYLEN=6", "KEYLEN=12").replace("SENSEG NAME=ACCT,PARENT=0\n", "SENSEG NAME=ACCT,PARENT=0\n         SENSEG NAME=ITEM,PARENT=ACCT\n")
    };
    std::fs::write(d.join("library/acctpsb.psb"), senseg(PSB)).unwrap();
    std::fs::write(d.join("library/loadpsb.psb"), senseg(PSB).replace("ACCTPSB", "LOADPSB").replace("PROCOPT=A", "PROCOPT=L")).unwrap();
    std::fs::write(d.join("library/readpsb.psb"), senseg(OTHER)).unwrap();
    std::fs::write(d.join("view.psb"), senseg(VIEW)).unwrap();
    d
}

const ITEMS: [&str; 3] = ["I00001", "I00002", "I00003"];

/// One account with three items, every segment carrying generation 0.
fn load_record(c: &mut Client) {
    load(c, &[("A00001", "0")]);
    let (p, m) = c.schedule("ACCTPSB");
    for k in ITEMS {
        let io = format!("{k}{:<10}", "0");
        assert_eq!(c.call(p, 1, b"ISRT", 0, &m[1], &[io.as_bytes(), &q("A00001"), b"ITEM     "]).rc, 0);
    }
    assert_eq!(c.end(p, 0, 0), 0);
}

/// Replace the account and each of its items with generation `g`, one unit of work.
fn rewrite_record(c: &mut Client, g: u32) {
    let (p, m) = c.schedule("ACCTPSB");
    update(c, p, &m[1], "A00001", &g.to_string());
    for k in ITEMS {
        assert_eq!(c.call(p, 1, b"GHNP", 0, &m[1], &[&[0u8; 16], b"ITEM     "]).rc, 0);
        let io = format!("{k}{g:<10}");
        assert_eq!(c.call(p, 1, b"REPL", 0, &m[1], &[io.as_bytes()]).rc, 0);
    }
    assert_eq!(c.end(p, 0, 0), 0);
}

/// OliviaDB/oliviadb#1023: a tree read of a database record through the view sees one unit of
/// work, whole, while a program rewrites every segment of the record again and again.
#[test]
fn a_tree_read_of_a_database_record_sees_one_unit_of_work() {
    let d = tree_dir("tree");
    let app = app(&d, None);
    let a = serve(app.clone(), None);
    let mut c = Client::tcp(a, "k-batch", "S1");
    load_record(&mut c);
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let s = stop.clone();
    let writer = std::thread::spawn(move || {
        let mut g = 0;
        while !s.load(std::sync::atomic::Ordering::Relaxed) {
            g += 1;
            rewrite_record(&mut c, g);
        }
        g
    });
    let viewer = Caller { identity: identity("viewer"), user: None, attrs: HashMap::new(), method: "api-key", key_id: None };
    let tree = BTreeMap::from([("tree".to_string(), "true".to_string())]);
    let until = Instant::now() + Duration::from_secs(2);
    let mut reads = 0;
    let mut seen = std::collections::BTreeSet::new();
    while Instant::now() < until {
        let (status, v) = oliviadb_server::dli::handle(&app, &viewer, "GET", "/v1/dli/ACCTDB/ACCT/A00001", &tree).unwrap().unwrap();
        assert_eq!(status, 200);
        let g = v["fields"]["BAL"].as_str().unwrap().to_string();
        let items = v["children"]["ITEM"].as_array().unwrap_or_else(|| panic!("{v}"));
        assert_eq!(items.len(), 3, "{v}");
        for i in items {
            assert_eq!(i["fields"]["GEN"], g.as_str(), "an item of another unit of work: {v}");
        }
        seen.insert(g);
        reads += 1;
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let generations = writer.join().unwrap();
    assert!(reads > 20 && generations > 20 && seen.len() > 5, "too little overlap: {reads} reads, {generations} units of work");
    let _ = std::fs::remove_dir_all(&d);
}

/// OliviaDB/oliviadb#1023, DL/I side: a program that holds a database record (GHU, then GHNP)
/// keeps it until it commits or moves to another record: "when an application program retrieves
/// a segment ... IMS locks the database record for that application" (Application Programming,
/// IMS 15.1, "Preventing a program from updating data: processing options"). Another program's
/// get hold of that record waits, so what the first one reads is one state of the record.
#[test]
fn a_program_reading_a_record_under_a_hold_is_not_changed_under_it() {
    let d = tree_dir("kept");
    let app = app(&d, None);
    let a = serve(app.clone(), None);
    let mut reader = Client::tcp(a, "k-batch", "S1");
    load_record(&mut reader);
    let (p, m) = reader.schedule("ACCTPSB");
    assert_eq!(read_held(&mut reader, p, &m[1], b"GHU ", &q("A00001")), "0");
    let mut writer = Client::tcp(a, "k-batch", "S2");
    let done = answer(move || rewrite_record(&mut writer, 1));
    until_waits(&app, 1);
    for k in ITEMS {
        assert_eq!(read_held(&mut reader, p, &m[1], b"GHNP", b"ITEM     "), "0", "{k}");
    }
    assert!(done.try_recv().is_err(), "the writer did not wait");
    assert_eq!(reader.end(p, 0, 0), 0);
    within(&done);
    let (p, m) = reader.schedule("ACCTPSB");
    assert_eq!(read_held(&mut reader, p, &m[1], b"GHU ", &q("A00001")), "1");
    assert_eq!(reader.end(p, 0, 0), 0);
    let _ = std::fs::remove_dir_all(&d);
}

/// The data after the key of the segment a get hold call returns.
fn read_held(c: &mut Client, p: u32, mask: &[u8], func: &[u8; 4], ssa: &[u8]) -> String {
    let r = c.call(p, 1, func, 0, mask, &[&[0u8; 16], ssa]);
    assert_eq!(r.rc, 0, "{r:?}");
    String::from_utf8_lossy(&r.areas[0].1[6..]).trim_end().to_string()
}
