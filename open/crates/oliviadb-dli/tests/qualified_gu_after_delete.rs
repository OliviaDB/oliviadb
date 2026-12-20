// SPDX-License-Identifier: Apache-2.0
//! Regression for issue #365: a GU qualified on the root key that names a dependent
//! must not scan the deleted entries of earlier roots in the same unit of work.

use oliviadb_core::{Options, iterator_work, sim::SimVfs};
use oliviadb_dli::{PcbRef, Program, Runtime, Status, System};

const SSA_DESC: &[u8] = b"DESC     ";
const SSA_STOCK: &[u8] = b"STOCK    ";

fn setup() -> (System, Program) {
    let mut sys = System::open(SimVfs::new(365), "gu", Options::default()).unwrap();
    sys.define_dbd(
        "         DBD   NAME=PARTDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=PART,PARENT=0,BYTES=20
         FIELD NAME=(PARTKEY,SEQ,U),BYTES=8,START=1
         SEGM  NAME=STOCK,PARENT=PART,BYTES=20
         FIELD NAME=(LOC,SEQ,U),BYTES=8,START=1
         SEGM  NAME=DESC,PARENT=PART,BYTES=20,RULES=(,FIRST)
",
    )
    .unwrap();
    sys.define_psb(
        "         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=A,KEYLEN=16
         SENSEG NAME=PART,PARENT=0
         SENSEG NAME=STOCK,PARENT=PART
         SENSEG NAME=DESC,PARENT=PART
         PSBGEN LANG=COBOL,PSBNAME=PARTPSB,CMPAT=YES
",
    )
    .unwrap();
    let p = sys.schedule("PARTPSB", Runtime::ASCII_LE).unwrap();
    (sys, p)
}

fn call(p: &mut Program, sys: &mut System, f: &[u8], ssas: &[&[u8]], area: &[u8]) -> Status {
    let mut io = [b' '; 20];
    io[..area.len()].copy_from_slice(area);
    p.call(sys, f, PcbRef::Db(0), &mut [0; 40], &mut io, ssas)
}

/// Loads `n` roots (6 STOCK, 3 DESC each, a GU of the DESC after each DESC ISRT); returns the
/// iterator visits of the load.
fn load(p: &mut Program, sys: &mut System, n: usize, gu: &[u8]) -> usize {
    let before = iterator_work::visits();
    for i in 0..n {
        let key = format!("P{i:07}");
        let parent = format!("PART    (PARTKEY  ={key})");
        assert_eq!(call(p, sys, b"ISRT", &[b"PART     "], key.as_bytes()), Status::OK);
        for s in 0..6 {
            let loc = format!("L{s:07}");
            assert_eq!(call(p, sys, b"ISRT", &[parent.as_bytes(), SSA_STOCK], loc.as_bytes()), Status::OK);
        }
        // No DESC under the root yet: GE, found past the root's subtree without stepping over
        // the deleted roots that follow it.
        let want = if gu == SSA_DESC { Status::GE } else { Status::OK };
        assert_eq!(call(p, sys, b"GU  ", &[parent.as_bytes(), gu], b""), want);
        for _ in 0..3 {
            assert_eq!(call(p, sys, b"ISRT", &[parent.as_bytes(), SSA_DESC], b"DESC"), Status::OK);
            assert_eq!(call(p, sys, b"GU  ", &[parent.as_bytes(), gu], b""), Status::OK);
        }
        // The twins read back with GN on the same SSAs: two more, then GE at the end of the chain.
        if gu == SSA_DESC {
            assert_eq!(call(p, sys, b"GU  ", &[parent.as_bytes(), gu], b""), Status::OK);
            for want in [Status::OK, Status::OK, Status::GE] {
                assert_eq!(call(p, sys, b"GN  ", &[parent.as_bytes(), gu], b""), want);
            }
        }
    }
    p.sync_point(sys).unwrap();
    iterator_work::visits() - before
}

fn delete_all(p: &mut Program, sys: &mut System) {
    let mut io = [b' '; 20];
    while p.call(sys, b"GHU ", PcbRef::Db(0), &mut [0; 40], &mut io, &[b"PART     "]) == Status::OK {
        assert_eq!(p.call(sys, b"DLET", PcbRef::Db(0), &mut [0; 40], &mut io, &[]), Status::OK);
    }
    p.sync_point(sys).unwrap();
}

#[test]
fn qualified_gu_of_a_dependent_after_deleting_every_root_does_not_grow_quadratically() {
    // IMS Application Programming APIs, GU call: a qualified GU searches from the
    // start of the database for the segment the SSAs describe; work depends on the
    // segments of the path, not on how many roots were deleted earlier.
    for gu in [SSA_DESC, SSA_STOCK] {
        let work = |n| {
            let (mut sys, mut p) = setup();
            let first = load(&mut p, &mut sys, n, gu);
            delete_all(&mut p, &mut sys);
            let again = load(&mut p, &mut sys, n, gu);
            (first, again)
        };
        let (small, large) = (work(20), work(80));
        // Four times the roots: linear is about 4x (the unfixed code gave 16x); the bound allows 6x.
        assert!(large.1 <= small.1 * 6, "reload visits {} vs {}", small.1, large.1);
        // And per call (up to 8 GU or GN calls for each of 80 roots) the work does not depend on the deleted roots.
        assert!(large.1 <= 640 * 80, "reload visited {} keys for 640 calls", large.1);
    }
}

/// Loads `n` roots in one unit of work (no sync point until the end), reading back with `gu`
/// after every DESC ISRT; returns the iterator visits of the load.
fn load_one_uow(n: usize, gu: &[u8]) -> (usize, std::time::Duration) {
    let (mut sys, mut p) = setup();
    let t = std::time::Instant::now();
    let r = load(&mut p, &mut sys, n, gu);
    (r, t.elapsed())
}

#[test]
fn qualified_gu_of_a_dependent_in_a_long_unit_of_work_does_not_grow_quadratically() {
    // Issue #490: the cost of a qualified GU is the path's segments, not the unit of work's
    // uncommitted inserts.
    for gu in [SSA_DESC, SSA_STOCK] {
        let (small, ts) = load_one_uow(250, gu);
        let (large, tl) = load_one_uow(1000, gu);
        eprintln!("{:?}: {small} visits {ts:?}; {large} visits {tl:?}", std::str::from_utf8(gu));
        assert!(large <= small * 6, "visits {small} vs {large}");
    }
}
