// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! DLET with an SSA, as Application Programming APIs (SC19-3647-04), "DLET call", Usage
//! (PDF p.22-23) gives it: after a path get hold, one unqualified SSA names the retrieved
//! segment to delete (with its dependents); only one SSA is allowed. Messages and Codes,
//! Volume 4 (GC19-4243-03), "AJ" (PDF p.133): a DLET with more than one SSA or a qualified
//! SSA gets AJ.

use oliviadb_core::Options;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_dli::{PcbRef, Program, Runtime, Status, System};
use std::sync::Arc;

const DBD: &str = "         DBD   NAME=DDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=ROOT,PARENT=0,BYTES=8
         FIELD NAME=(RK,SEQ,U),BYTES=4,START=1
         SEGM  NAME=KID,PARENT=ROOT,BYTES=6
         FIELD NAME=(KK,SEQ,U),BYTES=2,START=1
         SEGM  NAME=TOY,PARENT=KID,BYTES=4
         FIELD NAME=(TK,SEQ,U),BYTES=2,START=1
";

const PSB: &str = "         PCB   TYPE=DB,DBDNAME=DDB,PROCOPT=AP,KEYLEN=8
         SENSEG NAME=ROOT,PARENT=0
         SENSEG NAME=KID,PARENT=ROOT
         SENSEG NAME=TOY,PARENT=KID
         PSBGEN LANG=COBOL,PSBNAME=DPSB,CMPAT=YES
";

const RT: Runtime = Runtime::ASCII_BE;

fn start() -> (System, Program, Vec<u8>) {
    let vfs = SimVfs::new(4);
    let v: Arc<dyn Vfs> = vfs.clone();
    let mut sys = System::open(v, "dl", Options::tiny()).unwrap();
    sys.define_dbd(DBD).unwrap();
    sys.define_psb(PSB).unwrap();
    let p = sys.schedule("DPSB", RT).unwrap();
    let mut m = vec![0u8; p.mask_len(PcbRef::Db(0))];
    p.init_mask(PcbRef::Db(0), &mut m);
    (sys, p, m)
}

fn call(sys: &mut System, p: &mut Program, m: &mut [u8], func: &str, ssas: &[&str], data: &str) -> (Status, String) {
    let f = format!("{func:<4}");
    let ssas: Vec<&[u8]> = ssas.iter().map(|s| s.as_bytes()).collect();
    let mut area = vec![b' '; 32];
    area[..data.len()].copy_from_slice(data.as_bytes());
    let st = p.call(sys, f.as_bytes(), PcbRef::Db(0), m, &mut area, &ssas);
    (st, String::from_utf8_lossy(&area).trim_end().to_string())
}

fn load(sys: &mut System, p: &mut Program, m: &mut [u8]) {
    for (f, s, d) in [("ISRT", vec!["ROOT     "], "R001ROOT"), ("ISRT", vec!["KID      "], "K1KID1"), ("ISRT", vec!["TOY      "], "T1T1")] {
        assert_eq!(call(sys, p, m, f, &s, d).0, Status::OK);
    }
}

const PATH: [&str; 3] = ["ROOT    *D(RK      = R001)", "KID     *D", "TOY      "];

#[test]
fn one_unqualified_ssa_names_the_segment_to_delete() {
    let (mut sys, mut p, mut m) = start();
    load(&mut sys, &mut p, &mut m);
    let (st, io) = call(&mut sys, &mut p, &mut m, "GHU", &PATH, "");
    assert_eq!((st, io.as_str()), (Status::OK, "R001ROOTK1KID1T1T1"));
    // KID named: KID and its dependent TOY go, ROOT stays.
    assert_eq!(call(&mut sys, &mut p, &mut m, "DLET", &["KID      "], &io).0, Status::OK);
    assert_eq!(call(&mut sys, &mut p, &mut m, "GU", &["ROOT    (RK      = R001)"], "").0, Status::OK);
    assert_eq!(call(&mut sys, &mut p, &mut m, "GU", &["ROOT    (RK      = R001)", "KID      "], "").0, Status::GE);
    assert_eq!(call(&mut sys, &mut p, &mut m, "GU", &["ROOT    (RK      = R001)", "KID      ", "TOY      "], "").0, Status::GE);
}

#[test]
fn several_or_qualified_ssas_get_aj() {
    let (mut sys, mut p, mut m) = start();
    load(&mut sys, &mut p, &mut m);
    let (_, io) = call(&mut sys, &mut p, &mut m, "GHU", &PATH, "");
    assert_eq!(call(&mut sys, &mut p, &mut m, "DLET", &["ROOT     ", "KID      "], &io).0, Status::AJ);
    let (_, io) = call(&mut sys, &mut p, &mut m, "GHU", &PATH, "");
    assert_eq!(call(&mut sys, &mut p, &mut m, "DLET", &["KID     (KK      = K1)"], &io).0, Status::AJ);
    // Nothing was deleted.
    assert_eq!(call(&mut sys, &mut p, &mut m, "GU", &PATH[..], "").0, Status::OK);
}
