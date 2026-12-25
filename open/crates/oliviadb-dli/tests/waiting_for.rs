// SPDX-License-Identifier: Apache-2.0
//! [`Program::waiting_for`]: the programs a waiting call is blocked by, asked for at any time.

use oliviadb_core::Options;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_dli::{PcbRef, Program, Runtime, Status, System};
use std::sync::Arc;

const DBD: &str = "         DBD   NAME=CTRDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=CTR,PARENT=0,BYTES=12
         FIELD NAME=(CK,SEQ,U),BYTES=4,START=1
";
const PSB: &str = "         PCB   TYPE=DB,DBDNAME=CTRDB,PROCOPT=A,KEYLEN=4
         SENSEG NAME=CTR,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=CTRPSB,CMPAT=YES
";

struct Prog {
    p: Program,
    pcb: Vec<u8>,
}

impl Prog {
    fn call(&mut self, sys: &mut System, func: &[u8], io: &mut [u8], key: Option<u64>) -> Status {
        let ssa = key.map(|k| format!("CTR     (CK      = K{k:03})").into_bytes());
        let ssas: Vec<&[u8]> = ssa.iter().map(|s| s.as_slice()).collect();
        self.p.call(sys, func, PcbRef::Db(0), &mut self.pcb, io, &ssas)
    }

    fn get(&mut self, sys: &mut System, k: u64) -> Status {
        self.call(sys, b"GU  ", &mut [b' '; 12], Some(k))
    }

    fn update(&mut self, sys: &mut System, k: u64) -> Status {
        let mut io = [b' '; 12];
        match self.call(sys, b"GHU ", &mut io, Some(k)) {
            Status::OK => {
                io[11] = b'1';
                self.call(sys, b"REPL", &mut io, None)
            }
            st => st,
        }
    }

    fn waits_for(&self, sys: &System) -> Vec<u64> {
        self.p.waiting_for(sys)
    }
}

fn system() -> System {
    let vfs: Arc<dyn Vfs> = SimVfs::new(1);
    let mut sys = System::open(vfs, "c", Options::tiny()).unwrap();
    sys.define_dbd(DBD).unwrap();
    sys.define_psb(PSB).unwrap();
    let mut p = schedule(&mut sys);
    for k in 0..2 {
        let mut io = format!("K{k:03}{:>8}", 0).into_bytes();
        assert_eq!(p.p.call(&mut sys, b"ISRT", PcbRef::Db(0), &mut p.pcb, &mut io, &[b"CTR      "]), Status::OK);
    }
    p.p.terminate(&mut sys).unwrap();
    sys
}

fn schedule(sys: &mut System) -> Prog {
    let p = sys.schedule("CTRPSB", Runtime::ASCII_BE).unwrap();
    let mut pcb = vec![0u8; 64];
    p.init_mask(PcbRef::Db(0), &mut pcb);
    Prog { p, pcb }
}

fn sorted(mut v: Vec<u64>) -> Vec<u64> {
    v.sort_unstable();
    v
}

#[test]
fn the_holder_is_named_until_it_releases() {
    let mut sys = system();
    let (mut a, mut b) = (schedule(&mut sys), schedule(&mut sys));
    assert_eq!(a.update(&mut sys, 0), Status::OK);
    assert_eq!(b.waits_for(&sys), Vec::<u64>::new(), "no call yet");
    assert_eq!(b.get(&mut sys, 0), Status::WAIT);
    assert_eq!(b.waits_for(&sys), [a.p.id()]);
    assert_eq!(a.waits_for(&sys), Vec::<u64>::new(), "A does not wait");
    a.p.sync_point(&mut sys).unwrap();
    assert_eq!(b.waits_for(&sys), Vec::<u64>::new(), "released: make the call again");
    assert_eq!(b.get(&mut sys, 0), Status::OK);
}

#[test]
fn shared_holders_and_changes_during_the_wait() {
    let mut sys = system();
    let (mut a, mut b, mut c) = (schedule(&mut sys), schedule(&mut sys), schedule(&mut sys));
    assert_eq!(a.get(&mut sys, 0), Status::OK);
    assert_eq!(b.get(&mut sys, 0), Status::OK);
    assert_eq!(c.update(&mut sys, 0), Status::WAIT);
    assert_eq!(c.waits_for(&sys), sorted(vec![a.p.id(), b.p.id()]));
    // A moves its position: its share lock goes, without any request of C.
    assert_eq!(a.get(&mut sys, 1), Status::OK);
    assert_eq!(c.waits_for(&sys), [b.p.id()]);
    b.p.terminate(&mut sys).unwrap();
    assert_eq!(c.waits_for(&sys), Vec::<u64>::new());
    assert_eq!(c.update(&mut sys, 0), Status::OK);
}

/// B waits, C waits behind it. B is named to C while B asks, and no longer once its host
/// has given the call up, however it did.
#[test]
fn a_program_that_gave_up_its_call_is_not_named() {
    type GiveUp = fn(&mut System, Prog) -> Option<Prog>;
    let gave_up: [(&str, GiveUp); 5] = [
        ("another call", |sys, mut b| {
            assert_eq!(b.call(sys, b"XXXX", &mut [b' '; 12], None), Status::AD);
            Some(b)
        }),
        ("sync point", |sys, mut b| {
            b.p.sync_point(sys).unwrap();
            Some(b)
        }),
        ("backout", |sys, mut b| {
            b.p.backout(sys);
            Some(b)
        }),
        ("terminate", |sys, b| {
            b.p.terminate(sys).unwrap();
            None
        }),
        ("dropped", |_, _| None),
    ];
    for (how, give_up) in gave_up {
        let mut sys = system();
        let (mut a, mut b, mut c) = (schedule(&mut sys), schedule(&mut sys), schedule(&mut sys));
        assert_eq!(a.update(&mut sys, 0), Status::OK);
        assert_eq!(b.get(&mut sys, 0), Status::WAIT);
        assert_eq!(c.get(&mut sys, 0), Status::WAIT);
        assert_eq!(c.waits_for(&sys), sorted(vec![a.p.id(), b.p.id()]), "{how}");
        let b = give_up(&mut sys, b);
        assert_eq!(c.waits_for(&sys), [a.p.id()], "{how}");
        a.p.terminate(&mut sys).unwrap();
        assert_eq!(c.get(&mut sys, 0), Status::OK, "{how}: nothing is queued before C");
        drop(b);
    }
}

/// A program that neither calls again nor ends keeps its place: later requests do wait
/// behind it, so it is named.
#[test]
fn a_silent_waiter_still_blocks_and_is_named() {
    let mut sys = system();
    let (mut a, mut b, mut c) = (schedule(&mut sys), schedule(&mut sys), schedule(&mut sys));
    assert_eq!(a.update(&mut sys, 0), Status::OK);
    assert_eq!(b.get(&mut sys, 0), Status::WAIT);
    a.p.terminate(&mut sys).unwrap();
    assert_eq!(c.get(&mut sys, 0), Status::WAIT);
    assert_eq!(c.waits_for(&sys), [b.p.id()]);
}

#[test]
fn ids_are_not_reused_between_systems() {
    let (mut x, mut y) = (system(), system());
    let a = schedule(&mut x).p.id();
    let b = schedule(&mut y).p.id();
    assert_ne!(a, b);
}
