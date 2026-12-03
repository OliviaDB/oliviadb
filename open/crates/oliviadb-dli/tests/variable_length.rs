// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! The size field (LL) of variable-length segments in ISRT, REPL and DLET, from the
//! manuals:
//! * Messages and Codes, Volume 4 (GC19-4243-03), "V1" (PDF p.157; the same text in IMS 10,
//!   GC18-9715-01, PDF p.175): a segment longer than the DBD's maximum, or a size field
//!   that cannot hold the complete sequence field, gets V1 on ISRT and REPL; a DLET whose
//!   copy of the segment in the I/O area has an invalid length field gets V1. Table 14
//!   (PDF p.123) lists V1 for DLET/REPL, ISRT load and ISRT add.
//! * Database Administration (SC19-3652-04), "How to specify variable-length segments"
//!   (PDF p.391): the size field counts its own two bytes and must reach the end of the
//!   sequence field; "How variable-length segments are stored and processed" (PDF p.393):
//!   a replace may make the segment longer or shorter.
//!
//! The DBD is the example of Database Administration, "Retrieving missing fields" (PDF
//! p.410): EMPREC with BYTES=(102,7) and its sequence field EMPNO in bytes 3-7.
//! In a path call the segments lie back to back, each variable-length one with its size
//! field in front (Application Programming APIs, SC19-3647-04, "CALL DATA statement",
//! Table 57, PDF p.257).

use oliviadb_core::Options;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_dli::{PcbRef, Program, Runtime, Status, System};
use std::sync::Arc;

const DBD: &str = "         DBD   NAME=EMPDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=EMPREC,PARENT=0,BYTES=(102,7)
         FIELD NAME=(EMPNO,SEQ),BYTES=5,START=3,TYPE=C
         FIELD NAME=EMPNAME,BYTES=20,START=8,TYPE=C
         SEGM  NAME=SKILL,PARENT=EMPREC,BYTES=(30,6)
         FIELD NAME=(SKNO,SEQ,U),BYTES=4,START=3,TYPE=C
";

const PSB: &str = "         PCB   TYPE=DB,DBDNAME=EMPDB,PROCOPT=AP,KEYLEN=9
         SENSEG NAME=EMPREC,PARENT=0
         SENSEG NAME=SKILL,PARENT=EMPREC
         PSBGEN LANG=COBOL,PSBNAME=EMPA,CMPAT=YES
         PCB   TYPE=DB,DBDNAME=EMPDB,PROCOPT=L,KEYLEN=9
         SENSEG NAME=EMPREC,PARENT=0
         SENSEG NAME=SKILL,PARENT=EMPREC
         PSBGEN LANG=COBOL,PSBNAME=EMPL,CMPAT=YES
";

const RT: Runtime = Runtime::ASCII_BE;

fn start(psb: &str) -> (System, Program, Vec<u8>) {
    let vfs = SimVfs::new(4);
    let v: Arc<dyn Vfs> = vfs.clone();
    let mut sys = System::open(v, "vl", Options::tiny()).unwrap();
    sys.define_dbd(DBD).unwrap();
    for p in PSB.split_inclusive("CMPAT=YES\n") {
        sys.define_psb(p).unwrap();
    }
    let p = sys.schedule(psb, RT).unwrap();
    let mut m = vec![0u8; p.mask_len(PcbRef::Db(0))];
    p.init_mask(PcbRef::Db(0), &mut m);
    (sys, p, m)
}

fn call(sys: &mut System, p: &mut Program, m: &mut [u8], func: &str, ssas: &[&str], data: &[u8]) -> (Status, Vec<u8>) {
    let f = format!("{func:<4}");
    let ssas: Vec<&[u8]> = ssas.iter().map(|s| s.as_bytes()).collect();
    let mut area = vec![b' '; 160];
    area[..data.len()].copy_from_slice(data);
    let st = p.call(sys, f.as_bytes(), PcbRef::Db(0), m, &mut area, &ssas);
    (st, area)
}

/// A segment with size field `ll` and `text` after it (blank-padded to `ll`).
fn seg(ll: u16, text: &str) -> Vec<u8> {
    let mut v = ll.to_be_bytes().to_vec();
    v.extend_from_slice(text.as_bytes());
    v.resize((ll as usize).max(2), b' ');
    v
}

const EMP: &str = "EMPREC  (EMPNO   = 00001)";

#[test]
fn isrt_beyond_the_maximum_or_short_of_the_sequence_field_gets_v1() {
    let (mut sys, mut p, mut m) = start("EMPA");
    // At the maximum (102) and at the minimum that holds the sequence field (7): accepted.
    assert_eq!(call(&mut sys, &mut p, &mut m, "ISRT", &["EMPREC   "], &seg(102, "00001SMITH")).0, Status::OK);
    assert_eq!(call(&mut sys, &mut p, &mut m, "ISRT", &["EMPREC   "], &seg(7, "00002")).0, Status::OK);
    // One byte over the maximum, and a size field that ends inside EMPNO: V1, nothing
    // inserted.
    let mut long = seg(102, "00003LONG");
    long[..2].copy_from_slice(&103u16.to_be_bytes());
    long.push(b' ');
    assert_eq!(call(&mut sys, &mut p, &mut m, "ISRT", &["EMPREC   "], &long).0, Status::V1);
    assert_eq!(call(&mut sys, &mut p, &mut m, "ISRT", &["EMPREC   "], &seg(6, "0000")).0, Status::V1);
    assert_eq!(call(&mut sys, &mut p, &mut m, "GU", &["EMPREC  (EMPNO   = 00003)"], b"").0, Status::GE);
    // A dependent too: over its maximum of 30.
    assert_eq!(call(&mut sys, &mut p, &mut m, "ISRT", &[EMP, "SKILL    "], &seg(31, "S001")).0, Status::V1);
    assert_eq!(call(&mut sys, &mut p, &mut m, "ISRT", &[EMP, "SKILL    "], &seg(30, "S001COBOL")).0, Status::OK);
    // What was stored is what the size fields said.
    let (st, io) = call(&mut sys, &mut p, &mut m, "GU", &[EMP], b"");
    assert_eq!((st, &io[..102]), (Status::OK, &seg(102, "00001SMITH")[..]));
    let (st, io) = call(&mut sys, &mut p, &mut m, "GU", &["EMPREC  (EMPNO   = 00002)"], b"");
    assert_eq!((st, &io[..7]), (Status::OK, &seg(7, "00002")[..]));
}

#[test]
fn isrt_in_a_load_gets_v1() {
    // Table 14 lists V1 under ISRT for a load (PROCOPT=L) as well.
    let (mut sys, mut p, mut m) = start("EMPL");
    let mut long = seg(102, "00001LOAD");
    long[..2].copy_from_slice(&200u16.to_be_bytes());
    assert_eq!(call(&mut sys, &mut p, &mut m, "ISRT", &["EMPREC   "], &long).0, Status::V1);
    assert_eq!(call(&mut sys, &mut p, &mut m, "ISRT", &["EMPREC   "], &seg(40, "00001LOAD")).0, Status::OK);
}

#[test]
fn repl_may_change_the_length_within_the_limits() {
    let (mut sys, mut p, mut m) = start("EMPA");
    assert_eq!(call(&mut sys, &mut p, &mut m, "ISRT", &["EMPREC   "], &seg(20, "00001SMITH")).0, Status::OK);
    // Lengthened from 20 to 60 bytes: the whole new segment is stored.
    let (st, _) = call(&mut sys, &mut p, &mut m, "GHU", &[EMP], b"");
    assert_eq!(st, Status::OK);
    let longer = seg(60, "00001SMITH               LONGER ADDRESS");
    assert_eq!(call(&mut sys, &mut p, &mut m, "REPL", &[], &longer).0, Status::OK);
    let (st, io) = call(&mut sys, &mut p, &mut m, "GU", &[EMP], b"");
    assert_eq!((st, &io[..60]), (Status::OK, &longer[..]));
    // Over the maximum, or short of the sequence field: V1, the segment unchanged.
    let (st, io) = call(&mut sys, &mut p, &mut m, "GHU", &[EMP], b"");
    assert_eq!(st, Status::OK);
    let mut bad = io.clone();
    bad[..2].copy_from_slice(&103u16.to_be_bytes());
    assert_eq!(call(&mut sys, &mut p, &mut m, "REPL", &[], &bad).0, Status::V1);
    bad[..2].copy_from_slice(&5u16.to_be_bytes());
    assert_eq!(call(&mut sys, &mut p, &mut m, "REPL", &[], &bad).0, Status::V1);
    let (st, io) = call(&mut sys, &mut p, &mut m, "GU", &[EMP], b"");
    assert_eq!((st, &io[..60]), (Status::OK, &longer[..]));
    // Shortened to 12 bytes.
    let (_, _) = call(&mut sys, &mut p, &mut m, "GHU", &[EMP], b"");
    assert_eq!(call(&mut sys, &mut p, &mut m, "REPL", &[], &seg(12, "00001SMITH")).0, Status::OK);
    let (st, io) = call(&mut sys, &mut p, &mut m, "GU", &[EMP], b"");
    assert_eq!((st, &io[..12]), (Status::OK, &seg(12, "00001SMITH")[..]));
}

#[test]
fn path_repl_reads_each_segment_by_its_size_field() {
    let (mut sys, mut p, mut m) = start("EMPA");
    assert_eq!(call(&mut sys, &mut p, &mut m, "ISRT", &["EMPREC   "], &seg(10, "00001ANN")).0, Status::OK);
    assert_eq!(call(&mut sys, &mut p, &mut m, "ISRT", &[EMP, "SKILL    "], &seg(8, "S001PL")).0, Status::OK);
    let path = ["EMPREC  *D(EMPNO   = 00001)", "SKILL    "];
    let (st, io) = call(&mut sys, &mut p, &mut m, "GHU", &path, b"");
    assert_eq!(st, Status::OK);
    let mut want = seg(10, "00001ANN");
    want.extend_from_slice(&seg(8, "S001PL"));
    assert_eq!(&io[..18], &want[..]);
    // The root grows to 16 bytes; the dependent follows right after it.
    let root = seg(16, "00001ANN SMITH");
    let kid = seg(12, "S001PL/I+");
    let mut area = root.clone();
    area.extend_from_slice(&kid);
    assert_eq!(call(&mut sys, &mut p, &mut m, "REPL", &[], &area).0, Status::OK);
    let (st, io) = call(&mut sys, &mut p, &mut m, "GU", &path, b"");
    assert_eq!((st, &io[..28]), (Status::OK, &area[..]));
}

#[test]
fn dlet_with_an_invalid_size_field_in_the_io_area_gets_v1() {
    let (mut sys, mut p, mut m) = start("EMPA");
    assert_eq!(call(&mut sys, &mut p, &mut m, "ISRT", &["EMPREC   "], &seg(20, "00001SMITH")).0, Status::OK);
    let (st, io) = call(&mut sys, &mut p, &mut m, "GHU", &[EMP], b"");
    assert_eq!(st, Status::OK);
    let mut bad = io.clone();
    bad[..2].copy_from_slice(&500u16.to_be_bytes());
    assert_eq!(call(&mut sys, &mut p, &mut m, "DLET", &[], &bad).0, Status::V1);
    assert_eq!(call(&mut sys, &mut p, &mut m, "GU", &[EMP], b"").0, Status::OK);
    // With the size field as retrieved the delete goes through.
    let (_, io) = call(&mut sys, &mut p, &mut m, "GHU", &[EMP], b"");
    assert_eq!(call(&mut sys, &mut p, &mut m, "DLET", &[], &io).0, Status::OK);
    assert_eq!(call(&mut sys, &mut p, &mut m, "GU", &[EMP], b"").0, Status::GE);
}
