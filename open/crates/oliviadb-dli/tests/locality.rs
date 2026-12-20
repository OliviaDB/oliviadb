// SPDX-License-Identifier: Apache-2.0
//! Issue #436: the record locality section of `System::check`. Expectations follow from the
//! layout (spec/schema.md, path keys: a record is one contiguous key range in hierarchic order;
//! the stored bytes of a segment are its key and value) and from the sizes written by the test,
//! not from a run. The blocks a walk really touched are the counters of #434
//! (`oliviadb_observe::profile`), used here to confirm that the report's classes agree with them.

use oliviadb_core::{Options, sim::SimVfs};
use oliviadb_dli::ebcdic::Charset;
use oliviadb_dli::{PcbRef, Program, Runtime, Status, System};

fn setup() -> (System, Program) {
    let mut opts = Options::tiny();
    opts.block_size = 512;
    let mut sys = System::open(SimVfs::new(436), "loc", opts).unwrap();
    // HIST is declared before NOTE: both are children of ACCT. HIST has many large twins.
    sys.define_dbd(
        "         DBD   NAME=ACCTDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=ACCT,PARENT=0,BYTES=20
         FIELD NAME=(ACCTKEY,SEQ,U),BYTES=8,START=1
         SEGM  NAME=HIST,PARENT=ACCT,BYTES=40
         FIELD NAME=(NO,SEQ,U),BYTES=8,START=1
         SEGM  NAME=NOTE,PARENT=ACCT,BYTES=40
         FIELD NAME=(NNO,SEQ,U),BYTES=8,START=1
",
    )
    .unwrap();
    sys.define_psb(
        "         PCB   TYPE=DB,DBDNAME=ACCTDB,PROCOPT=A,KEYLEN=16
         SENSEG NAME=ACCT,PARENT=0
         SENSEG NAME=HIST,PARENT=ACCT
         SENSEG NAME=NOTE,PARENT=ACCT
         PSBGEN LANG=COBOL,PSBNAME=ACCTPSB,CMPAT=YES
",
    )
    .unwrap();
    let p = sys.schedule("ACCTPSB", Runtime::ASCII_LE).unwrap();
    (sys, p)
}

fn isrt(p: &mut Program, sys: &mut System, ssas: &[&[u8]], area: &str) {
    let mut io = [b' '; 40];
    io[..area.len()].copy_from_slice(area.as_bytes());
    assert_eq!(p.call(sys, b"ISRT", PcbRef::Db(0), &mut [0; 40], &mut io, ssas), Status::OK);
}

#[test]
fn the_report_gives_record_sizes_against_the_block_and_advises_the_order() {
    let (mut sys, mut p) = setup();
    // A0000001: a small record (root, 1 HIST, 1 NOTE). B0000001: 100 HIST of 40 bytes, 1 NOTE.
    for (key, hist) in [("A0000001", 1), ("B0000001", 100)] {
        isrt(&mut p, &mut sys, &[b"ACCT     "], key);
        let parent = format!("ACCT    (ACCTKEY  ={key})");
        for i in 0..hist {
            isrt(&mut p, &mut sys, &[parent.as_bytes(), b"HIST     "], &format!("{i:08}"));
        }
        isrt(&mut p, &mut sys, &[parent.as_bytes(), b"NOTE     "], "00000001");
    }
    p.sync_point(&mut sys).unwrap();
    for ix in 0..sys.db_count() {
        sys.db_mut(ix).flush().unwrap();
    }
    let rep = sys.check(u64::MAX, Charset::Ascii).unwrap();
    let l = &rep.databases[0].locality;
    assert_eq!(l.block_size, 512);
    assert_eq!(l.records, 2);
    // The record of B holds 100 segments of 40 data bytes and a key each: more than 4,000 bytes,
    // so at least 8 blocks of 512; A is 3 segments of at most 40 bytes plus keys: one block.
    assert_eq!(l.multi_block, 1);
    assert_eq!(l.classes, [1, 0, 0, 1, 0], "{l:?}");
    assert!(l.max_record_bytes > 4000 && l.max_record_bytes < 8192, "{l:?}");
    let by = |n: &str| l.types.iter().find(|t| t.name == n).unwrap();
    assert_eq!((by("ACCT").segments, by("HIST").segments, by("NOTE").segments), (2, 101, 2));
    assert_eq!(by("ACCT").mean_first_offset(), 0);
    // NOTE follows every HIST of its record: on average about (small + large) / 2 bytes in,
    // well over a block.
    assert!(by("NOTE").mean_first_offset() > 512, "{l:?}");
    let f: Vec<_> = rep.findings.iter().filter(|f| f.code == "locality-order").collect();
    assert_eq!(f.len(), 1, "{:?}", rep.findings);
    assert!(f[0].message.contains("NOTE") && f[0].message.contains("HIST"), "{}", f[0].message);
    assert_eq!(rep.exit_code(), 0, "information only");
    let text = rep.to_text();
    assert!(text.contains("1 (50.0%) need more than one block"), "{text}");
    let json = rep.to_json().canonical();
    assert!(json.contains("\"records_over_one_block\":1"), "{json}");

    // The block counters agree: the large record's walk touches many data blocks, the small one's
    // at most two.
    let walk = |p: &mut Program, sys: &mut System, key: &str| {
        let parent = format!("ACCT    (ACCTKEY  ={key})");
        oliviadb_observe::profile(|| {
            let mut io = [b' '; 40];
            assert_eq!(p.call(sys, b"GU  ", PcbRef::Db(0), &mut [0; 40], &mut io, &[parent.as_bytes()]), Status::OK);
            while p.call(sys, b"GNP ", PcbRef::Db(0), &mut [0; 40], &mut io, &[]) == Status::OK {}
        })
        .1
        .blocks
    };
    let (a, b) = (walk(&mut p, &mut sys, "A0000001"), walk(&mut p, &mut sys, "B0000001"));
    assert!(a.data_blocks <= 2 && b.data_blocks >= 8, "{a:?} {b:?}");
}

#[test]
fn a_hot_type_declared_first_raises_no_advice() {
    let (mut sys, mut p) = setup();
    // Only NOTE segments are large here: NOTE is the later sibling and is the one that fills the
    // record, HIST stays in the first block, so there is nothing to reorder.
    isrt(&mut p, &mut sys, &[b"ACCT     "], "C0000001");
    let parent = b"ACCT    (ACCTKEY  =C0000001)";
    isrt(&mut p, &mut sys, &[parent, b"HIST     "], "00000001");
    for i in 0..100 {
        isrt(&mut p, &mut sys, &[parent, b"NOTE     "], &format!("{i:08}"));
    }
    p.sync_point(&mut sys).unwrap();
    let rep = sys.check(u64::MAX, Charset::Ascii).unwrap();
    assert_eq!(rep.count("locality-order"), 0, "{:?}", rep.findings);
    assert_eq!(rep.databases[0].locality.multi_block, 1);
}
