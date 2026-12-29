// SPDX-License-Identifier: Apache-2.0
//! SQL over a database that keeps EBCDIC key order (OliviaDB/oliviadb#1085): ORDER BY, ranges,
//! min and max over its character columns follow code page 037, as DL/I calls on the same data
//! do: lower-case letters, then upper-case, then digits.

use oliviadb_dli::{PcbRef, Runtime, Status, System};
use oliviadb_dli_view::agentpsb::AgentPsb;
use oliviadb_sql::exec::{Limits, Session};
use std::sync::{Arc, Mutex};

const DBD: &str = "         DBD   NAME=PARTDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=PART,PARENT=0,BYTES=8
         FIELD NAME=(PARTNO,SEQ,U),BYTES=4,START=1
         FIELD NAME=DESC,BYTES=4,START=5
         DBDGEN
         FINISH
         END
";
const LOADER: &str = "         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=A,KEYLEN=4
         SENSEG NAME=PART,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=PARTLOAD
         END
";
const REPORTS: &str = "         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=G,KEYLEN=4
         SENSEG NAME=PART,PARENT=0
         ROWS  DBDNAME=PARTDB,ALL=YES
         PSBGEN LANG=COBOL,PSBNAME=REPORTS
         END
";

fn session(ordered: bool) -> Session {
    let d = std::env::temp_dir().join(format!("oliviadb-sql-order-{}-{ordered}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mut sys = System::open(oliviadb_core::vfs::OsVfs::arc(), d.to_str().unwrap(), oliviadb_core::Options::default()).unwrap();
    sys.define_dbd(DBD).unwrap();
    sys.define_psb(LOADER).unwrap();
    if ordered {
        sys.keep_ebcdic_order("PARTDB").unwrap();
    }
    let rt = Runtime::ASCII_BE;
    let mut prog = sys.schedule("PARTLOAD", rt).unwrap();
    let mut mask = vec![0u8; prog.mask_len(PcbRef::Db(0))];
    prog.init_mask(PcbRef::Db(0), &mut mask);
    let keys: [&[u8]; 6] = [b"1A  ", b"ZZ  ", b"A1  ", b"a1  ", &[0, 0, 0, 0], &[0xFF; 4]];
    for key in keys {
        let mut io = [key, key].concat();
        let st = prog.call(&mut sys, b"ISRT", PcbRef::Db(0), &mut mask, &mut io, &[b"PART     "]);
        assert_eq!(st, Status::OK, "{:?}", prog.last_error());
    }
    prog.sync_point(&mut sys).unwrap();
    drop(prog);
    let src = Arc::new(oliviadb_dli_view::replica::ReplicaSource::new(Arc::new(Mutex::new(sys)), &["PARTDB"], rt).unwrap());
    let psb = AgentPsb::parse(REPORTS).unwrap();
    let (tables, data) = oliviadb_sql::data::dli_session(src, &psb, Default::default(), [7; 32], None).unwrap();
    Session::with_data(tables, data, Limits::default())
}

/// The first column of every row; LOW-VALUES and HIGH-VALUES as `low` and `high`.
fn keys(s: &mut Session, q: &str) -> Vec<String> {
    let rs = s.query(q).unwrap_or_else(|e| panic!("{q}: {e}"));
    oliviadb_sql::server::text_rows(&rs)
        .into_iter()
        .map(|r| match r[0].as_deref().unwrap() {
            "x:00000000" => "low".into(),
            "ÿÿÿÿ" => "high".into(),
            k => k.trim_end().to_string(),
        })
        .collect()
}

#[test]
fn order_by_and_ranges_follow_code_page_037() {
    let mut s = session(true);
    let all = ["low", "a1", "A1", "ZZ", "1A", "high"];
    assert_eq!(keys(&mut s, "SELECT partno FROM partdb.part ORDER BY partno"), all);
    assert_eq!(keys(&mut s, "SELECT partno FROM partdb.part ORDER BY partno DESC LIMIT 3"), ["high", "1A", "ZZ"]);
    assert_eq!(keys(&mut s, "SELECT partno FROM partdb.part ORDER BY partno LIMIT 3"), all[..3]);
    assert_eq!(keys(&mut s, "SELECT partno FROM partdb.part WHERE partno > 'A1' ORDER BY partno"), ["ZZ", "1A", "high"]);
    assert_eq!(keys(&mut s, "SELECT partno FROM partdb.part WHERE partno >= 'a1' AND partno < '1A' ORDER BY partno LIMIT 9"), ["a1", "A1", "ZZ"]);
    assert_eq!(keys(&mut s, "SELECT partno FROM partdb.part WHERE partno BETWEEN 'A1' AND '1A' ORDER BY partno"), ["A1", "ZZ", "1A"]);
    assert_eq!(keys(&mut s, "SELECT partno FROM partdb.part WHERE partno = 'ZZ'"), ["ZZ"]);
    // A character column that is no key is compared the same way, as an SSA compares it.
    assert_eq!(keys(&mut s, "SELECT desc FROM partdb.part WHERE desc < 'A1' ORDER BY desc"), ["low", "a1"]);
    assert_eq!(keys(&mut s, "SELECT max(partno) FROM partdb.part WHERE partno < 'ÿÿÿÿ'"), ["1A"]);
    assert_eq!(keys(&mut s, "SELECT min(partno) FROM partdb.part WHERE partno > 'x:00000000'"), ["a1"]);
    // Without the setting: by code points.
    let mut s = session(false);
    assert_eq!(keys(&mut s, "SELECT partno FROM partdb.part WHERE partno BETWEEN '1A' AND 'a1' ORDER BY partno"), ["1A", "A1", "ZZ", "a1"]);
}

/// Character values of a database with the option and of one without it in one statement:
/// a comparison of the two is in code page 037 order, and so is a sort, `min` or `max` over
/// a column that holds values of both (docs/mainframe/target.md, "Keep the EBCDIC order").
#[test]
fn values_of_both_kinds_compare_in_code_page_037() {
    let d = std::env::temp_dir().join(format!("oliviadb-sql-order-both-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mut sys = System::open(oliviadb_core::vfs::OsVfs::arc(), d.to_str().unwrap(), oliviadb_core::Options::default()).unwrap();
    let rt = Runtime::ASCII_BE;
    for (db, keys, ordered) in [("PARTDB", ["a1  ", "ZZ  "], true), ("PLAINDB", ["A1  ", "1A  "], false)] {
        sys.define_dbd(&DBD.replace("PARTDB", db)).unwrap();
        let psb = format!("L{}", &db[..4]);
        sys.define_psb(&LOADER.replace("PARTDB", db).replace("PARTLOAD", &psb)).unwrap();
        if ordered {
            sys.keep_ebcdic_order(db).unwrap();
        }
        let mut prog = sys.schedule(&psb, rt).unwrap();
        let mut mask = vec![0u8; prog.mask_len(PcbRef::Db(0))];
        prog.init_mask(PcbRef::Db(0), &mut mask);
        for key in keys {
            let mut io = [key.as_bytes(), key.as_bytes()].concat();
            assert_eq!(prog.call(&mut sys, b"ISRT", PcbRef::Db(0), &mut mask, &mut io, &[b"PART     "]), Status::OK);
        }
        prog.sync_point(&mut sys).unwrap();
    }
    let src = Arc::new(oliviadb_dli_view::replica::ReplicaSource::new(Arc::new(Mutex::new(sys)), &["PARTDB", "PLAINDB"], rt).unwrap());
    let pcb = "         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=G,KEYLEN=4\n         SENSEG NAME=PART,PARENT=0\n";
    let psb = REPORTS.replace(pcb, &format!("{pcb}{}", pcb.replace("PARTDB", "PLAINDB")));
    let psb = psb.replace("         ROWS  DBDNAME=PARTDB,ALL=YES\n", "         ROWS  DBDNAME=PARTDB,ALL=YES\n         ROWS  DBDNAME=PLAINDB,ALL=YES\n");
    let psb = AgentPsb::parse(&psb).unwrap();
    let (tables, data) = oliviadb_sql::data::dli_session(src, &psb, Default::default(), [7; 32], None).unwrap();
    let mut s = Session::with_data(tables, data, Limits::default());

    let from = "FROM partdb.part p CROSS JOIN plaindb.part q";
    let mixed = "CASE WHEN p.partno = 'a1' THEN q.partno ELSE p.partno END";
    assert_eq!(keys(&mut s, &format!("SELECT {mixed} AS k {from} ORDER BY k")), ["A1", "ZZ", "ZZ", "1A"]);
    assert_eq!(keys(&mut s, &format!("SELECT {mixed} AS k {from} ORDER BY k DESC")), ["1A", "ZZ", "ZZ", "A1"]);
    assert_eq!(keys(&mut s, &format!("SELECT max({mixed}) {from}")), ["1A"]);
    assert_eq!(keys(&mut s, &format!("SELECT min({mixed}) {from}")), ["A1"]);
    assert_eq!(keys(&mut s, &format!("SELECT p.partno {from} WHERE p.partno < q.partno ORDER BY p.partno, q.partno")), ["a1", "a1", "ZZ"]);
    // The database without the option alone keeps the order of code points.
    assert_eq!(keys(&mut s, "SELECT partno FROM plaindb.part ORDER BY partno"), ["1A", "A1"]);
}
