// SPDX-License-Identifier: Apache-2.0
//! A damaged entry in a database record that the view's ROWS rule hides is passed over with the
//! record: such a record answers as an absent one. In a record the user sees, the read is
//! refused (docs/sql.md).

use oliviadb_dli::{PcbRef, Runtime, Status, System};
use oliviadb_dli_view::agentpsb::AgentPsb;
use oliviadb_sql::exec::{Limits, Session};
use std::sync::{Arc, Mutex};

const DBD: &str = "         DBD   NAME=PARTDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=PART,PARENT=0,BYTES=10
         FIELD NAME=(PARTNO,SEQ,U),BYTES=6,START=1
         FIELD NAME=BRANCH,BYTES=4,START=7
         SEGM  NAME=ITEM,PARENT=PART,BYTES=4
         FIELD NAME=(ITEMNO,SEQ,U),BYTES=4,START=1
         DBDGEN
         FINISH
         END
";
const LOADER: &str = "         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=A,KEYLEN=10
         SENSEG NAME=PART,PARENT=0
         SENSEG NAME=ITEM,PARENT=PART
         PSBGEN LANG=COBOL,PSBNAME=PARTLOAD
         END
";

/// The user's view: the parts of his branch. The ROWS statement continues on a second line.
fn view() -> String {
    let rows = format!("{:<71}X", "         ROWS  DBDNAME=PARTDB,SEGMENT=PART,FIELD=BRANCH,");
    format!(
        "         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=G,KEYLEN=10
         SENSEG NAME=PART,PARENT=0
         SENSEG NAME=ITEM,PARENT=PART
{rows}
               OP=EQ,VALUE=$user.branch
         PSBGEN LANG=COBOL,PSBNAME=NARROW
         END
"
    )
}

/// P00001 is of the user's branch, P00002 and P00003 are not; `damaged` names the parts that
/// get an entry below them whose path key does not parse.
fn session(tag: &str, damaged: &[&str]) -> Session {
    let d = std::env::temp_dir().join(format!("oliviadb-sql-rowsdmg-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mut sys = System::open(oliviadb_core::vfs::OsVfs::arc(), d.to_str().unwrap(), oliviadb_core::Options::default()).unwrap();
    sys.define_dbd(DBD).unwrap();
    sys.define_psb(LOADER).unwrap();
    let rt = Runtime::EBCDIC;
    let ch = |s: &str| rt.charset.encode(s.as_bytes());
    let mut prog = sys.schedule("PARTLOAD", rt).unwrap();
    let mut mask = vec![0u8; prog.mask_len(PcbRef::Db(0))];
    prog.init_mask(PcbRef::Db(0), &mut mask);
    let mut isrt = |sys: &mut System, mut io: Vec<u8>, ssas: &[&[u8]]| {
        let st = prog.call(sys, &ch("ISRT"), PcbRef::Db(0), &mut mask, &mut io, ssas);
        assert_eq!(st, Status::OK, "{:?}", prog.last_error());
    };
    for (part, branch) in [("P00001", "NRTH"), ("P00002", "SOUT"), ("P00003", "SOUT")] {
        isrt(&mut sys, ch(&format!("{part}{branch}")), &[&ch("PART     ")]);
        isrt(&mut sys, ch("I001"), &[&ch(&format!("PART    (PARTNO  = {part})")), &ch("ITEM     ")]);
    }
    prog.sync_point(&mut sys).unwrap();
    drop(prog);
    let prefix = sys.store("PARTDB").unwrap().prefix();
    for part in damaged {
        let (root, value) = {
            let mut it = sys.db.iter(sys.db.last_ts());
            it.seek(&prefix).unwrap();
            while !it.key().windows(6).any(|w| w == ch(part)) {
                it.next().unwrap();
            }
            (it.key().to_vec(), it.value().to_vec())
        };
        let bad = [&root[..], &[0xEE, 0xEE, 0, 0]].concat();
        sys.db.commit(&[(bad, Some(value))]).unwrap();
    }
    let src = Arc::new(oliviadb_dli_view::replica::ReplicaSource::new(Arc::new(Mutex::new(sys)), &["PARTDB"], rt).unwrap());
    let psb = AgentPsb::parse(&view()).unwrap();
    let user = [("branch".to_string(), "NRTH".to_string())].into_iter().collect();
    let (tables, data) = oliviadb_sql::data::dli_session(src, &psb, user, [7; 32], None).unwrap();
    Session::with_data(tables, data, Limits::default())
}

fn rows(s: &mut Session, sql: &str) -> Result<usize, String> {
    s.query(sql).map(|r| r.rows.len()).map_err(|e| format!("{e:?}"))
}

const HIDDEN_OR_ABSENT: [&str; 6] = [
    "part_partno='P00002'",
    "part_partno='P00003'",
    "part_partno='P00009'",
    "part_partno>='P00002' and part_partno<'P00003'",
    "part_partno>'P00002'",
    "part_partno='P00002' and itemno='I001'",
];

#[test]
fn a_damaged_hidden_record_answers_as_an_absent_one() {
    let mut s = session("hidden", &["P00002"]);
    for w in HIDDEN_OR_ABSENT {
        assert_eq!(rows(&mut s, &format!("select * from partdb.item where {w}")), Ok(0), "{w}");
    }
    assert_eq!(rows(&mut s, "select * from partdb.item"), Ok(1));
    assert_eq!(rows(&mut s, "select * from partdb.part"), Ok(1));
}

#[test]
fn a_damaged_record_the_user_sees_is_still_refused() {
    let mut s = session("shown", &["P00001"]);
    for sql in ["select * from partdb.item", "select * from partdb.item where part_partno='P00001'"] {
        let e = rows(&mut s, sql).unwrap_err();
        assert!(e.contains("XX001"), "{sql}: {e}");
    }
    assert_eq!(rows(&mut s, "select * from partdb.item where part_partno='P00002'"), Ok(0));
}
