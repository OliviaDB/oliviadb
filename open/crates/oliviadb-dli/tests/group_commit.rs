// SPDX-License-Identifier: Apache-2.0
//! Group commit of DL/I sync points (`oliviadb_dli::gsync`): programs write their units of
//! work without syncing the log, one sync makes every commit before it durable, and a
//! program's locks are kept until its commit is durable.
//!
//! Expectations are durability and isolation themselves: every sync point the host was told
//! is durable survives a power loss (SimVfs drops whatever was not synced); a program that
//! asks for a segment another program changed in a commit not yet durable waits for it
//! (program isolation: a program's updates are not available to others until its sync
//! point, IMS 15.5 Application Programming, "Program isolation and dynamic enqueue").

use oliviadb_core::Options;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_dli::{PcbRef, Program, Runtime, Status, System};
use std::sync::{Arc, Mutex};

const RT: Runtime = Runtime::ASCII_BE;
const DBD: &str = "         DBD   NAME=GCDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=REC,PARENT=0,BYTES=8
         FIELD NAME=(RK,SEQ,U),BYTES=4,START=1
";
const PSB: &str = "         PCB   TYPE=DB,DBDNAME=GCDB,PROCOPT=A,KEYLEN=4
         SENSEG NAME=REC,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=GCPSB
";

/// The system on the store; its library (the DBD and PSB) is defined at every open, as a
/// host loads its library.
fn open(v: &Arc<SimVfs>) -> Arc<Mutex<System>> {
    let vfs: Arc<dyn Vfs> = v.clone();
    let mut sys = System::open(vfs, "gc", Options::tiny()).unwrap();
    sys.define_dbd(DBD).unwrap();
    sys.define_psb(PSB).unwrap();
    Arc::new(Mutex::new(sys))
}

struct Prog {
    p: Program,
    mask: Vec<u8>,
}

fn schedule(sys: &Mutex<System>) -> Prog {
    let mut p = sys.lock().unwrap().schedule("GCPSB", RT).unwrap();
    p.set_group_commit(true);
    let mut mask = vec![0u8; p.mask_len(PcbRef::Db(0))];
    p.init_mask(PcbRef::Db(0), &mut mask);
    Prog { p, mask }
}

impl Prog {
    fn call(&mut self, sys: &Mutex<System>, func: &str, ssa: &str, data: &str) -> Status {
        let mut io = format!("{data:<8}").into_bytes();
        let s = format!("{ssa:<9}").into_bytes();
        self.p.call(&mut sys.lock().unwrap(), format!("{func:<4}").as_bytes(), PcbRef::Db(0), &mut self.mask, &mut io, &[s.as_slice()])
    }
    /// A sync point written, not yet waited on.
    fn commit(&mut self, sys: &Mutex<System>) -> oliviadb_dli::gsync::PendingSync {
        self.p.sync_point(&mut sys.lock().unwrap()).unwrap();
        self.p.take_pending_sync().expect("a commit left to the host")
    }
    fn settle(&mut self, sys: &Mutex<System>, pending: oliviadb_dli::gsync::PendingSync) {
        pending.wait(sys).unwrap();
        self.p.after_durable(&mut sys.lock().unwrap());
    }
}

#[test]
fn one_log_sync_makes_the_commits_before_it_durable() {
    let v = SimVfs::new(11);
    let sys = open(&v);
    let (mut a, mut b) = (schedule(&sys), schedule(&sys));
    assert_eq!(a.call(&sys, "ISRT", "REC", "A001"), Status::OK);
    assert_eq!(b.call(&sys, "ISRT", "REC", "B001"), Status::OK);
    let (pa, pb) = (a.commit(&sys), b.commit(&sys));
    a.settle(&sys, pa);
    b.settle(&sys, pb);
    // B's commit was in the log before A's sync started: that one sync covered both.
    assert_eq!(sys.lock().unwrap().group_syncs(0), 1);
    drop((a, b));
    v.crash();
    let sys = open(&v);
    let mut c = schedule(&sys);
    assert_eq!(c.call(&sys, "GU", "REC     (RK      = A001)", ""), Status::OK);
    assert_eq!(c.call(&sys, "GU", "REC     (RK      = B001)", ""), Status::OK);
}

#[test]
fn a_program_waits_for_a_commit_that_is_not_yet_durable() {
    let v = SimVfs::new(12);
    let sys = open(&v);
    let (mut a, mut b) = (schedule(&sys), schedule(&sys));
    assert_eq!(a.call(&sys, "ISRT", "REC", "A001"), Status::OK);
    let pa = a.commit(&sys);
    // A's update is written but not durable: A still holds its lock.
    assert_eq!(b.call(&sys, "GHU", "REC     (RK      = A001)", ""), Status::WAIT);
    a.settle(&sys, pa);
    assert_eq!(b.call(&sys, "GHU", "REC     (RK      = A001)", ""), Status::OK);
}

#[test]
fn a_duplicate_insert_waits_for_a_commit_that_is_not_yet_durable_and_never_sees_a_failed_sync() {
    // 1. While A's group-commit insert is not yet durable, A still holds its lock: another
    //    program inserting the same unique root key must WAIT, never receive II early.
    let v = SimVfs::new(13);
    let sys = open(&v);
    let (mut a, mut b) = (schedule(&sys), schedule(&sys));
    assert_eq!(a.call(&sys, "ISRT", "REC", "A001"), Status::OK);
    let pa = a.commit(&sys);
    assert_eq!(b.call(&sys, "ISRT", "REC", "A001"), Status::WAIT, "ISRT returned II before A's commit was durable");
    a.settle(&sys, pa);
    assert_eq!(b.call(&sys, "ISRT", "REC", "A001"), Status::II);

    // 2. If A's log sync fails, the store is poisoned so B never receives II for a commit
    //    that may not survive.
    let v = SimVfs::new(14);
    let sys = open(&v);
    let (mut a, mut b) = (schedule(&sys), schedule(&sys));
    assert_eq!(a.call(&sys, "ISRT", "REC", "A002"), Status::OK);
    let pa = a.commit(&sys);
    v.power_off_after(Some(0));
    assert!(pa.wait(&sys).is_err(), "sync must fail after power off");
    a.p.after_durable(&mut sys.lock().unwrap());
    let st = b.call(&sys, "ISRT", "REC", "A002");
    assert_ne!(st, Status::II, "must never return II for a commit whose sync failed");
}

#[test]
fn every_acknowledged_sync_point_survives_a_power_loss() {
    for seed in 0..20u64 {
        let v = SimVfs::new(100 + seed);
        let sys = open(&v);
        let acked: Arc<Mutex<Vec<String>>> = Arc::default();
        let threads: Vec<_> = (0..4)
            .map(|t| {
                let (sys, acked) = (sys.clone(), acked.clone());
                std::thread::spawn(move || {
                    let mut p = schedule(&sys);
                    for i in 0..25 {
                        let k = format!("{t}{i:03}");
                        if p.call(&sys, "ISRT", "REC", &k) != Status::OK {
                            return;
                        }
                        let ok = p.p.sync_point(&mut sys.lock().unwrap()).is_ok();
                        let durable = match p.p.take_pending_sync() {
                            Some(pending) => {
                                let r = pending.wait(&sys).is_ok();
                                p.p.after_durable(&mut sys.lock().unwrap());
                                r
                            }
                            None => ok,
                        };
                        if !(ok && durable) {
                            return;
                        }
                        acked.lock().unwrap().push(k);
                    }
                })
            })
            .collect();
        // Power goes off part way through: later writes and syncs fail.
        v.power_off_after(Some(40 + seed * 7));
        for t in threads {
            t.join().unwrap();
        }
        v.crash();
        let sys = open(&v);
        let mut c = schedule(&sys);
        for k in acked.lock().unwrap().iter() {
            assert_eq!(c.call(&sys, "GU", &format!("REC     (RK      = {k})"), ""), Status::OK, "seed {seed}: {k} was acknowledged durable");
        }
    }
}
