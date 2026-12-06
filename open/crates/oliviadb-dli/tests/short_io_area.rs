// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! An ISRT or REPL whose I/O area is shorter than the segment: status AO, "I/O error"
//! (Messages and Codes, Volume 4, GC19-4243-03, "DL/I status codes", Table 14 "Database
//! calls", AO, PDF p.118), with a reason the host can show (`Program::last_error`), and
//! nothing inserted or replaced. The reason belongs to that call only: the next call that
//! succeeds has none.

use oliviadb_core::Options;
use oliviadb_core::sim::SimVfs;
use oliviadb_dli::{PcbRef, Runtime, Status, System};

const DBD: &str = "         DBD   NAME=SHORTDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=ROOT,PARENT=0,BYTES=20
         FIELD NAME=(RK,SEQ,U),BYTES=4,START=1,TYPE=C
";
const PSB: &str = "         PCB   TYPE=DB,DBDNAME=SHORTDB,PROCOPT=A,KEYLEN=4
         SENSEG NAME=ROOT,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=SHORTPSB,CMPAT=YES
";

#[test]
fn a_short_io_area_gives_ao_with_its_reason() {
    let mut sys = System::open(SimVfs::new(3), "short", Options::tiny()).unwrap();
    sys.define_dbd(DBD).unwrap();
    sys.define_psb(PSB).unwrap();
    let rt = Runtime::ASCII_BE;
    let mut p = sys.schedule("SHORTPSB", rt).unwrap();
    let mut mask = vec![0u8; p.mask_len(PcbRef::Db(0)).max(oliviadb_dli::pcb::DB_MASK_FIXED)];
    p.init_mask(PcbRef::Db(0), &mut mask);
    let seg: &[u8] = b"ROOT     ";
    // 19 of the segment's 20 bytes.
    let mut io = b"K001ABCDEFGHIJKLMNO".to_vec();
    assert_eq!(p.call(&mut sys, b"ISRT", PcbRef::Db(0), &mut mask, &mut io, &[seg]), Status::AO);
    let why = p.last_error().expect("AO for a short I/O area names its reason").to_string();
    assert!(why.contains("ISRT ROOT") && why.contains("19 bytes") && why.contains("20"), "{why}");
    // Nothing was inserted: GU finds no K001 (GE).
    let q: &[u8] = b"ROOT    (RK      = K001)";
    let mut out = vec![0u8; 20];
    assert_eq!(p.call(&mut sys, b"GU  ", PcbRef::Db(0), &mut mask, &mut out, &[q]), Status::GE);
    assert_eq!(p.last_error(), None, "the reason stays with the call that failed");
    // The whole segment is inserted; then a REPL one byte short gets AO naming REPL.
    let mut io = b"K001ABCDEFGHIJKLMNOP".to_vec();
    assert_eq!(p.call(&mut sys, b"ISRT", PcbRef::Db(0), &mut mask, &mut io, &[seg]), Status::OK);
    assert_eq!(p.last_error(), None);
    assert_eq!(p.call(&mut sys, b"GHU ", PcbRef::Db(0), &mut mask, &mut out, &[q]), Status::OK);
    let mut short = b"K001ZZZZZZZZZZZZZZZ".to_vec();
    assert_eq!(p.call(&mut sys, b"REPL", PcbRef::Db(0), &mut mask, &mut short, &[]), Status::AO);
    let why = p.last_error().expect("AO for a short REPL names its reason").to_string();
    assert!(why.contains("REPL ROOT") && why.contains("19 bytes"), "{why}");
    assert_eq!(p.call(&mut sys, b"GU  ", PcbRef::Db(0), &mut mask, &mut out, &[q]), Status::OK);
    assert_eq!(&out[..], b"K001ABCDEFGHIJKLMNOP", "the REPL changed nothing");
}
