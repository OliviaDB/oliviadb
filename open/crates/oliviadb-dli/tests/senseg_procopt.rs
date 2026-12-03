// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Processing options on SENSEG statements. Every expected result is derived by hand
//! from the manuals' rules:
//!
//! * IMS System Utilities, "SENSEG statement", PROCOPT=
//!   (https://www.ibm.com/docs/en/ims/15.4.0?topic=statements-senseg-statement): a
//!   SENSEG's PROCOPT has the PCB PROCOPT's meaning; without it the PCB's applies; the
//!   SENSEG's overrides the PCB's; it must be omitted under PROCOPT=L or LS; N and T are
//!   not valid on a SENSEG; R and D imply G.
//! * IMS Messages and Codes, Volume 4, "DL/I status codes", AM: a DLET, REPL or ISRT that
//!   does not have the processing option the call needs (D, R, I) gets AM; the level in
//!   the PCB is that of the SSA that is invalid.
//! * IMS Application Programming APIs, "REPL call", Usage: in a path replace, a segment
//!   without replace sensitivity must come back unchanged in the I/O area; if it changed
//!   the call gets AM and no data changes.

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

/// Everything, to load the data.
const PSB_ALL: &str = "         PCB   TYPE=DB,DBDNAME=OPTDB,PROCOPT=A,KEYLEN=6
         SENSEG NAME=ROOT,PARENT=0
         SENSEG NAME=KID,PARENT=ROOT
         SENSEG NAME=NOTE,PARENT=ROOT
         PSBGEN LANG=COBOL,PSBNAME=OPTALL,CMPAT=YES
         END
";

/// The PCB reads (and may use path calls: P, an option of the PCB); KID may be changed
/// in every way (A overrides G); NOTE read and inserted only.
const PSB_SEG: &str = "         PCB   TYPE=DB,DBDNAME=OPTDB,PROCOPT=GP,KEYLEN=6
         SENSEG NAME=ROOT,PARENT=0
         SENSEG NAME=KID,PARENT=ROOT,PROCOPT=A
         SENSEG NAME=NOTE,PARENT=ROOT,PROCOPT=GI
         PSBGEN LANG=COBOL,PSBNAME=OPTSEG,CMPAT=YES
         END
";

fn system() -> System {
    let vfs: std::sync::Arc<dyn Vfs> = SimVfs::new(7);
    let mut sys = System::open(vfs, "s", Options { sync: false, ..Options::default() }).unwrap();
    sys.define_dbd(DBD).unwrap();
    sys.define_psb(PSB_ALL).unwrap();
    sys.define_psb(PSB_SEG).unwrap();
    sys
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

const R1: &str = "ROOT    (RK      = R1)";

#[test]
fn senseg_procopt_overrides_the_pcbs() {
    let mut sys = system();
    load(&mut sys);
    let mut r = Run::new(&mut sys, "OPTSEG");
    // ROOT has the PCB's G: no insert, AM at the level of the SSA naming ROOT.
    assert_eq!(r.call(&mut sys, "ISRT", &["ROOT     "], b"R2rootB.").0, Status::AM);
    assert_eq!((r.level(), r.segname()), ("01", "ROOT"));
    // KID has A, NOTE has I: both inserted under a PCB that only reads.
    assert_eq!(r.call(&mut sys, "ISRT", &[R1, "KID      "], b"K2kid.").0, Status::OK);
    assert_eq!(r.call(&mut sys, "ISRT", &[R1, "NOTE     "], b"N2note").0, Status::OK);
    // NOTE: no R, no D.
    let (st, io) = r.call(&mut sys, "GHU", &[R1, "NOTE    (NK      = N1)"], &[0; 6]);
    assert_eq!((st, io.as_slice()), (Status::OK, &b"N1note"[..]));
    assert_eq!(r.call(&mut sys, "REPL", &[], b"N1NOTE").0, Status::AM);
    assert_eq!(r.call(&mut sys, "GHU", &[R1, "NOTE    (NK      = N1)"], &[0; 6]).0, Status::OK);
    assert_eq!(r.call(&mut sys, "DLET", &[], b"N1note").0, Status::AM);
    // KID: replaced and deleted.
    assert_eq!(r.call(&mut sys, "GHU", &[R1, "KID     (KK      = K1)"], &[0; 6]).0, Status::OK);
    assert_eq!(r.call(&mut sys, "REPL", &[], b"K1KID.").0, Status::OK);
    assert_eq!(r.call(&mut sys, "GHU", &[R1, "KID     (KK      = K2)"], &[0; 6]).0, Status::OK);
    assert_eq!(r.call(&mut sys, "DLET", &[], b"K2kid.").0, Status::OK);
    // ROOT: no R, no D.
    assert_eq!(r.call(&mut sys, "GHU", &[R1], &[0; 8]).0, Status::OK);
    assert_eq!(r.call(&mut sys, "REPL", &[], b"R1ROOTA.").0, Status::AM);
    assert_eq!(r.call(&mut sys, "GHU", &[R1], &[0; 8]).0, Status::OK);
    assert_eq!(r.call(&mut sys, "DLET", &[], b"R1rootA.").0, Status::AM);
    r.prog.terminate(&mut sys).unwrap();
    // What is stored: K1 replaced, K2 gone, N1 and N2 as inserted, R1 unchanged.
    let mut r = Run::new(&mut sys, "OPTALL");
    let mut seen = vec![];
    loop {
        let (st, io) = r.call(&mut sys, "GN", &[], &[0; 8]);
        if !matches!(st, Status::OK | Status::GA | Status::GK) {
            assert_eq!(st, Status::GB);
            break;
        }
        let n = if r.segname() == "ROOT" { 8 } else { 6 };
        seen.push(String::from_utf8(io[..n].to_vec()).unwrap());
    }
    assert_eq!(seen, ["R1rootA.", "K1KID.", "N1note", "N2note"]);
}

#[test]
fn a_path_replace_leaves_an_unchanged_segment_without_r() {
    let mut sys = system();
    load(&mut sys);
    let mut r = Run::new(&mut sys, "OPTSEG");
    let path = ["ROOT    *D(RK      = R1)", "KID     (KK      = K1)"];
    let (st, io) = r.call(&mut sys, "GHU", &path, &[0; 14]);
    assert_eq!((st, io.as_slice()), (Status::OK, &b"R1rootA.K1kid."[..]));
    // ROOT unchanged, KID changed: replaced.
    assert_eq!(r.call(&mut sys, "REPL", &[], b"R1rootA.K1KID.").0, Status::OK);
    // ROOT changed: AM, and nothing changes (KID keeps K1KID.).
    assert_eq!(r.call(&mut sys, "GHU", &path, &[0; 14]).0, Status::OK);
    assert_eq!(r.call(&mut sys, "REPL", &[], b"R1ROOTA.K1kid2").0, Status::AM);
    let (st, io) = r.call(&mut sys, "GU", &path, &[0; 14]);
    assert_eq!((st, io.as_slice()), (Status::OK, &b"R1rootA.K1KID."[..]));
    r.prog.terminate(&mut sys).unwrap();
}

#[test]
fn what_the_manual_forbids_or_leaves_open_is_refused_at_scheduling() {
    let cases = [
        // Must be omitted under PROCOPT=L.
        ("PROCOPT=L", "PROCOPT=G", "L or LS"),
        // N is valid only on the PCB.
        ("PROCOPT=G", "PROCOPT=GN", "not valid on a SENSEG"),
        // Key sensitivity is not implemented.
        ("PROCOPT=G", "PROCOPT=K", "key sensitivity"),
        // KID may not be retrieved, ROOT may: undocumented for a GN passing over KID.
        ("PROCOPT=A", "PROCOPT=I", "retrieved"),
        // Options other than G, I, R, D, A that differ from the PCB's.
        ("PROCOPT=A", "PROCOPT=GO", "other than G, I, R, D and A"),
    ];
    for (pcb, kid, want) in cases {
        let mut sys = system();
        let psb = format!(
            "         PCB   TYPE=DB,DBDNAME=OPTDB,{pcb},KEYLEN=6
         SENSEG NAME=ROOT,PARENT=0
         SENSEG NAME=KID,PARENT=ROOT,{kid}
         PSBGEN LANG=COBOL,PSBNAME=OPTBAD,CMPAT=YES
         END
"
        );
        sys.define_psb(&psb).unwrap();
        let e = sys.schedule("OPTBAD", Runtime::ASCII_BE).err().unwrap_or_else(|| panic!("{pcb} {kid} was scheduled")).to_string();
        assert!(e.contains(want), "{pcb} {kid}: {e}");
    }
}
