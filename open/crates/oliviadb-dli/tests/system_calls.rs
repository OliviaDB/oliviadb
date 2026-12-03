// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! System service calls in a batch region, expected results from the manuals:
//! * ROLB: Application Programming (SC19-3646-04), "Backing out to a prior commit point:
//!   ROLL, ROLB, and ROLS", Batch programs (PDF p.309): with the log on disk and dynamic
//!   backout, ROLB backs out the updates since the last commit point and returns control;
//!   an I/O area on the call gets AD.
//! * AL: Messages and Codes, Volume 4 (GC19-4243-03), "AL" (PDF p.134): ROLB, ROLS or SETS
//!   from a batch program without the log on disk and dynamic backout.
//! * GL: same manual, "GL" (PDF p.147): DEQ whose I/O area does not start with a valid
//!   class.

use oliviadb_core::Options;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_dli::{PcbRef, Program, Runtime, Status, System};
use std::sync::Arc;

const DBD: &str = "         DBD   NAME=SDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=ROOT,PARENT=0,BYTES=8
         FIELD NAME=(RK,SEQ,U),BYTES=4,START=1
";

const PSB: &str = "         PCB   TYPE=DB,DBDNAME=SDB,PROCOPT=A,KEYLEN=4
         SENSEG NAME=ROOT,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=SPSB,CMPAT=YES
";

const RT: Runtime = Runtime::ASCII_BE;

struct Run {
    p: Program,
    db: Vec<u8>,
    io: Vec<u8>,
}

fn start(dynamic_backout: bool) -> (System, Run) {
    let vfs = SimVfs::new(3);
    let v: Arc<dyn Vfs> = vfs.clone();
    let mut sys = System::open(v, "sc", Options::tiny()).unwrap();
    sys.define_dbd(DBD).unwrap();
    sys.define_psb(PSB).unwrap();
    sys.dynamic_backout = dynamic_backout;
    let p = sys.schedule("SPSB", RT).unwrap();
    let mut db = vec![0u8; p.mask_len(PcbRef::Db(0))];
    p.init_mask(PcbRef::Db(0), &mut db);
    let mut io = vec![0u8; p.mask_len(PcbRef::Io)];
    p.init_mask(PcbRef::Io, &mut io);
    (sys, Run { p, db, io })
}

impl Run {
    fn db(&mut self, sys: &mut System, func: &str, ssas: &[&str], data: &str) -> Status {
        let f = format!("{func:<4}");
        let ssas: Vec<&[u8]> = ssas.iter().map(|s| s.as_bytes()).collect();
        let mut area = vec![b' '; 16];
        area[..data.len()].copy_from_slice(data.as_bytes());
        self.p.call(sys, f.as_bytes(), PcbRef::Db(0), &mut self.db, &mut area, &ssas)
    }

    fn io(&mut self, sys: &mut System, func: &str, args: &mut [&mut [u8]]) -> Status {
        self.p.call_io(sys, format!("{func:<4}").as_bytes(), &mut self.io, args)
    }

    fn chkp(&mut self, sys: &mut System) {
        let mut id = b"CHKPT001".to_vec();
        assert_eq!(self.io(sys, "CHKP", &mut [&mut id]), Status::OK);
    }
}

fn exists(r: &mut Run, sys: &mut System, k: &str) -> bool {
    r.db(sys, "GU", &[&format!("ROOT    (RK      = {k})")], "") == Status::OK
}

#[test]
fn rolb_in_batch_with_dynamic_backout_backs_out_and_returns() {
    let (mut sys, mut r) = start(true);
    assert_eq!(r.db(&mut sys, "ISRT", &["ROOT     "], "K001ONE "), Status::OK);
    r.chkp(&mut sys);
    assert_eq!(r.db(&mut sys, "ISRT", &["ROOT     "], "K002TWO "), Status::OK);
    assert_eq!(r.io(&mut sys, "ROLB", &mut []), Status::OK);
    assert!(exists(&mut r, &mut sys, "K001"), "committed before the ROLB");
    assert!(!exists(&mut r, &mut sys, "K002"), "backed out by the ROLB");
    // The program goes on: a new update is accepted.
    assert_eq!(r.db(&mut sys, "ISRT", &["ROOT     "], "K003THREE"), Status::OK);
}

#[test]
fn rolb_in_batch_with_an_io_area_gets_ad() {
    let (mut sys, mut r) = start(true);
    assert_eq!(r.db(&mut sys, "ISRT", &["ROOT     "], "K001ONE "), Status::OK);
    let mut area = vec![b' '; 40];
    assert_eq!(r.io(&mut sys, "ROLB", &mut [&mut area]), Status::AD);
}

#[test]
fn rollback_calls_in_batch_without_dynamic_backout_get_al() {
    let (mut sys, mut r) = start(false);
    assert_eq!(r.db(&mut sys, "ISRT", &["ROOT     "], "K001ONE "), Status::OK);
    assert_eq!(r.io(&mut sys, "ROLB", &mut []), Status::AL);
    let mut data = vec![0u8, 8, 0, 0, b'S', b'A', b'V', b'E'];
    let mut token = b"TOK1".to_vec();
    assert_eq!(r.io(&mut sys, "SETS", &mut [&mut data, &mut token]), Status::AL);
    assert_eq!(r.io(&mut sys, "ROLS", &mut [&mut data, &mut token]), Status::AL);
    // Nothing was backed out.
    assert!(exists(&mut r, &mut sys, "K001"));
    // With an I/O area ROLB still gets AD (the I/O area is refused first).
    let mut area = vec![b' '; 40];
    assert_eq!(r.io(&mut sys, "ROLB", &mut [&mut area]), Status::AD);
}

#[test]
fn deq_with_an_invalid_class_gets_gl() {
    let (mut sys, mut r) = start(true);
    for c in *b"BJ" {
        let mut a = vec![c, b' ', b' ', b' '];
        assert_eq!(r.io(&mut sys, "DEQ", &mut [&mut a]), Status::OK, "class {}", c as char);
    }
    for c in *b"KZ*" {
        let mut a = vec![c, b' ', b' ', b' '];
        assert_eq!(r.io(&mut sys, "DEQ", &mut [&mut a]), Status::GL, "class {}", c as char);
    }
}

/// At schedule the segment-name field holds the database type (Application Programming,
/// SC19-3646-04, "Specifying the DB PCB mask", Table 35 note 6, PDF p.248).
#[test]
fn the_mask_at_schedule_names_the_database_type() {
    let (_, r) = start(true);
    assert_eq!(&r.db[20..28], b"HIDAM   ");
    assert_eq!(&r.db[8..10], b"00");
}
