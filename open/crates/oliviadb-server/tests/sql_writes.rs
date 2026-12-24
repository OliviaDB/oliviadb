// SPDX-License-Identifier: Apache-2.0
//! SQL writes as DL/I calls (docs/sql.md, "Writes as DL/I calls"), in the server that holds
//! the store for its DL/I programs. Every expectation comes from a manual or PostgreSQL's
//! documentation, never from an earlier answer of OliviaDB:
//!
//! * ISRT, REPL, DLET and their statuses: IMS 15.5 Application Programming APIs, SC27-8835,
//!   chapter 1 "DL/I calls reference": DLET call (PDF p.20: the held segment "along with all
//!   its physical dependents"), ISRT call (PDF p.35-36: "the new segment fields must be in the
//!   same order and of the same length as defined for the segment"), REPL call (PDF p.41)
//!   <https://www.ibm.com/docs/en/SSEPH2_15.5.0/pdf/IMS_15.5_Application_Programming_APIs.pdf>;
//!   IMS 15.5 Messages and Codes Volume 4, chapter 9 "DL/I status codes": AM (PDF p.149), DA
//!   (PDF p.159: "You cannot change a segment's key field"), GE (PDF p.166: "for an ISRT call,
//!   DL/I cannot find one of the parents of the segment being inserted"), II (PDF p.168)
//!   <https://www.ibm.com/docs/en/SSEPH2_15.5.0/pdf/IMS_15.5_Messages_and_Codes_Volume_4_IMS_Component_Codes.pdf>.
//! * PROCOPT: G read, I insert, R read and replace, D read and delete, A all (IMS 13
//!   Application Programming, "Preventing a program from updating data: processing options",
//!   <https://www.ibm.com/docs/SSEPH2_13.1.0/com.ibm.ims13.doc.apg/ims_processingoptions.htm>).
//! * Program isolation: a program's changes are not available to others until its sync
//!   point; the requester of a deadlock is the one that ends (IMS 15 Database Administration,
//!   SC27-6784-00, chapter 15, PDF p.191).
//! * Packed decimal: two digits a byte, the sign in the last half byte, C plus and D minus
//!   (z/Architecture Principles of Operation, SA22-7832, chapter 8 "Decimal Instructions",
//!   "Decimal-Number Formats"). EBCDIC: code page 037 (blank X'40', 'A' X'C1').
//! * SQLSTATEs: PostgreSQL 16 documentation, Appendix A "PostgreSQL Error Codes"
//!   <https://www.postgresql.org/docs/16/errcodes-appendix.html>; command tags (INSERT 0 n,
//!   UPDATE n, DELETE n): 55.7 "Message Formats", CommandComplete; a failed transaction block
//!   (25P02, COMMIT answered ROLLBACK): 3.4 "Transactions" and the COMMIT page; a row changed
//!   by another transaction after the statement's snapshot: 40001 (13.2.2 "Repeatable Read
//!   Isolation Level").
#![cfg(unix)]

use oliviadb_dli::Runtime;
use oliviadb_dli_serve::{Batch, Engine, Scheduled};
use oliviadb_mcp::Core;
use oliviadb_memory::{Config, Memory};
use oliviadb_server::auth::AuthConfig;
use oliviadb_server::dli::{Dli, DliConfig};
use oliviadb_server::dli_programs::ProgramsConfig;
use oliviadb_server::sql::{SqlConfig, SqlProvider, provider};
use oliviadb_server::{App, MemoryOnly};
use oliviadb_sql::data::Provider;
use oliviadb_sql::exec::Session;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

const DBD: &str = "         DBD   NAME=SHOPDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=CUST,PARENT=0,BYTES=30
         FIELD NAME=(CUSTNO,SEQ,U),BYTES=6,START=1,TYPE=C
         FIELD NAME=NAME,BYTES=12,START=7,TYPE=C
         FIELD NAME=BAL,BYTES=4,START=19,TYPE=P
         SEGM  NAME=ORD,PARENT=CUST,BYTES=10
         FIELD NAME=(ORDNO,SEQ,U),BYTES=4,START=1,TYPE=C
         FIELD NAME=QTY,BYTES=2,START=5,TYPE=H
         FIELD NAME=NOTE,BYTES=4,START=7,TYPE=C
         DBDGEN
         FINISH
         END
";
/// Items with a secondary index on their colour (XDFLD), in an index database.
const ITEMDB: &str = "         DBD   NAME=ITEMDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=ITEM,PARENT=0,BYTES=16
         FIELD NAME=(ITEMNO,SEQ,U),BYTES=8,START=1,TYPE=C
         FIELD NAME=COLOR,BYTES=8,START=9,TYPE=C
         LCHILD NAME=(XSEG,ITEMX),PTR=INDX
         XDFLD NAME=XCOLOR,SRCH=COLOR
         DBDGEN
         FINISH
         END
";
const ITEMX: &str = "         DBD   NAME=ITEMX,ACCESS=(INDEX,VSAM)
         SEGM  NAME=XSEG,PARENT=0,BYTES=8
         FIELD NAME=(XK,SEQ,U),BYTES=8,START=1
         LCHILD NAME=(ITEM,ITEMDB),INDEX=XCOLOR
         DBDGEN
         FINISH
         END
";
/// The batch programs' PSB (library): the shop, the items, the items by colour.
const PROG: &str = "         PCB   TYPE=DB,DBDNAME=SHOPDB,PROCOPT=A,KEYLEN=10
         SENSEG NAME=CUST,PARENT=0
         SENSEG NAME=ORD,PARENT=CUST
         PCB   TYPE=DB,DBDNAME=ITEMDB,PROCOPT=G,KEYLEN=8,PROCSEQ=ITEMX
         SENSEG NAME=ITEM,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=PROGPSB
         END
";

/// A profile PSB of the SQL projection with PROCOPT `opt` on its PCB.
fn profile(opt: &str) -> String {
    format!(
        "         PCB   TYPE=DB,DBDNAME=SHOPDB,PROCOPT={opt},KEYLEN=10
         SENSEG NAME=CUST,PARENT=0
         SENSEG NAME=ORD,PARENT=CUST
         PCB   TYPE=DB,DBDNAME=ITEMDB,PROCOPT={opt},KEYLEN=8
         SENSEG NAME=ITEM,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=P{opt}
         ROWS  DBDNAME=SHOPDB,ALL=YES
         ROWS  DBDNAME=ITEMDB,ALL=YES
         END
"
    )
}

const RT: Runtime = Runtime::EBCDIC;

fn e(s: &str) -> Vec<u8> {
    RT.charset.encode(s.as_bytes())
}

struct Env {
    d: PathBuf,
    app: Arc<App>,
    p: SqlProvider,
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.d);
    }
}

fn app(d: &Path) -> Arc<App> {
    let mut grants = HashMap::new();
    grants.insert("batch".to_string(), vec!["PROGPSB".to_string()]);
    let cfg = DliConfig {
        store: d.join("system"),
        store_name: "system".into(),
        library: d.join("library"),
        databases: vec![],
        runtime: RT,
        tenant_views: vec![],
        views: vec![],
        randomizers: vec![],
        mapping: None,
        programs: Some(ProgramsConfig { unix: None, lock_timeout: None, grants, ..Default::default() }),
    };
    let dli = Dli::open(&cfg).unwrap();
    let mem = Arc::new(Memory::open(Config::new(d.join("mem"), oliviadb_testkit::key("master-w"))).unwrap());
    let mut a = App::new(Core::new(mem), AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly));
    a.dli = Some(Arc::new(dli));
    Arc::new(a)
}

/// The server on a new store, with SQL users `a` (PROCOPT=A), `g`, `i`, `r`, `d`; writes on or off.
fn env(tag: &str, writes: bool) -> Env {
    let d = std::env::temp_dir().join(format!("olv-sw-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("library")).unwrap();
    std::fs::write(d.join("library/shopdb.dbd"), DBD).unwrap();
    std::fs::write(d.join("library/progpsb.psb"), PROG).unwrap();
    std::fs::write(d.join("library/itemdb.dbd"), ITEMDB).unwrap();
    std::fs::write(d.join("library/itemx.dbd"), ITEMX).unwrap();
    let opts: &[&str] = if writes { &["A", "G", "I", "R", "D"] } else { &["G"] };
    let mut users = vec![];
    for o in opts {
        std::fs::write(d.join(format!("{o}.psb")), profile(o)).unwrap();
        users.push(serde_json::json!({"name": o.to_lowercase(), "password": "plain:change-me", "psb": format!("{o}.psb")}));
    }
    let cfg = SqlConfig::from_json_at(&serde_json::json!({"listen": "127.0.0.1:0", "writes": writes, "users": users}), &d).unwrap();
    let app = app(&d);
    let p = provider(&app, &cfg).unwrap();
    Env { d, app, p }
}

impl Env {
    fn sess(&self, user: &str) -> Session {
        let (limits, (tables, data)) = (self.p.user(user).unwrap().1, self.p.open(user, [0; 32], None).unwrap());
        Session::with_data(tables, data, limits)
    }

    fn engine(&self) -> &Arc<Engine> {
        self.app.dli.as_ref().unwrap().engine()
    }

    fn prog(&self) -> Scheduled {
        self.engine().schedule("PROGPSB", RT, Batch::default()).unwrap()
    }

    fn waits(&self) -> u64 {
        self.engine().read_system(|s| s.locks.waits_seen())
    }

    fn until_waits(&self, n: u64) {
        let t0 = Instant::now();
        while self.waits() < n {
            assert!(t0.elapsed() < Duration::from_secs(30), "no call waited");
            std::thread::yield_now();
        }
    }
}

/// A DL/I call of a program: its status and I/O area.
fn call(eng: &Engine, s: &mut Scheduled, func: &str, io_len: usize, io: Option<Vec<u8>>, ssas: &[Vec<u8>]) -> (String, Vec<u8>) {
    call_on(eng, s, 1, func, io_len, io, ssas)
}

fn call_on(eng: &Engine, s: &mut Scheduled, pcb: usize, func: &str, io_len: usize, io: Option<Vec<u8>>, ssas: &[Vec<u8>]) -> (String, Vec<u8>) {
    let mut areas = vec![io.unwrap_or_else(|| vec![0; io_len])];
    areas.extend(ssas.iter().cloned());
    let c = eng.call(s, &e(func), pcb, None, &mut areas, None).unwrap();
    (String::from_utf8_lossy(&c.status.0).into_owned(), areas.swap_remove(0))
}

fn cust_ssa(k: &str) -> Vec<u8> {
    e(&format!("CUST    (CUSTNO  = {k})"))
}

/// The stored bytes of customer `k`, read by a program (GU).
fn stored(env: &Env, k: &str) -> Option<Vec<u8>> {
    let mut s = env.prog();
    let (st, io) = call(env.engine(), &mut s, "GU  ", 30, None, &[cust_ssa(k)]);
    env.engine().commit(&mut s, true, None).unwrap();
    match st.as_str() {
        "  " => Some(io),
        "GE" => None,
        o => panic!("GU {k}: {o}"),
    }
}

fn rows(s: &mut Session, q: &str) -> Vec<String> {
    let rs = s.query(q).unwrap_or_else(|e| panic!("{q}: {e}"));
    oliviadb_sql::server::text_rows(&rs)
        .into_iter()
        .map(|r| r.into_iter().map(|v| v.unwrap_or("NULL".into()).trim_end().to_string()).collect::<Vec<_>>().join("|"))
        .collect()
}

fn tag(s: &mut Session, q: &str) -> String {
    s.query(q).unwrap_or_else(|e| panic!("{q}: {e}")).tag
}

fn err(s: &mut Session, q: &str) -> String {
    match s.query(q) {
        Ok(rs) => panic!("{q}: expected an error, got {}", rs.tag),
        Err(e) => e,
    }
}

/// INSERT builds the segment as the DBD defines it: character fields in EBCDIC padded with
/// blanks, packed decimal with sign C, the bytes no field covers blank; UPDATE writes back
/// every byte it did not set as it read it; the read path decodes what was written.
#[test]
fn insert_and_update_encode_as_the_dbd_defines() {
    let env = env("enc", true);
    let mut s = env.sess("a");
    assert_eq!(tag(&mut s, "INSERT INTO shopdb.cust (custno, name, bal) VALUES ('C00001', 'ADA', 12345), ('C00002', 'BO', -7)"), "INSERT 0 2");
    let b = stored(&env, "C00001").unwrap();
    assert_eq!(&b[..6], &e("C00001")[..]);
    assert_eq!(&b[6..18], &e("ADA         ")[..]);
    assert_eq!(&b[18..22], &[0x00, 0x12, 0x34, 0x5C]);
    assert_eq!(&b[22..30], &[0x40; 8], "bytes outside the fields are blanks");
    assert_eq!(&stored(&env, "C00002").unwrap()[18..22], &[0x00, 0x00, 0x00, 0x7D]);
    // A program writes bytes outside the fields; SQL changes one field and keeps them.
    let mut p = env.prog();
    let (st, mut io) = call(env.engine(), &mut p, "GHU ", 30, None, &[cust_ssa("C00001")]);
    assert_eq!(st, "  ");
    io[22..30].copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
    assert_eq!(call(env.engine(), &mut p, "REPL", 0, Some(io), &[]).0, "  ");
    env.engine().commit(&mut p, true, None).unwrap();
    assert_eq!(tag(&mut s, "UPDATE shopdb.cust SET bal = bal + 1 WHERE custno = 'C00001'"), "UPDATE 1");
    let b = stored(&env, "C00001").unwrap();
    assert_eq!(&b[18..22], &[0x00, 0x12, 0x34, 0x6C]);
    assert_eq!(&b[22..30], &[1, 2, 3, 4, 5, 6, 7, 8]);
    assert_eq!(&b[6..18], &e("ADA         ")[..]);
    assert_eq!(rows(&mut s, "SELECT custno, name, bal FROM shopdb.cust ORDER BY 1"), ["C00001|ADA|12346", "C00002|BO|-7"]);
    // A child: halfword binary, big-endian two's complement.
    assert_eq!(tag(&mut s, "INSERT INTO shopdb.ord VALUES ('C00001', 'O001', -2, 'GIFT')"), "INSERT 0 1");
    assert_eq!(rows(&mut s, "SELECT cust_custno, ordno, qty, note FROM shopdb.ord"), ["C00001|O001|-2|GIFT"]);
}

/// ISRT's statuses and the values a field cannot hold.
#[test]
fn insert_refusals() {
    let env = env("ins", true);
    let mut s = env.sess("a");
    tag(&mut s, "INSERT INTO shopdb.cust VALUES ('C00001', 'ADA', 1)");
    // GE: no parent; II: the key exists under the parent.
    assert!(err(&mut s, "INSERT INTO shopdb.ord VALUES ('C00009', 'O001', 1, 'X')").starts_with("23503:"));
    assert!(err(&mut s, "INSERT INTO shopdb.cust VALUES ('C00001', 'EVE', 2)").starts_with("23505:"));
    assert!(err(&mut s, "INSERT INTO shopdb.cust (custno, name) VALUES ('C00003', 'EVE')").starts_with("23502:"));
    assert!(err(&mut s, "INSERT INTO shopdb.cust VALUES ('C00003', NULL, 2)").starts_with("23502:"));
    assert!(err(&mut s, "INSERT INTO shopdb.cust VALUES ('C00003', 'A NAME TOO LONG', 2)").starts_with("22001:"));
    // A key longer than its field (char(6)) is refused for a root and for the parent key of a
    // child, and nothing is stored (OliviaDB/oliviadb#255; PostgreSQL 16, 8.3 "Character
    // Types": a value too long for character(n) is 22001).
    assert!(err(&mut s, "INSERT INTO shopdb.cust VALUES ('C000000099', 'LONG', 1)").starts_with("22001:"));
    assert!(err(&mut s, "INSERT INTO shopdb.ord VALUES ('C00001', 'O0000000001', 1, 'X')").starts_with("22001:"));
    assert!(err(&mut s, "INSERT INTO shopdb.ord VALUES ('C000000001', 'O001', 1, 'X')").starts_with("22001:"));
    // Nothing was stored: the table holds only the first row.
    assert_eq!(rows(&mut s, "SELECT custno FROM shopdb.cust"), ["C00001"]);
    // Four bytes of packed decimal hold seven digits.
    assert!(err(&mut s, "INSERT INTO shopdb.cust VALUES ('C00003', 'EVE', 12345678)").starts_with("22003:"));
    assert!(err(&mut s, "INSERT INTO shopdb.cust VALUES ('C00003', 'EVE', 1.5)").starts_with("22003:"));
    assert!(err(&mut s, "INSERT INTO shopdb.cust (custno, nope) VALUES ('C00003', 1)").starts_with("42703:"));
    // Text the data's code page cannot hold is refused, naming column, character and page (#938).
    for q in [
        "INSERT INTO shopdb.cust VALUES ('C00005', '€uro', 1)",
        "INSERT INTO shopdb.cust VALUES ('Ω00001', 'EVE', 1)",
        "UPDATE shopdb.cust SET name = 'Łódź' WHERE custno = 'C00001'",
    ] {
        let why = err(&mut s, q);
        assert!(why.starts_with("22P05:") && why.contains(" is not in code page IBM037"), "{q}: {why}");
    }
    let why = err(&mut s, "SELECT * FROM shopdb.cust WHERE custno = 'Ж00001'");
    assert!(why.starts_with("22P05:") && why.contains("\"CUSTNO\"") && why.contains("U+0416"), "{why}");
    // A statement is one unit of work: the second row's II backs out the first.
    assert!(err(&mut s, "INSERT INTO shopdb.cust VALUES ('C00004', 'NEW', 1), ('C00001', 'DUP', 1)").starts_with("23505:"));
    assert_eq!(rows(&mut s, "SELECT custno FROM shopdb.cust"), ["C00001"]);
    assert_eq!(stored(&env, "C00004"), None);
}

/// A key field cannot change (DA): refused before any call, for the segment's own key and
/// for the ancestors' keys a child's table carries.
#[test]
fn keys_cannot_change() {
    let env = env("key", true);
    let mut s = env.sess("a");
    tag(&mut s, "INSERT INTO shopdb.cust VALUES ('C00001', 'ADA', 1)");
    tag(&mut s, "INSERT INTO shopdb.ord VALUES ('C00001', 'O001', 1, 'X')");
    for q in ["UPDATE shopdb.cust SET custno = 'C00002'", "UPDATE shopdb.ord SET cust_custno = 'C00002'", "UPDATE shopdb.ord SET ordno = 'O002', note = 'Y'"] {
        let e = err(&mut s, q);
        assert!(e.starts_with("0A000:cannot change key column"), "{q}: {e}");
    }
    assert_eq!(rows(&mut s, "SELECT cust_custno, ordno, note FROM shopdb.ord"), ["C00001|O001|X"]);
}

/// DLET removes the segment and all its dependents.
#[test]
fn delete_cascades() {
    let env = env("del", true);
    let mut s = env.sess("a");
    tag(&mut s, "INSERT INTO shopdb.cust VALUES ('C00001', 'ADA', 1), ('C00002', 'BO', 2)");
    tag(&mut s, "INSERT INTO shopdb.ord VALUES ('C00001', 'O001', 1, 'X'), ('C00001', 'O002', 2, 'Y'), ('C00002', 'O001', 3, 'Z')");
    assert_eq!(tag(&mut s, "DELETE FROM shopdb.cust WHERE custno = 'C00001'"), "DELETE 1");
    assert_eq!(rows(&mut s, "SELECT cust_custno, ordno FROM shopdb.ord"), ["C00002|O001"]);
    let mut p = env.prog();
    let ssa = [cust_ssa("C00001"), e("ORD      ")];
    assert_eq!(call(env.engine(), &mut p, "GU  ", 10, None, &ssa).0, "GE");
    env.engine().commit(&mut p, true, None).unwrap();
    assert_eq!(tag(&mut s, "DELETE FROM shopdb.ord WHERE qty > 99"), "DELETE 0");
}

/// BEGIN ... COMMIT is one unit of work, invisible to others until COMMIT; ROLLBACK backs it
/// out; an error fails the block (25P02) and COMMIT then answers ROLLBACK.
#[test]
fn transactions_commit_and_roll_back() {
    let env = env("txn", true);
    let mut s = env.sess("a");
    let mut other = env.sess("g");
    tag(&mut s, "BEGIN");
    tag(&mut s, "INSERT INTO shopdb.cust VALUES ('C00001', 'ADA', 1)");
    tag(&mut s, "INSERT INTO shopdb.ord VALUES ('C00001', 'O001', 1, 'X')");
    assert!(rows(&mut other, "SELECT custno FROM shopdb.cust").is_empty());
    assert_eq!(tag(&mut s, "ROLLBACK"), "ROLLBACK");
    assert_eq!(stored(&env, "C00001"), None);
    tag(&mut s, "BEGIN");
    tag(&mut s, "INSERT INTO shopdb.cust VALUES ('C00001', 'ADA', 1)");
    tag(&mut s, "INSERT INTO shopdb.cust VALUES ('C00002', 'BO', 2)");
    assert!(rows(&mut other, "SELECT custno FROM shopdb.cust").is_empty());
    assert_eq!(tag(&mut s, "COMMIT"), "COMMIT");
    assert_eq!(rows(&mut other, "SELECT custno FROM shopdb.cust ORDER BY 1"), ["C00001", "C00002"]);
    tag(&mut s, "BEGIN");
    tag(&mut s, "INSERT INTO shopdb.cust VALUES ('C00003', 'CY', 3)");
    assert!(err(&mut s, "INSERT INTO shopdb.cust VALUES ('C00001', 'DUP', 1)").starts_with("23505:"));
    assert!(err(&mut s, "SELECT 1").starts_with("25P02:"));
    assert_eq!(s.txn_status(), b'E');
    assert_eq!(tag(&mut s, "COMMIT"), "ROLLBACK");
    assert_eq!(s.txn_status(), b'I');
    assert_eq!(stored(&env, "C00003"), None);
}

/// Beside a running program: an SQL write waits for the record the program holds; a row the
/// program changed after the statement read it is refused with 40001 and the retry applies;
/// a deadlock whose requester is the SQL statement ends the statement with 40P01, backs its
/// A transaction block reads its own writes: "SELECT does see the effects of previous updates
/// executed within its own transaction, even though they are not yet committed" (PostgreSQL 16
/// documentation, 13.2.1 "Read Committed Isolation Level",
/// <https://www.postgresql.org/docs/16/transaction-iso.html#XACT-READ-COMMITTED>). Rows inserted earlier in the
/// block are read, a second UPDATE of the same row applies to the first one's result, a
/// deleted row and its dependents are gone; other sessions see none of it until COMMIT, and
/// ROLLBACK takes it all back.
#[test]
fn a_block_reads_its_own_writes() {
    let env = env("own", true);
    let mut s = env.sess("a");
    let mut other = env.sess("g");
    tag(&mut s, "INSERT INTO shopdb.cust VALUES ('C00009', 'ZED', 9)");
    tag(&mut s, "BEGIN");
    tag(&mut s, "INSERT INTO shopdb.cust VALUES ('C00001', 'ADA', 1)");
    tag(&mut s, "INSERT INTO shopdb.ord VALUES ('C00001', 'O001', 1, 'X')");
    assert_eq!(rows(&mut s, "SELECT custno, name, bal FROM shopdb.cust ORDER BY 1"), ["C00001|ADA|1", "C00009|ZED|9"]);
    assert_eq!(rows(&mut s, "SELECT c.name, o.ordno FROM shopdb.cust c JOIN shopdb.ord o ON o.cust_custno = c.custno"), ["ADA|O001"]);
    assert_eq!(rows(&mut other, "SELECT custno FROM shopdb.cust"), ["C00009"]);
    assert_eq!(tag(&mut s, "UPDATE shopdb.cust SET bal = bal + 10 WHERE custno = 'C00001'"), "UPDATE 1");
    assert_eq!(tag(&mut s, "UPDATE shopdb.cust SET bal = bal + 100 WHERE custno = 'C00001'"), "UPDATE 1");
    assert_eq!(tag(&mut s, "UPDATE shopdb.cust SET name = 'ZOE' WHERE custno = 'C00009'"), "UPDATE 1");
    assert_eq!(tag(&mut s, "UPDATE shopdb.cust SET bal = bal * 2 WHERE custno = 'C00009'"), "UPDATE 1");
    assert_eq!(rows(&mut s, "SELECT custno, name, bal FROM shopdb.cust ORDER BY 1"), ["C00001|ADA|111", "C00009|ZOE|18"]);
    assert_eq!(rows(&mut other, "SELECT name, bal FROM shopdb.cust"), ["ZED|9"]);
    // DLET takes the dependents with the row; the block no longer reads either.
    assert_eq!(tag(&mut s, "DELETE FROM shopdb.cust WHERE custno = 'C00001'"), "DELETE 1");
    assert!(rows(&mut s, "SELECT ordno FROM shopdb.ord").is_empty());
    assert_eq!(rows(&mut s, "SELECT custno FROM shopdb.cust"), ["C00009"]);
    assert_eq!(tag(&mut s, "ROLLBACK"), "ROLLBACK");
    assert_eq!(rows(&mut s, "SELECT custno, name, bal FROM shopdb.cust ORDER BY 1"), ["C00009|ZED|9"]);
    // Committed: the block's last state.
    tag(&mut s, "BEGIN");
    tag(&mut s, "UPDATE shopdb.cust SET bal = bal + 1 WHERE custno = 'C00009'");
    tag(&mut s, "UPDATE shopdb.cust SET bal = bal + 1 WHERE custno = 'C00009'");
    assert_eq!(tag(&mut s, "COMMIT"), "COMMIT");
    assert_eq!(rows(&mut other, "SELECT bal FROM shopdb.cust"), ["11"]);
}

/// unit of work out and lets the program go on.
#[test]
fn writes_beside_a_program() {
    let env = Arc::new(env("prog", true));
    let mut s = env.sess("a");
    tag(&mut s, "INSERT INTO shopdb.cust VALUES ('C00001', 'ADA', 1), ('C00002', 'BO', 2)");
    // The program holds C00001 and changes it.
    let mut p = env.prog();
    let (st, mut io) = call(env.engine(), &mut p, "GHU ", 30, None, &[cust_ssa("C00001")]);
    assert_eq!(st, "  ");
    io[18..22].copy_from_slice(&[0x00, 0x00, 0x05, 0x0C]);
    assert_eq!(call(env.engine(), &mut p, "REPL", 0, Some(io), &[]).0, "  ");
    let w0 = env.waits();
    let e2 = env.clone();
    let t = std::thread::spawn(move || {
        let mut s2 = e2.sess("a");
        s2.query("UPDATE shopdb.cust SET name = 'ADA L' WHERE custno = 'C00001'").map(|r| r.tag)
    });
    env.until_waits(w0 + 1);
    env.engine().commit(&mut p, true, None).unwrap();
    let got = t.join().unwrap();
    assert!(got.as_ref().is_err_and(|e| e.starts_with("40001:")), "{got:?}");
    assert_eq!(tag(&mut s, "UPDATE shopdb.cust SET name = 'ADA L' WHERE custno = 'C00001'"), "UPDATE 1");
    assert_eq!(rows(&mut s, "SELECT name, bal FROM shopdb.cust WHERE custno = 'C00001'"), ["ADA L|50"]);
    // Deadlock: SQL holds C00001, the program holds C00002 and waits for C00001, then SQL asks
    // for C00002: the requester ends (by the lock manager's rule, as neither issued INIT
    // STATUS GROUPB).
    tag(&mut s, "BEGIN");
    tag(&mut s, "UPDATE shopdb.cust SET name = 'X' WHERE custno = 'C00001'");
    // The program changes C00002 (a record it only read is released when it moves on, and a
    // REPL that changes nothing is no change).
    let mut p = env.prog();
    let (st, mut io) = call(env.engine(), &mut p, "GHU ", 30, None, &[cust_ssa("C00002")]);
    assert_eq!(st, "  ");
    io[18..22].copy_from_slice(&[0x00, 0x00, 0x03, 0x0C]);
    assert_eq!(call(env.engine(), &mut p, "REPL", 0, Some(io), &[]).0, "  ");
    let w0 = env.waits();
    let e2 = env.clone();
    let t = std::thread::spawn(move || {
        let (st, _) = call(e2.engine(), &mut p, "GHU ", 30, None, &[cust_ssa("C00001")]);
        e2.engine().commit(&mut p, true, None).unwrap();
        st
    });
    env.until_waits(w0 + 1);
    let e = err(&mut s, "UPDATE shopdb.cust SET name = 'Y' WHERE custno = 'C00002'");
    assert!(e.starts_with("40P01:"), "{e}");
    assert_eq!(t.join().unwrap(), "  ", "the program goes on once SQL's unit of work is backed out");
    assert_eq!(tag(&mut s, "ROLLBACK"), "ROLLBACK");
    assert_eq!(rows(&mut s, "SELECT custno, name FROM shopdb.cust ORDER BY 1"), ["C00001|ADA L", "C00002|BO"]);
    assert_eq!(rows(&mut s, "SELECT bal FROM shopdb.cust WHERE custno = 'C00002'"), ["30"], "the program committed after the backout");
}

/// Rights from the profile PSB's PROCOPT: I inserts, R replaces, D deletes, G only reads.
#[test]
fn rights_per_procopt() {
    let env = env("rights", true);
    let mut a = env.sess("a");
    tag(&mut a, "INSERT INTO shopdb.cust VALUES ('C00001', 'ADA', 1), ('C00002', 'BO', 2)");
    let ins = "INSERT INTO shopdb.cust VALUES ('C00009', 'NEW', 9)";
    let upd = "UPDATE shopdb.cust SET name = 'Z' WHERE custno = 'C00001'";
    let del = "DELETE FROM shopdb.cust WHERE custno = 'C00002'";
    for (user, ok) in [("g", [false, false, false]), ("i", [true, false, false]), ("r", [false, true, false]), ("d", [false, false, true])] {
        let mut s = env.sess(user);
        for (q, allowed) in [ins, upd, del].iter().zip(ok) {
            match s.query(q) {
                Ok(_) => assert!(allowed, "{user}: {q} was allowed"),
                Err(e) => assert!(!allowed && e.starts_with("42501:"), "{user}: {q}: {e}"),
            }
        }
    }
    assert_eq!(rows(&mut a, "SELECT custno, name FROM shopdb.cust ORDER BY 1"), ["C00001|Z", "C00009|NEW"]);
}

/// With the switch off, everything is as before: writes 25006, a profile PSB with an update
/// PROCOPT refused when the server starts.
#[test]
fn writes_off_by_default() {
    let env = env("off", false);
    let mut s = env.sess("g");
    for q in ["INSERT INTO shopdb.cust VALUES ('C00001', 'ADA', 1)", "UPDATE shopdb.cust SET name = 'Z'", "DELETE FROM shopdb.cust"] {
        assert!(err(&mut s, q).starts_with("25006:cannot execute"), "{q}");
    }
    assert_eq!(rows(&mut s, "SHOW transaction_read_only"), ["on"]);
    std::fs::write(env.d.join("A.psb"), profile("A")).unwrap();
    let cfg = SqlConfig::from_json_at(&serde_json::json!({"listen": "127.0.0.1:0", "users": [{"name": "a", "password": "plain:x", "psb": "A.psb"}]}), &env.d)
        .unwrap();
    let e = provider(&env.app, &cfg).err().unwrap();
    assert!(e.contains("agents only read") && e.contains("\"writes\": true"), "{e}");
}

/// "When a source segment is inserted, deleted, or replaced in the database, IMS keeps the
/// index current regardless whether the application program performing the update uses the
/// secondary index" (IMS 15.5 Database Administration, SC27-8826, "How the secondary index is
/// maintained", PDF p.348). A program reads the items by colour through the index.
#[test]
fn secondary_index_follows_sql_writes() {
    let env = env("xdfld", true);
    let mut s = env.sess("a");
    let by_colour = |c: &str| -> Option<String> {
        let mut p = env.prog();
        let (st, io) = call_on(env.engine(), &mut p, 2, "GU  ", 16, None, &[e(&format!("ITEM    (XCOLOR  = {c:<8})"))]);
        env.engine().commit(&mut p, true, None).unwrap();
        match st.as_str() {
            "  " => Some(String::from_utf8(oliviadb_dli::ebcdic::from_ebcdic(&io[..8])).unwrap()),
            "GE" => None,
            o => panic!("GU by colour {c}: {o}"),
        }
    };
    tag(&mut s, "INSERT INTO itemdb.item VALUES ('I0000001', 'RED')");
    assert_eq!(by_colour("RED").as_deref(), Some("I0000001"));
    tag(&mut s, "UPDATE itemdb.item SET color = 'BLUE' WHERE itemno = 'I0000001'");
    assert_eq!(by_colour("RED"), None);
    assert_eq!(by_colour("BLUE").as_deref(), Some("I0000001"));
    tag(&mut s, "DELETE FROM itemdb.item");
    assert_eq!(by_colour("BLUE"), None);
}

/// Every way PostgreSQL has to ask for a read-only transaction is honoured: a write is 25006 and nothing is stored
/// (PostgreSQL 16 documentation, SET TRANSACTION <https://www.postgresql.org/docs/16/sql-set-transaction.html>,
/// BEGIN <https://www.postgresql.org/docs/16/sql-begin.html>, default_transaction_read_only in 20.11.1
/// <https://www.postgresql.org/docs/16/runtime-config-client.html>; SQLSTATEs as postgres:16 answers them).
#[test]
fn read_only_is_honoured() {
    let env = env("ro", true);
    let mut s = env.sess("a");
    tag(&mut s, "INSERT INTO shopdb.cust VALUES ('C00001', 'ADA', 1)");
    let writes = ["INSERT INTO shopdb.cust VALUES ('C00002', 'BO', 2)", "UPDATE shopdb.cust SET name = 'Z'", "DELETE FROM shopdb.cust"];
    let ways: [&[&str]; 12] = [
        &["BEGIN READ ONLY"],
        &["BEGIN ISOLATION LEVEL READ COMMITTED, READ ONLY"],
        &["START TRANSACTION READ ONLY"],
        &["BEGIN", "SET TRANSACTION READ ONLY"],
        &["BEGIN", "SET transaction_read_only = on"],
        &["BEGIN", "SET LOCAL transaction_read_only TO true"],
        &["SET SESSION CHARACTERISTICS AS TRANSACTION READ ONLY"],
        &["SET default_transaction_read_only = on"],
        &["SET default_transaction_read_only = 'yes'", "BEGIN"],
        &["BEGIN", "SET LOCAL default_transaction_read_only = on", "COMMIT", "BEGIN READ ONLY"],
        &["BEGIN READ ONLY", "COMMIT AND CHAIN"],
        &["BEGIN READ ONLY", "ROLLBACK AND CHAIN"],
    ];
    for way in ways {
        for w in writes {
            let mut s = env.sess("a");
            for q in way {
                tag(&mut s, q);
            }
            let e = err(&mut s, w);
            assert!(e.starts_with("25006:cannot execute"), "{way:?} {w}: {e}");
            tag(&mut s, "ROLLBACK");
        }
    }
    assert_eq!(rows(&mut s, "SELECT custno, name FROM shopdb.cust"), ["C00001|ADA"]);

    // SHOW says what holds; READ WRITE after a query of the block is 25001, before it is taken.
    tag(&mut s, "SET default_transaction_read_only = on");
    assert_eq!(rows(&mut s, "SHOW transaction_read_only"), ["on"]);
    assert_eq!(rows(&mut s, "SHOW default_transaction_read_only"), ["on"]);
    assert_eq!(rows(&mut s, "SELECT current_setting('transaction_read_only')"), ["on"]);
    tag(&mut s, "BEGIN READ WRITE");
    assert_eq!(rows(&mut s, "SHOW transaction_read_only"), ["off"]);
    assert_eq!(tag(&mut s, "UPDATE shopdb.cust SET name = 'EVE'"), "UPDATE 1");
    tag(&mut s, "ROLLBACK");
    tag(&mut s, "BEGIN");
    tag(&mut s, "SET TRANSACTION READ WRITE");
    tag(&mut s, "ROLLBACK");
    for late in ["SET TRANSACTION READ WRITE", "SET transaction_read_only = off"] {
        tag(&mut s, "BEGIN");
        rows(&mut s, "SELECT custno FROM shopdb.cust");
        assert!(err(&mut s, late).starts_with("25001:"), "{late}");
        tag(&mut s, "ROLLBACK");
    }
    // A rollback takes back what the block set, and RESET returns to the connection's value.
    tag(&mut s, "RESET default_transaction_read_only");
    tag(&mut s, "BEGIN");
    tag(&mut s, "SET default_transaction_read_only = on");
    tag(&mut s, "ROLLBACK");
    assert_eq!(rows(&mut s, "SHOW default_transaction_read_only"), ["off"]);
    tag(&mut s, "BEGIN");
    tag(&mut s, "SET LOCAL default_transaction_read_only = on");
    tag(&mut s, "COMMIT");
    assert_eq!(rows(&mut s, "SHOW default_transaction_read_only"), ["off"]);
    assert_eq!(tag(&mut s, "UPDATE shopdb.cust SET name = 'EVE'"), "UPDATE 1");
}

/// What cannot be honoured is refused where going on would leave wrong data or lift a protection; otherwise it is
/// taken and the client is warned (SQLSTATE class 01), for one release. Statements and their SQLSTATEs as
/// postgres:16 answers them.
#[test]
fn settings_are_honoured_warned_or_refused() {
    let env = env("set", true);
    let refused = [
        ("BEGIN ISOLATION LEVEL zzz", "42601"),
        ("SET TRANSACTION ISOLATION LEVEL zzz", "42601"),
        ("BEGIN READ zzz", "42601"),
        ("BEGIN DEFERRABLE zzz", "42601"),
        ("START TRANSACTION zzz", "42601"),
        ("COMMIT zzz", "42601"),
        ("ROLLBACK zzz", "42601"),
        ("DISCARD zzz", "42601"),
        ("SET default_transaction_read_only = zzz", "22023"),
        ("SET statement_timeout = 'soon'", "22023"),
        ("SET ROLE g", "0A000"),
        ("SET SESSION AUTHORIZATION g", "0A000"),
        ("ROLLBACK TO SAVEPOINT a", "25P01"),
    ];
    for (q, code) in refused {
        let mut s = env.sess("a");
        let e = err(&mut s, q);
        assert!(e.starts_with(code), "{q}: {e}");
    }
    let warned = [
        "BEGIN ISOLATION LEVEL SERIALIZABLE",
        "START TRANSACTION ISOLATION LEVEL REPEATABLE READ",
        "SET TRANSACTION ISOLATION LEVEL SERIALIZABLE",
        "SET SESSION CHARACTERISTICS AS TRANSACTION ISOLATION LEVEL SERIALIZABLE",
        "SET default_transaction_isolation = 'serializable'",
        "SET zzz_unknown = 1",
        "RESET zzz_unknown",
        "SET lock_timeout = '2s'",
        "SET idle_in_transaction_session_timeout = 'soon'",
        "SET row_security = off",
    ];
    for q in warned {
        let mut s = env.sess("a");
        tag(&mut s, q);
        assert!(s.warnings.len() == 1 && s.warnings[0].0 == "01000", "{q}: {:?}", s.warnings);
        assert_eq!(rows(&mut s, "SHOW transaction_isolation"), ["read committed"], "{q}");
    }
    // The stronger level asked for with READ ONLY: warned, and read-only all the same.
    let mut s = env.sess("a");
    tag(&mut s, "BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY");
    assert!(err(&mut s, "DELETE FROM shopdb.cust").starts_with("25006:"));
    let mut s = env.sess("a");
    for q in [
        "SET application_name = 'x'",
        "SET extra_float_digits = 3",
        "SET client_encoding = 'UTF8'",
        "SET DateStyle = 'ISO, DMY'",
        "SET oliviadb.zzz = 1",
        "SET lock_timeout = 0",
        "SET search_path = shopdb",
        "BEGIN ISOLATION LEVEL READ COMMITTED READ WRITE NOT DEFERRABLE",
        "COMMIT WORK",
        "DISCARD ALL",
        // Where nothing can be written, a savepoint has nothing to undo.
        "BEGIN READ ONLY",
        "SAVEPOINT a",
        "ROLLBACK TO SAVEPOINT a",
        "RELEASE a",
        "ROLLBACK",
    ] {
        tag(&mut s, q);
        assert!(s.warnings.is_empty(), "{q}: {:?}", s.warnings);
    }
    assert_eq!(tag(&mut s, "SET statement_timeout = '2s'"), "SET");
    assert_eq!(rows(&mut s, "SHOW statement_timeout"), ["2000"]);
}

/// A savepoint is taken (drivers and ORMs set one around reads); going back to it is refused where that would have
/// to undo a write, and the transaction then commits nothing (SQLSTATEs 25P01, 3B001 as postgres:16 answers them;
/// 0A000 where only OliviaDB refuses).
#[test]
fn a_savepoint_never_loses_or_keeps_a_write_wrongly() {
    let env = env("sp", true);
    let mut s = env.sess("a");
    let insert = |k: &str| format!("INSERT INTO shopdb.cust VALUES ('{k}', 'ADA', 1)");
    tag(&mut s, "BEGIN");
    for q in ["SAVEPOINT a", "SELECT custno FROM shopdb.cust", "ROLLBACK TO SAVEPOINT a", "RELEASE SAVEPOINT a"] {
        tag(&mut s, q);
    }
    assert!(err(&mut s, "RELEASE a").starts_with("3B001:"));
    // A failed block without a write goes on from its savepoint.
    tag(&mut s, "ROLLBACK");
    tag(&mut s, "BEGIN");
    tag(&mut s, "SAVEPOINT a");
    err(&mut s, "SELECT nope FROM shopdb.cust");
    tag(&mut s, "ROLLBACK TO a");
    // A write before the savepoint stays; one after it cannot be taken back.
    tag(&mut s, &insert("C00001"));
    tag(&mut s, "SAVEPOINT b");
    tag(&mut s, "ROLLBACK TO b");
    tag(&mut s, &insert("C00002"));
    assert!(err(&mut s, "ROLLBACK TO b").starts_with("0A000:"));
    assert_eq!(tag(&mut s, "COMMIT"), "ROLLBACK");
    assert_eq!(stored(&env, "C00001"), None);
    assert_eq!(stored(&env, "C00002"), None);
    // A failed block that had written has lost the write: no savepoint brings it back.
    tag(&mut s, "BEGIN");
    tag(&mut s, &insert("C00001"));
    tag(&mut s, "SAVEPOINT c");
    err(&mut s, &insert("C00001"));
    assert!(err(&mut s, "ROLLBACK TO c").starts_with("0A000:"));
    assert_eq!(tag(&mut s, "COMMIT"), "ROLLBACK");
    assert_eq!(stored(&env, "C00001"), None);
}

/// The same over the listener: simple and extended protocol, a statement prepared before the session became
/// read-only, and `options=-c default_transaction_read_only=on` at connect (PostgreSQL 16 documentation, 34.1.2).
#[tokio::test(flavor = "multi_thread")]
async fn read_only_over_the_listener() {
    let env = env("ro-wire", true);
    let cfg = SqlConfig::from_json_at(
        &serde_json::json!({"listen": "127.0.0.1:0", "writes": true, "users": [{"name": "a", "password": "plain:change-me", "psb": "A.psb"}]}),
        &env.d,
    )
    .unwrap();
    let server = oliviadb_sql::server::Server::with_provider(Arc::new(provider(&env.app, &cfg).unwrap()), oliviadb_sql::server::single(), [7; 32]);
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || Arc::new(server).serve(l));
    let connect = async |options: &str| {
        let url = format!("host=127.0.0.1 port={port} user=a password=change-me dbname=db{options}");
        let (client, conn) = tokio_postgres::connect(&url, tokio_postgres::NoTls).await.unwrap();
        tokio::spawn(conn);
        client
    };
    let code = |e: tokio_postgres::Error| e.code().unwrap_or_else(|| panic!("{e}")).code().to_string();
    let insert = "INSERT INTO shopdb.cust VALUES ('C00001', 'ADA', 1)";

    let c = connect("").await;
    let prepared = c.prepare(insert).await.unwrap();
    c.batch_execute("SET default_transaction_read_only = on").await.unwrap();
    assert_eq!(code(c.execute(&prepared, &[]).await.unwrap_err()), "25006");
    assert_eq!(code(c.batch_execute(insert).await.unwrap_err()), "25006");
    assert_eq!(code(c.batch_execute(&format!("BEGIN READ ONLY; {insert}")).await.unwrap_err()), "25006");
    c.batch_execute("ROLLBACK").await.unwrap();

    let c = connect(" options='-c default_transaction_read_only=on'").await;
    assert_eq!(code(c.execute(insert, &[]).await.unwrap_err()), "25006");
    assert_eq!(c.query_one("SHOW default_transaction_read_only", &[]).await.unwrap().get::<_, String>(0), "on");
    c.batch_execute("RESET ALL").await.unwrap();
    assert_eq!(code(c.batch_execute(insert).await.unwrap_err()), "25006");
    assert_eq!(stored(&env, "C00001"), None);

    let c = connect(" options='--default-transaction-read-only=off'").await;
    c.batch_execute(insert).await.unwrap();
}
