// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Program isolation through logical databases. IMS locks the database record: "For all
//! database organizations, the basic item locked is the database record. The database
//! record is locked when position is first obtained in it ... If the processing option
//! permits updates, then no other program can concurrently access the database record"; and
//! "When a program updates a segment with an INSERT, DELETE, or REPLACE call, the segment,
//! not the database record, is locked" (IMS 15.5 Database Administration, chapter 15,
//! "Locking protocols", "Locking to provide program isolation", p.173). A concatenated
//! segment (logical child and destination parent) puts the program's position in two
//! database records, the logical child's and the destination parent's, which may be in
//! another database: both are locked. So two programs that reach the same logical parent
//! through different paths, one of them updating it, are kept apart: the second waits
//! (`Status::WAIT`, the call is retried) until the first reaches its commit point.

use oliviadb_core::Options;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_dli::{PcbRef, Program, Runtime, Status, System};
use std::sync::Arc;

const ORDDB: &str = "         DBD   NAME=ORDDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=ORDER,PARENT=0,BYTES=12
         FIELD NAME=(ORDNO,SEQ,U),BYTES=4,START=1
         FIELD NAME=CUST,BYTES=8,START=5
         SEGM  NAME=ITEM,PARENT=((ORDER),(PART,PHYSICAL,PARTDB)),BYTES=8,RULES=(PPV,LAST)
         FIELD NAME=(ITEMKEY,SEQ,U),BYTES=4,START=1
         FIELD NAME=QTY,BYTES=4,START=5
";

const PARTDB: &str = "         DBD   NAME=PARTDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=PART,PARENT=0,BYTES=14,RULES=(PPV)
         FIELD NAME=(PARTNO,SEQ,U),BYTES=4,START=1
         FIELD NAME=DESC,BYTES=10,START=5
         LCHILD NAME=(ITEM,ORDDB),PAIR=PARTORD,POINTER=DBLE
         SEGM  NAME=PARTORD,PARENT=PART,POINTER=PAIRED,SOURCE=((ITEM,DATA,ORDDB))
         FIELD NAME=(ORDKEY,SEQ,U),BYTES=4,START=1
";

const ORDLOG: &str = "         DBD   NAME=ORDLOG,ACCESS=LOGICAL
         DATASET LOGICAL
         SEGM  NAME=ORDER,PARENT=0,SOURCE=((ORDER,DATA,ORDDB))
         SEGM  NAME=ITEMPART,PARENT=ORDER,SOURCE=((ITEM,DATA,ORDDB),(PART,DATA,PARTDB))
";

const PARTLOG: &str = "         DBD   NAME=PARTLOG,ACCESS=LOGICAL
         SEGM  NAME=PART,PARENT=0,SOURCE=((PART,DATA,PARTDB))
         SEGM  NAME=PARTORD,PARENT=PART,SOURCE=((PARTORD,DATA,PARTDB),(ORDER,DATA,ORDDB))
";

/// PCB 1 (index 0) ORDDB, 2 PARTDB, 3 ORDLOG, 4 PARTLOG.
const PSB: &str = "         PCB   TYPE=DB,DBDNAME=ORDDB,PROCOPT=A,KEYLEN=8
         SENSEG NAME=ORDER,PARENT=0
         SENSEG NAME=ITEM,PARENT=ORDER
         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=A,KEYLEN=4
         SENSEG NAME=PART,PARENT=0
         PCB   TYPE=DB,DBDNAME=ORDLOG,PROCOPT=A,KEYLEN=8
         SENSEG NAME=ORDER,PARENT=0
         SENSEG NAME=ITEMPART,PARENT=ORDER
         PCB   TYPE=DB,DBDNAME=PARTLOG,PROCOPT=A,KEYLEN=8
         SENSEG NAME=PART,PARENT=0
         SENSEG NAME=PARTORD,PARENT=PART
         PSBGEN LANG=COBOL,PSBNAME=LIPSB,CMPAT=YES
";

const RT: Runtime = Runtime::ASCII_BE;
const ORDER1: &str = "ORDER   (ORDNO   = O001)";
const PART2: &str = "PART    (PARTNO  = P002)";

struct Run {
    prog: Program,
    pcbs: Vec<Vec<u8>>,
}

impl Run {
    fn new(sys: &mut System) -> Run {
        let prog = sys.schedule("LIPSB", RT).unwrap();
        let pcbs = (0..prog.pcb_count())
            .map(|i| {
                let mut m = vec![0u8; prog.mask_len(PcbRef::Db(i))];
                prog.init_mask(PcbRef::Db(i), &mut m);
                m
            })
            .collect();
        Run { prog, pcbs }
    }

    fn call(&mut self, sys: &mut System, p: usize, func: &str, ssas: &[&str], io: &str) -> (Status, String) {
        let f = format!("{func:<4}");
        let ssas: Vec<&[u8]> = ssas.iter().map(|s| s.as_bytes()).collect();
        let mut area = vec![b' '; 64];
        area[..io.len()].copy_from_slice(io.as_bytes());
        let st = self.prog.call(sys, f.as_bytes(), PcbRef::Db(p), &mut self.pcbs[p], &mut area, &ssas);
        (st, String::from_utf8_lossy(&area).trim_end().to_string())
    }
}

/// Long statements continued the assembler way (a mark in column 72, the rest from 16).
fn asm(text: &str) -> String {
    let mut out = String::new();
    for line in text.lines() {
        let mut l = line.to_string();
        while l.len() > 71 {
            let cut = l[..71].rfind(',').unwrap() + 1;
            out += &format!("{:<71}X\n", &l[..cut]);
            l = format!("{:15}{}", "", &l[cut..]);
        }
        out += &l;
        out += "\n";
    }
    out
}

/// Parts P001 and P002, orders O001 (items P002, P001) and O002 (item P001), committed;
/// with `split` the two databases are in stores of their own.
fn system(split: bool) -> System {
    let v: Arc<dyn Vfs> = SimVfs::new(11);
    let mut sys = System::open(v, "li", Options::tiny()).unwrap();
    for d in [ORDDB, PARTDB, ORDLOG, PARTLOG] {
        sys.define_dbd(&asm(d)).unwrap();
    }
    sys.define_psb(PSB).unwrap();
    if split {
        sys.map_database("ORDDB", "orders-store").unwrap();
        sys.map_database("PARTDB", "parts-store").unwrap();
    }
    let mut r = Run::new(&mut sys);
    for (p, d) in [("P001", "BOLT"), ("P002", "NUT")] {
        assert_eq!(r.call(&mut sys, 1, "ISRT", &["PART     "], &format!("{p}{d:<10}")).0, Status::OK);
    }
    for (o, c) in [("O001", "ACME"), ("O002", "INITECH")] {
        assert_eq!(r.call(&mut sys, 0, "ISRT", &["ORDER     "], &format!("{o}{c:<8}")).0, Status::OK);
    }
    let q = |o: &str| format!("ORDER   (ORDNO   = {o})");
    for (o, item) in [("O001", "P0020005"), ("O001", "P0010007"), ("O002", "P0010001")] {
        assert_eq!(r.call(&mut sys, 0, "ISRT", &[&q(o), "ITEM     "], item).0, Status::OK);
    }
    r.prog.terminate(&mut sys).unwrap();
    sys
}

macro_rules! both {
    ($one:ident, $two:ident, $body:ident) => {
        #[test]
        fn $one() {
            $body(false);
        }
        #[test]
        fn $two() {
            $body(true);
        }
    };
}

both!(
    a_part_replaced_through_the_orders_view_holds_the_parts_record,
    a_part_replaced_through_the_orders_view_holds_the_parts_record_across_stores,
    part_through_orders_view
);
fn part_through_orders_view(split: bool) {
    let mut sys = system(split);
    let mut a = Run::new(&mut sys);
    let mut b = Run::new(&mut sys);
    // A replaces part P002's data through its logical path (replace rule V).
    assert_eq!(a.call(&mut sys, 2, "GHU", &[ORDER1, "ITEMPART(PARTNO  = P002)"], "").0, Status::OK);
    assert_eq!(a.call(&mut sys, 2, "REPL", &[], "P0020005P002WASHER").0, Status::OK);
    // B reaches the same part through its own database: it waits for A's commit point.
    assert_eq!(b.call(&mut sys, 1, "GHU", &[PART2], "").0, Status::WAIT);
    // And through the other logical path (the part is the root of PARTLOG).
    assert_eq!(b.call(&mut sys, 3, "GU", &[PART2], "").0, Status::WAIT);
    a.prog.terminate(&mut sys).unwrap();
    let (st, io) = b.call(&mut sys, 1, "GHU", &[PART2], "");
    assert_eq!((st, io.as_str()), (Status::OK, "P002WASHER"));
    b.prog.terminate(&mut sys).unwrap();
}

both!(
    a_part_held_through_its_database_holds_the_concatenated_segment,
    a_part_held_through_its_database_holds_the_concatenated_segment_across_stores,
    part_held_physically
);
fn part_held_physically(split: bool) {
    let mut sys = system(split);
    let mut a = Run::new(&mut sys);
    let mut b = Run::new(&mut sys);
    assert_eq!(a.call(&mut sys, 1, "GHU", &[PART2], "").0, Status::OK);
    assert_eq!(a.call(&mut sys, 1, "REPL", &[], "P002SCREW").0, Status::OK);
    // B's order record O001 is free, but its concatenated segment shows part P002.
    assert_eq!(b.call(&mut sys, 2, "GU", &[ORDER1], "").0, Status::OK);
    assert_eq!(b.call(&mut sys, 2, "GN", &["ITEMPART(PARTNO  = P002)"], "").0, Status::WAIT);
    // Order O002 shows part P001 only: not held.
    let (st, io) = b.call(&mut sys, 2, "GU", &["ORDER   (ORDNO   = O002)", "ITEMPART "], "");
    assert_eq!((st, io.as_str()), (Status::OK, "P0010001P001BOLT"));
    a.prog.terminate(&mut sys).unwrap();
    let (st, io) = b.call(&mut sys, 2, "GU", &[ORDER1, "ITEMPART(PARTNO  = P002)"], "");
    assert_eq!((st, io.as_str()), (Status::OK, "P0020005P002SCREW"));
    b.prog.terminate(&mut sys).unwrap();
}

both!(
    an_order_replaced_through_the_parts_view_holds_the_orders_record,
    an_order_replaced_through_the_parts_view_holds_the_orders_record_across_stores,
    order_through_parts_view
);
fn order_through_parts_view(split: bool) {
    let mut sys = system(split);
    let mut a = Run::new(&mut sys);
    let mut b = Run::new(&mut sys);
    // A reaches order O001 from part P002 (virtual pairing) and replaces the item's data.
    let po = [PART2, "PARTORD (ORDKEY  = O001)"];
    assert_eq!(a.call(&mut sys, 3, "GHU", &po, "").0, Status::OK);
    assert_eq!(a.call(&mut sys, 3, "REPL", &[], "O0010003O001ACME").0, Status::OK);
    // The item is in order O001's record: B waits for it through ORDDB.
    assert_eq!(b.call(&mut sys, 0, "GU", &[ORDER1, "ITEM    (ITEMKEY = P002)"], "").0, Status::WAIT);
    a.prog.terminate(&mut sys).unwrap();
    let (st, io) = b.call(&mut sys, 0, "GU", &[ORDER1, "ITEM    (ITEMKEY = P002)"], "");
    assert_eq!((st, io.as_str()), (Status::OK, "P0020003"));
    b.prog.terminate(&mut sys).unwrap();
}

// Physical pairing: each side stores its pair under the other database's segment, so an
// insert, replace or delete of one side alters a segment of another database record, which
// is locked too ("On an INSERT or DELETE call, at least one other segment is altered and
// locked", the same section).

const STUDB: &str = "         DBD   NAME=STUDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=STU,PARENT=0,BYTES=8,RULES=(VVV)
         LCHILD NAME=(ROSTER,CRSDB),PAIR=ENRL
         FIELD NAME=(SNO,SEQ,U),BYTES=4,START=1
         SEGM  NAME=ENRL,PARENT=((STU),(CRS,PHYSICAL,CRSDB)),POINTER=(TWIN,LPARNT,PAIRED),BYTES=6,RULES=(VVV)
         FIELD NAME=(CNO,SEQ,U),BYTES=4,START=1
";

const CRSDB: &str = "         DBD   NAME=CRSDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=CRS,PARENT=0,BYTES=8,RULES=(LPL)
         LCHILD NAME=(ENRL,STUDB),PAIR=ROSTER
         FIELD NAME=(CNO,SEQ,U),BYTES=4,START=1
         SEGM  NAME=ROSTER,PARENT=((CRS),(STU,PHYSICAL,STUDB)),POINTER=(TWIN,LPARNT,PAIRED),BYTES=6,RULES=(VVV)
         FIELD NAME=(SNO,SEQ,U),BYTES=4,START=1
";

/// PCB 1 (index 0) STUDB, 2 CRSDB.
const PAIRPSB: &str = "         PCB   TYPE=DB,DBDNAME=STUDB,PROCOPT=A,KEYLEN=8
         SENSEG NAME=STU,PARENT=0
         SENSEG NAME=ENRL,PARENT=STU
         PCB   TYPE=DB,DBDNAME=CRSDB,PROCOPT=A,KEYLEN=8
         SENSEG NAME=CRS,PARENT=0
         SENSEG NAME=ROSTER,PARENT=CRS
         PSBGEN LANG=COBOL,PSBNAME=PAIRPSB,CMPAT=YES
";

const STU1: &str = "STU     (SNO     = S001)";
const CRS1: &str = "CRS     (CNO     = C001)";

fn pair_run(sys: &mut System) -> Run {
    let prog = sys.schedule("PAIRPSB", RT).unwrap();
    let pcbs = (0..prog.pcb_count())
        .map(|i| {
            let mut m = vec![0u8; prog.mask_len(PcbRef::Db(i))];
            prog.init_mask(PcbRef::Db(i), &mut m);
            m
        })
        .collect();
    Run { prog, pcbs }
}

/// Students S001 and S002, courses C001 and C002, S002 enrolled in C001, committed.
fn pair_system(split: bool) -> System {
    let v: Arc<dyn Vfs> = SimVfs::new(12);
    let mut sys = System::open(v, "lp", Options::tiny()).unwrap();
    for d in [STUDB, CRSDB] {
        sys.define_dbd(&asm(d)).unwrap();
    }
    sys.define_psb(PAIRPSB).unwrap();
    if split {
        sys.map_database("STUDB", "students-store").unwrap();
        sys.map_database("CRSDB", "courses-store").unwrap();
    }
    let mut r = pair_run(&mut sys);
    for s in ["S001ANNA", "S002BORIS"] {
        assert_eq!(r.call(&mut sys, 0, "ISRT", &["STU      "], s).0, Status::OK);
    }
    for c in ["C001ALG", "C002GEO"] {
        assert_eq!(r.call(&mut sys, 1, "ISRT", &["CRS      "], c).0, Status::OK);
    }
    assert_eq!(r.call(&mut sys, 0, "ISRT", &["STU     (SNO     = S002)", "ENRL     "], "C001B1").0, Status::OK);
    r.prog.terminate(&mut sys).unwrap();
    sys
}

both!(inserting_a_paired_child_locks_the_record_of_its_pair, inserting_a_paired_child_locks_the_record_of_its_pair_across_stores, pair_insert);
fn pair_insert(split: bool) {
    let mut sys = pair_system(split);
    let mut a = pair_run(&mut sys);
    let mut b = pair_run(&mut sys);
    // B holds course C001; A's enrolment of S001 in C001 stores the roster entry there.
    assert_eq!(b.call(&mut sys, 1, "GHU", &[CRS1], "").0, Status::OK);
    assert_eq!(a.call(&mut sys, 0, "ISRT", &[STU1, "ENRL     "], "C001A1").0, Status::WAIT);
    // Course C002 is free.
    assert_eq!(a.call(&mut sys, 0, "ISRT", &[STU1, "ENRL     "], "C002A2").0, Status::OK);
    b.prog.terminate(&mut sys).unwrap();
    assert_eq!(a.call(&mut sys, 0, "ISRT", &[STU1, "ENRL     "], "C001A1").0, Status::OK);
    a.prog.terminate(&mut sys).unwrap();
    let mut r = pair_run(&mut sys);
    assert_eq!(r.call(&mut sys, 1, "GU", &[CRS1, "ROSTER  (SNO     = S001)"], "").1, "S001A1");
    r.prog.terminate(&mut sys).unwrap();
}

both!(replacing_a_paired_child_locks_the_record_of_its_pair, replacing_a_paired_child_locks_the_record_of_its_pair_across_stores, pair_replace);
fn pair_replace(split: bool) {
    let mut sys = pair_system(split);
    let mut a = pair_run(&mut sys);
    let mut b = pair_run(&mut sys);
    assert_eq!(b.call(&mut sys, 1, "GHU", &[CRS1], "").0, Status::OK);
    let enrl = ["STU     (SNO     = S002)", "ENRL    (CNO     = C001)"];
    assert_eq!(a.call(&mut sys, 0, "GHU", &enrl, "").0, Status::OK);
    // The pair (roster entry S002 under C001) changes with it: A waits for B.
    assert_eq!(a.call(&mut sys, 0, "REPL", &[], "C001F1").0, Status::WAIT);
    b.prog.terminate(&mut sys).unwrap();
    assert_eq!(a.call(&mut sys, 0, "REPL", &[], "C001F1").0, Status::OK);
    a.prog.terminate(&mut sys).unwrap();
    let mut r = pair_run(&mut sys);
    assert_eq!(r.call(&mut sys, 1, "GU", &[CRS1, "ROSTER  (SNO     = S002)"], "").1, "S002F1");
    r.prog.terminate(&mut sys).unwrap();
}

both!(deleting_a_paired_child_locks_the_record_of_its_pair, deleting_a_paired_child_locks_the_record_of_its_pair_across_stores, pair_delete);
fn pair_delete(split: bool) {
    let mut sys = pair_system(split);
    let mut a = pair_run(&mut sys);
    let mut b = pair_run(&mut sys);
    assert_eq!(b.call(&mut sys, 1, "GHU", &[CRS1], "").0, Status::OK);
    let enrl = ["STU     (SNO     = S002)", "ENRL    (CNO     = C001)"];
    let (st, io) = a.call(&mut sys, 0, "GHU", &enrl, "");
    assert_eq!(st, Status::OK);
    // Delete rule V on both sides: the pair under C001 goes too; A waits, nothing deleted.
    assert_eq!(a.call(&mut sys, 0, "DLET", &[], &io).0, Status::WAIT);
    assert_eq!(a.call(&mut sys, 0, "GU", &enrl, "").0, Status::OK, "nothing was deleted");
    b.prog.terminate(&mut sys).unwrap();
    let (st, io) = a.call(&mut sys, 0, "GHU", &enrl, "");
    assert_eq!(st, Status::OK);
    assert_eq!(a.call(&mut sys, 0, "DLET", &[], &io).0, Status::OK);
    a.prog.terminate(&mut sys).unwrap();
    let mut r = pair_run(&mut sys);
    assert_eq!(r.call(&mut sys, 1, "GU", &[CRS1, "ROSTER  (SNO     = S002)"], "").0, Status::GE);
    r.prog.terminate(&mut sys).unwrap();
}
