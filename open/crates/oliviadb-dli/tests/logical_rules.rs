// SPDX-License-Identifier: Apache-2.0
//! Logical relationships (level 5), delete rules L and B and path inserts through
//! logical databases, OliviaDB's own tests.

use oliviadb_core::Options;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_dli::{PcbRef, Program, Runtime, Status, System};
use std::sync::Arc;

const ORDDB: &str = "         DBD   NAME=ORDDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=ORDER,PARENT=0,BYTES=12,RULES=(LBL)
         FIELD NAME=(ORDNO,SEQ,U),BYTES=4,START=1
         FIELD NAME=CUST,BYTES=8,START=5
         SEGM  NAME=ITEM,PARENT=((ORDER),(PART,PHYSICAL,PARTDB)),BYTES=8,RULES=(LLL,LAST)
         FIELD NAME=(ITEMKEY,SEQ,U),BYTES=4,START=1
         FIELD NAME=QTY,BYTES=4,START=5
";

const PARTDB: &str = "         DBD   NAME=PARTDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=PART,PARENT=0,BYTES=14,RULES=(LLL)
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
         PCB   TYPE=DB,DBDNAME=ORDLOG,PROCOPT=AP,KEYLEN=10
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

/// With `split` the orders and the parts databases are in two stores of their own; the
/// results are the same as in one store.
fn system(split: bool) -> System {
    let vfs = SimVfs::new(9);
    let v: Arc<dyn Vfs> = vfs.clone();
    let mut sys = System::open(v, "lr", Options::tiny()).unwrap();
    for d in [ORDDB, PARTDB, ORDLOG, PARTLOG] {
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

both!(deleted_logical_parent_stays_reachable, deleted_logical_parent_stays_reachable_across_stores, deleted_logical_parent_stays_reachable_in);
fn deleted_logical_parent_stays_reachable_in(split: bool) {
    let mut sys = system(split);
    let mut r = Run::new(&mut sys);
    load(&mut sys, &mut r);
    // PART P001 (delete rule L) while two items point to it: gone from its physical
    // path, still the destination parent of the items.
    let (st, io) = r.call(&mut sys, 1, "GHU", &["PART    (PARTNO  = P001)"], "");
    assert_eq!(st, Status::OK);
    assert_eq!(r.call(&mut sys, 1, "DLET", &[], &io).0, Status::OK);
    assert_eq!(r.call(&mut sys, 1, "GU", &["PART    (PARTNO  = P001)"], "").0, Status::GE);
    let (st, io) = r.call(&mut sys, 2, "GU", &["ORDER   (ORDNO   = O002)", "ITEMPART "], "");
    assert_eq!((st, io.as_str()), (Status::OK, "P0010001P001BOLT"));
    // Its physical dependents went with it.
    assert_eq!(r.call(&mut sys, 2, "GNP", &[], "").0, Status::GE);
    // A new part with the same key is the one the items reach.
    assert_eq!(r.call(&mut sys, 1, "ISRT", &["PART     "], "P001BOLT NEW  ").0, Status::OK);
    let (st, io) = r.call(&mut sys, 2, "GU", &["ORDER   (ORDNO   = O002)", "ITEMPART "], "");
    assert_eq!((st, io.as_str()), (Status::OK, "P0010001P001BOLT NEW"));
    r.prog.terminate(&mut sys).unwrap();
}

both!(
    logical_child_rule_l_and_physical_parent_rule_b,
    logical_child_rule_l_and_physical_parent_rule_b_across_stores,
    logical_child_rule_l_and_physical_parent_rule_b_in
);
fn logical_child_rule_l_and_physical_parent_rule_b_in(split: bool) {
    let mut sys = system(split);
    let mut r = Run::new(&mut sys);
    load(&mut sys, &mut r);
    // ITEM O001/P002 (delete rule L) deleted through its physical path: still seen from
    // the part; ORDER O001 keeps its other item.
    let item = ["ORDER   (ORDNO   = O001)", "ITEM    (ITEMKEY = P002)"];
    let (st, io) = r.call(&mut sys, 0, "GHU", &item, "");
    assert_eq!(st, Status::OK);
    assert_eq!(r.call(&mut sys, 0, "DLET", &[], &io).0, Status::OK);
    assert_eq!(r.call(&mut sys, 0, "GU", &item, "").0, Status::GE);
    let po = ["PART    (PARTNO  = P002)", "PARTORD (ORDKEY  = O001)"];
    let (st, io) = r.call(&mut sys, 3, "GHU", &po, "");
    assert_eq!((st, io.as_str()), (Status::OK, "O0010005O001ACME"));
    // Then through its logical path: gone from both.
    assert_eq!(r.call(&mut sys, 3, "DLET", &[], &io).0, Status::OK);
    assert_eq!(r.call(&mut sys, 3, "GU", &po, "").0, Status::GE);
    assert_eq!(r.call(&mut sys, 0, "GU", &["ORDER   (ORDNO   = O001)"], "").0, Status::OK);
    // ORDER O002 (delete rule B) loses its only item through the logical path and then
    // the physical path: once in no relationship it goes.
    let po2 = ["PART    (PARTNO  = P001)", "PARTORD (ORDKEY  = O002)"];
    let (st, io) = r.call(&mut sys, 3, "GHU", &po2, "");
    assert_eq!(st, Status::OK);
    assert_eq!(r.call(&mut sys, 3, "DLET", &[], &io).0, Status::OK);
    assert_eq!(r.call(&mut sys, 0, "GU", &["ORDER   (ORDNO   = O002)"], "").0, Status::OK);
    let (st, io) = r.call(&mut sys, 0, "GHU", &["ORDER   (ORDNO   = O002)", "ITEM     "], "");
    assert_eq!(st, Status::OK);
    assert_eq!(r.call(&mut sys, 0, "DLET", &[], &io).0, Status::OK);
    assert_eq!(r.call(&mut sys, 0, "GU", &["ORDER   (ORDNO   = O002)"], "").0, Status::GE);
    r.prog.terminate(&mut sys).unwrap();
}

both!(path_insert_through_a_logical_database, path_insert_through_a_logical_database_across_stores, path_insert_through_a_logical_database_in);
fn path_insert_through_a_logical_database_in(split: bool) {
    let mut sys = system(split);
    let mut r = Run::new(&mut sys);
    load(&mut sys, &mut r);
    // Over a concatenated segment: AJ, the PCB naming it with a blank key.
    let (st, _) = r.call(&mut sys, 2, "ISRT", &["ORDER   *D", "ITEMPART "], "O003ACME    P0010002P001BOLT");
    assert_eq!((st, r.fb(2).as_str()), (Status::AJ, "ITEMPART:        "));
    assert_eq!(r.call(&mut sys, 0, "GU", &["ORDER   (ORDNO   = O003)"], "").0, Status::GE);
}

// Messages and Codes, Volume 4, "DL/I status codes", II (p.160): the
// sequential position is just before the duplicate, including a logical twin.
both!(logical_isrt_ii_positions_before_the_duplicate, logical_isrt_ii_positions_before_the_duplicate_across_stores, logical_isrt_ii_in);
fn logical_isrt_ii_in(split: bool) {
    let mut sys = system(split);
    let mut r = Run::new(&mut sys);
    load(&mut sys, &mut r);
    let o1 = "ORDER   (ORDNO   = O001)";
    let o2 = "ORDER   (ORDNO   = O002)";
    let p1 = "PART    (PARTNO  = P001)";
    let p2 = "PART    (PARTNO  = P002)";

    assert_eq!(r.call(&mut sys, 2, "GU", &[o2], "").0, Status::OK);
    assert_eq!(r.call(&mut sys, 2, "ISRT", &["ORDER    "], "O001ACME    ").0, Status::II);
    assert_eq!(r.call(&mut sys, 2, "GN", &[], ""), (Status::OK, "O001ACME".into()));

    assert_eq!(r.call(&mut sys, 2, "GU", &[o2], "").0, Status::OK);
    assert_eq!(r.call(&mut sys, 2, "ISRT", &[o1, "ITEMPART "], "P0020005P002NUT       ").0, Status::II);
    assert_eq!(r.call(&mut sys, 2, "GN", &[], ""), (Status::OK, "P0020005P002NUT".into()));

    assert_eq!(r.call(&mut sys, 3, "GU", &[p2], "").0, Status::OK);
    assert_eq!(r.call(&mut sys, 3, "ISRT", &[p1, "PARTORD  "], "O0020001O002INITECH").0, Status::II);
    assert_eq!(r.call(&mut sys, 3, "GN", &[], ""), (Status::OK, "O0020001O002INITECH".into()));
}
