// SPDX-License-Identifier: Apache-2.0
//! IMS operational scenarios (OliviaDB/oliviadb#370): the maintenance patterns a user brings from
//! IMS, each at two sizes eight times apart, with the work counted and the time taken.
//!
//! * unload and reload into a reinitialised database, byte-equal unloads;
//! * reorganisation: heavy churn, unload, reload, the same reads, and a walk that no longer
//!   steps over deleted entries;
//! * an initial load that interleaves ISRT with qualified GU of the parent and of the previous
//!   root, as load programs do;
//! * delete of a key range, then reads and inserts into the gap;
//! * checkpoint and restart in the middle of a long batch: symbolic CHKP, a program that ends
//!   (ROLL, U0778) with work after the checkpoint, and a restart through XRST.
//!
//! Expected DL/I results come from the IBM IMS Application Programming APIs manual (GU, GN, ISRT,
//! DLET: a deleted segment is not found and GN steps to the next in hierarchic sequence; CHKP
//! (symbolic) saves the areas it names and commits; XRST returns them, "XRST call"; ROLL backs
//! out to the last checkpoint and ends the program, "ROLL call"). Work is
//! `iterator_work::visits()`, the keys the iterators examine; the bounds are design limits, not
//! measurements of another system. The table printed with `--nocapture` is what
//! docs/benchmarks.md ("IMS operational scenarios") reports; time is of one run in a debug build
//! unless `--release` is given, on the in-memory simulated file system.

use oliviadb_core::{Options, iterator_work, sim::SimVfs};
use oliviadb_dli::{PcbRef, Program, Runtime, Status, System};
use std::time::Instant;

const PART: &[u8] = b"PART     ";
const ITEM: &[u8] = b"ITEM     ";
const SIZES: [usize; 2] = [200, 1600];
const DBD: &str = "         DBD   NAME=PARTDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=PART,PARENT=0,BYTES=20
         FIELD NAME=(PARTKEY,SEQ,U),BYTES=8,START=1
         SEGM  NAME=ITEM,PARENT=PART,BYTES=20
         FIELD NAME=(IKEY,SEQ,U),BYTES=8,START=1
";
const PSB: &str = "         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=A,KEYLEN=16
         SENSEG NAME=PART,PARENT=0
         SENSEG NAME=ITEM,PARENT=PART
         PSBGEN LANG=COBOL,PSBNAME=PARTPSB,CMPAT=YES
";
const RT: Runtime = Runtime::ASCII_LE;

fn system(seed: u64) -> System {
    let mut sys = System::open(SimVfs::new(seed), "ops", Options::default()).unwrap();
    sys.define_dbd(DBD).unwrap();
    sys.define_psb(PSB).unwrap();
    sys
}

fn call(p: &mut Program, sys: &mut System, f: &[u8], ssas: &[&[u8]], area: &[u8]) -> (Status, [u8; 20], usize) {
    let mut io = [b' '; 20];
    io[..area.len()].copy_from_slice(area);
    let before = iterator_work::visits();
    let st = p.call(sys, f, PcbRef::Db(0), &mut [0; 40], &mut io, ssas);
    (st, io, iterator_work::visits() - before)
}

fn root(i: usize) -> String {
    format!("P{i:07}")
}

fn ssa(i: usize) -> String {
    format!("PART    (PARTKEY  ={})", root(i))
}

fn insert_root(sys: &mut System, p: &mut Program, i: usize, items: usize) -> usize {
    let mut worst = 0;
    let (st, _, v) = call(p, sys, b"ISRT", &[PART], root(i).as_bytes());
    assert_eq!(st, Status::OK);
    worst = worst.max(v);
    for k in 0..items {
        let (st, _, v) = call(p, sys, b"ISRT", &[ssa(i).as_bytes(), ITEM], format!("I{k:07}").as_bytes());
        assert_eq!(st, Status::OK);
        worst = worst.max(v);
    }
    worst
}

fn delete_root(sys: &mut System, p: &mut Program, i: usize) {
    let (st, io, _) = call(p, sys, b"GHU ", &[ssa(i).as_bytes()], b"");
    assert_eq!(st, Status::OK);
    assert_eq!(call(p, sys, b"DLET", &[], &io).0, Status::OK);
}

/// An unqualified GN walk: every segment's I/O area and the visits the whole walk cost.
fn walk(p: &mut Program, sys: &mut System) -> (Vec<[u8; 20]>, usize) {
    let mut out = vec![];
    let mut visits = 0;
    loop {
        let (st, io, v) = call(p, sys, b"GN  ", &[], b"");
        visits += v;
        if st == Status::GB {
            return (out, visits);
        }
        // GA and GK: the segment is returned, at a higher level or of another type than the
        // one before (Messages and Codes, Volume 4, "GA" and "GK").
        assert!(st == Status::OK || st == Status::GA || st == Status::GK, "GN: {st:?}");
        out.push(io);
    }
}

fn unload(sys: &mut System) -> Vec<u8> {
    let mut f = vec![];
    sys.export_database("PARTDB", &mut f).unwrap();
    f
}

fn row(name: &str, n: usize, work: usize, t: Instant) {
    println!("scenario {name:<22} size {n:>5}  work {work:>8}  time {:>8.1} ms", t.elapsed().as_secs_f64() * 1000.0);
}

#[test]
fn unload_and_reload_into_a_reinitialised_database() {
    for n in SIZES {
        let mut src = system(1);
        let mut p = src.schedule("PARTPSB", RT).unwrap();
        for i in 0..n {
            insert_root(&mut src, &mut p, i, 2);
        }
        p.sync_point(&mut src).unwrap();
        let t = Instant::now();
        let w0 = iterator_work::visits();
        let file = unload(&mut src);
        let unload_work = iterator_work::visits() - w0;
        row("unload", n * 3, unload_work, t);
        // Reinitialised: a new store with the same definitions.
        let mut dst = system(2);
        let t = Instant::now();
        let w0 = iterator_work::visits();
        assert_eq!(dst.import_database("PARTDB", &mut file.as_slice(), RT).unwrap(), (n * 3) as u64);
        let load_work = iterator_work::visits() - w0;
        row("reload", n * 3, load_work, t);
        assert_eq!(unload(&mut dst), file, "the reloaded database unloads to the same bytes");
        // Linear: a constant number of visits per segment.
        assert!(unload_work <= 10 * n * 3 + 100, "unload visits {unload_work} for {} segments", n * 3);
        assert!(load_work <= 10 * n * 3 + 100, "reload visits {load_work} for {} segments", n * 3);
        // And the reloaded database answers calls.
        let mut q = dst.schedule("PARTPSB", RT).unwrap();
        assert_eq!(call(&mut q, &mut dst, b"GU  ", &[ssa(n / 2).as_bytes(), ITEM], b"").0, Status::OK);
    }
}

#[test]
fn reorganisation_after_churn_gives_the_same_reads_and_a_clean_walk() {
    for n in SIZES {
        let mut sys = system(3);
        let mut p = sys.schedule("PARTPSB", RT).unwrap();
        for i in 0..n {
            insert_root(&mut sys, &mut p, i, 2);
        }
        // Churn, two rounds: the even roots go and come back, a batch of new roots comes in,
        // and half of last round's new roots go.
        for i in (0..n).step_by(2) {
            delete_root(&mut sys, &mut p, i);
        }
        for i in 0..n / 2 {
            insert_root(&mut sys, &mut p, n * 10 + i, 1);
        }
        p.sync_point(&mut sys).unwrap();
        for i in (0..n).step_by(2) {
            insert_root(&mut sys, &mut p, i, 2);
        }
        for i in (0..n / 2).step_by(2) {
            delete_root(&mut sys, &mut p, n * 10 + i);
        }
        for i in 0..n / 2 {
            insert_root(&mut sys, &mut p, n * 20 + i, 1);
        }
        p.sync_point(&mut sys).unwrap();
        let (before, v_before) = walk(&mut p, &mut sys);
        p.sync_point(&mut sys).unwrap();
        let file = unload(&mut sys);
        let mut re = system(4);
        let t = Instant::now();
        re.import_database("PARTDB", &mut file.as_slice(), RT).unwrap();
        let mut q = re.schedule("PARTPSB", RT).unwrap();
        let (after, v_after) = walk(&mut q, &mut re);
        row("reorg (reload + walk)", before.len(), v_after, t);
        assert_eq!(before, after, "the same segments in the same order");
        assert!(v_after <= 10 * after.len() + 100, "walk after the reorg: {v_after} visits for {} segments", after.len());
        assert!(v_before <= 10 * (after.len() + n * 2) + 100, "walk before: {v_before}");
    }
}

#[test]
fn an_initial_load_with_lookups_costs_a_constant_per_call() {
    let mut worst = vec![];
    for n in SIZES {
        let mut sys = system(5);
        let mut p = sys.schedule("PARTPSB", RT).unwrap();
        let t = Instant::now();
        let (mut calls, mut total, mut max) = (0usize, 0usize, 0usize);
        for i in 0..n {
            max = max.max(insert_root(&mut sys, &mut p, i, 2));
            if i > 0 {
                // The load program checks the previous root and one of its items before going on.
                for (ssas, last) in [(vec![ssa(i - 1)], false), (vec![ssa(i - 1), "ITEM    ".into()], true)] {
                    let s: Vec<&[u8]> = ssas.iter().map(|x| x.as_bytes()).collect();
                    let (st, _, v) = call(&mut p, &mut sys, b"GU  ", &s, b"");
                    assert_eq!(st, Status::OK, "GU of the previous root (items: {last})");
                    max = max.max(v);
                    total += v;
                    calls += 1;
                }
            }
        }
        p.sync_point(&mut sys).unwrap();
        row("load with lookups", n, total, t);
        assert!(total <= 20 * calls + 100, "{total} visits for {calls} lookups");
        worst.push(max);
    }
    // The most one call cost does not grow with the database.
    assert!(worst[1] <= worst[0] + 50, "worst single call {worst:?}");
}

#[test]
fn delete_by_range_then_reads_and_inserts_into_the_gap() {
    for n in SIZES {
        let mut sys = system(6);
        let mut p = sys.schedule("PARTPSB", RT).unwrap();
        for i in 0..n {
            insert_root(&mut sys, &mut p, i, 2);
        }
        p.sync_point(&mut sys).unwrap();
        let (lo, hi) = (n / 8, n - n / 8);
        let t = Instant::now();
        for i in lo..hi {
            delete_root(&mut sys, &mut p, i);
        }
        p.sync_point(&mut sys).unwrap();
        // Reads across the gap.
        let mut max = 0;
        for (i, want) in [(lo, Status::GE), ((lo + hi) / 2, Status::GE), (lo - 1, Status::OK), (hi, Status::OK)] {
            let (st, _, v) = call(&mut p, &mut sys, b"GU  ", &[ssa(i).as_bytes()], b"");
            assert_eq!(st, want, "GU {i}");
            max = max.max(v);
        }
        // Inserts into the gap: the freed keys are usable, each insert a constant.
        for i in (lo..hi).step_by(4) {
            max = max.max(insert_root(&mut sys, &mut p, i, 1));
        }
        p.sync_point(&mut sys).unwrap();
        let (segs, v) = walk(&mut p, &mut sys);
        let live = (n - (hi - lo)) * 3 + (hi - lo).div_ceil(4) * 2;
        assert_eq!(segs.len(), live);
        row("delete range + reuse", n, v, t);
        assert!(max <= 200, "a single call after the range delete visited {max}");
        assert!(v <= 10 * live + 10 * (hi - lo) * 3 + 100, "walk visits {v}");
    }
}

#[test]
fn checkpoint_and_restart_in_the_middle_of_a_batch() {
    const EVERY: usize = 25;
    for n in SIZES {
        let mut sys = system(7);
        let t = Instant::now();
        let mut p = sys.schedule("PARTPSB", RT).unwrap();
        let mut iopcb = vec![0u8; p.mask_len(PcbRef::Io)];
        // The first run loads up to a point past the last checkpoint, then ends (ROLL).
        let stop = n * 5 / 8;
        for i in 0..stop {
            insert_root(&mut sys, &mut p, i, 1);
            if (i + 1) % EVERY == 0 {
                let mut len = 8u32.to_le_bytes();
                let mut id = format!("CK{:06}", i + 1).into_bytes();
                let mut alen = 8u32.to_le_bytes();
                let mut area = ((i + 1) as u64).to_le_bytes();
                assert_eq!(p.call_io(&mut sys, b"CHKP", &mut iopcb, &mut [&mut len, &mut id, &mut alen, &mut area]), Status::OK);
            }
        }
        p.call_io(&mut sys, b"ROLL", &mut iopcb, &mut []);
        assert_eq!(p.abend_code(), Some("U0778"));
        let last = stop / EVERY * EVERY;
        // The restart: XRST names the last checkpoint and gets the saved counter back.
        let mut q = sys.schedule("PARTPSB", RT).unwrap();
        let mut io2 = vec![0u8; q.mask_len(PcbRef::Io)];
        let mut len = 8u32.to_le_bytes();
        let mut id = format!("CK{last:06}").into_bytes();
        let mut alen = 8u32.to_le_bytes();
        let mut area = [0u8; 8];
        assert_eq!(q.call_io(&mut sys, b"XRST", &mut io2, &mut [&mut len, &mut id, &mut alen, &mut area]), Status::OK);
        let next = u64::from_le_bytes(area) as usize;
        assert_eq!(next, last, "the saved counter");
        // Only committed work is there: root `last` was not loaded yet.
        assert_eq!(call(&mut q, &mut sys, b"GU  ", &[ssa(last).as_bytes()], b"").0, Status::GE);
        assert_eq!(call(&mut q, &mut sys, b"GU  ", &[ssa(last - 1).as_bytes()], b"").0, Status::OK);
        for i in next..n {
            insert_root(&mut sys, &mut q, i, 1);
        }
        q.sync_point(&mut sys).unwrap();
        let (segs, v) = walk(&mut q, &mut sys);
        row("checkpoint + restart", n, v, t);
        assert_eq!(segs.len(), n * 2, "every root once, with its item");
        assert!(v <= 10 * segs.len() + 100);
    }
}
