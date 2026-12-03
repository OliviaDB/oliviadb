// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Import from IMS catalog database records. The records are built here field by field at
//! the offsets of Database Administration, SC19-4214-02, chapter 11 (HEADER Table 4, DBD
//! Table 16, DSET Table 19, FLD Table 21, LCHILD Table 24, SEGM Table 31, XDFLD Table 33,
//! PCB Table 36, PSB Table 38, SF Table 41, SS Table 43), character fields in EBCDIC; the
//! expected definition is the DBDGEN/PSBGEN source those values come from (System
//! Utilities, SC19-4228-02, DBD and PSB generation statements), read by the same parser.

use oliviadb_dli::catalog_import::{CatSegment, import};
use oliviadb_dli::dbd::Dbd;
use oliviadb_dli::ebcdic::Charset;
use oliviadb_dli::psb::Psb;

enum V<'a> {
    C(&'a str, usize),
    X(u64, usize),
}

fn seg(name: &str, len: usize, fields: &[(usize, V)]) -> CatSegment {
    let mut d = vec![0u8; len];
    d[..2].copy_from_slice(&(len as u16).to_be_bytes());
    for (off, v) in fields {
        let at = off - 1;
        match v {
            V::C(s, n) => {
                let mut t = format!("{s:<n$}").into_bytes();
                t.truncate(*n);
                d[at..at + n].copy_from_slice(&Charset::Ebcdic.encode(&t));
            }
            V::X(x, n) => d[at..at + n].copy_from_slice(&x.to_be_bytes()[8 - n..]),
        }
    }
    CatSegment { name: name.into(), data: d }
}

fn header(kind: &str, name: &str) -> CatSegment {
    seg("HEADER", 82, &[(9, V::C(kind, 8)), (17, V::C(name, 8))])
}

fn fld(name: &str, seq: Option<&str>, bytes: u64, start: u64, ty: &str) -> CatSegment {
    let mut f = vec![(9, V::C(name, 8)), (21, V::X(bytes, 2)), (23, V::X(start, 2)), (25, V::C(ty, 1))];
    if let Some(u) = seq {
        f.push((17, V::C("SEQ", 3)));
        f.push((20, V::C(u, 1)));
    }
    seg("FLD", 904, &f)
}

fn records() -> Vec<CatSegment> {
    vec![
        header("DBD", "CATDB"),
        seg("DBD", 552, &[(29, V::C("HDAM", 7)), (36, V::C("VSAM", 4)), (61, V::C("MYRAND", 8)), (69, V::X(10, 4)), (73, V::X(800, 4)), (77, V::X(2, 2))]),
        seg("DSET", 96, &[(9, V::C("CATDD", 8))]),
        seg("SEGM", 376, &[(9, V::C("ROOT", 8)), (53, V::X(20, 4))]),
        fld("RK", Some("U"), 6, 1, "C"),
        fld("NAME", None, 10, 7, "C"),
        seg("SEGMRMK", 264, &[(9, V::C("A REMARK", 8))]),
        seg("LCHILD", 72, &[(9, V::C("XSEG", 8)), (17, V::C("CATX", 8)), (25, V::C("INDX", 4))]),
        seg("XDFLD", 200, &[(9, V::C("XN", 8)), (25, V::C("NAME", 8)), (65, V::C("RK", 8)), (145, V::C("XEXIT", 8))]),
        seg("SEGM", 376, &[(9, V::C("KID", 8)), (17, V::C("ROOT", 8)), (53, V::X(30, 4)), (57, V::X(10, 4)), (72, V::C("FIRST", 5))]),
        fld("KK", Some("M"), 2, 3, "C"),
        fld("AMT", None, 4, 5, "P"),
        header("DBD", "CATX"),
        seg("DBD", 552, &[(29, V::C("INDEX", 7)), (36, V::C("VSAM", 4))]),
        seg("SEGM", 376, &[(9, V::C("XSEG", 8)), (53, V::X(16, 4))]),
        fld("XK", Some("U"), 16, 1, "C"),
        seg("LCHILD", 72, &[(9, V::C("ROOT", 8)), (17, V::C("CATDB", 8)), (37, V::C("XN", 8))]),
        header("PSB", "CATPSB"),
        seg("PSB", 88, &[(37, V::C("COBOL", 6)), (53, V::C("Y", 1))]),
        seg("DBDXREF", 48, &[(29, V::C("CATDB", 8)), (37, V::C("CATPSB", 8))]),
        seg("PCB", 288, &[(9, V::C("CATDB", 8)), (25, V::C("MAINPCB", 8)), (33, V::C("DB", 4)), (37, V::C("A", 4)), (57, V::X(8, 2))]),
        seg("SS", 328, &[(9, V::C("ROOT", 8)), (17, V::C("0", 8)), (25, V::C("G", 4))]),
        seg("SF", 40, &[(9, V::C("RK", 8)), (17, V::X(1, 2))]),
        seg("SF", 40, &[(9, V::C("NAME", 8)), (17, V::X(7, 2)), (19, V::C("N", 1))]),
        seg("SS", 328, &[(9, V::C("KID", 8)), (17, V::C("ROOT", 8))]),
        seg("PCB", 288, &[(9, V::C("CATDB", 8)), (33, V::C("DB", 4)), (37, V::C("G", 4)), (41, V::C("CATX", 8)), (57, V::X(16, 2))]),
        seg("SS", 328, &[(9, V::C("ROOT", 8)), (17, V::C("0", 8))]),
    ]
}

const WANT_DBD: &str = "         DBD   NAME=CATDB,ACCESS=(HDAM,VSAM),RMNAME=(MYRAND,2,10,800)
         DATASET DD1=CATDD
         SEGM  NAME=ROOT,PARENT=0,BYTES=20
         FIELD NAME=(RK,SEQ,U),BYTES=6,START=1,TYPE=C
         FIELD NAME=NAME,BYTES=10,START=7,TYPE=C
         LCHILD NAME=(XSEG,CATX),PTR=INDX
         XDFLD NAME=XN,SRCH=NAME,SUBSEQ=RK,EXTRTN=XEXIT
         SEGM  NAME=KID,PARENT=ROOT,BYTES=(30,10),RULES=(,FIRST)
         FIELD NAME=(KK,SEQ,M),BYTES=2,START=3,TYPE=C
         FIELD NAME=AMT,BYTES=4,START=5,TYPE=P
";
const WANT_IDX: &str = "         DBD   NAME=CATX,ACCESS=(INDEX,VSAM)
         SEGM  NAME=XSEG,PARENT=0,BYTES=16
         FIELD NAME=(XK,SEQ,U),BYTES=16,START=1,TYPE=C
         LCHILD NAME=(ROOT,CATDB),INDEX=XN
";
const WANT_PSB: &str = "MAINPCB  PCB   TYPE=DB,DBDNAME=CATDB,PROCOPT=A,KEYLEN=8
         SENSEG NAME=ROOT,PARENT=0,PROCOPT=G
         SENFLD NAME=RK,START=1
         SENFLD NAME=NAME,START=7,REPLACE=NO
         SENSEG NAME=KID,PARENT=ROOT
         PCB   TYPE=DB,DBDNAME=CATDB,PROCOPT=G,KEYLEN=16,PROCSEQ=CATX
         SENSEG NAME=ROOT,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=CATPSB,CMPAT=YES
         END
";

fn same_dbd(got: &str, want: &str) {
    let (mut g, mut w) = (Dbd::parse(got).unwrap_or_else(|e| panic!("{e:?}\n{got}")), Dbd::parse(want).unwrap());
    g.source_hash = 0;
    w.source_hash = 0;
    assert_eq!(g, w, "\n{got}");
}

#[test]
fn dbds_and_psbs_come_back_from_catalog_records() {
    let got = import(&records(), Charset::Ebcdic).unwrap();
    let names: Vec<(&str, &str)> = got.iter().map(|i| (i.kind.as_str(), i.name.as_str())).collect();
    assert_eq!(names, [("DBD", "CATDB"), ("DBD", "CATX"), ("PSB", "CATPSB")]);
    same_dbd(&got[0].source, WANT_DBD);
    same_dbd(&got[1].source, WANT_IDX);
    let (g, w) = (Psb::parse(&got[2].source).unwrap_or_else(|e| panic!("{e:?}\n{}", got[2].source)), Psb::parse(WANT_PSB).unwrap());
    assert_eq!(format!("{g:?}"), format!("{w:?}"), "\n{}", got[2].source);
    // The definitions work together.
    let v: std::sync::Arc<dyn oliviadb_core::vfs::Vfs> = oliviadb_core::sim::SimVfs::new(3);
    let mut sys = oliviadb_dli::System::open(v, "c", oliviadb_core::Options::tiny()).unwrap();
    sys.define_dbd(&got[0].source).unwrap();
    sys.define_dbd(&got[1].source).unwrap();
    sys.define_psb(&got[2].source).unwrap();
}

#[test]
fn what_the_chapter_leaves_open_is_refused() {
    let with = |i: usize, s: CatSegment| {
        let mut r = records();
        r[i] = s;
        import(&r, Charset::Ebcdic).unwrap_err()
    };
    let e = with(8, seg("XDFLD", 200, &[(9, V::C("XN", 8)), (25, V::C("NAME", 8)), (170, V::X(0x40, 5))]));
    assert!(e.contains("NULLVAL"), "{e}");
    let e = with(5, fld("NAME", None, 10, 0, "C"));
    assert!(e.contains("STARTAFT"), "{e}");
    let e = with(6, seg("AREA", 40, &[]));
    assert!(e.contains("AREA") && e.contains("not imported"), "{e}");
    let e = with(20, seg("PCB", 288, &[(9, V::C("LTERM1", 8)), (33, V::C("TP", 4))]));
    assert!(e.contains("TYPE=TP"), "{e}");
    let e = with(0, seg("DBD", 552, &[]));
    assert!(e.contains("HEADER"), "{e}");
}
