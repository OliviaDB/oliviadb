// SPDX-License-Identifier: Apache-2.0
//! A ROWS rule never shows a row because its field cannot be judged (docs/agent-data.md): a
//! variable-length segment too short for the field, or cut in the middle of it, or field bytes
//! that are not a value, are hidden by NE as by EQ and IN. Segments above the guarded one,
//! which have no such field by design, stay visible under NE. A variable-length segment begins
//! with its two-byte length, which counts itself (IMS 15 Database Administration, "Variable-
//! length segments").

use oliviadb_dli::{PcbRef, Runtime, Status, System};
use oliviadb_dli_view::agentpsb::AgentPsb;
use oliviadb_sql::exec::{Limits, Session};
use std::sync::{Arc, Mutex};

const DBD: &str = "         DBD   NAME=PARTDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=PART,PARENT=0,BYTES=6
         FIELD NAME=(PARTNO,SEQ,U),BYTES=6,START=1
         SEGM  NAME=ITEM,PARENT=PART,BYTES=(14,6)
         FIELD NAME=(ITEMNO,SEQ,U),BYTES=4,START=3
         FIELD NAME=BRANCH,BYTES=4,START=7
         FIELD NAME=TAIL,BYTES=4,START=11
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

/// The ROWS statement continues on a second line (X in column 72).
fn view(rule: &str) -> String {
    let rows = format!("{:<71}X", "         ROWS  DBDNAME=PARTDB,SEGMENT=ITEM,FIELD=BRANCH,");
    format!(
        "         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=G,KEYLEN=10
         SENSEG NAME=PART,PARENT=0
         SENSEG NAME=ITEM,PARENT=PART
{rows}
               {rule}
         PSBGEN LANG=COBOL,PSBNAME=NARROW
         END
"
    )
}

/// (item number, the bytes after it): a full record of another branch, one of branch NRTH,
/// one without the field, one with half of it, one whose field is binary zeros.
const ITEMS: [(&str, &[u8]); 5] = [("I001", b"SOUTTAIL"), ("I002", b"NRTHTAIL"), ("I003", b""), ("I004", b"NR"), ("I005", &[0, 0, 0, 0])];

fn session(tag: &str, rule: &str) -> Session {
    let d = std::env::temp_dir().join(format!("oliviadb-sql-rowsne-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mut sys = System::open(oliviadb_core::vfs::OsVfs::arc(), d.to_str().unwrap(), oliviadb_core::Options::default()).unwrap();
    sys.define_dbd(DBD).unwrap();
    sys.define_psb(LOADER).unwrap();
    let rt = Runtime::EBCDIC;
    let ch = |s: &[u8]| rt.charset.encode(s);
    let mut prog = sys.schedule("PARTLOAD", rt).unwrap();
    let mut mask = vec![0u8; prog.mask_len(PcbRef::Db(0))];
    prog.init_mask(PcbRef::Db(0), &mut mask);
    let mut isrt = |sys: &mut System, mut io: Vec<u8>, ssas: &[&[u8]]| {
        let st = prog.call(sys, &ch(b"ISRT"), PcbRef::Db(0), &mut mask, &mut io, ssas);
        assert_eq!(st, Status::OK, "{:?}", prog.last_error());
    };
    isrt(&mut sys, ch(b"P00001"), &[&ch(b"PART     ")]);
    for (no, rest) in ITEMS {
        let mut io = ((6 + rest.len()) as u16).to_be_bytes().to_vec();
        io.extend(ch(no.as_bytes()));
        // The zeros are bytes, not characters.
        io.extend(if rest.first() == Some(&0) { rest.to_vec() } else { ch(rest) });
        isrt(&mut sys, io, &[&ch(b"PART    (PARTNO  = P00001)"), &ch(b"ITEM     ")]);
    }
    prog.sync_point(&mut sys).unwrap();
    drop(prog);
    let src = Arc::new(oliviadb_dli_view::replica::ReplicaSource::new(Arc::new(Mutex::new(sys)), &["PARTDB"], rt).unwrap());
    let psb = AgentPsb::parse(&view(rule)).unwrap();
    let user = [("branch".to_string(), "NRTH".to_string())].into_iter().collect();
    let (tables, data) = oliviadb_sql::data::dli_session(src, &psb, user, [7; 32], None).unwrap();
    Session::with_data(tables, data, Limits::default())
}

fn column(s: &mut Session, q: &str) -> Vec<String> {
    let rs = s.query(q).unwrap_or_else(|e| panic!("{q}: {e}"));
    oliviadb_sql::server::text_rows(&rs).into_iter().map(|r| r[0].clone().unwrap_or_default().trim_end().to_string()).collect()
}

fn shown(tag: &str, rule: &str) -> (Vec<String>, Vec<String>) {
    let mut s = session(tag, rule);
    (column(&mut s, "SELECT itemno FROM partdb.item ORDER BY 1"), column(&mut s, "SELECT partno FROM partdb.part"))
}

#[test]
fn ne_hides_what_it_cannot_judge_and_keeps_the_parents() {
    assert_eq!(shown("ne", "OP=NE,VALUE=NRTH"), (vec!["I001".to_string()], vec!["P00001".to_string()]));
}

#[test]
fn ne_against_an_attribute_the_user_does_not_have_hides_the_rows() {
    assert_eq!(shown("unset", "OP=NE,VALUE=$USER.REGION"), (vec![], vec!["P00001".to_string()]));
}

#[test]
fn eq_and_in_hide_the_same_rows_and_the_parents() {
    assert_eq!(shown("eq", "OP=EQ,VALUE=NRTH"), (vec!["I002".to_string()], vec![]));
    assert_eq!(shown("in", "OP=IN,VALUE=(NRTH,SOUT)"), (vec!["I001".to_string(), "I002".to_string()], vec![]));
}

#[test]
fn order_comparisons_and_other_negations_are_not_row_rules() {
    for op in ["LT", "LE", "GT", "GE", "NOTIN", "NOT"] {
        let e = AgentPsb::parse(&view(&format!("OP={op},VALUE=NRTH"))).err().unwrap_or_else(|| panic!("OP={op} accepted"));
        assert!(e.contains(&format!("OP={op}")), "{e}");
    }
}
