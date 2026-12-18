// SPDX-License-Identifier: Apache-2.0
//! What a program's sync point costs in file syncs (issue #210). A sync point must make the
//! log durable before it is answered: one sync of the log file. Anything beyond that in the
//! steady state (a log that is not rotating) is cost with no durability reason; the counts
//! come from the simulated file system, which counts every file sync and directory sync.

use oliviadb_core::Options;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_dli::{PcbRef, Program, Runtime, Status, System};
use std::sync::Arc;

const RT: Runtime = Runtime::ASCII_BE;
const DBD: &str = "         DBD   NAME=SPDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=REC,PARENT=0,BYTES=8
         FIELD NAME=(RK,SEQ,U),BYTES=4,START=1
";
const PSB: &str = "         PCB   TYPE=DB,DBDNAME=SPDB,PROCOPT=A,KEYLEN=4
         SENSEG NAME=REC,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=SPPSB
";

fn call(sys: &mut System, p: &mut Program, mask: &mut [u8], func: &str, ssa: &str, data: &str) -> Status {
    let mut io = format!("{data:<8}").into_bytes();
    let s = format!("{ssa:<9}").into_bytes();
    let ssas: &[&[u8]] = if ssa.is_empty() { &[] } else { &[s.as_slice()] };
    p.call(sys, format!("{func:<4}").as_bytes(), PcbRef::Db(0), mask, &mut io, ssas)
}

#[test]
fn a_sync_point_is_one_file_sync() {
    let v = SimVfs::new(5);
    let vfs: Arc<dyn Vfs> = v.clone();
    // A memtable that the test does not fill: no flush, no log switch in the window.
    let opts = Options { memtable_bytes: 64 << 20, log_prealloc: oliviadb_dli::LOG_PREALLOC, ..Options::tiny() };
    let mut sys = System::open(vfs, "sp", opts).unwrap();
    sys.define_dbd(DBD).unwrap();
    sys.define_psb(PSB).unwrap();
    let mut p = sys.schedule("SPPSB", RT).unwrap();
    let mut mask = vec![0u8; p.mask_len(PcbRef::Db(0))];
    p.init_mask(PcbRef::Db(0), &mut mask);
    // The first unit of work grows the log (its own syncs); measure after it.
    assert_eq!(call(&mut sys, &mut p, &mut mask, "ISRT", "REC", "K000"), Status::OK);
    p.sync_point(&mut sys).unwrap();
    let n = 20;
    let before = v.stats();
    for i in 1..=n {
        assert_eq!(call(&mut sys, &mut p, &mut mask, "ISRT", "REC", &format!("K{i:03}")), Status::OK);
        p.sync_point(&mut sys).unwrap();
    }
    // A replace under a hold goes through the same sync point.
    for i in 1..=n {
        assert_eq!(call(&mut sys, &mut p, &mut mask, "GHU", &format!("REC     (RK      = K{i:03})"), ""), Status::OK);
        assert_eq!(call(&mut sys, &mut p, &mut mask, "REPL", "", &format!("K{i:03}ZZZZ")), Status::OK);
        p.sync_point(&mut sys).unwrap();
    }
    let after = v.stats();
    let syncs = after.syncs - before.syncs;
    println!("file syncs: {syncs} for {} sync points; stats {after:?}", 2 * n);
    assert_eq!(syncs, 2 * n as u64, "one log sync per sync point");
}

#[test]
fn syncs_beyond_the_log_come_from_flushes_only_and_stay_bounded() {
    let v = SimVfs::new(6);
    let vfs: Arc<dyn Vfs> = v.clone();
    let opts = Options { log_prealloc: 64 << 10, ..Options::tiny() };
    let mut sys = System::open(vfs, "sp2", opts).unwrap();
    sys.define_dbd(DBD).unwrap();
    sys.define_psb(PSB).unwrap();
    let mut p = sys.schedule("SPPSB", RT).unwrap();
    let mut mask = vec![0u8; p.mask_len(PcbRef::Db(0))];
    p.init_mask(PcbRef::Db(0), &mut mask);
    let n = 400;
    let before = v.stats();
    for i in 0..n {
        assert_eq!(call(&mut sys, &mut p, &mut mask, "ISRT", "REC", &format!("K{i:03}")), Status::OK);
        p.sync_point(&mut sys).unwrap();
    }
    let syncs = v.stats().syncs - before.syncs;
    let flushes = sys.db.stats.flushes;
    assert!(flushes >= 1, "the window includes a log switch");
    // Beyond the one log sync of each sync point, a flush makes durable the table it wrote, the
    // manifest edit and the next log's space: at most 4 file syncs each, none per sync point.
    assert!(syncs <= n as u64 + 4 * flushes, "{syncs} file syncs for {n} sync points and {flushes} flushes");
}
