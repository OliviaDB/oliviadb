// SPDX-License-Identifier: Apache-2.0
//! Processing options of a PCB, one letter at a time (G, I, R, D, A, GP and L) and a segment
//! the PCB is not sensitive to. A call the options do not allow ends with AM, the PCB showing
//! the segment named by the call's SSA where one decides it; an SSA naming a segment the PCB
//! is not sensitive to ends with AC. R and D include G; I does not.

use oliviadb_core::Options;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_dli::{PcbRef, Program, Runtime, Status, System};

const DBD: &str = "         DBD   NAME=OPTDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=ROOT,PARENT=0,BYTES=8
         FIELD NAME=(RK,SEQ,U),BYTES=2,START=1,TYPE=C
         SEGM  NAME=KID,PARENT=ROOT,BYTES=6
         FIELD NAME=(KK,SEQ,U),BYTES=2,START=1,TYPE=C
         SEGM  NAME=NOTE,PARENT=ROOT,BYTES=6
         FIELD NAME=(NK,SEQ,U),BYTES=2,START=1,TYPE=C
         DBDGEN
         FINISH
         END
";

const PSB_ALL: &str = "         PCB   TYPE=DB,DBDNAME=OPTDB,PROCOPT=A,KEYLEN=6
         SENSEG NAME=ROOT,PARENT=0
         SENSEG NAME=KID,PARENT=ROOT
         SENSEG NAME=NOTE,PARENT=ROOT
         PSBGEN LANG=COBOL,PSBNAME=OPTALL,CMPAT=YES
         END
";

fn psb(name: &str, procopt: &str) -> String {
    format!(
        "         PCB   TYPE=DB,DBDNAME=OPTDB,PROCOPT={procopt},KEYLEN=6
         SENSEG NAME=ROOT,PARENT=0
         SENSEG NAME=KID,PARENT=ROOT
         SENSEG NAME=NOTE,PARENT=ROOT
         PSBGEN LANG=COBOL,PSBNAME={name},CMPAT=YES
         END
"
    )
}

fn system(letters: &[&str]) -> System {
    let vfs: std::sync::Arc<dyn Vfs> = SimVfs::new(7);
    let mut sys = System::open(vfs, "s", Options { sync: false, ..Options::default() }).unwrap();
    sys.define_dbd(DBD).unwrap();
    sys.define_psb(PSB_ALL).unwrap();
    for l in letters {
        sys.define_psb(&psb(&format!("P{l}"), l)).unwrap();
    }
    sys.define_psb("         PCB   TYPE=DB,DBDNAME=OPTDB,PROCOPT=A,KEYLEN=6\n         SENSEG NAME=ROOT,PARENT=0\n         PSBGEN LANG=COBOL,PSBNAME=ONLYROOT,CMPAT=YES\n         END\n").unwrap();
    sys
}

const R1: &str = "ROOT    (RK      = R1)";
const KID: &str = "KID     (KK      = K1)";

/// What each call does under a PCB's PROCOPT: (get, insert, replace, delete, path call).
fn allowed(procopt: &str) -> [bool; 5] {
    let has = |c: char| procopt.contains(c) || procopt.contains('A');
    [has('G') || has('R') || has('D'), has('I'), has('R'), has('D'), procopt.contains('P')]
}

#[test]
fn each_processing_option_allows_its_calls_and_refuses_the_others_with_am() {
    let letters = ["G", "I", "R", "D", "A", "GP"];
    let mut sys = system(&letters);
    load(&mut sys);
    for l in letters {
        let [get, ins, repl, del, path] = allowed(l);
        let mut r = Run::new(&mut sys, &format!("P{l}"));
        let (st, io) = r.call(&mut sys, "GU", &[R1], &[0; 8]);
        assert_eq!(st, if get { Status::OK } else { Status::AM }, "{l}: GU");
        if get {
            assert_eq!(io, b"R1rootA.", "{l}");
        }
        // A new KID each time: the insert is the call under test.
        let key = format!("K{}", 2 + letters.iter().position(|x| *x == l).unwrap());
        let seg = format!("{key}kid.");
        let (st, _) = r.call(&mut sys, "ISRT", &[R1, "KID      "], seg.as_bytes());
        assert_eq!(st, if ins { Status::OK } else { Status::AM }, "{l}: ISRT");
        if !ins {
            assert_eq!((r.level(), r.segname()), ("02", "KID"), "{l}: ISRT shows the segment");
        }
        let (st, _) = r.call(&mut sys, "GHU", &[R1, KID], &[0; 6]);
        assert_eq!(st, if get { Status::OK } else { Status::AM }, "{l}: GHU");
        if get {
            let (st, _) = r.call(&mut sys, "REPL", &[], b"K1KID.");
            assert_eq!(st, if repl { Status::OK } else { Status::AM }, "{l}: REPL");
            r.call(&mut sys, "GHU", &[R1, KID], &[0; 6]);
            let (st, _) = r.call(&mut sys, "DLET", &[], b"K1KID.");
            assert_eq!(st, if del { Status::OK } else { Status::AM }, "{l}: DLET");
        }
        // A path call (command code D) needs P.
        let (st, _) = r.call(&mut sys, "GU", &["ROOT    *D(RK      = R1)", "KID     (KK      = K1)"], &[0; 14]);
        if get {
            assert_eq!(st, if path { Status::OK } else { Status::AM }, "{l}: path call");
        }
        r.prog.terminate(&mut sys).unwrap();
        if del && get {
            // Put K1 back for the next letter.
            let mut a = Run::new(&mut sys, "OPTALL");
            assert_eq!(a.call(&mut sys, "ISRT", &[R1, "KID      "], b"K1kid.").0, Status::OK);
            a.prog.terminate(&mut sys).unwrap();
        }
    }
}

#[test]
fn a_segment_the_pcb_is_not_sensitive_to_ends_ac() {
    let mut sys = system(&[]);
    load(&mut sys);
    let mut r = Run::new(&mut sys, "ONLYROOT");
    assert_eq!(r.call(&mut sys, "GU", &[R1], &[0; 8]).0, Status::OK);
    for func in ["GU", "GHU", "GN", "ISRT"] {
        let (st, _) = r.call(&mut sys, func, &[R1, "KID      "], b"K9kid.");
        assert_eq!(st, Status::AC, "{func} naming KID");
    }
    // The PCB shows the segment before the one that is not sensitive.
    assert_eq!((r.level(), r.segname()), ("01", "ROOT"));
    // An unqualified GN never returns it: ROOT, then the end.
    let mut r = Run::new(&mut sys, "ONLYROOT");
    assert_eq!(r.call(&mut sys, "GN", &[], &[0; 8]).0, Status::OK);
    assert_eq!(r.segname(), "ROOT");
    assert_eq!(r.call(&mut sys, "GN", &[], &[0; 8]).0, Status::GB);
}

struct Run {
    prog: Program,
    mask: Vec<u8>,
}

impl Run {
    fn new(sys: &mut System, psb: &str) -> Run {
        let prog = sys.schedule(psb, Runtime::ASCII_BE).unwrap();
        let mut mask = vec![0u8; prog.mask_len(PcbRef::Db(0))];
        prog.init_mask(PcbRef::Db(0), &mut mask);
        Run { prog, mask }
    }

    fn call(&mut self, sys: &mut System, func: &str, ssas: &[&str], io: &[u8]) -> (Status, Vec<u8>) {
        let f = format!("{func:<4}");
        let ssas: Vec<&[u8]> = ssas.iter().map(|s| s.as_bytes()).collect();
        let mut io = io.to_vec();
        let st = self.prog.call(sys, f.as_bytes(), PcbRef::Db(0), &mut self.mask, &mut io, &ssas);
        (st, io)
    }

    fn level(&self) -> &str {
        std::str::from_utf8(&self.mask[8..10]).unwrap()
    }

    fn segname(&self) -> &str {
        std::str::from_utf8(&self.mask[20..28]).unwrap().trim_end()
    }
}

fn load(sys: &mut System) {
    let mut r = Run::new(sys, "OPTALL");
    assert_eq!(r.call(sys, "ISRT", &["ROOT     "], b"R1rootA.").0, Status::OK);
    assert_eq!(r.call(sys, "ISRT", &["ROOT    (RK      = R1)", "KID      "], b"K1kid.").0, Status::OK);
    assert_eq!(r.call(sys, "ISRT", &["ROOT    (RK      = R1)", "NOTE     "], b"N1note").0, Status::OK);
    r.prog.terminate(sys).unwrap();
}
