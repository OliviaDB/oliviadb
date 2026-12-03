// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! STAT and SNAP. Expected results from the IMS 15.5 manuals (printed pages):
//! * Application Programming APIs, "STAT call", p.69-71: the stat functions, AC for an
//!   undefined one, ` E1 ` only with DBESF, DBESO and DBESU, a full-function DB PCB; "SNAP
//!   call", p.66-69: the parameters by LL (Table 26), the defaults LOG, NOTGIVEN, YYYN, the
//!   statuses AB, AD and blank.
//! * Application Programming, "Retrieving database statistics: the STAT call", p.139-150:
//!   the I/O area minimums, the unformatted word lists (DBASU, DBESU, VBASU, VBESU), the
//!   iterative VSAM and enhanced calls whose last call returns totals with GA.
//!
//! The values in the records are OliviaDB's counters (program/stat.rs has the mapping).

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

fn start() -> (System, Program, Vec<u8>) {
    let vfs = SimVfs::new(3);
    let v: Arc<dyn Vfs> = vfs.clone();
    let mut sys = System::open(v, "st", Options::tiny()).unwrap();
    sys.define_dbd(DBD).unwrap();
    sys.define_psb(PSB).unwrap();
    let p = sys.schedule("SPSB", RT).unwrap();
    let mut m = vec![0u8; p.mask_len(PcbRef::Db(0))];
    p.init_mask(PcbRef::Db(0), &mut m);
    (sys, p, m)
}

fn stat(sys: &mut System, p: &mut Program, m: &mut [u8], f: &str, io: &mut [u8]) -> Status {
    let f = format!("{f:<9}");
    p.call(sys, b"STAT", PcbRef::Db(0), m, io, &[f.as_bytes()])
}

fn word(b: &[u8], n: usize) -> i32 {
    i32::from_be_bytes(b[(n - 1) * 4..n * 4].try_into().unwrap())
}

fn isrt(sys: &mut System, p: &mut Program, m: &mut [u8], k: &str) {
    let mut a = format!("{k}DATA").into_bytes();
    assert_eq!(p.call(sys, b"ISRT", PcbRef::Db(0), m, &mut a, &[b"ROOT     "]), Status::OK);
}

#[test]
fn dbasu_gives_the_counts_in_word_order() {
    let (mut sys, mut p, mut m) = start();
    for k in ["K001", "K002", "K003"] {
        isrt(&mut sys, &mut p, &mut m, k);
    }
    let mut a = [0u8; 8];
    assert_eq!(p.call(&mut sys, b"GHU ", PcbRef::Db(0), &mut m, &mut a, &[b"ROOT     "]), Status::OK);
    assert_eq!(p.call(&mut sys, b"REPL", PcbRef::Db(0), &mut m, &mut a, &[]), Status::OK);
    let mut io = [0xEEu8; 80];
    assert_eq!(stat(&mut sys, &mut p, &mut m, "DBASU", &mut io), Status::OK);
    assert_eq!(&m[10..12], b"  ");
    // Word 1: the count of the words that follow (eighteen fullwords in all, p.140).
    assert_eq!(word(&io, 1), 17);
    // Word 5: BUFF ALTS, OliviaDB's successful ISRT, REPL and DLET calls.
    assert_eq!(word(&io, 5), 4);
    // BLOCK REQ = FOUND IN POOL + READS ISSUED.
    assert_eq!(word(&io, 2), word(&io, 3) + word(&io, 4));
    assert_eq!(io[72], 0xEE, "72 bytes");
    assert_eq!(p.io_used(), 72);
}

#[test]
fn an_undefined_function_gets_ac() {
    let (mut sys, mut p, mut m) = start();
    let mut io = [0u8; 600];
    for f in ["DBAX", "DBASX", "DBASO", "VBASO", "DBASF E1 ", "VBESU E1 ", "DBESS E1 "] {
        assert_eq!(stat(&mut sys, &mut p, &mut m, f, &mut io), Status::AC, "{f}");
    }
    assert_eq!(stat(&mut sys, &mut p, &mut m, "DBESU E1 ", &mut io), Status::OK);
    assert_eq!(word(&io, 1), 29, "the extended words 22-30 follow");
}

#[test]
fn iterative_calls_end_with_totals_and_ga() {
    let (mut sys, mut p, mut m) = start();
    let mut io = [0u8; 104];
    assert_eq!(stat(&mut sys, &mut p, &mut m, "VBESU", &mut io), Status::OK);
    assert_ne!(&io[4..8], b"ALL ");
    assert_eq!(stat(&mut sys, &mut p, &mut m, "VBESU", &mut io), Status::GA);
    assert_eq!(&io[4..8], b"ALL ", "the total line (word 2 = ALL)");
    // After the totals the series starts over.
    assert_eq!(stat(&mut sys, &mut p, &mut m, "VBESU", &mut io), Status::OK);
    // Another call on the PCB starts it over too.
    let mut a = [0u8; 8];
    p.call(&mut sys, b"GU  ", PcbRef::Db(0), &mut m, &mut a, &[]);
    assert_eq!(stat(&mut sys, &mut p, &mut m, "VBESU", &mut io), Status::OK);
    // DBAS answers in one call, every time.
    let mut io = [0u8; 360];
    assert_eq!(stat(&mut sys, &mut p, &mut m, "DBASF", &mut io), Status::OK);
    assert_eq!(stat(&mut sys, &mut p, &mut m, "DBASF", &mut io), Status::OK);
    assert!(io.starts_with(b"BLOCK REQ "));
}

#[test]
fn formatted_records_have_the_documented_sizes() {
    let (mut sys, mut p, mut m) = start();
    for (f, len) in [
        ("DBASF", 360),
        ("DBASS", 180),
        ("DBESF", 600),
        ("DBESS", 360),
        ("DBESO", 360),
        ("DBESO E1 ", 540),
        ("VBASF", 360),
        ("VBASS", 180),
        ("VBESF", 600),
        ("VBESS", 360),
    ] {
        let mut io = vec![0u8; 900];
        let st = stat(&mut sys, &mut p, &mut m, f, &mut io);
        assert!(st == Status::OK || st == Status::GA, "{f}: {st}");
        assert_eq!(p.io_used(), len, "{f}");
        assert!(io[..len].iter().all(|&b| (b' '..=b'~').contains(&b)), "{f}: printable text");
        // An I/O area one byte short of the minimum: AO, nothing written.
        let mut short = vec![0u8; len - 1];
        assert_eq!(stat(&mut sys, &mut p, &mut m, f, &mut short), Status::AO, "{f} short");
        assert!(short.iter().all(|&b| b == 0));
    }
}

#[test]
fn stat_on_the_io_pcb_gets_ad() {
    let (mut sys, mut p, _) = start();
    let mut io = vec![0u8; p.mask_len(PcbRef::Io)];
    let mut area = [0u8; 360];
    let mut f = b"DBASF    ".to_vec();
    assert_eq!(p.call_io(&mut sys, b"STAT", &mut io, &mut [&mut area, &mut f]), Status::AD);
}

#[test]
fn snap_takes_its_parameters_by_ll() {
    let (mut sys, mut p, mut m) = start();
    assert_eq!(p.call(&mut sys, b"SNAP", PcbRef::Db(0), &mut m, &mut [], &[]), Status::AB);
    let mut all = b"\x00\x16MYDD    MYSNAP01NNYN".to_vec();
    assert_eq!(p.call(&mut sys, b"SNAP", PcbRef::Db(0), &mut m, &mut all, &[]), Status::OK);
    let mut none = b"\x00\x02".to_vec();
    assert_eq!(p.call(&mut sys, b"SNAP", PcbRef::Db(0), &mut m, &mut none, &[]), Status::OK);
    // Destination only: the identification and options take their defaults.
    let mut dest = b"\x00\x10MYDD    ".to_vec();
    assert_eq!(p.call(&mut sys, b"SNAP", PcbRef::Db(0), &mut m, &mut dest, &[]), Status::OK);
    let s = sys.take_snaps();
    assert_eq!(s.len(), 3);
    assert_eq!((s[0].destination.as_str(), s[0].id.as_str(), s[0].options.as_str(), s[0].pcb), ("MYDD", "MYSNAP01", "NNYN", 1));
    assert_eq!((s[1].destination.as_str(), s[1].id.as_str(), s[1].options.as_str()), ("LOG", "NOTGIVEN", "YYYN"));
    assert_eq!((s[2].destination.as_str(), s[2].id.as_str(), s[2].options.as_str()), ("MYDD", "NOTGIVEN", "YYYN"));
    assert!(s[0].text.contains("PSB SPSB PCB 1 DBD SDB"));
    assert!(sys.take_snaps().is_empty());
}

/// GSCD (Application Programming APIs, IMS 15.5, "GSCD call", p.39-40) returns the addresses
/// of IMS control blocks OliviaDB does not have, and GUR (same manual, "GUR call", p.19-22)
/// reads the IMS catalog through the AIB only: both get AD through a PCB, with the reason.
#[test]
fn gscd_and_gur_through_a_pcb_get_ad() {
    let (mut sys, mut p, mut m) = start();
    let mut io = [0u8; 8];
    assert_eq!(p.call(&mut sys, b"GSCD", PcbRef::Db(0), &mut m, &mut io, &[]), Status::AD);
    assert!(p.last_error().is_some_and(|e| e.contains("system contents directory")));
    assert_eq!(&m[10..12], b"AD");
    assert_eq!(io, [0u8; 8], "no addresses");
    let mut iom = vec![0u8; p.mask_len(PcbRef::Io)];
    assert_eq!(p.call_io(&mut sys, b"GSCD", &mut iom, &mut [&mut io]), Status::AD);
    assert_eq!(p.call(&mut sys, b"GUR ", PcbRef::Db(0), &mut m, &mut io, &[b"HEADER   "]), Status::AD);
    assert!(p.last_error().is_some_and(|e| e.contains("IMS catalog")));
}
