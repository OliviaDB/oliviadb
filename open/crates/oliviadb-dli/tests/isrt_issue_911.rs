// SPDX-License-Identifier: Apache-2.0
//! ISRT with command code U on every parent SSA when the lowest of these levels has no
//! position (OliviaDB/oliviadb#911). "The U command code prevents position from being moved
//! from a segment" (Application Programming APIs, IMS 15.5, "U command code",
//! https://www.ibm.com/docs/en/SSEPH2_15.5.0/com.ibm.ims155.doc.apr/ims_ucmdcode.htm): the levels that have a
//! position keep it; an unqualified SSA of a level without one is satisfied by the first
//! occurrence under them ("ISRT call", "Mix qualified and unqualified SSA",
//! https://www.ibm.com/docs/en/SSEPH2_15.5.0/com.ibm.ims155.doc.apr/ims_isrtcall.htm).

use oliviadb_core::Options;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_dli::{PcbRef, Program, Runtime, Status, System};
use std::sync::Arc;

const DBD: &str = "         DBD   NAME=DEEPDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=ROOT,PARENT=0,BYTES=8
         FIELD NAME=(RKEY,SEQ,U),BYTES=6,START=1,TYPE=C
         SEGM  NAME=PAR,PARENT=ROOT,BYTES=8
         SEGM  NAME=MID,PARENT=PAR,BYTES=8
         FIELD NAME=(MKEY,SEQ,M),BYTES=3,START=1,TYPE=C
         SEGM  NAME=LEAF,PARENT=MID,BYTES=8
         DBDGEN
         FINISH
         END
";

const PSB: &str = "         PCB   TYPE=DB,DBDNAME=DEEPDB,PROCOPT=A,KEYLEN=9
         SENSEG NAME=ROOT,PARENT=0
         SENSEG NAME=PAR,PARENT=ROOT
         SENSEG NAME=MID,PARENT=PAR
         SENSEG NAME=LEAF,PARENT=MID
         PSBGEN LANG=COBOL,PSBNAME=DEEPP
         END
";

struct Run {
    sys: System,
    prog: Program,
    mask: Vec<u8>,
}

impl Run {
    fn call(&mut self, func: &str, ssas: &[&str], data: &str) -> (Status, String) {
        let f = format!("{func:<4}");
        let refs: Vec<&[u8]> = ssas.iter().map(|s| s.as_bytes()).collect();
        let mut io = [b' '; 40];
        io[..data.len()].copy_from_slice(data.as_bytes());
        let st = self.prog.call(&mut self.sys, f.as_bytes(), PcbRef::Db(0), &mut self.mask, &mut io, &refs);
        (st, String::from_utf8_lossy(&io[..8]).trim_end().to_string())
    }

    fn ok(&mut self, func: &str, ssas: &[&str], data: &str) -> String {
        let (st, out) = self.call(func, ssas, data);
        assert!(st == Status::OK || st.0 == *b"GA" || st.0 == *b"GK", "{func} {ssas:?} {st:?}");
        out
    }
}

/// R00001 with PARs P1a, P2b, P3c; R00002 with Q1x (MID q1a) and Q2y (MID q2a).
fn load() -> Run {
    let v: Arc<dyn Vfs> = SimVfs::new(911);
    let mut sys = System::open(v, "cc", Options::tiny()).unwrap();
    sys.define_dbd(DBD).unwrap();
    sys.define_psb(PSB).unwrap();
    let prog = sys.schedule("DEEPP", Runtime::ASCII_BE).unwrap();
    let mut mask = vec![0u8; prog.mask_len(PcbRef::Db(0))];
    prog.init_mask(PcbRef::Db(0), &mut mask);
    let mut r = Run { sys, prog, mask };
    r.ok("ISRT", &["ROOT     "], "R00001");
    for p in ["P1a", "P2b", "P3c"] {
        r.ok("ISRT", &["ROOT    (RKEY    = R00001)", "PAR      "], p);
        r.ok("ISRT", &["ROOT    (RKEY    = R00001)", "PAR     *L ", "MID      "], &format!("M0{}", &p[1..2]));
    }
    r.ok("ISRT", &["ROOT     "], "R00002");
    for (p, m) in [("Q1x", "q1a"), ("Q2y", "q2a")] {
        r.ok("ISRT", &["ROOT    (RKEY    = R00002)", "PAR      "], p);
        r.ok("ISRT", &["ROOT    (RKEY    = R00002)", "PAR     *L ", "MID      "], m);
    }
    r
}

/// The path (root, PAR, MID, LEAF data) of the segment whose data is `data`.
fn path_of(r: &mut Run, data: &str) -> Vec<String> {
    let mut path: Vec<String> = vec![];
    let (mut st, mut got) = r.call("GU", &["ROOT     "], "");
    while st.0 != *b"GB" {
        let level = usize::from(r.mask[9] - b'1');
        path.truncate(level);
        path.push(got.clone());
        if got == data {
            return path;
        }
        (st, got) = r.call("GN", &[], "");
    }
    panic!("{data} not found");
}

#[test]
fn a_level_with_u_and_no_position_keeps_the_positions_above_it() {
    // Case A: the position is on the root only.
    let mut r = load();
    r.ok("GU", &["ROOT    (RKEY    = R00002)"], "");
    r.ok("ISRT", &["ROOT    *U ", "PAR     *U ", "MID      "], "new");
    assert_eq!(path_of(&mut r, "new"), ["R00002", "Q1x", "new"]);

    // Case B: the position is on R00002 / Q2y, and MID has none.
    let mut r = load();
    r.ok("GU", &["ROOT    (RKEY    = R00002)"], "");
    r.ok("GNP", &["PAR      "], "");
    assert_eq!(r.ok("GNP", &["PAR      "], ""), "Q2y");
    r.ok("ISRT", &["ROOT    *U ", "PAR     *U ", "MID     *U ", "LEAF     "], "new");
    assert_eq!(path_of(&mut r, "new"), ["R00002", "Q2y", "q2a", "new"]);
}
