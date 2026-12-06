// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Retrieval calls made with the system shared ([`Program::call_shared`]), as a host that
//! keeps its system behind a reader-writer lock makes them: GU, GN, GNP and their get-hold
//! forms of several programs run at once, every other call and commit point holds the
//! system alone. Isolation must be what it is with one call at a time (program isolation:
//! a program's updates are not available to others until its sync point, and a record a
//! program holds for update is not given to another until then; IMS 15.5 Application
//! Programming, "Program isolation and dynamic enqueue"). Checked with real threads:
//!
//! * retrieval calls of two programs proceed while each holds the system shared;
//! * no dirty read: writers replace a counter with an odd value and then an even one in the
//!   same unit of work, so a committed counter is always even; no reader ever sees an odd
//!   one;
//! * no lost update: every counter ends at twice the number of committed units that
//!   incremented it;
//! * deadlocks (writers holding two counters in either order; a reader on a record a writer
//!   wants) are found: the victim ends with U0777 and loses its unit; none is left waiting.
//!
//! Waits are retries on WAIT (the call's own outcome), never sleeps.

use oliviadb_core::Options;
use oliviadb_core::rng::Rng;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_dli::{PcbRef, Program, Runtime, Status, System};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

const DBD: &str = "         DBD   NAME=SHDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=CTR,PARENT=0,BYTES=12
         FIELD NAME=(CK,SEQ,U),BYTES=4,START=1
";
const PSB: &str = "         PCB   TYPE=DB,DBDNAME=SHDB,PROCOPT=A,KEYLEN=4
         SENSEG NAME=CTR,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=SHPSB,CMPAT=YES
";
const RT: Runtime = Runtime::ASCII_BE;
const KEYS: u64 = 4;

fn ssa(k: u64) -> Vec<u8> {
    format!("CTR     (CK      = K{k:03})").into_bytes()
}

fn rec(k: u64, v: u64) -> Vec<u8> {
    format!("K{k:03}{v:>8}").into_bytes()
}

fn value(io: &[u8]) -> u64 {
    String::from_utf8_lossy(&io[4..12]).trim().parse().unwrap()
}

fn system() -> Arc<RwLock<System>> {
    let v: Arc<dyn Vfs> = SimVfs::new(5);
    let mut sys = System::open(v, "sh", Options::tiny()).unwrap();
    sys.define_dbd(DBD).unwrap();
    sys.define_psb(PSB).unwrap();
    let mut p = sys.schedule("SHPSB", RT).unwrap();
    let mut pcb = mask(&p);
    for k in 0..KEYS {
        assert_eq!(p.call(&mut sys, b"ISRT", PcbRef::Db(0), &mut pcb, &mut rec(k, 0), &[b"CTR      "]), Status::OK);
    }
    p.terminate(&mut sys).unwrap();
    Arc::new(RwLock::new(sys))
}

fn mask(p: &Program) -> Vec<u8> {
    let mut m = vec![0u8; p.mask_len(PcbRef::Db(0))];
    p.init_mask(PcbRef::Db(0), &mut m);
    m
}

/// One call as the in-process library makes it: shared when it is a retrieval call, else
/// alone; repeated while it returns WAIT.
fn call(sys: &RwLock<System>, p: &mut Program, pcb: &mut [u8], func: &[u8; 4], io: &mut [u8], ssas: &[&[u8]]) -> Status {
    let t0 = Instant::now();
    loop {
        let shared = p.call_shared(&sys.read().unwrap(), func, PcbRef::Db(0), pcb, io, ssas);
        let st = match shared {
            Some(st) => st,
            None => p.call(&mut sys.write().unwrap(), func, PcbRef::Db(0), pcb, io, ssas),
        };
        if st != Status::WAIT {
            return st;
        }
        assert!(t0.elapsed() < Duration::from_secs(60), "a call waited a minute: a stall");
        std::thread::yield_now();
    }
}

#[test]
fn retrieval_calls_share_the_system() {
    let sys = system();
    let mut a = sys.write().unwrap().schedule("SHPSB", RT).unwrap();
    let mut b = sys.write().unwrap().schedule("SHPSB", RT).unwrap();
    let (mut ma, mut mb) = (mask(&a), mask(&b));
    // Updates are not made shared.
    assert!(a.call_shared(&sys.read().unwrap(), b"REPL", PcbRef::Db(0), &mut ma, &mut rec(0, 1), &[]).is_none());
    assert!(a.call_shared(&sys.read().unwrap(), b"ISRT", PcbRef::Db(0), &mut ma, &mut rec(9, 1), &[b"CTR      "]).is_none());
    // A holds the system shared for its GHU of K000 while B, on another thread, makes its GN
    // under its own shared hold: B is not kept out (it ends while A's hold lasts).
    let held = sys.read().unwrap();
    let mut io = vec![b' '; 12];
    assert_eq!(a.call_shared(&held, b"GHU ", PcbRef::Db(0), &mut ma, &mut io, &[&ssa(0)]), Some(Status::OK));
    let s2 = sys.clone();
    let t = std::thread::spawn(move || {
        let mut io = vec![b' '; 12];
        let st = b.call_shared(&s2.read().unwrap(), b"GN  ", PcbRef::Db(0), &mut mb, &mut io, &[b"CTR      "]);
        (st, String::from_utf8_lossy(&io[..4]).to_string())
    });
    let t0 = Instant::now();
    while !t.is_finished() {
        assert!(t0.elapsed() < Duration::from_secs(30), "B's shared call did not run beside A's hold");
        std::thread::yield_now();
    }
    // B's GN reached K000, which A holds for update: it waits, having changed nothing.
    assert_eq!(t.join().unwrap(), (Some(Status::WAIT), "    ".to_string()));
    drop(held);
}

#[test]
fn threads_read_no_dirty_data_and_lose_no_update() {
    let sys = system();
    let commits: Arc<Vec<AtomicU64>> = Arc::new((0..KEYS).map(|_| AtomicU64::new(0)).collect());
    let deadlocks = Arc::new(AtomicU64::new(0));
    let mut threads = vec![];
    for w in 0..8u64 {
        let (sys, commits, deadlocks) = (sys.clone(), commits.clone(), deadlocks.clone());
        threads.push(std::thread::spawn(move || {
            let mut r = Rng::new(100 + w);
            let mut p = sys.write().unwrap().schedule("SHPSB", RT).unwrap();
            let mut pcb = mask(&p);
            for _ in 0..150 {
                if w % 2 == 0 {
                    // A reader: a GU of one counter, then a sweep to the end. A reader on a
                    // record a writer wants, wanting the writer's, is in a deadlock too.
                    let mut io = vec![b' '; 12];
                    let k = r.below(KEYS);
                    let mut st = call(&sys, &mut p, &mut pcb, b"GU  ", &mut io, &[&ssa(k)]);
                    while st == Status::OK {
                        assert_eq!(value(&io) % 2, 0, "a reader saw an uncommitted value");
                        st = call(&sys, &mut p, &mut pcb, b"GN  ", &mut io, &[b"CTR      "]);
                    }
                    if st == Status::DEADLOCK {
                        assert_eq!(p.abend_code(), Some("U0777"));
                        deadlocks.fetch_add(1, Ordering::Relaxed);
                        p = sys.write().unwrap().schedule("SHPSB", RT).unwrap();
                        pcb = mask(&p);
                        continue;
                    }
                    assert_eq!(st, Status::GB);
                    continue;
                }
                // A writer: two counters in a unit, in either order; each to v+1, then v+2.
                let (k1, k2) = (r.below(KEYS), r.below(KEYS));
                let ks: Vec<u64> = if k1 == k2 { vec![k1] } else { vec![k1, k2] };
                let mut lost = false;
                for &k in &ks {
                    let mut io = vec![b' '; 12];
                    let st = call(&sys, &mut p, &mut pcb, b"GHU ", &mut io, &[&ssa(k)]);
                    if st == Status::DEADLOCK {
                        lost = true;
                        break;
                    }
                    assert_eq!(st, Status::OK);
                    let v = value(&io);
                    for step in 1..=2 {
                        assert_eq!(call(&sys, &mut p, &mut pcb, b"REPL", &mut rec(k, v + step), &[]), Status::OK);
                    }
                }
                if lost {
                    // The deadlock victim: U0777, its unit backed out. Schedule anew.
                    assert_eq!(p.abend_code(), Some("U0777"));
                    deadlocks.fetch_add(1, Ordering::Relaxed);
                    p = sys.write().unwrap().schedule("SHPSB", RT).unwrap();
                    pcb = mask(&p);
                    continue;
                }
                p.sync_point(&mut sys.write().unwrap()).unwrap();
                for &k in &ks {
                    commits[k as usize].fetch_add(1, Ordering::Relaxed);
                }
            }
            p.terminate(&mut sys.write().unwrap()).unwrap();
        }));
    }
    for t in threads {
        t.join().unwrap();
    }
    let mut p = sys.write().unwrap().schedule("SHPSB", RT).unwrap();
    let mut pcb = mask(&p);
    for k in 0..KEYS {
        let mut io = vec![b' '; 12];
        assert_eq!(call(&sys, &mut p, &mut pcb, b"GU  ", &mut io, &[&ssa(k)]), Status::OK);
        assert_eq!(value(&io), 2 * commits[k as usize].load(Ordering::Relaxed), "K{k:03}: an update was lost");
    }
    eprintln!("deadlocks found: {}", deadlocks.load(Ordering::Relaxed));
}
