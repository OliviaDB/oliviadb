// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Status codes of an ISRT through a concatenated segment whose destination parent is a
//! dependent segment, as Database Administration (SC19-3652-04), "Status codes that can be
//! issued after an ISRT call" (PDF p.293) lists them: GE when the parent of the destination
//! parent is not found; IX when the destination parent's insert rule is P and the
//! destination parent is not found. With insert rule L the destination parent is inserted
//! with the logical child when its own parent exists (DBA, "Insert rules", PDF p.292).

use oliviadb_core::Options;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_dli::{PcbRef, Program, Runtime, Status, System};
use std::sync::Arc;

/// The logical parent STK is a dependent of PRT; its insert rule is `rule`.
fn prtdb(rule: char) -> String {
    format!(
        "         DBD   NAME=PRTDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=PRT,PARENT=0,BYTES=8
         FIELD NAME=(PNO,SEQ,U),BYTES=4,START=1
         SEGM  NAME=STK,PARENT=PRT,BYTES=6,RULES=({rule}LL)
         FIELD NAME=(SNO,SEQ,U),BYTES=2,START=1
         LCHILD NAME=(LNK,CUSDB),POINTER=NONE
"
    )
}

const CUSDB: &str = "         DBD   NAME=CUSDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=CUS,PARENT=0,BYTES=8
         FIELD NAME=(CNO,SEQ,U),BYTES=4,START=1
         SEGM  NAME=LNK,PARENT=((CUS),(STK,PHYSICAL,PRTDB)),BYTES=8
         FIELD NAME=(LKEY,SEQ,U),BYTES=6,START=1
";

const CUSLOG: &str = "         DBD   NAME=CUSLOG,ACCESS=LOGICAL
         DATASET LOGICAL
         SEGM  NAME=CUS,PARENT=0,SOURCE=((CUS,DATA,CUSDB))
         SEGM  NAME=LNKSTK,PARENT=CUS,SOURCE=((LNK,DATA,CUSDB),(STK,DATA,PRTDB))
";

const PSB: &str = "         PCB   TYPE=DB,DBDNAME=PRTDB,PROCOPT=A,KEYLEN=6
         SENSEG NAME=PRT,PARENT=0
         SENSEG NAME=STK,PARENT=PRT
         PCB   TYPE=DB,DBDNAME=CUSDB,PROCOPT=A,KEYLEN=10
         SENSEG NAME=CUS,PARENT=0
         PCB   TYPE=DB,DBDNAME=CUSLOG,PROCOPT=A,KEYLEN=10
         SENSEG NAME=CUS,PARENT=0
         SENSEG NAME=LNKSTK,PARENT=CUS
         PSBGEN LANG=COBOL,PSBNAME=LIPSB,CMPAT=YES
";

const RT: Runtime = Runtime::ASCII_BE;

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

/// With `split` the customer and the parts databases are in two stores of their own.
fn system(rule: char, split: bool) -> (System, Program, Vec<Vec<u8>>) {
    let vfs = SimVfs::new(5);
    let v: Arc<dyn Vfs> = vfs.clone();
    let mut sys = System::open(v, "li", Options::tiny()).unwrap();
    for d in [prtdb(rule).as_str(), CUSDB, CUSLOG] {
        sys.define_dbd(&asm(d)).unwrap();
    }
    sys.define_psb(PSB).unwrap();
    if split {
        sys.map_database("CUSDB", "customers-store").unwrap();
        sys.map_database("PRTDB", "parts-store").unwrap();
    }
    let prog = sys.schedule("LIPSB", RT).unwrap();
    let mut pcbs = vec![];
    for i in 0..prog.pcb_count() {
        let mut m = vec![0u8; prog.mask_len(PcbRef::Db(i))];
        prog.init_mask(PcbRef::Db(i), &mut m);
        pcbs.push(m);
    }
    (sys, prog, pcbs)
}

fn call(sys: &mut System, prog: &mut Program, pcbs: &mut [Vec<u8>], p: usize, func: &str, ssas: &[&str], io: &str) -> Status {
    let f = format!("{func:<4}");
    let ssas: Vec<&[u8]> = ssas.iter().map(|s| s.as_bytes()).collect();
    let mut area = vec![b' '; 64];
    area[..io.len()].copy_from_slice(io.as_bytes());
    prog.call(sys, f.as_bytes(), PcbRef::Db(p), &mut pcbs[p], &mut area, &ssas)
}

/// PRT P001 exists, P009 does not; customer C001 exists.
fn setup(rule: char, split: bool) -> (System, Program, Vec<Vec<u8>>) {
    let (mut sys, mut prog, mut pcbs) = system(rule, split);
    assert_eq!(call(&mut sys, &mut prog, &mut pcbs, 0, "ISRT", &["PRT      "], "P001BOLT"), Status::OK);
    assert_eq!(call(&mut sys, &mut prog, &mut pcbs, 1, "ISRT", &["CUS      "], "C001ACME"), Status::OK);
    (sys, prog, pcbs)
}

// The I/O area of the concatenated segment: the logical child (its LPCK, the destination
// parent's concatenated key PRT+STK, then its own data), then the destination parent STK.
const CUS1: &str = "CUS     (CNO     = C001)";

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

both!(
    parent_of_the_destination_parent_missing_gets_ge,
    parent_of_the_destination_parent_missing_gets_ge_across_stores,
    parent_of_the_destination_parent_missing_gets_ge_in
);
fn parent_of_the_destination_parent_missing_gets_ge_in(split: bool) {
    let (mut sys, mut prog, mut pcbs) = setup('L', split);
    let st = call(&mut sys, &mut prog, &mut pcbs, 2, "ISRT", &[CUS1, "LNKSTK   "], "P009S1xxS1DATA");
    assert_eq!(st, Status::GE);
}

both!(
    rule_l_inserts_the_destination_parent_when_its_parent_exists,
    rule_l_inserts_the_destination_parent_when_its_parent_exists_across_stores,
    rule_l_inserts_the_destination_parent_when_its_parent_exists_in
);
fn rule_l_inserts_the_destination_parent_when_its_parent_exists_in(split: bool) {
    let (mut sys, mut prog, mut pcbs) = setup('L', split);
    let st = call(&mut sys, &mut prog, &mut pcbs, 2, "ISRT", &[CUS1, "LNKSTK   "], "P001S1xxS1DATA");
    assert_eq!(st, Status::OK);
    assert_eq!(call(&mut sys, &mut prog, &mut pcbs, 0, "GU", &["PRT     (PNO     = P001)", "STK     (SNO     = S1)"], ""), Status::OK);
}

both!(
    rule_p_without_the_destination_parent_gets_ix,
    rule_p_without_the_destination_parent_gets_ix_across_stores,
    rule_p_without_the_destination_parent_gets_ix_in
);
fn rule_p_without_the_destination_parent_gets_ix_in(split: bool) {
    let (mut sys, mut prog, mut pcbs) = setup('P', split);
    let st = call(&mut sys, &mut prog, &mut pcbs, 2, "ISRT", &[CUS1, "LNKSTK   "], "P001S1xxS1DATA");
    assert_eq!(st, Status::IX);
}
