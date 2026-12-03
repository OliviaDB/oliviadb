// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Program isolation under concurrency: several programs scheduled on one system, their
//! calls interleaved by a seeded scheduler. Each program increments counters with
//! GHU + REPL, reads them with GU, takes checkpoints and ends normally or abnormally. A
//! call that needs a lock another program holds returns WAIT and is retried later;
//! deadlock victims end with U0777 (or get BC after INIT STATUS GROUPB) and lose their
//! uncommitted increments. Checked throughout:
//!
//! * no lost update: every counter equals the number of committed increments;
//! * no dirty read: a GU sees the committed value plus the reader's own uncommitted
//!   increments, never another program's;
//! * no stall: a program waits only for one that can proceed (the scheduler never finds
//!   every program waiting).

use oliviadb_core::Options;
use oliviadb_core::rng::Rng;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_dli::{PcbRef, Program, Runtime, Status, System};
use std::collections::HashMap;
use std::sync::Arc;

const DBD: &str = "         DBD   NAME=CTRDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=CTR,PARENT=0,BYTES=12
         FIELD NAME=(CK,SEQ,U),BYTES=4,START=1
";
const PSB: &str = "         PCB   TYPE=DB,DBDNAME=CTRDB,PROCOPT=A,KEYLEN=4
         SENSEG NAME=CTR,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=CTRPSB,CMPAT=YES
";

fn ssa(k: u64) -> Vec<u8> {
    format!("CTR     (CK      = K{k:03})").into_bytes()
}

fn value(io: &[u8]) -> u64 {
    String::from_utf8_lossy(&io[4..12]).trim().parse().unwrap_or(0)
}

#[derive(PartialEq)]
enum Step {
    /// Read counter k (GU).
    Read(u64),
    /// Increment counter k: GHU (then REPL).
    Hold(u64),
    Repl(u64, u64),
    Chkp,
    End,
    Abort,
}

struct Prog {
    p: Program,
    pcb: Vec<u8>,
    iopcb: Vec<u8>,
    pending: HashMap<u64, u64>,
    next: Option<Step>,
    left: usize,
    done: bool,
}

fn run(seed: u64) -> (u64, u64, u64) {
    let mut r = Rng::new(seed);
    let vfs = SimVfs::new(seed);
    let v: Arc<dyn Vfs> = vfs.clone();
    let mut sys = System::open(v, "c", Options::tiny()).unwrap();
    sys.define_dbd(DBD).unwrap();
    sys.define_psb(PSB).unwrap();
    let nkeys = 2 + r.below(4);
    // Initial counters.
    {
        let mut p = sys.schedule("CTRPSB", Runtime::ASCII_BE).unwrap();
        let mut pcb = vec![0u8; 64];
        p.init_mask(PcbRef::Db(0), &mut pcb);
        for k in 0..nkeys {
            let mut io = format!("K{k:03}{:>8}", 0).into_bytes();
            assert_eq!(p.call(&mut sys, b"ISRT", PcbRef::Db(0), &mut pcb, &mut io, &[b"CTR      "]), Status::OK);
        }
        p.terminate(&mut sys).unwrap();
    }
    let mut committed: HashMap<u64, u64> = (0..nkeys).map(|k| (k, 0)).collect();
    let nprog = 2 + r.below(3) as usize;
    let new_prog = |sys: &mut System, r: &mut Rng| {
        let p = sys.schedule("CTRPSB", Runtime::ASCII_BE).unwrap();
        let mut pcb = vec![0u8; 64];
        p.init_mask(PcbRef::Db(0), &mut pcb);
        let mut iopcb = vec![0u8; 48];
        p.init_mask(PcbRef::Io, &mut iopcb);
        Prog { p, pcb, iopcb, pending: HashMap::new(), next: None, left: 5 + r.below(20) as usize, done: false }
    };
    let mut progs: Vec<Prog> = (0..nprog).map(|_| new_prog(&mut sys, &mut r)).collect();
    let (mut waits, mut deadlocks, mut commits) = (0u64, 0u64, 0u64);
    let mut stalled_rounds = 0;
    for _round in 0..4000 {
        let live: Vec<usize> = (0..progs.len()).filter(|&i| !progs[i].done).collect();
        if live.is_empty() {
            break;
        }
        let i = live[r.below(live.len() as u64) as usize];
        let pr = &mut progs[i];
        if pr.next.is_none() {
            pr.next = Some(if pr.left == 0 {
                if r.chance(1, 5) { Step::Abort } else { Step::End }
            } else {
                pr.left -= 1;
                match r.below(10) {
                    0..=3 => Step::Read(r.below(nkeys)),
                    4..=8 => Step::Hold(r.below(nkeys)),
                    _ => Step::Chkp,
                }
            });
        }
        let step = pr.next.take().unwrap();
        let mut io = vec![b' '; 12];
        let st = match &step {
            Step::Read(k) => pr.p.call(&mut sys, b"GU  ", PcbRef::Db(0), &mut pr.pcb, &mut io, &[&ssa(*k)]),
            Step::Hold(k) => pr.p.call(&mut sys, b"GHU ", PcbRef::Db(0), &mut pr.pcb, &mut io, &[&ssa(*k)]),
            Step::Repl(k, v) => {
                let mut d = format!("K{k:03}{v:>8}").into_bytes();
                pr.p.call(&mut sys, b"REPL", PcbRef::Db(0), &mut pr.pcb, &mut d, &[])
            }
            Step::Chkp => {
                let mut id = b"CHKPT001".to_vec();
                pr.p.call_io(&mut sys, b"CHKP", &mut pr.iopcb, &mut [&mut id])
            }
            Step::End | Step::Abort => Status::OK,
        };
        if st == Status::WAIT {
            waits += 1;
            pr.next = Some(step);
            stalled_rounds += 1;
            assert!(stalled_rounds < 200, "seed {seed}: programs stall");
            continue;
        }
        stalled_rounds = 0;
        if st == Status::DEADLOCK || st == Status::BC {
            deadlocks += 1;
            assert!(pr.p.abend_code() == Some("U0777") || st == Status::BC);
            pr.pending.clear();
            if st == Status::DEADLOCK {
                let old = std::mem::replace(&mut progs[i], new_prog(&mut sys, &mut r));
                old.p.abort();
            }
            continue;
        }
        match step {
            Step::Read(k) => {
                assert_eq!(st, Status::OK);
                let want = committed[&k] + pr.pending.get(&k).copied().unwrap_or(0);
                assert_eq!(
                    value(&io),
                    want,
                    "seed {seed}: GU of K{k:03} saw {} (committed {}, own {})",
                    value(&io),
                    committed[&k],
                    pr.pending.get(&k).copied().unwrap_or(0)
                );
            }
            Step::Hold(k) => {
                assert_eq!(st, Status::OK);
                let v = value(&io);
                assert_eq!(v, committed[&k] + pr.pending.get(&k).copied().unwrap_or(0), "seed {seed}: GHU saw another program's update");
                pr.next = Some(Step::Repl(k, v + 1));
            }
            Step::Repl(k, _) => {
                assert_eq!(st, Status::OK);
                *pr.pending.entry(k).or_default() += 1;
            }
            Step::Chkp => {
                assert_eq!(st, Status::OK);
                for (k, n) in pr.pending.drain() {
                    *committed.get_mut(&k).unwrap() += n;
                }
                commits += 1;
            }
            Step::End => {
                let old = std::mem::replace(&mut progs[i], new_prog(&mut sys, &mut r));
                old.p.terminate(&mut sys).unwrap();
                for (k, n) in old.pending {
                    *committed.get_mut(&k).unwrap() += n;
                }
                commits += 1;
                if r.chance(1, 3) {
                    progs[i].done = true;
                }
            }
            Step::Abort => {
                let old = std::mem::replace(&mut progs[i], new_prog(&mut sys, &mut r));
                old.p.abort();
                if r.chance(1, 3) {
                    progs[i].done = true;
                }
            }
        }
    }
    // End everyone and check the committed counters.
    for pr in progs {
        if !pr.done {
            pr.p.terminate(&mut sys).unwrap();
            for (k, n) in pr.pending {
                *committed.get_mut(&k).unwrap() += n;
            }
        }
    }
    let mut p = sys.schedule("CTRPSB", Runtime::ASCII_BE).unwrap();
    let mut pcb = vec![0u8; 64];
    p.init_mask(PcbRef::Db(0), &mut pcb);
    for k in 0..nkeys {
        let mut io = vec![b' '; 12];
        assert_eq!(p.call(&mut sys, b"GU  ", PcbRef::Db(0), &mut pcb, &mut io, &[&ssa(k)]), Status::OK);
        assert_eq!(value(&io), committed[&k], "seed {seed}: lost update on K{k:03}");
    }
    p.abort();
    (waits, deadlocks, commits)
}

#[test]
fn concurrent_programs_are_isolated() {
    let (mut w, mut d, mut c) = (0, 0, 0);
    for seed in 1..=60 {
        let (a, b, x) = run(seed);
        w += a;
        d += b;
        c += x;
    }
    assert!(w > 100 && d > 10 && c > 200, "waits {w}, deadlocks {d}, commits {c}");
}
