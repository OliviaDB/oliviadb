// SPDX-License-Identifier: Apache-2.0
//! Status codes that docs/dli-coverage.md lists as produced and no other test asserts.
//! Expected results from Messages and Codes, Volume 4, IMS 15.5, "DL/I status codes"
//! (printed pages): LB, LC, LD, LE (p.160-161), RA (p.165), BA (p.147); Application
//! Programming, IMS 15.5, "Dealing with unavailable data" (U3303 without INIT STATUS GROUPA).

use oliviadb_core::Options;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_dli::{PcbRef, Program, Runtime, Status, System};
use std::sync::Arc;

const DBD: &str = "         DBD   NAME=CDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=ROOT,PARENT=0,BYTES=8
         FIELD NAME=(RK,SEQ,U),BYTES=4,START=1
         SEGM  NAME=CHA,PARENT=ROOT,BYTES=8
         FIELD NAME=(AK,SEQ,U),BYTES=4,START=1
         SEGM  NAME=CHB,PARENT=ROOT,BYTES=8
         FIELD NAME=(BK,SEQ,U),BYTES=4,START=1
";
const PSB_L: &str = "         PCB   TYPE=DB,DBDNAME=CDB,PROCOPT=L,KEYLEN=12
         SENSEG NAME=ROOT,PARENT=0
         SENSEG NAME=CHA,PARENT=ROOT
         SENSEG NAME=CHB,PARENT=ROOT
         PSBGEN LANG=COBOL,PSBNAME=LPSB,CMPAT=YES
";
const PSB_A: &str = "         PCB   TYPE=DB,DBDNAME=CDB,PROCOPT=A,KEYLEN=12
         SENSEG NAME=ROOT,PARENT=0
         SENSEG NAME=CHA,PARENT=ROOT
         SENSEG NAME=CHB,PARENT=ROOT
         PSBGEN LANG=COBOL,PSBNAME=APSB,CMPAT=YES
";
const PSB_2: &str = "         PCB   TYPE=DB,DBDNAME=CDB,PROCOPT=A,KEYLEN=12
         SENSEG NAME=ROOT,PARENT=0
         SENSEG NAME=CHA,PARENT=ROOT
         SENSEG NAME=CHB,PARENT=ROOT
         PCB   TYPE=DB,DBDNAME=CDB,PROCOPT=A,KEYLEN=12
         SENSEG NAME=ROOT,PARENT=0
         SENSEG NAME=CHA,PARENT=ROOT
         SENSEG NAME=CHB,PARENT=ROOT
         PSBGEN LANG=COBOL,PSBNAME=TWOPSB,CMPAT=YES
";
const RT: Runtime = Runtime::ASCII_BE;

fn sys(dynamic_backout: bool) -> System {
    let vfs = SimVfs::new(3);
    let v: Arc<dyn Vfs> = vfs.clone();
    let mut sys = System::open(v, "cv", Options::tiny()).unwrap();
    sys.define_dbd(DBD).unwrap();
    sys.define_psb(PSB_L).unwrap();
    sys.define_psb(PSB_A).unwrap();
    sys.define_psb(PSB_2).unwrap();
    sys.dynamic_backout = dynamic_backout;
    sys
}

fn sched(sys: &mut System, psb: &str) -> (Program, Vec<u8>) {
    let p = sys.schedule(psb, RT).unwrap();
    let mut m = vec![0u8; p.mask_len(PcbRef::Db(0))];
    p.init_mask(PcbRef::Db(0), &mut m);
    (p, m)
}

fn isrt(sys: &mut System, p: &mut Program, m: &mut [u8], seg: &str, data: &str) -> Status {
    let mut a = format!("{data:<8}").into_bytes();
    let ssa = format!("{seg:<9}");
    p.call(sys, b"ISRT", PcbRef::Db(0), m, &mut a, &[ssa.as_bytes()])
}

#[test]
fn load_mode_statuses_lb_lc_ld_le() {
    let mut sys = sys(false);
    let (mut p, mut m) = sched(&mut sys, "LPSB");
    // LD: a dependent before any parent was loaded.
    assert_eq!(isrt(&mut sys, &mut p, &mut m, "CHA", "A001"), Status::LD);
    assert_eq!(isrt(&mut sys, &mut p, &mut m, "ROOT", "R002"), Status::OK);
    // LB: the same root again.
    assert_eq!(isrt(&mut sys, &mut p, &mut m, "ROOT", "R002"), Status::LB);
    // LC: a root key below the last one loaded.
    assert_eq!(isrt(&mut sys, &mut p, &mut m, "ROOT", "R001"), Status::LC);
    // LE: CHB, then CHA under the same parent (the DBD defines CHA first).
    assert_eq!(isrt(&mut sys, &mut p, &mut m, "CHB", "B001"), Status::OK);
    assert_eq!(isrt(&mut sys, &mut p, &mut m, "CHA", "A001"), Status::LE);
    // Under the next root CHA comes first again.
    assert_eq!(isrt(&mut sys, &mut p, &mut m, "ROOT", "R003"), Status::OK);
    assert_eq!(isrt(&mut sys, &mut p, &mut m, "CHA", "A001"), Status::OK);
    assert_eq!(isrt(&mut sys, &mut p, &mut m, "CHB", "B001"), Status::OK);
}

#[test]
fn rols_with_an_unknown_token_gets_ra() {
    let mut sys = sys(true);
    let (mut p, _) = sched(&mut sys, "APSB");
    let mut io = vec![0u8; p.mask_len(PcbRef::Io)];
    let mut data = vec![0u8, 8, 0, 0, b'S', b'A', b'V', b'E'];
    let mut token = b"TOK1".to_vec();
    assert_eq!(p.call_io(&mut sys, b"SETS", &mut io, &mut [&mut data, &mut token]), Status::OK);
    let mut other = b"TOK9".to_vec();
    assert_eq!(p.call_io(&mut sys, b"ROLS", &mut io, &mut [&mut data, &mut other]), Status::RA);
}

#[test]
fn unavailable_data_gets_ba_after_init_status_groupa_and_u3303_without() {
    let mut sys = sys(false);
    sys.unavailable.insert("CDB".into());
    let (mut p, mut m) = sched(&mut sys, "APSB");
    let mut io = vec![0u8; p.mask_len(PcbRef::Io)];
    let mut init = b"\x00\x11\x00\x00STATUS GROUPA".to_vec();
    assert_eq!(p.call_io(&mut sys, b"INIT", &mut io, &mut [&mut init]), Status::OK);
    let mut a = [0u8; 8];
    assert_eq!(p.call(&mut sys, b"GU  ", PcbRef::Db(0), &mut m, &mut a, &[]), Status::BA);
    assert_eq!(p.abend_code(), None);
    let (mut q, mut m2) = sched(&mut sys, "APSB");
    assert_eq!(q.call(&mut sys, b"GU  ", PcbRef::Db(0), &mut m2, &mut a, &[]), Status::BA);
    assert_eq!(q.abend_code(), Some("U3303"));
}

/// INIT VERSION gets BF: OliviaDB has no database versioning (Messages and Codes, Volume 4,
/// IMS 15.5, "BF", p.147-148); an INIT I/O area with no function the manual lists gets AJ
/// (Application Programming APIs, IMS 15.5, "INIT call", Usage, p.42); RSA12 is accepted.
#[test]
fn init_version_gets_bf_and_an_unknown_function_aj() {
    let mut sys = sys(false);
    let (mut p, _) = sched(&mut sys, "APSB");
    let mut io = vec![0u8; p.mask_len(PcbRef::Io)];
    let mut v = b"\x00\x13\x00\x00VERSION(CDB=2)".to_vec();
    assert_eq!(p.call_io(&mut sys, b"INIT", &mut io, &mut [&mut v]), Status(*b"BF"));
    let mut x = b"\x00\x0b\x00\x00NOTHING".to_vec();
    assert_eq!(p.call_io(&mut sys, b"INIT", &mut io, &mut [&mut x]), Status::AJ);
    let mut r = b"\x00\x09\x00\x00RSA12".to_vec();
    assert_eq!(p.call_io(&mut sys, b"INIT", &mut io, &mut [&mut r]), Status::OK);
}

/// DEQ without an I/O area gets AB ("AB only applies to full-function DEQ calls": Messages
/// and Codes, Volume 4, IMS 15.5, "AB", p.137).
#[test]
fn deq_without_an_io_area_gets_ab() {
    let mut sys = sys(false);
    let (mut p, _) = sched(&mut sys, "APSB");
    let mut io = vec![0u8; p.mask_len(PcbRef::Io)];
    assert_eq!(p.call_io(&mut sys, b"DEQ ", &mut io, &mut []), Status::AB);
    let mut a = b"B   ".to_vec();
    assert_eq!(p.call_io(&mut sys, b"DEQ ", &mut io, &mut [&mut a]), Status::OK);
}

/// SYNC in a batch program gets XD ("IMS also returns XD when a batch program issues a SYNC
/// call": same manual, "XD", p.173); in a BMP it commits (Application Programming APIs,
/// IMS 15.5, "SYNC call", p.72).
#[test]
fn sync_gets_xd_in_batch_and_commits_in_a_bmp() {
    let mut sys = sys(false);
    let (mut p, mut m) = sched(&mut sys, "APSB");
    let mut io = vec![0u8; p.mask_len(PcbRef::Io)];
    assert_eq!(isrt(&mut sys, &mut p, &mut m, "ROOT", "R001"), Status::OK);
    assert_eq!(p.call_io(&mut sys, b"SYNC", &mut io, &mut []), Status(*b"XD"));
    sys.online = true;
    let (mut b, _) = sched(&mut sys, "APSB");
    b.set_bmp(true);
    assert_eq!(b.call_io(&mut sys, b"SYNC", &mut io, &mut []), Status::OK);
}

/// XRST with a checkpoint ID no checkpoint has ends the program U0102 (Application
/// Programming APIs, IMS 15.5, "XRST call", p.74: "if the record is not found, the BMP
/// program terminates with abend U0102").
#[test]
fn xrst_with_an_unknown_checkpoint_ends_u0102() {
    let mut sys = sys(false);
    let (mut p, _) = sched(&mut sys, "APSB");
    let mut io = vec![0u8; p.mask_len(PcbRef::Io)];
    let mut len = vec![0u8, 0, 0, 8];
    let mut id = b"NOSUCHID".to_vec();
    let mut alen = vec![0u8, 0, 0, 4];
    let mut area = b"AREA".to_vec();
    p.call_io(&mut sys, b"XRST", &mut io, &mut [&mut len, &mut id, &mut alen, &mut area]);
    assert_eq!(p.abend_code(), Some("U0102"));
    assert_eq!(&area, b"AREA");
}

/// GD: an ISRT that takes its parent from the position of a PCB whose segment another DB PCB
/// on the same database has deleted ("The segment has been deleted by a DLET call using a
/// different DB PCB": Messages and Codes, Volume 4, IMS 15.5, "GD", p.158). Through the
/// same PCB the DLET does not give GD.
#[test]
fn isrt_on_a_position_another_pcb_deleted_gets_gd() {
    let mut sys = sys(false);
    let p = sys.schedule("TWOPSB", RT).unwrap();
    let mut p = p;
    let mut m1 = vec![0u8; p.mask_len(PcbRef::Db(0))];
    let mut m2 = vec![0u8; p.mask_len(PcbRef::Db(1))];
    let call = |p: &mut Program, sys: &mut System, pcb: usize, m: &mut [u8], f: &[u8; 4], data: &str, ssa: &str| {
        let mut a = format!("{data:<8}").into_bytes();
        let s = format!("{ssa:<9}");
        let ssas: Vec<&[u8]> = if ssa.is_empty() { vec![] } else { vec![s.as_bytes()] };
        p.call(sys, f, PcbRef::Db(pcb), m, &mut a, &ssas)
    };
    for r in ["R001", "R002"] {
        assert_eq!(call(&mut p, &mut sys, 0, &mut m1, b"ISRT", r, "ROOT"), Status::OK);
    }
    // PCB 1 is positioned on R001; PCB 2 deletes R001.
    assert_eq!(call(&mut p, &mut sys, 0, &mut m1, b"GU  ", "", "ROOT    (RK      = R001)"), Status::OK);
    assert_eq!(call(&mut p, &mut sys, 1, &mut m2, b"GHU ", "", "ROOT    (RK      = R001)"), Status::OK);
    assert_eq!(call(&mut p, &mut sys, 1, &mut m2, b"DLET", "R001", ""), Status::OK);
    // An ISRT of a CHA through PCB 1, its parent taken from the position: GD.
    assert_eq!(call(&mut p, &mut sys, 0, &mut m1, b"ISRT", "A001", "CHA"), Status(*b"GD"));
    assert_eq!(&m1[10..12], b"GD");
    // Positioned on R002 it inserts.
    assert_eq!(call(&mut p, &mut sys, 0, &mut m1, b"GU  ", "", "ROOT    (RK      = R002)"), Status::OK);
    assert_eq!(call(&mut p, &mut sys, 0, &mut m1, b"ISRT", "A001", "CHA"), Status::OK);
    // PCB 2 deleted R001 itself: its own position does not give GD.
    assert_ne!(call(&mut p, &mut sys, 1, &mut m2, b"ISRT", "A002", "CHA"), Status(*b"GD"));
}

/// GSAM variable- and undefined-length records (Application Programming, IMS 15.5, "GSAM
/// record formats", p.287): a V record starts with its 2-byte length; a U record's length
/// travels in the PCB's undefined-length records area, the fullword after the 8-byte key
/// feedback area (Table 45, notes 7 and 10, p.284-285). A V record longer than RECORD=
/// allows gets AF on a get call ("GSAM status codes", p.288).
fn gsam_sys(recfm: &str) -> System {
    let mut sys = sys(false);
    sys.define_dbd(&format!("         DBD   NAME=GV,ACCESS=(GSAM,BSAM)\n         DATASET DD1=GIN,DD2=GOUT,RECFM={recfm},RECORD=40\n")).unwrap();
    sys.define_psb("         PCB   TYPE=GSAM,DBDNAME=GV,PROCOPT=LS\n         PSBGEN LANG=COBOL,PSBNAME=GVL,CMPAT=YES\n").unwrap();
    sys.define_psb("         PCB   TYPE=GSAM,DBDNAME=GV,PROCOPT=GS\n         PSBGEN LANG=COBOL,PSBNAME=GVR,CMPAT=YES\n").unwrap();
    sys.set_dd("GIN", Some("V.DATA"));
    sys.set_dd("GOUT", Some("V.DATA"));
    sys
}

fn gsam(sys: &mut System, p: &mut Program, m: &mut [u8], f: &[u8; 4], io: &mut [u8]) -> Status {
    p.call(sys, f, PcbRef::Db(0), m, io, &[])
}

#[test]
fn gsam_variable_length_records() {
    let mut sys = gsam_sys("VB");
    let (mut p, mut m) = sched(&mut sys, "GVL");
    let mut a = b"\x00\x07HELLO".to_vec();
    assert_eq!(gsam(&mut sys, &mut p, &mut m, b"ISRT", &mut a), Status::OK);
    let mut b = b"\x00\x0cLONGER....".to_vec();
    assert_eq!(gsam(&mut sys, &mut p, &mut m, b"ISRT", &mut b), Status::OK);
    // A length field below 3 or above RECORD=: AO, nothing written.
    let mut bad = b"\x00\x01X".to_vec();
    assert_eq!(gsam(&mut sys, &mut p, &mut m, b"ISRT", &mut bad), Status::AO);
    p.terminate(&mut sys).unwrap();
    // The data set holds the data without the length field.
    assert_eq!(sys.dataset("V.DATA").unwrap(), vec![b"HELLO".to_vec(), b"LONGER....".to_vec()]);
    let (mut r, mut m) = sched(&mut sys, "GVR");
    let mut io = [0u8; 40];
    assert_eq!(gsam(&mut sys, &mut r, &mut m, b"GN  ", &mut io), Status::OK);
    assert_eq!(&io[..7], b"\x00\x07HELLO");
    assert_eq!(gsam(&mut sys, &mut r, &mut m, b"GN  ", &mut io), Status::OK);
    assert_eq!(&io[..12], b"\x00\x0cLONGER....");
    // A record longer than RECORD= allows: AF.
    sys.put_dataset("V.DATA", &[vec![b'Z'; 39]]).unwrap();
    let (mut r, mut m) = sched(&mut sys, "GVR");
    assert_eq!(gsam(&mut sys, &mut r, &mut m, b"GN  ", &mut io), Status::AF);
    assert_eq!(&m[10..12], b"AF");
}

#[test]
fn gsam_undefined_length_records() {
    let mut sys = gsam_sys("U");
    let (mut p, mut m) = sched(&mut sys, "GVL");
    let ulen = 36 + 8;
    m[ulen..ulen + 4].copy_from_slice(&14i32.to_be_bytes());
    let mut a = b"FOURTEEN BYTES".to_vec();
    assert_eq!(gsam(&mut sys, &mut p, &mut m, b"ISRT", &mut a), Status::OK);
    // Eleven bytes or fewer: AO (records are "greater than 11 bytes").
    m[ulen..ulen + 4].copy_from_slice(&11i32.to_be_bytes());
    assert_eq!(gsam(&mut sys, &mut p, &mut m, b"ISRT", &mut a), Status::AO);
    p.terminate(&mut sys).unwrap();
    assert_eq!(sys.dataset("V.DATA").unwrap(), vec![b"FOURTEEN BYTES".to_vec()]);
    let (mut r, mut m) = sched(&mut sys, "GVR");
    let mut io = [0u8; 40];
    assert_eq!(gsam(&mut sys, &mut r, &mut m, b"GN  ", &mut io), Status::OK);
    assert_eq!(&io[..14], b"FOURTEEN BYTES");
    assert_eq!(i32::from_be_bytes(m[ulen..ulen + 4].try_into().unwrap()), 14, "the length in the undefined-length records area");
}

/// A V or U data set's records keep their own lengths; given or taken as fixed-length records
/// (each padded or cut to one length) they would lose them, so OliviaDB refuses both: an
/// input data set given fixed-length to such a PCB, and such a PCB's output taken as
/// fixed-length records ("GSAM record formats", p.287: a V record's length is its first two
/// bytes, a U record's travels in the PCB).
#[test]
fn gsam_variable_records_are_not_taken_as_fixed() {
    for recfm in ["VB", "U"] {
        let mut sys = gsam_sys(recfm);
        sys.put_dataset_fixed("V.DATA", &[b"ABCDE".to_vec()], 20).unwrap();
        let e = sys.schedule("GVR", Runtime::ASCII_BE).err().expect("refused");
        assert!(e.to_string().contains("oliviadb_dataset_write_v"), "{e}");
        // Given with its own lengths, it is read as such.
        sys.put_dataset("V.DATA", &[b"ABCDEFGHIJKLMN".to_vec()]).unwrap();
        assert!(sys.schedule("GVR", Runtime::ASCII_BE).is_ok());
        // Written by the PCB: taken as fixed-length records only when every length matches.
        let (mut p, mut m) = sched(&mut sys, "GVL");
        let mut a = if recfm == "U" {
            m[44..48].copy_from_slice(&14i32.to_be_bytes());
            b"FOURTEEN BYTES".to_vec()
        } else {
            b"\x00\x07HELLO".to_vec()
        };
        assert_eq!(gsam(&mut sys, &mut p, &mut m, b"ISRT", &mut a), Status::OK);
        p.terminate(&mut sys).unwrap();
        let n = if recfm == "U" { 14 } else { 5 };
        assert!(sys.dataset_fixed("V.DATA", 20).unwrap_err().to_string().contains("oliviadb_dataset_read_v"));
        assert_eq!(sys.dataset_fixed("V.DATA", n).unwrap().len(), 1);
    }
}

/// A database call without an I/O area gets AB and leaves the position (Messages and Codes,
/// Volume 4, IMS 15.5, "DL/I status codes", AB, p.137: "An I/O area is required as one of the
/// parameters on this call, and the call did not specify one. After this status code is
/// returned, your position in the database is unchanged"; Tables 17 and 18 of the chapter list
/// AB for GU/GHU, GN/GHN, GNP/GHNP, DLET, REPL and ISRT).
#[test]
fn a_database_call_without_an_io_area_gets_ab() {
    let mut sys = sys(false);
    let (mut p, mut m) = sched(&mut sys, "APSB");
    assert_eq!(isrt(&mut sys, &mut p, &mut m, "ROOT", "R001"), Status::OK);
    assert_eq!(isrt(&mut sys, &mut p, &mut m, "ROOT", "R002"), Status::OK);
    let mut a = [0u8; 8];
    assert_eq!(p.call(&mut sys, b"GU  ", PcbRef::Db(0), &mut m, &mut a, &[b"ROOT     "]), Status::OK);
    for func in [b"GU  ", b"GHU ", b"GN  ", b"GHN ", b"GNP ", b"GHNP", b"ISRT", b"REPL", b"DLET"] {
        let st = p.call(&mut sys, func, PcbRef::Db(0), &mut m, &mut [], &[]);
        assert_eq!(st, Status::AB, "{}", String::from_utf8_lossy(func));
    }
    assert_eq!(p.call(&mut sys, b"GN  ", PcbRef::Db(0), &mut m, &mut a, &[]), Status::OK);
    assert_eq!(&a[..4], b"R002");
}

/// ROLB, SETS and ROLS in a BMP, whatever the step's BKO: AL is for a batch program without
/// dynamic backout (Messages and Codes, Volume 4, IMS 15.5, "AL", p.141-142: "Issue a ROLB,
/// ROLS, or SETS call from a batch program under one of the following conditions"); ROLB is a
/// BMP call (Application Programming APIs, IMS 15.5, "ROLB call"), and IMS backs out the
/// changes of a BMP itself (Application Programming, IMS 15.5, "Backing out database changes":
/// "Changes made by a BMP or CICS online program are automatically backed out").
#[test]
fn a_bmp_backs_out_with_rolb_sets_and_rols() {
    let mut sys = sys(false);
    let (mut p, mut m) = sched(&mut sys, "APSB");
    p.set_bmp(true);
    let mut io = vec![0u8; p.mask_len(PcbRef::Io)];
    assert_eq!(isrt(&mut sys, &mut p, &mut m, "ROOT", "R001"), Status::OK);
    assert_eq!(p.call_io(&mut sys, b"ROLB", &mut io, &mut []), Status::OK);
    let mut a = [0u8; 8];
    assert_eq!(p.call(&mut sys, b"GU  ", PcbRef::Db(0), &mut m, &mut a, &[b"ROOT     "]), Status::GE);
    let mut data = vec![0u8, 8, 0, 0, b'S', b'A', b'V', b'E'];
    let mut token = b"TOK1".to_vec();
    assert_eq!(p.call_io(&mut sys, b"SETS", &mut io, &mut [&mut data, &mut token]), Status::OK);
    assert_eq!(isrt(&mut sys, &mut p, &mut m, "ROOT", "R002"), Status::OK);
    assert_eq!(p.call_io(&mut sys, b"ROLS", &mut io, &mut [&mut data, &mut token]), Status::OK);
    assert_eq!(p.call(&mut sys, b"GU  ", PcbRef::Db(0), &mut m, &mut a, &[b"ROOT     "]), Status::GE);
}
