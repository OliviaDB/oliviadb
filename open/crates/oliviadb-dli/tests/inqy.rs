// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! INQY and DBQUERY. Expected results from the IMS 15.5 manuals (printed page numbers):
//! * Application Programming APIs, "INQY call", p.47-59: subfunctions, the PCBs each takes
//!   (Table 22, p.59), DBQUERY's statuses (p.49), the ENVIRON and ENVIRON2 output (Tables 18
//!   and 19, p.50-53), FIND (p.55), PROGRAM (p.59), AG with partial data (p.48-49);
//!   p.129-143: the null subfunction (p.130), LERUNOPT's environments and AIBRSA2 (p.143).
//! * Same manual, "INIT call", p.41-44: INIT DBQUERY, the database organization in the
//!   segment-name field and "Automatic INIT DBQUERY" at schedule (p.43).
//! * Messages and Codes, Volume 4, chapter 19: 0104/0218 (p.315), 0104/0210 (p.315),
//!   0104/0610 (p.320), 0100/000C (Table 98, p.304; p.311), 0900 (p.309); chapter 9: AD
//!   (p.137-138), AG (p.139), AQ (p.143).

use oliviadb_core::Options;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_dli::inqy::Environment;
use oliviadb_dli::{PcbRef, Program, Runtime, Status, System};
use std::sync::Arc;

const DBD_A: &str = "         DBD   NAME=DBA,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=ROOT,PARENT=0,BYTES=8
         FIELD NAME=(RK,SEQ,U),BYTES=4,START=1
";
const DBD_B: &str = "         DBD   NAME=DBB,ACCESS=(HDAM,VSAM),RMNAME=(OLVHASH1,1,10)
         SEGM  NAME=ROOT,PARENT=0,BYTES=8
         FIELD NAME=(RK,SEQ,U),BYTES=4,START=1
";

const PSB: &str = "         PCB   TYPE=TP,NAME=OUTQ,PCBNAME=ALTPCB
         PCB   TYPE=DB,DBDNAME=DBA,PROCOPT=A,KEYLEN=4,PCBNAME=PCBA
         SENSEG NAME=ROOT,PARENT=0
         PCB   TYPE=DB,DBDNAME=DBB,PROCOPT=A,KEYLEN=4,PCBNAME=PCBB
         SENSEG NAME=ROOT,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=IPSB,CMPAT=YES
";
const PSB_TP: &str = "         PCB   TYPE=TP,NAME=OUTQ,PCBNAME=ALTPCB
         PSBGEN LANG=COBOL,PSBNAME=TPSB,CMPAT=YES
";

const RT: Runtime = Runtime::ASCII_BE;

fn sys() -> System {
    let vfs = SimVfs::new(3);
    let v: Arc<dyn Vfs> = vfs.clone();
    let mut sys = System::open(v, "iq", Options::tiny()).unwrap();
    sys.define_dbd(DBD_A).unwrap();
    sys.define_dbd(DBD_B).unwrap();
    sys.define_psb(PSB).unwrap();
    sys.define_psb(PSB_TP).unwrap();
    sys
}

fn sub(s: &str) -> [u8; 8] {
    format!("{s:<8}").as_bytes().try_into().unwrap()
}

fn masks(p: &Program) -> Vec<Vec<u8>> {
    let mut v = vec![];
    let mut io = vec![0u8; p.mask_len(PcbRef::Io)];
    p.init_mask(PcbRef::Io, &mut io);
    v.push(io);
    for i in 0..p.pcb_count() {
        let mut m = vec![0u8; p.mask_len(PcbRef::Db(i))];
        p.init_mask(PcbRef::Db(i), &mut m);
        v.push(m);
    }
    v
}

fn apply(p: &mut Program, m: &mut [Vec<u8>]) {
    for u in p.take_mask_updates() {
        p.write_status(u.pcb, &mut m[u.pcb], u.status, u.segname);
    }
}

#[test]
fn inqy_through_the_pcb_interface_gets_ad() {
    let mut sys = sys();
    let mut p = sys.schedule("IPSB", RT).unwrap();
    let mut io = vec![0u8; 48];
    let mut area = b"ENVIRON ".to_vec();
    assert_eq!(p.call_io(&mut sys, b"INQY", &mut io, &mut [&mut area]), Status::AD);
    assert_eq!(&io[10..12], b"AD");
}

#[test]
fn an_unknown_subfunction_is_refused_before_the_call() {
    let mut sys = sys();
    let mut p = sys.schedule("IPSB", RT).unwrap();
    let mut a = [0u8; 64];
    let r = p.inquire(&mut sys, &sub("WHATEVER"), 0, Some(&mut a));
    assert_eq!((r.retrn, r.reasn), (0x104, Some(0x218)));
    assert_eq!(r.status_pcb, None);
}

#[test]
fn find_returns_the_pcb_and_changes_no_pcb() {
    let mut sys = sys();
    let mut p = sys.schedule("IPSB", RT).unwrap();
    for (pcb, what) in [(0, "I/O PCB"), (1, "alternate PCB"), (3, "DB PCB")] {
        let r = p.inquire(&mut sys, &sub("FIND"), pcb, None);
        assert_eq!((r.status, r.retrn, r.reasn), (Status::OK, 0, Some(0)), "{what}");
        assert_eq!(r.rsa1, Some(pcb), "{what}");
        assert_eq!(r.status_pcb, None, "{what}: the requested PCB remains unmodified");
    }
}

#[test]
fn dbquery_sets_na_in_db_pcbs_and_bj_or_bk_in_the_io_pcb() {
    let mut sys = sys();
    // All available: blank everywhere.
    let mut p = sys.schedule("IPSB", RT).unwrap();
    let mut m = masks(&p);
    m[1][10..12].copy_from_slice(b"##");
    let r = p.inquire(&mut sys, &sub("DBQUERY"), 0, None);
    assert_eq!((r.status, r.status_pcb, r.retrn), (Status::OK, Some(0), 0));
    apply(&mut p, &mut m);
    assert_eq!(&m[2][10..12], b"  ");
    assert_eq!(&m[3][10..12], b"  ");
    // One unavailable: NA in its PCB, BK in the I/O PCB, X'900' with the reason unchanged.
    sys.unavailable.insert("DBB".into());
    let r = p.inquire(&mut sys, &sub("DBQUERY"), 0, None);
    assert_eq!((r.status, r.retrn, r.reasn), (Status::BK, 0x900, None));
    apply(&mut p, &mut m);
    assert_eq!(&m[2][10..12], b"  ");
    assert_eq!(&m[3][10..12], b"NA");
    // The alternate PCB is not a DB PCB: DBQUERY leaves it.
    assert_eq!(&m[1][10..12], b"##");
    // All unavailable: BJ.
    sys.unavailable.insert("DBA".into());
    let r = p.inquire(&mut sys, &sub("DBQUERY"), 0, None);
    assert_eq!(r.status, Status::BJ);
    // No DB PCBs at all: BJ.
    let mut t = sys.schedule("TPSB", RT).unwrap();
    assert_eq!(t.inquire(&mut sys, &sub("DBQUERY"), 0, None).status, Status::BJ);
}

#[test]
fn subfunctions_other_than_find_take_only_the_io_pcb() {
    let mut sys = sys();
    let mut p = sys.schedule("IPSB", RT).unwrap();
    let mut a = [0u8; 200];
    for s in ["DBQUERY", "ENVIRON", "ENVIRON2", "LERUNOPT", "PROGRAM", "MSGINFO"] {
        let r = p.inquire(&mut sys, &sub(s), 2, Some(&mut a));
        assert_eq!((r.status, r.status_pcb, r.retrn), (Status::AD, Some(2), 0x900), "{s} on a DB PCB");
    }
    // The null subfunction also takes an alternate PCB (p.130), not a DB PCB.
    assert_eq!(p.inquire(&mut sys, &sub(""), 2, None).status, Status::AD);
}

#[test]
fn an_io_area_is_required_for_environ_environ2_and_program() {
    let mut sys = sys();
    let mut p = sys.schedule("IPSB", RT).unwrap();
    for s in ["ENVIRON", "ENVIRON2", "PROGRAM"] {
        let r = p.inquire(&mut sys, &sub(s), 0, None);
        assert_eq!((r.retrn, r.reasn), (0x104, Some(0x610)), "{s} without an I/O area");
        let r = p.inquire(&mut sys, &sub(s), 0, Some(&mut []));
        assert_eq!((r.retrn, r.reasn), (0x104, Some(0x210)), "{s} with AIBOALEN 0");
    }
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).to_string()
}

#[test]
fn environ_reports_a_batch_program() {
    let mut sys = sys();
    sys.environment = Environment { ims_id: "IMSA".into(), release: 0x1550, region_id: 7, ..Default::default() };
    let mut p = sys.schedule("IPSB", RT).unwrap();
    p.set_program_name(&mut sys, "PROGX").unwrap();
    let mut io = vec![0u8; 48];
    let mut init = b"\x00\x11\x00\x00STATUS GROUPA".to_vec();
    assert_eq!(p.call_io(&mut sys, b"INIT", &mut io, &mut [&mut init]), Status::OK);
    let mut a = [0xEEu8; 512];
    let r = p.inquire(&mut sys, &sub("ENVIRON"), 0, Some(&mut a));
    assert_eq!((r.status, r.retrn, r.reasn, r.returned), (Status::OK, 0, Some(0), 108));
    assert_eq!(text(&a[0..8]), "IMSA    ");
    assert_eq!(&a[8..12], &[0, 0, 0x15, 0x50]);
    assert_eq!(text(&a[12..20]), "BATCH   ");
    assert_eq!(text(&a[20..28]), "BATCH   ");
    assert_eq!(&a[28..32], &[0, 0, 0, 7]);
    assert_eq!(text(&a[32..40]), "PROGX   ");
    assert_eq!(text(&a[40..48]), "IPSB    ");
    assert_eq!(text(&a[48..56]), "        ", "no transaction");
    assert_eq!(text(&a[72..76]), "A   ", "INIT STATUS GROUPA");
    assert_eq!(&a[76..84], &[0; 8], "no recovery token, no APARM");
    assert_eq!(text(&a[84..88]), "    ", "no shared queues");
    assert_eq!(text(&a[97..100]), "   ", "RRS");
    assert_eq!(text(&a[100..108]), "        ", "no IMS catalog");
    assert_eq!(a[108], 0xEE, "nothing past the output");
}

#[test]
fn environ_reports_an_online_program_and_a_bmp() {
    let mut sys = sys();
    sys.online = true;
    let mut p = sys.schedule("IPSB", RT).unwrap();
    let mut a = [0u8; 160];
    p.inquire(&mut sys, &sub("ENVIRON"), 0, Some(&mut a));
    assert_eq!(text(&a[12..20]), "DB      ");
    assert_eq!(text(&a[20..28]), "DRA     ");
    assert_eq!(text(&a[32..40]), "IPSB    ", "the program name is the PSB name until set");
    p.set_bmp(true);
    p.inquire(&mut sys, &sub("ENVIRON"), 0, Some(&mut a));
    assert_eq!(text(&a[20..28]), "BMP     ");
    // Note 1: a non-message-driven BMP's user ID is its PSB name.
    assert_eq!(text(&a[56..64]), "IPSB    ");
    assert_eq!(text(&a[96..97]), "P");
}

#[test]
fn environ2_adds_its_fields_and_a_short_area_gets_ag() {
    let mut sys = sys();
    sys.environment.release = 0x1550;
    let mut p = sys.schedule("IPSB", RT).unwrap();
    let mut a = [0u8; 512];
    let r = p.inquire(&mut sys, &sub("ENVIRON2"), 0, Some(&mut a));
    assert_eq!(r.returned, 160);
    assert_eq!(&a[112..116], &[0, 0, 0x15, 0x50]);
    assert_eq!(text(&a[156..160]), "    ", "managed ACBs disabled");
    // An I/O area of 50 bytes: 50 bytes of the output, AG, X'100'/X'00C'; AIBOALEN gets the
    // length returned and AIBOAUSE the length needed.
    let mut short = [0u8; 50];
    let r = p.inquire(&mut sys, &sub("ENVIRON2"), 0, Some(&mut short));
    assert_eq!((r.status, r.status_pcb, r.retrn, r.reasn), (Status::AG, Some(0), 0x100, Some(0x00C)));
    assert_eq!((r.returned, r.needed), (50, 160));
    assert_eq!(&short[..], &a[..50]);
}

#[test]
fn program_returns_the_program_name() {
    let mut sys = sys();
    let mut p = sys.schedule("IPSB", RT).unwrap();
    let mut a = [b'#'; 12];
    let r = p.inquire(&mut sys, &sub("PROGRAM"), 0, Some(&mut a));
    assert_eq!((r.status, r.returned), (Status::OK, 8));
    assert_eq!(&a, b"IPSB    ####");
}

#[test]
fn lerunopt_online_finds_no_overrides_and_batch_gets_ad() {
    let mut sys = sys();
    let mut p = sys.schedule("IPSB", RT).unwrap();
    let r = p.inquire(&mut sys, &sub("LERUNOPT"), 0, None);
    assert_eq!((r.status, r.retrn), (Status::AD, 0x900));
    sys.online = true;
    let r = p.inquire(&mut sys, &sub("LERUNOPT"), 0, None);
    assert_eq!((r.status, r.retrn, r.rsa2), (Status::OK, 0, Some(0)));
}

#[test]
fn null_and_msginfo_get_aq() {
    let mut sys = sys();
    let mut p = sys.schedule("IPSB", RT).unwrap();
    let mut a = [0u8; 64];
    let r = p.inquire(&mut sys, &sub("MSGINFO"), 0, Some(&mut a));
    assert_eq!((r.status, r.retrn), (Status::AQ, 0x900));
    assert!(r.error.is_some_and(|e| e.contains("transaction manager")));
    let r = p.inquire(&mut sys, &sub(""), 1, None);
    assert_eq!((r.status, r.status_pcb), (Status::AQ, Some(1)));
}

#[test]
fn init_dbquery_sets_each_db_pcb_and_names_the_organization() {
    let mut sys = sys();
    let mut p = sys.schedule("IPSB", RT).unwrap();
    let mut m = masks(&p);
    m[2][20..28].copy_from_slice(b"XXXXXXXX");
    sys.unavailable.insert("DBA".into());
    let mut a = b"\x00\x0b\x00\x00DBQUERY".to_vec();
    let (io, rest) = m.split_first_mut().unwrap();
    assert_eq!(p.call_io(&mut sys, b"INIT", io, &mut [&mut a]), Status::OK);
    let _ = rest;
    apply(&mut p, &mut m);
    assert_eq!(&m[2][10..12], b"NA");
    assert_eq!(&m[2][20..28], b"HIDAM   ");
    assert_eq!(&m[3][10..12], b"  ");
    assert_eq!(&m[3][20..28], b"HDAM    ");
}

#[test]
fn a_pcb_whose_database_is_unavailable_at_schedule_starts_with_na() {
    let mut sys = sys();
    sys.unavailable.insert("DBB".into());
    let p = sys.schedule("IPSB", RT).unwrap();
    let m = masks(&p);
    assert_eq!(&m[2][10..12], b"  ");
    assert_eq!(&m[3][10..12], b"NA");
}
