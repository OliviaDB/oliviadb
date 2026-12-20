// SPDX-License-Identifier: Apache-2.0
//! Issue #434: the block-level cost of one DL/I call, counted on the calling thread
//! (`oliviadb_observe::profile`), for a record that fits one block and for one that spans
//! several. The expectations follow from the layout, not from a run: a record's segments are
//! stored together under its key (spec/schema.md, path keys), so a walk of one record reads the
//! data blocks that hold it, and the blocks it spans are the table blocks between its first and
//! last segment.

use oliviadb_core::{Options, sim::SimVfs};
use oliviadb_dli::{PcbRef, Program, Runtime, Status, System};

fn setup() -> (System, Program) {
    let mut opts = Options::tiny();
    opts.block_size = 512;
    let mut sys = System::open(SimVfs::new(434), "blk", opts).unwrap();
    sys.define_dbd(
        "         DBD   NAME=PARTDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=PART,PARENT=0,BYTES=20
         FIELD NAME=(PARTKEY,SEQ,U),BYTES=8,START=1
         SEGM  NAME=ITEM,PARENT=PART,BYTES=40
         FIELD NAME=(NO,SEQ,U),BYTES=8,START=1
",
    )
    .unwrap();
    sys.define_psb(
        "         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=A,KEYLEN=16
         SENSEG NAME=PART,PARENT=0
         SENSEG NAME=ITEM,PARENT=PART
         PSBGEN LANG=COBOL,PSBNAME=PARTPSB,CMPAT=YES
",
    )
    .unwrap();
    let p = sys.schedule("PARTPSB", Runtime::ASCII_LE).unwrap();
    (sys, p)
}

fn call(p: &mut Program, sys: &mut System, f: &[u8], ssas: &[&[u8]], area: &[u8]) -> Status {
    let mut io = [b' '; 40];
    io[..area.len()].copy_from_slice(area);
    p.call(sys, f, PcbRef::Db(0), &mut [0; 40], &mut io, ssas)
}

/// GU of the record `key`, then GNP until GE; the counters of the whole walk.
fn walk(p: &mut Program, sys: &mut System, key: &str) -> (usize, oliviadb_observe::BlockStats) {
    let parent = format!("PART    (PARTKEY  ={key})");
    let (n, stats) = oliviadb_observe::profile(|| {
        assert_eq!(call(p, sys, b"GU  ", &[parent.as_bytes()], b""), Status::OK);
        let mut n = 0;
        while call(p, sys, b"GNP ", &[b"ITEM     "], b"") == Status::OK {
            n += 1;
        }
        n
    });
    (n, stats.blocks)
}

#[test]
fn a_walk_reports_the_blocks_it_touched() {
    let (mut sys, mut p) = setup();
    // Two records: A with 3 items, B with 150 (40 bytes each plus keys: several 512-byte blocks).
    for (key, items) in [("A0000001", 3), ("B0000001", 150)] {
        assert_eq!(call(&mut p, &mut sys, b"ISRT", &[b"PART     "], key.as_bytes()), Status::OK);
        let parent = format!("PART    (PARTKEY  ={key})");
        for i in 0..items {
            let no = format!("{i:08}");
            assert_eq!(call(&mut p, &mut sys, b"ISRT", &[parent.as_bytes(), b"ITEM     "], no.as_bytes()), Status::OK);
        }
    }
    p.sync_point(&mut sys).unwrap();
    for ix in 0..sys.db_count() {
        sys.db_mut(ix).flush().unwrap();
    }
    let (na, a) = walk(&mut p, &mut sys, "A0000001");
    let (nb, b) = walk(&mut p, &mut sys, "B0000001");
    eprintln!("A {na} {a:?}\nB {nb} {b:?}");
    assert_eq!((na, nb), (3, 150));
    // Every lookup is a hit or a miss; every miss is a disk read.
    for s in [&a, &b] {
        assert!(s.cache_hits + s.cache_misses > 0);
        assert_eq!(s.disk_reads, s.cache_misses);
        assert!(s.tables >= 1 && s.data_blocks >= 1 && s.block_span >= s.data_blocks.min(1));
    }
    // Arithmetic from the layout: record A holds 3 items of 40 bytes and a 20-byte root, 140 bytes
    // of data, which a 512-byte block holds and two at most can span; record B holds 150 items of
    // 40 bytes, 6,000 bytes of data and more once keys are counted: at least 6000 / 512 > 11
    // blocks.
    assert!(a.data_blocks >= 1 && a.data_blocks <= 2, "{a:?}");
    assert!(a.block_span <= 2, "{a:?}");
    assert!(b.data_blocks >= 12, "{b:?}");
    assert!(b.block_span >= b.data_blocks, "{b:?}");
    // The first walk of a warm cache reads fewer blocks from disk than the larger record's.
    assert!(b.disk_reads > a.disk_reads, "{a:?} {b:?}");
}
