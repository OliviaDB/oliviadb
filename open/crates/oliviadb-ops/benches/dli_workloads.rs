// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! DL/I workloads on every call path (in process, TCP, the local call path's shared-memory
//! slot with wake and with poll), each checked call by call against a mapping of the same
//! calls to PostgreSQL, at 1 and 16 programs (docs/benchmarks.md, "DL/I calls").
//!
//! Data, described by DBDs: a HIDAM database (ROOT, ORDER under ROOT, ITEM under ORDER) with a
//! secondary index on a root field (XDFLD), and an HDAM database (OLVHASH1) of roots.
//! PostgreSQL: one table per segment, primary key the concatenated key, a foreign key to the
//! parent, an index on the indexed field; each DL/I call is one SQL statement (a BEGIN is sent
//! in the same round trip as the first statement of an update unit), each sync point a COMMIT.
//!
//! The checker: every call's status code and I/O area on each OliviaDB path must equal the
//! PostgreSQL mapping's. The mapping's statuses follow the manuals, not OliviaDB:
//! * found: blank; GU or GNP that finds nothing: GE ("DL/I is unable to find a segment that
//!   satisfies the segment described in a Get", Messages and Codes, Volume 4, GC19-4243-03,
//!   "GE", PDF p.147); GNP returns GE once every dependent of the parent was retrieved
//!   (Application Programming APIs, SC19-3647-04, PDF p.193); an unqualified GN past the
//!   last segment: GB (SC19-3647-04, "GN/GHN call", PDF p.28; GC19-4243-03, "GB", PDF p.146);
//!   an unqualified GN or GNP that returns a segment at a higher level than the one before:
//!   GA, of another type at the same level: GK, the segment returned either way (GC19-4243-03,
//!   "GA" and "GK", PDF p.146-147); REPL or DLET whose I/O area changes the key field: DA
//!   (GC19-4243-03, "DA", PDF p.141), the I/O area of a DLET being the segment the get hold
//!   placed there (SC19-3647-04, "DLET call", PDF p.22);
//!   ISRT of an existing segment: II (GC19-4243-03, "II", PDF p.148); ISRT whose parent is
//!   missing: GE (SC19-3647-04, "ISRT call", PDF p.42).
//! * order: GN returns segments in hierarchic sequence (SC19-3647-04, PDF p.27-28, Figure 1),
//!   roots of a database other than HDAM, PHDAM and DEDB in ascending key sequence (PDF p.29),
//!   twins in the order of their unique sequence field: in PostgreSQL the order of the
//!   concatenated key, a root's key being a prefix of its dependents' keys.
//! * a path call (D command code) returns the segments of the path concatenated in the I/O
//!   area, left-justified (SC19-3647-04, "D command code", PDF p.229; "i/o area", PDF p.31);
//!   it needs PROCOPT P.
//! * GNP searches the dependents of the parent the preceding GU established (PDF p.31).
//!
//! The URLs: https://public.dhe.ibm.com/software/IMS/documentation/ims13pdfs/IMS_13_Application_Programming_APIs.pdf
//! and https://public.dhe.ibm.com/software/IMS/documentation/ims13pdfs/IMS_13_Messages_and_Codes_Volume_4_IMS_Component_Codes.pdf
//!
//! `OLIVIADB_BENCH_PG=postgres://bench:bench@127.0.0.1:55432/bench cargo bench -p oliviadb-ops --bench dli_workloads`
//! (PostgreSQL of bench/compose.yml: `docker compose -f bench/compose.yml up -d --wait postgres`).
//! Env: `OLIVIADB_BENCH_ROOTS` (default 5000), `OLIVIADB_BENCH_OPS` (operations per workload,
//! split over the programs; default 20000), `OLIVIADB_BENCH_WRITE_OPS` (the same for the
//! workloads that end in a sync point; default 2000), `OLIVIADB_BENCH_PROGRAMS` (default "1 16").
//! A difference ends the run with exit code 1 and names the workload, program and call.

use oliviadb_core::rng::Rng;
use oliviadb_dli::{PcbRef, Program, Runtime};
use oliviadb_ops::client::{Client, LocalMode};
use oliviadb_ops::server::{self, Server};
use std::path::PathBuf;
use std::sync::{Arc, Barrier};
use std::time::{Duration, Instant};

const DBD_HIDAM: &str = "         DBD   NAME=BHIDAM,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=ROOT,PARENT=0,BYTES=60
         FIELD NAME=(RK,SEQ,U),BYTES=8,START=1
         FIELD NAME=ACCT,BYTES=8,START=9
         LCHILD NAME=(XSEG,BXIDX),PTR=INDX
         XDFLD NAME=XACCT,SRCH=ACCT
         SEGM  NAME=ORDER,PARENT=ROOT,BYTES=40
         FIELD NAME=(OK,SEQ,U),BYTES=6,START=1
         SEGM  NAME=ITEM,PARENT=ORDER,BYTES=24
         FIELD NAME=(IK,SEQ,U),BYTES=4,START=1
";
const DBD_INDEX: &str = "         DBD   NAME=BXIDX,ACCESS=(INDEX,VSAM)
         SEGM  NAME=XSEG,PARENT=0,BYTES=8
         FIELD NAME=(XK,SEQ,U),BYTES=8,START=1
         LCHILD NAME=(ROOT,BHIDAM),INDEX=XACCT
";
const DBD_HDAM: &str = "         DBD   NAME=BHDAM,ACCESS=(HDAM,VSAM),RMNAME=(OLVHASH1,2,4000)
         SEGM  NAME=HROOT,PARENT=0,BYTES=60
         FIELD NAME=(HK,SEQ,U),BYTES=8,START=1
";
const PSB: &str = "         PCB   TYPE=DB,DBDNAME=BHIDAM,PROCOPT=AP,KEYLEN=18
         SENSEG NAME=ROOT,PARENT=0
         SENSEG NAME=ORDER,PARENT=ROOT
         SENSEG NAME=ITEM,PARENT=ORDER
         PCB   TYPE=DB,DBDNAME=BHDAM,PROCOPT=A,KEYLEN=8
         SENSEG NAME=HROOT,PARENT=0
         PCB   TYPE=DB,DBDNAME=BHIDAM,PROCOPT=G,KEYLEN=8,PROCSEQ=BXIDX
         SENSEG NAME=ROOT,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=BENCHPSB,CMPAT=YES
";
const ORDERS: u64 = 2;
const ITEMS: u64 = 3;
/// The longest path: ROOT + ORDER + ITEM.
const IO_LEN: usize = 124;

// ---- the data ----

fn rk(i: u64) -> String {
    format!("K{i:07}")
}
fn ok(o: u64) -> String {
    format!("O{o:05}")
}
fn ik(k: u64) -> String {
    format!("I{k:03}")
}
/// The indexed field: a permutation of the roots, so that the index order is not the key order.
fn acct(i: u64, roots: u64) -> String {
    format!("A{:07}", (i * 7919 + 13) % roots)
}
fn fill(mut s: String, len: usize, seed: u64) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    while s.len() < len {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        s.push((b'a' + (x % 26) as u8) as char);
    }
    s.into_bytes()
}
fn root_data(i: u64, roots: u64) -> Vec<u8> {
    fill(rk(i) + &acct(i, roots), 60, i)
}
fn hroot_data(i: u64) -> Vec<u8> {
    fill(rk(i), 60, i ^ 0x55)
}
fn order_data(i: u64, o: u64) -> Vec<u8> {
    fill(ok(o), 40, i * 10 + o)
}
fn item_data(i: u64, o: u64, k: u64) -> Vec<u8> {
    fill(ik(k), 24, i * 100 + o * 10 + k)
}

fn ssa(seg: &str, codes: &str, field: &str, value: &str) -> Vec<u8> {
    let mut s = format!("{seg:<8}");
    if !codes.is_empty() {
        s.push('*');
        s.push_str(codes);
    }
    if !field.is_empty() {
        s.push_str(&format!("({field:<8}= {value})"));
    }
    s.into_bytes()
}

/// Each call of a program: its status code and its I/O area (trailing zero bytes cut).
type Rec = Vec<([u8; 2], Vec<u8>)>;
/// An SSA of the bench: segment name, command codes, (field, value) of its qualification.
type Ssa = (String, String, Option<(String, Vec<u8>)>);
type Make<'a> = Box<dyn Fn() -> Box<dyn Dli> + Sync + 'a>;

// ---- the call interface every target implements ----

trait Dli {
    /// One DL/I call on DB PCB `pcb` (1-based); `io` holds the segment for ISRT/REPL and
    /// receives the segment(s) of a Get. Returns the status code.
    fn call(&mut self, func: &str, pcb: usize, io: &mut [u8], ssas: &[&[u8]]) -> [u8; 2];
    fn sync(&mut self);
    /// Put every ITEM back as loaded (after the REPL workload), outside the measurement.
    fn restore(&mut self, roots: u64) {
        for i in 0..roots {
            for o in 1..=ORDERS {
                for k in 1..=ITEMS {
                    let s = [ssa("ROOT", "", "RK", &rk(i)), ssa("ORDER", "", "OK", &ok(o)), ssa("ITEM", "", "IK", &ik(k))];
                    let mut io = vec![0u8; 24];
                    assert_eq!(&self.call("GHU", 1, &mut io, &[&s[0], &s[1], &s[2]]), b"  ");
                    let mut d = item_data(i, o, k);
                    assert_eq!(&self.call("REPL", 1, &mut d, &[]), b"  ");
                }
            }
            if i % 200 == 199 {
                self.sync();
            }
        }
        self.sync();
    }
    fn end(self: Box<Self>);
}

struct InProc {
    srv: Arc<Server>,
    prog: Option<Program>,
    masks: Vec<Vec<u8>>,
}

impl InProc {
    fn new(srv: Arc<Server>) -> InProc {
        let prog = srv.with_system(|sys| sys.schedule("BENCHPSB", Runtime::ASCII_BE).unwrap());
        let masks = (0..3)
            .map(|p| {
                let mut m = vec![0u8; prog.mask_len(PcbRef::Db(p))];
                prog.init_mask(PcbRef::Db(p), &mut m);
                m
            })
            .collect();
        InProc { srv, prog: Some(prog), masks }
    }
}

impl Dli for InProc {
    fn call(&mut self, func: &str, pcb: usize, io: &mut [u8], ssas: &[&[u8]]) -> [u8; 2] {
        let f = format!("{func:<4}");
        let (prog, mask) = (self.prog.as_mut().unwrap(), &mut self.masks[pcb - 1]);
        self.srv.with_system(|sys| prog.call(sys, f.as_bytes(), PcbRef::Db(pcb - 1), mask, io, ssas)).0
    }
    fn sync(&mut self) {
        let prog = self.prog.as_mut().unwrap();
        self.srv.with_system(|sys| prog.sync_point(sys)).unwrap();
    }
    fn end(mut self: Box<Self>) {
        let prog = self.prog.take().unwrap();
        self.srv.with_system(|sys| prog.terminate(sys)).unwrap();
    }
}

struct Net(Client);

fn net(mut c: Client) -> Box<dyn Dli> {
    c.schedule("BENCHPSB").unwrap();
    Box::new(Net(c))
}

impl Dli for Net {
    fn call(&mut self, func: &str, pcb: usize, io: &mut [u8], ssas: &[&[u8]]) -> [u8; 2] {
        let r = self.0.call(func, pcb, io, ssas).unwrap();
        let n = r.io.len().min(io.len());
        io[..n].copy_from_slice(&r.io[..n]);
        r.status.as_bytes().try_into().unwrap()
    }
    fn sync(&mut self) {
        self.0.sync().unwrap();
    }
    fn end(mut self: Box<Self>) {
        self.0.term().unwrap();
    }
}

// ---- the PostgreSQL mapping ----

/// The mapping of the bench's DL/I calls to SQL. Position (PCB 1): the concatenated key of
/// the current segment; parentage: the concatenated key of the segment the last GU returned;
/// the held segment of a GHU, for REPL and DLET.
struct Pg {
    rt: tokio::runtime::Runtime,
    c: tokio_postgres::Client,
    st: Vec<tokio_postgres::Statement>,
    pos: Vec<u8>,
    parent: Vec<u8>,
    held: Option<(&'static str, Vec<u8>)>,
    in_tx: bool,
}

const PG_SCHEMA: &str = "
DROP TABLE IF EXISTS dli_item, dli_order, dli_root, dli_hroot, dli_item_loaded CASCADE;
CREATE TABLE dli_root (ckey bytea PRIMARY KEY, acct bytea NOT NULL, data bytea NOT NULL);
CREATE UNIQUE INDEX dli_root_acct ON dli_root (acct);
CREATE TABLE dli_order (ckey bytea PRIMARY KEY, parent bytea NOT NULL REFERENCES dli_root ON DELETE CASCADE, data bytea NOT NULL);
CREATE TABLE dli_item (ckey bytea PRIMARY KEY, parent bytea NOT NULL REFERENCES dli_order ON DELETE CASCADE, data bytea NOT NULL);
CREATE TABLE dli_hroot (ckey bytea PRIMARY KEY, data bytea NOT NULL);
";

const PG_STATEMENTS: [&str; 12] = [
    /* 0 GU ROOT by key */ "SELECT ckey, data FROM dli_root WHERE ckey = $1",
    /* 1 GU ROOT first */ "SELECT ckey, data FROM dli_root ORDER BY ckey LIMIT 1",
    /* 2 GU path, D on ROOT and ORDER */
    "SELECT i.ckey, r.data || o.data || i.data FROM dli_item i JOIN dli_order o ON o.ckey = i.parent JOIN dli_root r ON r.ckey = o.parent WHERE i.ckey = $1",
    /* 3 GHU ITEM */ "SELECT ckey, data FROM dli_item WHERE ckey = $1 FOR UPDATE",
    /* 4 GU HROOT */ "SELECT ckey, data FROM dli_hroot WHERE ckey = $1",
    /* 5 GU ROOT by XACCT */ "SELECT ckey, data FROM dli_root WHERE acct = $1",
    /* 6 GN */
    "(SELECT ckey, data FROM dli_root WHERE ckey > $1 ORDER BY ckey LIMIT 1) UNION ALL \
     (SELECT ckey, data FROM dli_order WHERE ckey > $1 ORDER BY ckey LIMIT 1) UNION ALL \
     (SELECT ckey, data FROM dli_item WHERE ckey > $1 ORDER BY ckey LIMIT 1) ORDER BY ckey LIMIT 1",
    /* 7 GNP: after $1, below the parent $2 (its dependents' keys start with its key) */
    "(SELECT ckey, data FROM dli_order WHERE ckey > $1 AND ckey < $2 ORDER BY ckey LIMIT 1) UNION ALL \
     (SELECT ckey, data FROM dli_item WHERE ckey > $1 AND ckey < $2 ORDER BY ckey LIMIT 1) ORDER BY ckey LIMIT 1",
    /* 8 REPL ITEM */ "UPDATE dli_item SET data = $2 WHERE ckey = $1",
    /* 9 DLET ITEM */ "DELETE FROM dli_item WHERE ckey = $1",
    /* 10 ISRT ITEM */ "INSERT INTO dli_item (ckey, parent, data) VALUES ($1, $2, $3)",
    /* 11 COMMIT */ "COMMIT",
];

fn pg_connect(url: &str) -> (tokio::runtime::Runtime, tokio_postgres::Client) {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let c = rt.block_on(async {
        let (c, conn) = tokio_postgres::connect(url, tokio_postgres::NoTls).await.unwrap_or_else(|e| panic!("PostgreSQL {url}: {e}"));
        tokio::spawn(async move {
            let _ = conn.await;
        });
        c
    });
    (rt, c)
}

impl Pg {
    fn new(url: &str) -> Pg {
        let (rt, c) = pg_connect(url);
        let st = rt.block_on(async { futures_prepare(&c).await });
        Pg { rt, c, st, pos: vec![], parent: vec![], held: None, in_tx: false }
    }
    /// Run statement `i`; a BEGIN goes in the same round trip when `update` opens a unit.
    fn q(&mut self, i: usize, args: &[&(dyn tokio_postgres::types::ToSql + Sync)], update: bool) -> Result<Vec<tokio_postgres::Row>, tokio_postgres::Error> {
        let begin = update && !self.in_tx;
        let (c, st) = (&self.c, &self.st[i]);
        let r = self.rt.block_on(async {
            if begin {
                let (b, r) = tokio::join!(c.simple_query("BEGIN"), c.query(st, args));
                b.unwrap();
                r
            } else {
                c.query(st, args).await
            }
        });
        if begin {
            self.in_tx = true;
        }
        r
    }
    fn one(&mut self, i: usize, args: &[&(dyn tokio_postgres::types::ToSql + Sync)], update: bool) -> Option<(Vec<u8>, Vec<u8>)> {
        self.q(i, args, update).unwrap().first().map(|r| (r.get(0), r.get(1)))
    }
}

async fn futures_prepare(c: &tokio_postgres::Client) -> Vec<tokio_postgres::Statement> {
    let mut v = vec![];
    for s in PG_STATEMENTS {
        v.push(c.prepare(s).await.unwrap());
    }
    v
}

/// (segment name, command codes, qualification value) of the bench's SSAs.
fn parse_ssa(s: &[u8]) -> Ssa {
    let t = String::from_utf8_lossy(s);
    let name = t[..8].trim().to_string();
    let rest = &t[8..];
    let (codes, qual) = match rest.find('(') {
        Some(p) => (&rest[..p], Some(&rest[p + 1..rest.len() - 1])),
        None => (rest, None),
    };
    let qual = qual.map(|q| (q[..8].trim().to_string(), q.as_bytes()[10..].to_vec()));
    (name, codes.trim_start_matches('*').to_string(), qual)
}

/// The status of an unqualified GN or GNP that moved from `from` to `to` (concatenated keys;
/// the level is given by the key's length here, one segment type per level): GA up a level,
/// else blank.
fn crossing(from: &[u8], to: &[u8]) -> [u8; 2] {
    if !from.is_empty() && to.len() < from.len() { *b"GA" } else { *b"  " }
}

fn put(io: &mut [u8], d: &[u8]) {
    io[..d.len()].copy_from_slice(d);
}

impl Dli for Pg {
    fn call(&mut self, func: &str, pcb: usize, io: &mut [u8], ssas: &[&[u8]]) -> [u8; 2] {
        let p: Vec<_> = ssas.iter().map(|s| parse_ssa(s)).collect();
        let key = |p: &[Ssa]| p.iter().flat_map(|s| s.2.as_ref().unwrap().1.clone()).collect::<Vec<u8>>();
        let hold = func == "GHU";
        let got = match (func, pcb, p.len()) {
            ("GU" | "GHU", 1, 1) if p[0].2.is_none() => self.one(1, &[], false),
            ("GU" | "GHU", 1, 1) => self.one(0, &[&key(&p)], false),
            ("GU" | "GHU", 1, 3) if p[0].1 == "D" && p[1].1 == "D" => self.one(2, &[&key(&p)], false),
            ("GHU", 1, 3) => self.one(3, &[&key(&p)], true),
            ("GU", 2, 1) => self.one(4, &[&key(&p)], false),
            ("GU", 3, 1) => self.one(5, &[&key(&p)], false),
            ("GN", 1, 0) => {
                let pos = self.pos.clone();
                match self.one(6, &[&pos], false) {
                    Some((k, d)) => {
                        let st = crossing(&self.pos, &k);
                        self.pos = k;
                        put(io, &d);
                        return st;
                    }
                    None => return *b"GB",
                }
            }
            ("GNP", 1, 0) => {
                let (pos, mut hi) = (self.pos.clone(), self.parent.clone());
                hi.push(0xFF);
                match self.one(7, &[&pos, &hi], false) {
                    Some((k, d)) => {
                        let st = crossing(&self.pos, &k);
                        self.pos = k;
                        put(io, &d);
                        return st;
                    }
                    None => return *b"GE",
                }
            }
            ("REPL", 1, 0) => {
                let (_, k) = self.held.take().expect("REPL without a held segment");
                if io[..4] != k[k.len() - 4..] {
                    return *b"DA";
                }
                self.q(8, &[&k, &io.to_vec()], true).unwrap();
                return *b"  ";
            }
            ("DLET", 1, 0) => {
                let (_, k) = self.held.take().expect("DLET without a held segment");
                if io[..4] != k[k.len() - 4..] {
                    return *b"DA";
                }
                self.q(9, &[&k], true).unwrap();
                return *b"  ";
            }
            ("ISRT", 1, 3) => {
                let parent = key(&p[..2]);
                let mut k = parent.clone();
                k.extend_from_slice(&io[..4]);
                return match self.q(10, &[&k, &parent, &io.to_vec()], true) {
                    Ok(_) => {
                        self.pos = k;
                        *b"  "
                    }
                    Err(e) => {
                        let code = e.code().cloned();
                        self.rt.block_on(self.c.simple_query("ROLLBACK")).unwrap();
                        self.in_tx = false;
                        match code {
                            Some(c) if c == tokio_postgres::error::SqlState::UNIQUE_VIOLATION => *b"II",
                            Some(c) if c == tokio_postgres::error::SqlState::FOREIGN_KEY_VIOLATION => *b"GE",
                            _ => panic!("ISRT: {e}"),
                        }
                    }
                };
            }
            other => panic!("the PostgreSQL mapping has no {other:?}"),
        };
        match got {
            Some((k, d)) => {
                put(io, &d);
                if pcb == 1 {
                    // Parentage from GU; the bench issues GNP only after a GU.
                    if func != "GN" {
                        self.parent = k.clone();
                    }
                    if hold {
                        self.held = Some(("ITEM", k.clone()));
                    }
                    self.pos = k;
                }
                *b"  "
            }
            None => *b"GE",
        }
    }
    fn sync(&mut self) {
        if self.in_tx {
            let st = self.st[11].clone();
            self.rt.block_on(self.c.execute(&st, &[])).unwrap();
            self.in_tx = false;
        }
    }
    fn restore(&mut self, _roots: u64) {
        self.rt.block_on(self.c.batch_execute("UPDATE dli_item i SET data = l.data FROM dli_item_loaded l WHERE l.ckey = i.ckey")).unwrap();
    }
    fn end(self: Box<Self>) {}
}

fn pg_load(url: &str, roots: u64) {
    let (rt, c) = pg_connect(url);
    rt.block_on(async {
        c.batch_execute(PG_SCHEMA).await.unwrap();
        let (mut rc, mut ra, mut rd, mut hc, mut hd) = (vec![], vec![], vec![], vec![], vec![]);
        let (mut oc, mut op, mut od, mut ic, mut ip, mut id) = (vec![], vec![], vec![], vec![], vec![], vec![]);
        for i in 0..roots {
            rc.push(rk(i).into_bytes());
            ra.push(acct(i, roots).into_bytes());
            rd.push(root_data(i, roots));
            hc.push(rk(i).into_bytes());
            hd.push(hroot_data(i));
            for o in 1..=ORDERS {
                let k = (rk(i) + &ok(o)).into_bytes();
                oc.push(k.clone());
                op.push(rk(i).into_bytes());
                od.push(order_data(i, o));
                for n in 1..=ITEMS {
                    ic.push([k.clone(), ik(n).into_bytes()].concat());
                    ip.push(k.clone());
                    id.push(item_data(i, o, n));
                }
            }
        }
        c.execute("INSERT INTO dli_root SELECT * FROM unnest($1::bytea[], $2::bytea[], $3::bytea[])", &[&rc, &ra, &rd]).await.unwrap();
        c.execute("INSERT INTO dli_hroot SELECT * FROM unnest($1::bytea[], $2::bytea[])", &[&hc, &hd]).await.unwrap();
        c.execute("INSERT INTO dli_order SELECT * FROM unnest($1::bytea[], $2::bytea[], $3::bytea[])", &[&oc, &op, &od]).await.unwrap();
        c.execute("INSERT INTO dli_item SELECT * FROM unnest($1::bytea[], $2::bytea[], $3::bytea[])", &[&ic, &ip, &id]).await.unwrap();
        c.batch_execute("CREATE TABLE dli_item_loaded AS SELECT ckey, data FROM dli_item").await.unwrap();
        c.batch_execute("VACUUM ANALYZE").await.unwrap();
    });
}

fn olv_load(srv: &Arc<Server>, roots: u64) {
    let mut d: Box<dyn Dli> = Box::new(InProc::new(srv.clone()));
    for i in 0..roots {
        let r = ssa("ROOT", "", "RK", &rk(i));
        assert_eq!(&d.call("ISRT", 1, &mut root_data(i, roots), &[b"ROOT    "]), b"  ");
        assert_eq!(&d.call("ISRT", 2, &mut hroot_data(i), &[b"HROOT   "]), b"  ");
        for o in 1..=ORDERS {
            assert_eq!(&d.call("ISRT", 1, &mut order_data(i, o), &[&r, b"ORDER   "]), b"  ");
            let s = ssa("ORDER", "", "OK", &ok(o));
            for k in 1..=ITEMS {
                assert_eq!(&d.call("ISRT", 1, &mut item_data(i, o, k), &[&r, &s, b"ITEM    "]), b"  ");
            }
        }
        if i % 200 == 199 {
            d.sync();
        }
    }
    d.sync();
    d.end();
}

// ---- the workloads ----

/// One measured operation of a workload: its calls append (status, I/O area) to `rec`.
type Op = fn(&mut dyn Dli, &Ctx, u64, &mut Rng, &mut Rec);

struct Ctx {
    roots: u64,
    prog: u64,
    progs: u64,
}

impl Ctx {
    /// A root of this program's share (programs work on disjoint roots, so concurrent
    /// updates give the same results on every target).
    fn root(&self, rng: &mut Rng) -> u64 {
        self.prog + self.progs * rng.below(self.roots / self.progs)
    }
}

fn rec_call(d: &mut dyn Dli, rec: &mut Rec, func: &str, pcb: usize, io: &mut [u8], ssas: &[&[u8]]) -> [u8; 2] {
    let st = d.call(func, pcb, io, ssas);
    let n = io.iter().rposition(|&b| b != 0).map_or(0, |p| p + 1);
    rec.push((st, io[..n].to_vec()));
    st
}

fn w_gu_root(d: &mut dyn Dli, c: &Ctx, _n: u64, rng: &mut Rng, rec: &mut Rec) {
    let mut io = [0u8; IO_LEN];
    rec_call(d, rec, "GU", 1, &mut io, &[&ssa("ROOT", "", "RK", &rk(c.root(rng)))]);
}

fn w_gu_hdam(d: &mut dyn Dli, c: &Ctx, _n: u64, rng: &mut Rng, rec: &mut Rec) {
    let mut io = [0u8; IO_LEN];
    rec_call(d, rec, "GU", 2, &mut io, &[&ssa("HROOT", "", "HK", &rk(c.root(rng)))]);
}

fn w_gu_path(d: &mut dyn Dli, c: &Ctx, _n: u64, rng: &mut Rng, rec: &mut Rec) {
    let mut io = [0u8; IO_LEN];
    let (i, o, k) = (c.root(rng), 1 + rng.below(ORDERS), 1 + rng.below(ITEMS));
    let s = [ssa("ROOT", "D", "RK", &rk(i)), ssa("ORDER", "D", "OK", &ok(o)), ssa("ITEM", "", "IK", &ik(k))];
    rec_call(d, rec, "GU", 1, &mut io, &[&s[0], &s[1], &s[2]]);
}

fn w_gnp_sweep(d: &mut dyn Dli, c: &Ctx, _n: u64, rng: &mut Rng, rec: &mut Rec) {
    let mut io = [0u8; IO_LEN];
    rec_call(d, rec, "GU", 1, &mut io, &[&ssa("ROOT", "", "RK", &rk(c.root(rng)))]);
    loop {
        let mut io = [0u8; IO_LEN];
        if !matches!(&rec_call(d, rec, "GNP", 1, &mut io, &[]), b"  " | b"GA" | b"GK") {
            break;
        }
    }
}

fn w_gu_xdfld(d: &mut dyn Dli, c: &Ctx, _n: u64, rng: &mut Rng, rec: &mut Rec) {
    let mut io = [0u8; IO_LEN];
    rec_call(d, rec, "GU", 3, &mut io, &[&ssa("ROOT", "", "XACCT", &acct(c.root(rng), c.roots))]);
}

fn item_ssas(i: u64, o: u64, k: &str) -> [Vec<u8>; 3] {
    [ssa("ROOT", "", "RK", &rk(i)), ssa("ORDER", "", "OK", &ok(o)), ssa("ITEM", "", "IK", k)]
}

fn w_repl(d: &mut dyn Dli, c: &Ctx, n: u64, rng: &mut Rng, rec: &mut Rec) {
    let s = item_ssas(c.root(rng), 1 + rng.below(ORDERS), &ik(1 + rng.below(ITEMS)));
    let mut io = [0u8; 24];
    rec_call(d, rec, "GHU", 1, &mut io, &[&s[0], &s[1], &s[2]]);
    io[4..12].copy_from_slice(format!("{:08}", c.prog * 1_000_000 + n).as_bytes());
    rec_call(d, rec, "REPL", 1, &mut io, &[]);
    d.sync();
}

/// ISRT and DLET work on the same new items, in the same order: the n-th operation of a
/// program inserts (and later deletes) item N<n / share> under order 1 + n % 2 of the program's
/// (n / 2 % share)-th root.
fn new_item(c: &Ctx, n: u64) -> (u64, u64, String) {
    let share = c.roots / c.progs;
    (c.prog + c.progs * (n / 2 % share), 1 + n % 2, format!("N{:03}", n / (2 * share)))
}

fn w_isrt(d: &mut dyn Dli, c: &Ctx, n: u64, _rng: &mut Rng, rec: &mut Rec) {
    let (i, o, k) = new_item(c, n);
    let s = item_ssas(i, o, &k);
    let mut io = fill(k.clone(), 24, n);
    rec_call(d, rec, "ISRT", 1, &mut io, &[&s[0], &s[1], b"ITEM    "]);
    d.sync();
}

fn w_dlet(d: &mut dyn Dli, c: &Ctx, n: u64, _rng: &mut Rng, rec: &mut Rec) {
    let (i, o, k) = new_item(c, n);
    let s = item_ssas(i, o, &k);
    let mut io = [0u8; 24];
    rec_call(d, rec, "GHU", 1, &mut io, &[&s[0], &s[1], &s[2]]);
    rec_call(d, rec, "DLET", 1, &mut io, &[]);
    d.sync();
}

struct Workload {
    name: &'static str,
    op: Op,
    /// A full GN pass instead of `ops` operations.
    scan: bool,
    /// Ends each operation with a sync point (`OLIVIADB_BENCH_WRITE_OPS` operations).
    write: bool,
}

const WORKLOADS: [Workload; 9] = [
    Workload { name: "GU root (HIDAM)", op: w_gu_root, scan: false, write: false },
    Workload { name: "GU root (HDAM)", op: w_gu_hdam, scan: false, write: false },
    Workload { name: "GU path *D (3 levels)", op: w_gu_path, scan: false, write: false },
    Workload { name: "GU root + GNP to GE", op: w_gnp_sweep, scan: false, write: false },
    Workload { name: "GN pass, GU to GB", op: w_gu_root, scan: true, write: false },
    Workload { name: "GU via XDFLD", op: w_gu_xdfld, scan: false, write: false },
    Workload { name: "GHU+REPL+sync", op: w_repl, scan: false, write: true },
    Workload { name: "ISRT+sync", op: w_isrt, scan: false, write: true },
    Workload { name: "GHU+DLET+sync", op: w_dlet, scan: false, write: true },
];
const REPL: usize = 6;

/// Per workload: the per-operation latencies (µs) of every program, the phase's wall time,
/// the calls, and each program's calls with their results.
struct Run {
    lat: Vec<Vec<f64>>,
    wall: Vec<Duration>,
    calls: Vec<u64>,
    rec: Vec<Vec<Rec>>,
}

fn run(name: &str, roots: u64, (ops, wops): (u64, u64), progs: u64, make: &(dyn Fn() -> Box<dyn Dli> + Sync)) -> Run {
    let barrier = Barrier::new(progs as usize);

    let out: Vec<_> = std::thread::scope(|s| {
        let hs: Vec<_> = (0..progs)
            .map(|p| {
                let barrier = &barrier;
                s.spawn(move || {
                    let mut d = make();
                    let c = Ctx { roots, prog: p, progs };
                    let mut res = vec![];
                    for (w, wl) in WORKLOADS.iter().enumerate() {
                        let mut rng = Rng::new(1000 * w as u64 + p);
                        let mut rec = vec![];
                        let mut lat = vec![];
                        barrier.wait();
                        let t0 = Instant::now();
                        if wl.scan {
                            let mut io = [0u8; IO_LEN];
                            let t = Instant::now();
                            rec_call(&mut *d, &mut rec, "GU", 1, &mut io, &[b"ROOT    "]);
                            lat.push(t.elapsed().as_nanos() as f64 / 1000.0);
                            loop {
                                let mut io = [0u8; IO_LEN];
                                let t = Instant::now();
                                let st = rec_call(&mut *d, &mut rec, "GN", 1, &mut io, &[]);
                                lat.push(t.elapsed().as_nanos() as f64 / 1000.0);
                                if &st == b"GB" {
                                    break;
                                }
                            }
                        } else {
                            for n in 0..((if wl.write { wops } else { ops }) / progs).max(1) {
                                let t = Instant::now();
                                (wl.op)(&mut *d, &c, n, &mut rng, &mut rec);
                                lat.push(t.elapsed().as_nanos() as f64 / 1000.0);
                            }
                        }
                        let t1 = Instant::now();
                        d.sync();
                        barrier.wait();
                        if w == REPL && p == 0 {
                            d.restore(roots);
                        }
                        res.push((lat, t0, t1, rec));
                    }
                    d.end();
                    res
                })
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap_or_else(|_| panic!("{name}: a program failed"))).collect()
    });
    let mut per_w: Vec<Vec<_>> = WORKLOADS.iter().map(|_| vec![]).collect();
    for prog in out {
        for (w, x) in prog.into_iter().enumerate() {
            per_w[w].push(x);
        }
    }
    let mut r = Run { lat: vec![], wall: vec![], calls: vec![], rec: vec![] };
    for progs in per_w {
        let mut lat = vec![];
        let (mut t0, mut t1) = (progs[0].1, progs[0].2);
        let mut rec = vec![];
        for (l, a, b, x) in progs {
            lat.extend_from_slice(&l);
            t0 = t0.min(a);
            t1 = t1.max(b);
            rec.push(x);
        }
        r.calls.push(rec.iter().map(|v: &Vec<_>| v.len() as u64).sum());
        r.lat.push(lat);
        r.wall.push(t1 - t0);
        r.rec.push(rec);
    }
    r
}

fn q(t: &mut [f64], p: f64) -> f64 {
    t.sort_by(|a, b| a.partial_cmp(b).unwrap());
    t[((t.len() as f64 * p) as usize).min(t.len() - 1)]
}

fn report(target: &str, r: &mut Run) {
    for (w, wl) in WORKLOADS.iter().enumerate() {
        let ops = r.lat[w].len();
        let calls = r.calls[w] as f64 / ops as f64;
        let rate = ops as f64 / r.wall[w].as_secs_f64();
        let (p50, p99, p999) = (q(&mut r.lat[w], 0.5), q(&mut r.lat[w], 0.99), q(&mut r.lat[w], 0.999));
        println!("| {target} | {} | {calls:.1} | {p50:.1} | {p99:.1} | {p999:.1} | {rate:.0} |", wl.name);
    }
}

/// Every call of `r` against the PostgreSQL mapping's; the first difference is returned.
fn check(target: &str, r: &Run, pg: &Run) -> Result<u64, String> {
    let mut n = 0;
    for (w, wl) in WORKLOADS.iter().enumerate() {
        for (p, (a, b)) in r.rec[w].iter().zip(&pg.rec[w]).enumerate() {
            for (i, (x, y)) in a.iter().zip(b).enumerate() {
                if x != y {
                    return Err(format!(
                        "{target}, {}, program {p}, call {i}: status '{}' I/O {:?}; PostgreSQL mapping: status '{}' I/O {:?}",
                        wl.name,
                        String::from_utf8_lossy(&x.0),
                        String::from_utf8_lossy(&x.1),
                        String::from_utf8_lossy(&y.0),
                        String::from_utf8_lossy(&y.1)
                    ));
                }
                n += 1;
            }
            if a.len() != b.len() {
                return Err(format!("{target}, {}, program {p}: {} calls, the PostgreSQL mapping made {}", wl.name, a.len(), b.len()));
            }
        }
    }
    Ok(n)
}

fn env(name: &str, default: u64) -> u64 {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

fn main() {
    let url = std::env::var("OLIVIADB_BENCH_PG")
        .expect("OLIVIADB_BENCH_PG: the PostgreSQL the calls are checked against (bench/compose.yml: postgres://bench:bench@127.0.0.1:55432/bench)");
    let roots = env("OLIVIADB_BENCH_ROOTS", 5000);
    let ops = (env("OLIVIADB_BENCH_OPS", 20_000), env("OLIVIADB_BENCH_WRITE_OPS", 2000));
    let progs: Vec<u64> = std::env::var("OLIVIADB_BENCH_PROGRAMS").unwrap_or("1 16".into()).split_whitespace().map(|s| s.parse().unwrap()).collect();

    let root = std::env::temp_dir().join(format!("olv-dli-bench-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let lib = root.join("lib");
    std::fs::create_dir_all(&lib).unwrap();
    for (f, t) in [("bhidam.dbd", DBD_HIDAM), ("bxidx.dbd", DBD_INDEX), ("bhdam.dbd", DBD_HDAM), ("benchpsb.psb", PSB)] {
        std::fs::write(lib.join(f), t).unwrap();
    }
    let sock = root.join("s");
    let mut cfg = server::Config::new(root.join("store"));
    cfg.libs = vec![lib];
    cfg.runtime = Runtime::ASCII_BE;
    cfg.local = Some(sock.clone());
    cfg.randomizers = vec![("OLVHASH1".into(), PathBuf::from("OLVHASH1"))];
    let srv = Arc::new(server::start(&cfg).unwrap());
    let addr = srv.addr.to_string();
    let t = Instant::now();
    olv_load(&srv, roots);
    println!("OliviaDB load: {roots} roots, {} segments, {:.1} s", roots * (2 + ORDERS + ORDERS * ITEMS), t.elapsed().as_secs_f64());
    let t = Instant::now();
    pg_load(&url, roots);
    println!("PostgreSQL load: {:.1} s", t.elapsed().as_secs_f64());

    println!("\n| target | workload | calls/op | p50 µs | p99 µs | p99.9 µs | ops/s |\n|---|---|---|---|---|---|---|");
    let mut failed = vec![];
    for &n in &progs {
        let mut pg = run("PostgreSQL", roots, ops, n, &|| Box::new(Pg::new(&url)) as Box<dyn Dli>);
        report(&format!("PostgreSQL, {n}"), &mut pg);
        let targets: [(&str, Make); 4] = [
            ("in process", Box::new(|| Box::new(InProc::new(srv.clone())) as Box<dyn Dli>)),
            ("TCP", Box::new(|| net(Client::connect(&addr).unwrap()))),
            ("local, wake", Box::new(|| net(Client::connect_local(&sock, LocalMode::Wake).unwrap()))),
            ("local, poll", Box::new(|| net(Client::connect_local(&sock, LocalMode::Poll).unwrap()))),
        ];
        for (name, make) in &targets {
            let mut r = run(name, roots, ops, n, &**make);
            match check(name, &r, &pg) {
                Ok(c) => eprintln!("{name}, {n} programs: {c} calls as the PostgreSQL mapping"),
                Err(e) => failed.push(e),
            }
            report(&format!("{name}, {n}"), &mut r);
        }
    }
    let _ = std::fs::remove_dir_all(&root);
    if !failed.is_empty() {
        for f in failed {
            eprintln!("DIFFERENCE: {f}");
        }
        std::process::exit(1);
    }
}
