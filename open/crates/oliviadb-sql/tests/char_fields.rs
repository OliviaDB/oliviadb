// SPDX-License-Identifier: Apache-2.0
//! Character fields of a DBD in the SQL projection are `character(n)` (issue #6). The
//! expectations are PostgreSQL's rules for that type (PostgreSQL documentation 8.3
//! "Character Types", https://www.postgresql.org/docs/current/datatype-character.html):
//! "Values of type character are physically padded with spaces to the specified width n,
//! and are stored and displayed that way"; "trailing spaces are treated as semantically
//! insignificant and disregarded when comparing two values of type character"; "Trailing
//! spaces are removed when converting a character value to one of the other string types"
//! (the page's example: `char_length` of a `character(4)` holding `ok` is 2). The type's
//! object id and name are `pg_type`'s: 1042, `bpchar`, shown by `format_type` as
//! `character(n)`.

use oliviadb_dli::{PcbRef, Runtime, Status, System};
use oliviadb_dli_view::agentpsb::AgentPsb;
use oliviadb_sql::exec::{Limits, Session};
use std::sync::{Arc, Mutex};

const DBD: &str = "         DBD   NAME=PARTDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=PART,PARENT=0,BYTES=20
         FIELD NAME=(PARTNO,SEQ,U),BYTES=6,START=1
         FIELD NAME=DESC,BYTES=14,START=7
         DBDGEN
         FINISH
         END
";
const LOADER: &str = "         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=A,KEYLEN=6
         SENSEG NAME=PART,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=PARTLOAD
         END
";
const REPORTS: &str = "         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=G,KEYLEN=6
         SENSEG NAME=PART,PARENT=0
         ROWS  DBDNAME=PARTDB,ALL=YES
         PSBGEN LANG=COBOL,PSBNAME=REPORTS
         END
";

fn session(tag: &str) -> Session {
    let d = std::env::temp_dir().join(format!("oliviadb-sql-chars-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mut sys = System::open(oliviadb_core::vfs::OsVfs::arc(), d.to_str().unwrap(), oliviadb_core::Options::default()).unwrap();
    sys.define_dbd(DBD).unwrap();
    sys.define_psb(LOADER).unwrap();
    let rt = Runtime::EBCDIC;
    let mut prog = sys.schedule("PARTLOAD", rt).unwrap();
    let mut mask = vec![0u8; prog.mask_len(PcbRef::Db(0))];
    prog.init_mask(PcbRef::Db(0), &mut mask);
    for (no, desc) in [("P00001", "BOLT"), ("P00002", "  NUT"), ("P00003", "")] {
        let seg = format!("{no}{desc:<14}");
        let mut io = rt.charset.encode(seg.as_bytes());
        let (func, ssa) = (rt.charset.encode(b"ISRT"), rt.charset.encode(b"PART     "));
        let st = prog.call(&mut sys, &func, PcbRef::Db(0), &mut mask, &mut io, &[ssa.as_slice()]);
        assert_eq!(st, Status::OK, "{seg}: {:?}", prog.last_error());
    }
    prog.sync_point(&mut sys).unwrap();
    drop(prog);
    let src = Arc::new(oliviadb_dli_view::replica::ReplicaSource::new(Arc::new(Mutex::new(sys)), &["PARTDB"], rt).unwrap());
    let psb = AgentPsb::parse(REPORTS).unwrap();
    let (tables, data) = oliviadb_sql::data::dli_session(src, &psb, Default::default(), [7; 32], None).unwrap();
    Session::with_data(tables, data, Limits::default())
}

fn rows(s: &mut Session, q: &str) -> Vec<Vec<Option<String>>> {
    let rs = s.query(q).unwrap_or_else(|e| panic!("{q}: {e}"));
    oliviadb_sql::server::text_rows(&rs)
}

fn one(s: &mut Session, q: &str) -> String {
    rows(s, q)[0][0].clone().unwrap()
}

#[test]
fn a_character_field_is_shown_padded_to_its_width() {
    let mut s = session("pad");
    let r = rows(&mut s, "SELECT partno, desc FROM partdb.part ORDER BY partno");
    let got: Vec<(String, String)> = r.into_iter().map(|x| (x[0].clone().unwrap(), x[1].clone().unwrap())).collect();
    assert_eq!(got, vec![("P00001".into(), "BOLT          ".into()), ("P00002".into(), "  NUT         ".into()), ("P00003".into(), "              ".into()),]);
}

#[test]
fn trailing_blanks_are_disregarded_in_comparisons() {
    let mut s = session("cmp");
    assert_eq!(one(&mut s, "SELECT count(*) FROM partdb.part WHERE desc = 'BOLT          '"), "1");
    assert_eq!(one(&mut s, "SELECT count(*) FROM partdb.part WHERE desc = 'BOLT'"), "1");
    assert_eq!(one(&mut s, "SELECT count(*) FROM partdb.part WHERE desc = ''"), "1");
    // Leading blanks count.
    assert_eq!(one(&mut s, "SELECT count(*) FROM partdb.part WHERE desc = 'NUT'"), "0");
}

#[test]
fn as_text_the_trailing_blanks_are_removed() {
    let mut s = session("text");
    assert_eq!(one(&mut s, "SELECT char_length(desc) FROM partdb.part WHERE partno = 'P00001'"), "4");
    assert_eq!(one(&mut s, "SELECT desc || '|' FROM partdb.part WHERE partno = 'P00002'"), "  NUT|");
}

#[test]
fn the_column_is_character_n() {
    let mut s = session("type");
    let r = rows(&mut s, "SELECT data_type, character_maximum_length FROM information_schema.columns WHERE table_name = 'part' AND column_name = 'desc'");
    assert_eq!(r, vec![vec![Some("character".to_string()), Some("14".to_string())]]);
    let rs = s.query("SELECT desc FROM partdb.part").unwrap();
    assert_eq!((rs.cols[0].1.oid(), rs.cols[0].1.typmod()), (1042, 18));
}

/// A date or time that does not exist is refused in the projection over DL/I data too
/// (OliviaDB/oliviadb#341; times after 2042 are outside the source clock of DL/I data): 22008 datetime_field_overflow (PostgreSQL 16 documentation,
/// Appendix A), literal and parameter. The impossible times lie in the future, where a time
/// rolled over to a real one would answer the newest state.
#[test]
fn an_impossible_as_of_time_is_refused_over_dli_data() {
    let mut s = session("asof");
    // A time that exists is not refused as a date (this store may hold no source times).
    let real = s.query("SELECT count(*) FROM partdb.part AS OF TIMESTAMP '2040-02-29 00:00:00'").err();
    assert!(!real.as_deref().is_some_and(|e| e.starts_with("22008:")), "{real:?}");
    let stmt = s.parse("SELECT count(*) FROM partdb.part AS OF TIMESTAMP $1").unwrap();
    for t in ["2040-02-30 00:00:00", "2040-04-31 00:00:00", "2040-01-01 25:00:00"] {
        let e = s.query(&format!("SELECT count(*) FROM partdb.part AS OF TIMESTAMP '{t}'")).err().unwrap_or_else(|| panic!("{t}: answered"));
        assert!(e.starts_with("22008:"), "{t}: {e}");
        let e = s.run(&stmt, &[oliviadb_sql::value::Val::Text(t.into())]).err().unwrap_or_else(|| panic!("{t}: answered"));
        assert!(e.starts_with("22008:"), "{t}: {e}");
    }
}
