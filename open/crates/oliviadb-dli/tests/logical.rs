// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Logical relationships (level 5), OliviaDB's own tests: a view from orders to parts (real
//! logical child ITEM) and the inverse through virtual pairing (PARTORD), insert, replace
//! and delete rules.

use oliviadb_core::Options;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_dli::{PcbRef, Program, Runtime, Status, System};
use std::sync::Arc;

const ORDDB: &str = "         DBD   NAME=ORDDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=ORDER,PARENT=0,BYTES=12
         FIELD NAME=(ORDNO,SEQ,U),BYTES=4,START=1
         FIELD NAME=CUST,BYTES=8,START=5
         SEGM  NAME=ITEM,PARENT=((ORDER),(PART,PHYSICAL,PARTDB)),BYTES=8,RULES=(PPP,LAST)
         FIELD NAME=(ITEMKEY,SEQ,U),BYTES=4,START=1
         FIELD NAME=QTY,BYTES=4,START=5
";

const PARTDB: &str = "         DBD   NAME=PARTDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=PART,PARENT=0,BYTES=14,RULES=(PPP)
         FIELD NAME=(PARTNO,SEQ,U),BYTES=4,START=1
         FIELD NAME=DESC,BYTES=10,START=5
         LCHILD NAME=(ITEM,ORDDB),PAIR=PARTORD,POINTER=DBLE
         SEGM  NAME=STOCK,PARENT=PART,BYTES=6
         FIELD NAME=(LOC,SEQ,U),BYTES=2,START=1
         SEGM  NAME=PARTORD,PARENT=PART,POINTER=PAIRED,SOURCE=((ITEM,DATA,ORDDB))
         FIELD NAME=(ORDKEY,SEQ,U),BYTES=4,START=1
";

const ORDLOG: &str = "         DBD   NAME=ORDLOG,ACCESS=LOGICAL
         DATASET LOGICAL
         SEGM  NAME=ORDER,PARENT=0,SOURCE=((ORDER,DATA,ORDDB))
         SEGM  NAME=ITEMPART,PARENT=ORDER,SOURCE=((ITEM,DATA,ORDDB),(PART,DATA,PARTDB))
         SEGM  NAME=STOCK,PARENT=ITEMPART,SOURCE=((STOCK,DATA,PARTDB))
";

const PARTLOG: &str = "         DBD   NAME=PARTLOG,ACCESS=LOGICAL
         SEGM  NAME=PART,PARENT=0,SOURCE=((PART,DATA,PARTDB))
         SEGM  NAME=PARTORD,PARENT=PART,SOURCE=((PARTORD,DATA,PARTDB),(ORDER,DATA,ORDDB))
";

const PSB: &str = "         PCB   TYPE=DB,DBDNAME=ORDDB,PROCOPT=A,KEYLEN=8
         SENSEG NAME=ORDER,PARENT=0
         SENSEG NAME=ITEM,PARENT=ORDER
         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=A,KEYLEN=6
         SENSEG NAME=PART,PARENT=0
         SENSEG NAME=STOCK,PARENT=PART
         PCB   TYPE=DB,DBDNAME=ORDLOG,PROCOPT=A,KEYLEN=10
         SENSEG NAME=ORDER,PARENT=0
         SENSEG NAME=ITEMPART,PARENT=ORDER
         SENSEG NAME=STOCK,PARENT=ITEMPART
         PCB   TYPE=DB,DBDNAME=PARTLOG,PROCOPT=A,KEYLEN=8
         SENSEG NAME=PART,PARENT=0
         SENSEG NAME=PARTORD,PARENT=PART
         PSBGEN LANG=COBOL,PSBNAME=LRPSB,CMPAT=YES
";

struct Run {
    prog: Program,
    pcbs: Vec<Vec<u8>>,
}

const RT: Runtime = Runtime::ASCII_BE;

impl Run {
    fn new(sys: &mut System) -> Run {
        let prog = sys.schedule("LRPSB", RT).unwrap();
        let mut pcbs = vec![];
        for i in 0..prog.pcb_count() {
            let mut m = vec![0u8; prog.mask_len(PcbRef::Db(i))];
            prog.init_mask(PcbRef::Db(i), &mut m);
            pcbs.push(m);
        }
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

    /// Segment name and key feedback of PCB `p`.
    fn fb(&self, p: usize) -> String {
        let m = &self.pcbs[p];
        let n = RT.read_fullword(&m[28..32]) as usize;
        format!("{}:{}", String::from_utf8_lossy(&m[20..28]).trim_end(), String::from_utf8_lossy(&m[36..36 + n]))
    }
}

/// Macro source with long statements continued the assembler way: split after a comma,
/// a mark in column 72, the rest from column 16.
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

/// With `split` the orders and the parts databases are in two stores of their own (a
/// unit of work that changes both commits across stores: spec storage-format.md, "Units of
/// work across trees"); the results are the same as in one store.
fn system_with(split: bool) -> System {
    system_rules(split, "PPP", "PPP")
}

/// As [`system_with`], with the delete, insert and replace rules of the part (`part`) and
/// of the item (`item`) instead of P everywhere.
fn system_rules(split: bool, part: &str, item: &str) -> System {
    let vfs = SimVfs::new(9);
    let v: Arc<dyn Vfs> = vfs.clone();
    let mut sys = System::open(v, "lr", Options::tiny()).unwrap();
    let orddb = ORDDB.replace("RULES=(PPP,LAST)", &format!("RULES=({item},LAST)"));
    let partdb = PARTDB.replace("RULES=(PPP)", &format!("RULES=({part})"));
    for d in [orddb.as_str(), partdb.as_str(), ORDLOG, PARTLOG] {
        sys.define_dbd(&asm(d)).unwrap();
    }
    sys.define_psb(PSB).unwrap();
    if split {
        sys.map_database("ORDDB", "orders-store").unwrap();
        sys.map_database("PARTDB", "parts-store").unwrap();
    }
    sys
}

/// One test body run on one store and on two.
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

fn load(sys: &mut System, r: &mut Run) {
    for (p, d) in [("P001", "BOLT"), ("P002", "NUT")] {
        assert_eq!(r.call(sys, 1, "ISRT", &["PART     "], &format!("{p}{d:<10}")).0, Status::OK);
        assert_eq!(r.call(sys, 1, "ISRT", &["STOCK    "], "A1  10").0, Status::OK);
    }
    for (o, c) in [("O001", "ACME"), ("O002", "INITECH")] {
        assert_eq!(r.call(sys, 0, "ISRT", &["ORDER    "], &format!("{o}{c:<8}")).0, Status::OK);
    }
    let q = |o: &str| format!("ORDER   (ORDNO   = {o})");
    assert_eq!(r.call(sys, 0, "ISRT", &[&q("O001"), "ITEM     "], "P0020005").0, Status::OK);
    assert_eq!(r.call(sys, 0, "ISRT", &[&q("O001"), "ITEM     "], "P0010007").0, Status::OK);
    assert_eq!(r.call(sys, 0, "ISRT", &[&q("O002"), "ITEM     "], "P0010001").0, Status::OK);
}

fn walk(sys: &mut System, r: &mut Run, p: usize) -> Vec<String> {
    let mut out = vec![];
    assert_eq!(r.call(sys, p, "GU", &[], "").0, Status::OK);
    loop {
        out.push(format!("{} {}", r.fb(p), String::from_utf8_lossy(&r.pcbs[p][0..0])));
        let (st, io) = r.call(sys, p, "GN", &[], "");
        if st == Status::GB {
            break;
        }
        let last = out.pop().unwrap();
        out.push(last.trim_end().to_string());
        out.push(io);
    }
    out.iter().map(|s| s.trim_end().to_string()).collect()
}

both!(logical_child_needs_its_logical_parent, logical_child_needs_its_logical_parent_across_stores, logical_child_needs_its_logical_parent_in);
fn logical_child_needs_its_logical_parent_in(split: bool) {
    let mut sys = system_with(split);
    let mut r = Run::new(&mut sys);
    load(&mut sys, &mut r);
    let (st, _) = r.call(&mut sys, 0, "ISRT", &["ORDER   (ORDNO   = O002)", "ITEM     "], "P0090001");
    assert_eq!(st, Status::IX);
    r.prog.terminate(&mut sys).unwrap();
    assert_consistent(&mut sys);
}

both!(concatenated_segments_from_both_sides, concatenated_segments_from_both_sides_across_stores, concatenated_segments_from_both_sides_in);
fn concatenated_segments_from_both_sides_in(split: bool) {
    let mut sys = system_with(split);
    let mut r = Run::new(&mut sys);
    load(&mut sys, &mut r);
    // Orders to parts: ITEMPART = ITEM (LPCK + QTY) then PART; STOCK under the part.
    let (st, io) = r.call(&mut sys, 2, "GU", &["ORDER   (ORDNO   = O001)", "ITEMPART "], "");
    assert_eq!((st, io.as_str(), r.fb(2).as_str()), (Status::OK, "P0010007P001BOLT", "ITEMPART:O001P001"));
    let (st, io) = r.call(&mut sys, 2, "GN", &[], "");
    assert_eq!((st, io.as_str(), r.fb(2).as_str()), (Status::OK, "A1  10", "STOCK:O001P001A1"));
    let (st, io) = r.call(&mut sys, 2, "GN", &[], "");
    assert_eq!((st, io.as_str()), (Status::GA, "P0020005P002NUT"));
    let (st, io) = r.call(&mut sys, 2, "GN", &["ITEMPART(PARTNO  = P001)"], "");
    assert_eq!((st, io.as_str(), r.fb(2).as_str()), (Status::OK, "P0010001P001BOLT", "ITEMPART:O002P001"));
    // Parts to orders through the virtual logical child: PARTORD = ORDNO + QTY, ORDER.
    assert_eq!(r.call(&mut sys, 3, "GU", &["PART    (PARTNO  = P001)"], "").0, Status::OK);
    let (st, io) = r.call(&mut sys, 3, "GNP", &[], "");
    assert_eq!((st, io.as_str(), r.fb(3).as_str()), (Status::OK, "O0010007O001ACME", "PARTORD:P001O001"));
    let (st, io) = r.call(&mut sys, 3, "GNP", &[], "");
    assert_eq!((st, io.as_str()), (Status::OK, "O0020001O002INITECH"));
    assert_eq!(r.call(&mut sys, 3, "GNP", &[], "").0, Status::GE);
    let (st, io) = r.call(&mut sys, 3, "GU", &["PART    (PARTNO  = P002)", "PARTORD (ORDKEY  = O001)"], "");
    assert_eq!((st, io.as_str()), (Status::OK, "O0010005O001ACME"));
    // Delete rule P of the logical child: deleted through its logical path first (it
    // leaves the parts' view only), then through its physical path.
    let item = ["ORDER   (ORDNO   = O002)", "ITEM    (ITEMKEY = P001)"];
    let (st, io) = r.call(&mut sys, 0, "GHU", &item, "");
    assert_eq!(st, Status::OK);
    assert_eq!(r.call(&mut sys, 0, "DLET", &[], &io).0, Status::DX);
    let (st, io) = r.call(&mut sys, 3, "GHU", &["PART    (PARTNO  = P001)", "PARTORD (ORDKEY  = O002)"], "");
    assert_eq!(st, Status::OK);
    assert_eq!(r.call(&mut sys, 3, "DLET", &[], &io).0, Status::OK);
    assert_eq!(r.call(&mut sys, 3, "GU", &["PART    (PARTNO  = P001)", "PARTORD (ORDKEY  = O002)"], "").0, Status::GE);
    assert_eq!(r.call(&mut sys, 2, "GU", &["ORDER   (ORDNO   = O002)", "ITEMPART "], "").0, Status::OK);
    let (st, io) = r.call(&mut sys, 0, "GHU", &item, "");
    assert_eq!(st, Status::OK);
    assert_eq!(r.call(&mut sys, 0, "DLET", &[], &io).0, Status::OK);
    assert_eq!(r.call(&mut sys, 2, "GU", &["ORDER   (ORDNO   = O002)", "ITEMPART "], "").0, Status::GE);
    r.prog.terminate(&mut sys).unwrap();
    assert_consistent(&mut sys);
}

both!(
    delete_rule_physical_protects_logical_parents,
    delete_rule_physical_protects_logical_parents_across_stores,
    delete_rule_physical_protects_logical_parents_in
);
fn delete_rule_physical_protects_logical_parents_in(split: bool) {
    let mut sys = system_with(split);
    let mut r = Run::new(&mut sys);
    load(&mut sys, &mut r);
    let (st, io) = r.call(&mut sys, 1, "GHU", &["PART    (PARTNO  = P002)"], "");
    assert_eq!(st, Status::OK);
    assert_eq!(r.call(&mut sys, 1, "DLET", &[], &io).0, Status::DX);
    // Once its logical children are deleted through their logical path the parent may go.
    let (st, io) = r.call(&mut sys, 3, "GHU", &["PART    (PARTNO  = P002)", "PARTORD (ORDKEY  = O001)"], "");
    assert_eq!(st, Status::OK);
    assert_eq!(r.call(&mut sys, 3, "DLET", &[], &io).0, Status::OK);
    let (st, io) = r.call(&mut sys, 1, "GHU", &["PART    (PARTNO  = P002)"], "");
    assert_eq!(st, Status::OK);
    assert_eq!(r.call(&mut sys, 1, "DLET", &[], &io).0, Status::OK);
    let w = walk(&mut sys, &mut r, 3);
    assert!(w.iter().all(|l| !l.contains("P002")), "{w:?}");
    // The item, logically deleted only, is still in its physical path, and its logical parent
    // stays accessible from it: "Neither physical or logical deletion prevents access to a
    // segment from its physical or logical children" (IMS 15.5 Database Administration,
    // Chapter 17, "Accessibility of deleted segments", p.291-292).
    let path = ["ORDER   (ORDNO   = O001)", "ITEMPART(PARTNO  = P002)"];
    let (st, io) = r.call(&mut sys, 2, "GU", &path, "");
    assert_eq!((st, io.as_str()), (Status::OK, "P0020005P002NUT"));
    r.prog.terminate(&mut sys).unwrap();
    assert_consistent(&mut sys);
    // Once the item is deleted from its physical path too, nothing reaches the part any more
    // and it goes; the stores stay consistent.
    let mut r = Run::new(&mut sys);
    let item = ["ORDER   (ORDNO   = O001)", "ITEM    (ITEMKEY = P002)"];
    let (st, io) = r.call(&mut sys, 0, "GHU", &item, "");
    assert_eq!(st, Status::OK);
    assert_eq!(r.call(&mut sys, 0, "DLET", &[], &io).0, Status::OK);
    assert_eq!(r.call(&mut sys, 2, "GU", &path, "").0, Status::GE);
    r.prog.terminate(&mut sys).unwrap();
    assert_consistent(&mut sys);
}

// Replace rule V: "the segment can be replaced when retrieved by either a physical or
// logical path" (IMS 15.5 Database Administration, Chapter 17 "Creating logical
// relationships", "Replace rules", p.271). Through the orders view the part's data changes; through the
// parts view the item's intersection data does: each in its own database's store.
both!(replace_rule_v_through_both_paths, replace_rule_v_through_both_paths_across_stores, replace_rule_v_through_both_paths_in);
fn replace_rule_v_through_both_paths_in(split: bool) {
    let mut sys = system_rules(split, "PPV", "PPV");
    let mut r = Run::new(&mut sys);
    load(&mut sys, &mut r);
    let path = ["ORDER   (ORDNO   = O001)", "ITEMPART(PARTNO  = P002)"];
    let (st, _) = r.call(&mut sys, 2, "GHU", &path, "");
    assert_eq!(st, Status::OK);
    assert_eq!(r.call(&mut sys, 2, "REPL", &[], "P0020005P002WASHER").0, Status::OK);
    assert_eq!(r.call(&mut sys, 1, "GU", &["PART    (PARTNO  = P002)"], "").1, "P002WASHER");
    let po = ["PART    (PARTNO  = P002)", "PARTORD (ORDKEY  = O001)"];
    let (st, _) = r.call(&mut sys, 3, "GHU", &po, "");
    assert_eq!(st, Status::OK);
    assert_eq!(r.call(&mut sys, 3, "REPL", &[], "O0010003O001ACME").0, Status::OK);
    assert_eq!(r.call(&mut sys, 0, "GU", &["ORDER   (ORDNO   = O001)", "ITEM    (ITEMKEY = P002)"], "").1, "P0020003");
    r.prog.terminate(&mut sys).unwrap();
    assert_consistent(&mut sys);
    // Committed in both stores.
    let mut r = Run::new(&mut sys);
    assert_eq!(r.call(&mut sys, 1, "GU", &["PART    (PARTNO  = P002)"], "").1, "P002WASHER");
    assert_eq!(r.call(&mut sys, 3, "GU", &po, "").1, "O0010003O001ACME");
    r.prog.terminate(&mut sys).unwrap();
}

both!(updates_through_logical_databases, updates_through_logical_databases_across_stores, updates_through_logical_databases_in);
fn updates_through_logical_databases_in(split: bool) {
    let mut sys = system_with(split);
    let mut r = Run::new(&mut sys);
    load(&mut sys, &mut r);
    let path = ["ORDER   (ORDNO   = O001)", "ITEMPART(PARTNO  = P002)"];
    let (st, io) = r.call(&mut sys, 2, "GHU", &path, "");
    assert_eq!((st, io.as_str()), (Status::OK, "P0020005P002NUT"));
    // Intersection data may change; the part (replace rule P) not through this path; a
    // changed logical parent key in the child is ignored.
    assert_eq!(r.call(&mut sys, 2, "REPL", &[], "P0020009P002NUT").0, Status::OK);
    assert_eq!(r.call(&mut sys, 2, "REPL", &[], "P0020009P002WASHER").0, Status::RX);
    assert_eq!(r.call(&mut sys, 2, "REPL", &[], "P0010009P002NUT").0, Status::OK);
    // The change shows from the other side, with the order's key in front.
    let (st, io) = r.call(&mut sys, 3, "GHU", &["PART    (PARTNO  = P002)", "PARTORD (ORDKEY  = O001)"], "");
    assert_eq!((st, io.as_str()), (Status::OK, "O0010009O001ACME"));
    // The item (replace rule P) not through its logical path; the order (rule L): blank
    // status, nothing replaced.
    assert_eq!(r.call(&mut sys, 3, "REPL", &[], "O0010003O001ACME").0, Status::RX);
    assert_eq!(r.call(&mut sys, 3, "REPL", &[], "O0010009O001GLOBEX").0, Status::OK);
    assert_eq!(r.call(&mut sys, 0, "GU", &["ORDER   (ORDNO   = O001)"], "").1, "O001ACME");
    // DLET of the virtual logical child: a logical delete, the item stays physically.
    let (_, io) = r.call(&mut sys, 3, "GHU", &["PART    (PARTNO  = P002)", "PARTORD (ORDKEY  = O001)"], "");
    assert_eq!(r.call(&mut sys, 3, "DLET", &[], &io).0, Status::OK);
    assert_eq!(r.call(&mut sys, 3, "GU", &["PART    (PARTNO  = P002)", "PARTORD (ORDKEY  = O001)"], "").0, Status::GE);
    assert_eq!(r.call(&mut sys, 0, "GU", &["ORDER   (ORDNO   = O001)", "ITEM    (ITEMKEY = P002)"], "").1, "P0020009");
    // ISRT through the logical database: insert rule P of the part, the child alone.
    assert_eq!(r.call(&mut sys, 2, "ISRT", &["ORDER   (ORDNO   = O002)", "ITEMPART "], "P0020001").0, Status::OK);
    let (st, io) = r.call(&mut sys, 3, "GU", &["PART    (PARTNO  = P002)", "PARTORD (ORDKEY  = O002)"], "");
    assert_eq!((st, io.as_str()), (Status::OK, "O0020001O002INITECH"));
    // A part that does not exist: IX.
    assert_eq!(r.call(&mut sys, 2, "ISRT", &["ORDER   (ORDNO   = O002)", "ITEMPART "], "P0090001P009SPRING").0, Status::IX);
    r.prog.terminate(&mut sys).unwrap();
    assert_consistent(&mut sys);
}

#[test]
fn related_databases_follow_a_mapped_store() {
    let vfs = SimVfs::new(10);
    let v: Arc<dyn Vfs> = vfs.clone();
    let mut sys = System::open(v, "lr2", Options::tiny()).unwrap();
    for d in [ORDDB, PARTDB, ORDLOG, PARTLOG] {
        sys.define_dbd(&asm(d)).unwrap();
    }
    sys.define_psb(PSB).unwrap();
    // Only the orders database is mapped; the parts database it points at follows it.
    sys.map_database("ORDDB", "orders-store").unwrap();
    let mut r = Run::new(&mut sys);
    load(&mut sys, &mut r);
    let (st, io) = r.call(&mut sys, 3, "GU", &["PART    (PARTNO  = P002)", "PARTORD (ORDKEY  = O001)"], "");
    assert_eq!((st, io.as_str()), (Status::OK, "O0010005O001ACME"));
    r.prog.terminate(&mut sys).unwrap();
    assert_eq!(sys.db_count(), 2);
}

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

const PAIRPSB: &str = "         PCB   TYPE=DB,DBDNAME=STUDB,PROCOPT=A,KEYLEN=8
         SENSEG NAME=STU,PARENT=0
         SENSEG NAME=ENRL,PARENT=STU
         PCB   TYPE=DB,DBDNAME=CRSDB,PROCOPT=A,KEYLEN=8
         SENSEG NAME=CRS,PARENT=0
         SENSEG NAME=ROSTER,PARENT=CRS
         PSBGEN LANG=COBOL,PSBNAME=PAIRPSB,CMPAT=YES
";

both!(physical_pairing, physical_pairing_across_stores, physical_pairing_in);
fn physical_pairing_in(split: bool) {
    let vfs = SimVfs::new(11);
    let v: Arc<dyn Vfs> = vfs.clone();
    let mut sys = System::open(v, "pair", Options::tiny()).unwrap();
    for d in [STUDB, CRSDB] {
        sys.define_dbd(&asm(d)).unwrap();
    }
    sys.define_psb(PAIRPSB).unwrap();
    if split {
        sys.map_database("STUDB", "students-store").unwrap();
        sys.map_database("CRSDB", "courses-store").unwrap();
    }
    let prog = sys.schedule("PAIRPSB", RT).unwrap();
    let mut pcbs = vec![];
    for i in 0..prog.pcb_count() {
        let mut m = vec![0u8; prog.mask_len(PcbRef::Db(i))];
        prog.init_mask(PcbRef::Db(i), &mut m);
        pcbs.push(m);
    }
    let mut r = Run { prog, pcbs };
    for s in ["S001ANNA", "S002BORIS"] {
        assert_eq!(r.call(&mut sys, 0, "ISRT", &["STU      "], s).0, Status::OK);
    }
    assert_eq!(r.call(&mut sys, 1, "ISRT", &["CRS      "], "C001ALG").0, Status::OK);
    let stu = |s: &str| format!("STU     (SNO     = {s})");
    let crs = |c: &str| format!("CRS     (CNO     = {c})");
    // Inserting one side stores the other under the logical parent; the pair is a duplicate.
    assert_eq!(r.call(&mut sys, 0, "ISRT", &[&stu("S001"), "ENRL     "], "C001A1").0, Status::OK);
    assert_eq!(r.call(&mut sys, 1, "GU", &[&crs("C001"), "ROSTER   "], "").1, "S001A1");
    assert_eq!(r.call(&mut sys, 1, "ISRT", &[&crs("C001"), "ROSTER   "], "S001X9").0, Status::II);
    assert_eq!(r.call(&mut sys, 1, "ISRT", &[&crs("C001"), "ROSTER   "], "S002B2").0, Status::OK);
    // The intersection data stays the same on both sides.
    let (_, io) = r.call(&mut sys, 0, "GHU", &[&stu("S001"), "ENRL     "], "");
    assert_eq!(io, "C001A1");
    assert_eq!(r.call(&mut sys, 0, "REPL", &[], "C001F1").0, Status::OK);
    assert_eq!(r.call(&mut sys, 1, "GU", &[&crs("C001"), "ROSTER  (SNO     = S001)"], "").1, "S001F1");
    // Delete rule P of the course: paired children still point to it.
    let (_, io) = r.call(&mut sys, 1, "GHU", &[&crs("C001")], "");
    assert_eq!(r.call(&mut sys, 1, "DLET", &[], &io).0, Status::DX);
    // Delete rule V on both children: the pair goes; the student (rule V) has no
    // relationship left and goes too.
    let (_, io) = r.call(&mut sys, 1, "GHU", &[&crs("C001"), "ROSTER  (SNO     = S002)"], "");
    assert_eq!(r.call(&mut sys, 1, "DLET", &[], &io).0, Status::OK);
    assert_eq!(r.call(&mut sys, 0, "GU", &[&stu("S002")], "").0, Status::GE);
    assert_eq!(r.call(&mut sys, 0, "GU", &[&stu("S001"), "ENRL     "], "").1, "C001F1");
    r.prog.terminate(&mut sys).unwrap();
    assert_consistent(&mut sys);
}

/// The stored databases are consistent: every logical child's logical parent exists, the
/// pairs and the parent-to-child entries agree (the storage check, in whichever store each
/// database is).
fn assert_consistent(sys: &mut System) {
    let rep = sys.check(u64::MAX, oliviadb_dli::ebcdic::Charset::Ascii).unwrap();
    let errors: Vec<_> = rep.findings.iter().filter(|f| f.severity == oliviadb_dli::check::Severity::Error).collect();
    assert!(errors.is_empty(), "{errors:?}");
}
