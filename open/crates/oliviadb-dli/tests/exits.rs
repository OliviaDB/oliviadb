// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Exit routines named in a DBD (Exit Routines, SC19-4217-02, chapter 2).
//!
//! Index maintenance exit (XDFLD EXTRTN=, "Secondary Index Database Maintenance exit
//! routine", p.107-110; System Utilities, SC19-4228-02, XDFLD statement, p.123): called on
//! ISRT, REPL and DLET of an index source segment after the NULLVAL test passes; return
//! code 0 keeps the index entry, 4 suppresses it; with NULLVAL and EXTRTN both, a segment
//! is indexed only if neither suppresses it. A suppressed source has no entry, so a PCB
//! whose processing sequence is the index does not see it (a sparse index, Database
//! Administration, SC19-4214-02, "Sparse indexing"). The routine is loaded when the
//! database is opened, so a database whose routine is missing is not opened.
//!
//! Segment edit/compression (COMPRTN=) and Data Capture (EXIT=name) routines are refused
//! unless OliviaDB can honour them: a routine declared compression-only, and logging-only
//! capture (EXIT=*).

use oliviadb_core::Options;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_dli::index::{IndexExit, IndexExitCall};
use oliviadb_dli::{PcbRef, Program, Runtime, Status, System};
use std::sync::{Arc, Mutex};

const DBD: &str = "         DBD   NAME=PDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=PART,PARENT=0,BYTES=20
         FIELD NAME=(PNO,SEQ,U),BYTES=4,START=1
         FIELD NAME=COLOR,BYTES=6,START=5
         LCHILD NAME=(XSEG,PXDB),PTR=INDX
         XDFLD NAME=XC,SRCH=COLOR,SUBSEQ=PNO,NULLVAL=BLANK,EXTRTN=XEXIT
";
const IDX: &str = "         DBD   NAME=PXDB,ACCESS=(INDEX,VSAM)
         SEGM  NAME=XSEG,PARENT=0,BYTES=10
         FIELD NAME=(XK,SEQ,U),BYTES=10,START=1
         LCHILD NAME=(PART,PDB),INDEX=XC
";
const PSB: &str = "         PCB   TYPE=DB,DBDNAME=PDB,PROCOPT=A,KEYLEN=4
         SENSEG NAME=PART,PARENT=0
         PCB   TYPE=DB,DBDNAME=PDB,PROCOPT=G,KEYLEN=10,PROCSEQ=PXDB
         SENSEG NAME=PART,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=XPSB,CMPAT=YES
";

const RT: Runtime = Runtime::ASCII_BE;

/// Suppresses entries whose search field is GREY; fails for BOOM; records what it saw.
struct NoGrey(Mutex<Vec<String>>);

impl IndexExit for NoGrey {
    fn keep(&self, c: &IndexExitCall) -> Result<bool, String> {
        let entry = String::from_utf8_lossy(c.entry).to_string();
        self.0.lock().unwrap().push(format!("{} {} {} {entry} {}", c.exit, c.segment, c.xdfld, String::from_utf8_lossy(c.source)));
        if entry.starts_with("BOOM") {
            return Err("cannot decide".into());
        }
        Ok(!entry.starts_with("GREY"))
    }
}

fn system(dbd: &str, idx: Option<&str>) -> System {
    let v: Arc<dyn Vfs> = SimVfs::new(9);
    let mut sys = System::open(v, "ex", Options::tiny()).unwrap();
    sys.define_dbd(dbd).unwrap();
    if let Some(i) = idx {
        sys.define_dbd(i).unwrap();
    }
    sys.define_psb(PSB).unwrap();
    sys
}

fn masks(p: &Program) -> Vec<Vec<u8>> {
    (0..2)
        .map(|i| {
            let mut m = vec![0u8; p.mask_len(PcbRef::Db(i))];
            p.init_mask(PcbRef::Db(i), &mut m);
            m
        })
        .collect()
}

fn call(sys: &mut System, p: &mut Program, m: &mut [Vec<u8>], pcb: usize, func: &str, ssa: Option<&str>, data: &str) -> (Status, String) {
    let f = format!("{func:<4}");
    let ssas: Vec<&[u8]> = ssa.iter().map(|s| s.as_bytes()).collect();
    let mut area = vec![b' '; 20];
    area[..data.len()].copy_from_slice(data.as_bytes());
    let st = p.call(sys, f.as_bytes(), PcbRef::Db(pcb), &mut m[pcb], &mut area, &ssas);
    (st, String::from_utf8_lossy(&area).trim_end().to_string())
}

/// The parts in the order of the index (PCB 2: processing sequence XC).
fn by_index(sys: &mut System, p: &mut Program, m: &mut [Vec<u8>]) -> Vec<String> {
    let mut out = vec![];
    assert_eq!(call(sys, p, m, 1, "GU", Some("PART     "), "").0, Status::OK, "the first entry");
    loop {
        let (st, io) = call(sys, p, m, 1, if out.is_empty() { "GU" } else { "GN" }, Some("PART     "), "");
        if st != Status::OK {
            assert_eq!(st, Status::GB);
            return out;
        }
        out.push(io);
    }
}

#[test]
fn the_index_maintenance_exit_suppresses_entries() {
    let mut sys = system(DBD, Some(IDX));
    let exit = Arc::new(NoGrey(Mutex::new(vec![])));
    sys.register_index_exit("xexit", exit.clone());
    let mut p = sys.schedule("XPSB", RT).unwrap();
    let mut m = masks(&p);
    for d in ["P001RED", "P002GREY", "P003", "P004BLUE"] {
        assert_eq!(call(&mut sys, &mut p, &mut m, 0, "ISRT", Some("PART     "), d).0, Status::OK, "{d}");
    }
    // GREY suppressed by the exit, the blank color by NULLVAL.
    assert_eq!(by_index(&mut sys, &mut p, &mut m), ["P004BLUE", "P001RED"]);
    {
        let seen = exit.0.lock().unwrap();
        assert_eq!(seen.len(), 3, "not called for the source NULLVAL suppressed: {seen:?}");
        assert_eq!(seen[0], format!("XEXIT PART XC RED   P001 {:<20}", "P001RED"), "the entry (search then subsequence field) and the source segment");
    }
    assert_eq!(call(&mut sys, &mut p, &mut m, 1, "GU", Some("PART    (XC      = GREY  )"), "").0, Status::GE);
    // REPL: a suppressed source that becomes indexable gets its entry; the reverse loses it.
    assert_eq!(call(&mut sys, &mut p, &mut m, 0, "GHU", Some("PART    (PNO     = P002)"), "").0, Status::OK);
    assert_eq!(call(&mut sys, &mut p, &mut m, 0, "REPL", None, "P002PINK").0, Status::OK);
    assert_eq!(call(&mut sys, &mut p, &mut m, 0, "GHU", Some("PART    (PNO     = P001)"), "").0, Status::OK);
    assert_eq!(call(&mut sys, &mut p, &mut m, 0, "REPL", None, "P001GREY").0, Status::OK);
    assert_eq!(by_index(&mut sys, &mut p, &mut m), ["P004BLUE", "P002PINK"]);
    // DLET: the entry goes with the source.
    assert_eq!(call(&mut sys, &mut p, &mut m, 0, "GHU", Some("PART    (PNO     = P004)"), "").0, Status::OK);
    assert_eq!(call(&mut sys, &mut p, &mut m, 0, "DLET", None, "P004BLUE").0, Status::OK);
    assert_eq!(by_index(&mut sys, &mut p, &mut m), ["P002PINK"]);
    // The base sequence still has every part.
    assert_eq!(call(&mut sys, &mut p, &mut m, 0, "GU", Some("PART    (PNO     = P001)"), "").1, "P001GREY");
    // A routine that cannot decide fails the call; nothing is inserted.
    let (st, _) = call(&mut sys, &mut p, &mut m, 0, "ISRT", Some("PART     "), "P005BOOM");
    assert_ne!(st, Status::OK);
    assert!(p.last_error().is_some_and(|e| e.contains("XEXIT") && e.contains("cannot decide")), "{:?}", p.last_error());
    assert_eq!(call(&mut sys, &mut p, &mut m, 0, "GU", Some("PART    (PNO     = P005)"), "").0, Status::GE);
}

#[test]
fn a_database_whose_index_exit_is_missing_is_not_opened() {
    let mut sys = system(DBD, Some(IDX));
    let e = match sys.schedule("XPSB", RT) {
        Ok(mut p) => {
            let mut m = masks(&p);
            let st = call(&mut sys, &mut p, &mut m, 0, "ISRT", Some("PART     "), "P001RED").0;
            assert_ne!(st, Status::OK);
            p.last_error().unwrap_or_default().to_string()
        }
        Err(e) => e.to_string(),
    };
    assert!(e.contains("XEXIT") && e.contains("not registered"), "{e}");
}

#[test]
fn edit_and_capture_routines_are_refused_unless_honoured() {
    let plain = DBD.replace(",EXTRTN=XEXIT", "");
    let open = |dbd: &str, declare: bool| -> Result<(), String> {
        let mut sys = system(dbd, Some(IDX));
        if declare {
            sys.declare_compression_only("mycmp");
        }
        let mut p = sys.schedule("XPSB", RT).map_err(|e| e.to_string())?;
        let mut m = masks(&p);
        match call(&mut sys, &mut p, &mut m, 0, "ISRT", Some("PART     "), "P001RED").0 {
            Status::OK => Ok(()),
            _ => Err(p.last_error().unwrap_or_default().to_string()),
        }
    };
    let comp = plain.replace("BYTES=20\n", "BYTES=20,COMPRTN=(MYCMP,DATA)\n");
    let e = open(&comp, false).unwrap_err();
    assert!(e.contains("MYCMP") && e.contains("COMPRTN"), "{e}");
    open(&comp, true).unwrap();
    let cap = plain.replace("ACCESS=(HIDAM,VSAM)", "ACCESS=(HIDAM,VSAM),EXIT=(CAPX,KEY,DATA)");
    let e = open(&cap, false).unwrap_err();
    assert!(e.contains("CAPX") && e.contains("EXIT="), "{e}");
    // Logging only, on the DBD and overridden on the segment.
    open(&plain.replace("ACCESS=(HIDAM,VSAM)", "ACCESS=(HIDAM,VSAM),EXIT=(*,KEY,DATA,LOG)"), false).unwrap();
    open(&cap.replace("BYTES=20\n", "BYTES=20,EXIT=NONE\n"), false).unwrap();
}
