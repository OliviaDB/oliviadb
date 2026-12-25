// SPDX-License-Identifier: Apache-2.0
//! `Engine::call_now`, the first attempt of a call without waiting (the network server runs
//! it on the task that received the call), against `Engine::call` alone:
//!
//! * a retrieval that needs no wait gets the answer `call` gives;
//! * a retrieval that has to wait gets `None`, and `call` afterwards (the same areas, the
//!   mask already applied) ends with the status, I/O area, PCB mask and lock table that
//!   `call` alone gives: the wait-for edge is not registered twice, the positional locks
//!   given up while waiting are the same;
//! * a deadlock closed by the attempt without waiting chooses the same victim;
//! * an inline retrieval never passes a program that holds or waits for the record: a
//!   program that needs the record another one updated waits until the holder's commit
//!   point and then sees the committed data (program isolation: IMS 15 Database
//!   Administration, SC27-6784-00, chapter 15, "Locking to provide program isolation", PDF
//!   p.191, the page `tests/engine.rs` relies on);
//! * calls that may block (writes, the I/O PCB) are never run by `call_now`.
//!
//! Waits are observed in the lock table (`waits_seen`), not with sleeps.
#![allow(clippy::type_complexity)]

use oliviadb_core::Options as DbOptions;
use oliviadb_core::sim::SimVfs;
use oliviadb_dli::{Runtime, Status, System};
use oliviadb_dli_serve::{Batch, Called, Engine, Options, Scheduled};
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

const DBD: &str = "         DBD   NAME=CTRDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=CTR,PARENT=0,BYTES=12
         FIELD NAME=(CK,SEQ,U),BYTES=4,START=1
";
const PSB: &str = "         PCB   TYPE=DB,DBDNAME=CTRDB,PROCOPT=A,KEYLEN=4
         SENSEG NAME=CTR,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=CTRPSB,CMPAT=YES
";

const RT: Runtime = Runtime::ASCII_BE;

fn engine() -> Arc<Engine> {
    let dir = std::env::temp_dir().join(format!("olv-callnow-lib-{}-{}", std::process::id(), rand_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("ctrdb.dbd"), DBD).unwrap();
    std::fs::write(dir.join("ctrpsb.psb"), PSB).unwrap();
    let sys = System::open(SimVfs::new(7), "sys", DbOptions::default()).unwrap();
    let e = Engine::new(sys, Options { libraries: vec![dir.clone()], ..Options::default() }).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    // Three records, K001 to K003, committed.
    let mut p = sched(&e, Batch::default());
    for k in 1..=3 {
        let mut a = vec![format!("K{k:03}00000000").into_bytes(), b"CTR      ".to_vec()];
        assert_eq!(call(&e, &mut p, b"ISRT", &mut a).status, Status::OK);
    }
    e.commit(&mut p, true, None).unwrap();
    e
}

fn rand_tag() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    N.fetch_add(1, Ordering::Relaxed)
}

fn sched(e: &Arc<Engine>, b: Batch) -> Scheduled {
    e.schedule("CTRPSB", RT, b).unwrap()
}

fn call(e: &Engine, p: &mut Scheduled, f: &[u8], areas: &mut [Vec<u8>]) -> Called {
    e.call(p, f, 1, None, areas, None).unwrap()
}

fn q(k: u64) -> Vec<u8> {
    format!("CTR     (CK      = K{k:03})").into_bytes()
}

fn update(e: &Engine, p: &mut Scheduled, k: u64, v: u64) {
    let mut a = vec![vec![0u8; 12], q(k)];
    assert_eq!(call(e, p, b"GHU ", &mut a).status, Status::OK);
    let mut a = vec![format!("K{k:03}{v:08}").into_bytes()];
    assert_eq!(call(e, p, b"REPL", &mut a).status, Status::OK);
}

fn value(io: &[u8]) -> u64 {
    String::from_utf8_lossy(&io[4..12]).trim().parse().unwrap()
}

fn committed(e: &Arc<Engine>, k: u64) -> u64 {
    let mut p = sched(e, Batch::default());
    let mut a = vec![vec![0u8; 12], q(k)];
    assert_eq!(call(e, &mut p, b"GU  ", &mut a).status, Status::OK);
    e.commit(&mut p, true, None).unwrap();
    value(&a[0])
}

fn answer<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> mpsc::Receiver<T> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx
}

fn within<T>(rx: &mpsc::Receiver<T>) -> T {
    rx.recv_timeout(Duration::from_secs(30)).expect("the waiting call was not answered")
}

fn waits(e: &Engine) -> u64 {
    e.read_system(|s| s.locks.waits_seen())
}

fn until_waits(e: &Engine, n: u64) {
    let t0 = Instant::now();
    while waits(e) < n {
        assert!(t0.elapsed() < Duration::from_secs(30), "no program waited");
        std::thread::yield_now();
    }
}

fn snapshot(e: &Engine) -> String {
    e.read_system(|s| s.locks.snapshot_by_order())
}

fn groupb(e: &Engine, p: &mut Scheduled) {
    let mut a = vec![b"\x00\x11\x00\x00STATUS GROUPB".to_vec()];
    assert_eq!(e.call(p, b"INIT", 0, None, &mut a, None).unwrap().status, Status::OK);
}

fn outcome(c: &Called) -> (Status, Option<String>, Option<String>, usize) {
    (c.status, c.abend.clone(), c.error.clone(), c.io_used)
}

/// GU and GHU of K002, then GN to the end of the database (GB), on a fresh engine: each
/// call's status, I/O area and PCB mask, and the lock table at the end.
fn retrievals(inline: bool) -> (Vec<((Status, Option<String>, Option<String>, usize), Vec<u8>, Vec<u8>)>, String) {
    let e = engine();
    let mut a = sched(&e, Batch::default());
    let mut out = vec![];
    let mut run = |f: &[u8], ssa: Vec<u8>| {
        let mut x = vec![vec![0u8; 12], ssa];
        let c = if inline { e.call_now(&mut a, f, 1, None, &mut x).unwrap().expect("no wait") } else { call(&e, &mut a, f, &mut x) };
        out.push((outcome(&c), x[0].clone(), a.masks[1].clone()));
        c.status
    };
    run(b"GU  ", q(2));
    run(b"GHU ", q(2));
    while run(b"GN  ", b"CTR      ".to_vec()) == Status::OK {}
    let locks = snapshot(&e);
    (out, locks)
}

#[test]
fn a_retrieval_without_a_wait_gets_the_answer_call_gives() {
    let alone = retrievals(false);
    let tried = retrievals(true);
    assert_eq!(tried, alone);
    assert_eq!(alone.0.last().unwrap().0.0, Status::GB);
    assert_eq!(alone.0.len(), 4);
}

#[test]
fn calls_that_may_block_are_never_run_inline() {
    let e = engine();
    let mut a = sched(&e, Batch::default());
    let before = snapshot(&e);
    // Every call of the I/O PCB (sync points, CHKP, INIT ...).
    for f in [&b"CHKP"[..], b"SYNC", b"GU  "] {
        let mut x = vec![vec![0u8; 16]];
        assert!(e.call_now(&mut a, f, 0, None, &mut x).unwrap().is_none());
    }
    assert_eq!(snapshot(&e), before);
    e.commit(&mut a, true, None).unwrap();
}

/// ISRT, REPL and DLET change the program's unit of work in memory only (the log is written
/// at its sync point): tried without waiting they give the answer `call` gives, and a
/// sync point is never run so.
#[test]
fn a_write_tried_without_waiting_gets_the_answer_call_gives() {
    let run = |inline: bool| {
        let e = engine();
        let mut a = sched(&e, Batch::default());
        let mut out = vec![];
        let steps: [(&[u8], Vec<Vec<u8>>); 3] =
            [(b"ISRT", vec![b"K00900000000".to_vec(), b"CTR      ".to_vec()]), (b"GHU ", vec![vec![0u8; 12], q(9)]), (b"DLET", vec![b"K00900000000".to_vec()])];
        for (f, mut x) in steps {
            let c = if inline {
                assert!(e.may_try(&a, f, 1));
                e.call_now(&mut a, f, 1, None, &mut x).unwrap().expect("no wait")
            } else {
                e.call(&mut a, f, 1, None, &mut x, None).unwrap()
            };
            out.push((c.status, x[0].clone()));
        }
        let mut x = vec![vec![0u8; 12], q(9)];
        out.push((call(&e, &mut a, b"GU  ", &mut x).status, vec![]));
        e.commit(&mut a, true, None).unwrap();
        out
    };
    let (alone, tried) = (run(false), run(true));
    assert_eq!(tried, alone);
    assert_eq!(alone[0].0, Status::OK);
    assert_eq!(alone[2].0, Status::OK);
    assert_eq!(alone[3].0, Status::GE, "the delete took the segment out again");
}

/// B holds a positional lock on K002 (GU), then asks for K001, which A updated: B waits
/// until A's commit point. `inline`: B's request goes through `call_now` first (`None`),
/// then `call` with the same areas. Returns the lock table while B waits, and B's answer.
fn lock_wait(inline: bool) -> (String, u64, (Status, Option<String>, Option<String>, usize), Vec<u8>, Vec<u8>, u64) {
    let e = engine();
    let mut a = sched(&e, Batch::default());
    let mut b = sched(&e, Batch::default());
    update(&e, &mut a, 1, 11);
    let mut x = vec![vec![0u8; 12], q(2)];
    assert_eq!(call(&e, &mut b, b"GU  ", &mut x).status, Status::OK);
    let w0 = waits(&e);
    let mut io = vec![vec![0u8; 12], q(1)];
    let attempts = if inline {
        assert!(e.call_now(&mut b, b"GHU ", 1, None, &mut io).unwrap().is_none());
        2
    } else {
        1
    };
    let e2 = e.clone();
    let t = answer(move || {
        let c = e2.call(&mut b, b"GHU ", 1, None, &mut io, None).unwrap();
        let mask = b.masks[1].clone();
        (c, io, mask, b)
    });
    // Each attempt that had to wait counts once: `call_now`'s, then `call`'s own.
    until_waits(&e, w0 + attempts);
    let waiting = snapshot(&e);
    let seen = waits(&e) - w0;
    e.commit(&mut a, true, None).unwrap();
    let (c, io, mask, mut b) = within(&t);
    e.commit(&mut b, true, None).unwrap();
    (waiting, seen, outcome(&c), io[0].clone(), mask, committed(&e, 1))
}

#[test]
fn a_lock_wait_tried_first_without_waiting_ends_as_call_alone() {
    let alone = lock_wait(false);
    let tried = lock_wait(true);
    // The same lock table while B waits: one edge (B waits for A), B's positional lock on
    // K002 given up by the waiting request in both.
    assert_eq!(tried.0, alone.0);
    assert!(alone.0.contains("(1 edges)"), "{}", alone.0);
    eprintln!("lock table while B waits:\n{}", alone.0);
    // waits_seen counts attempts that waited: the attempt without waiting is one more.
    assert_eq!((alone.1, tried.1), (1, 2));
    // The same answer: status, I/O area (A's committed update), PCB mask.
    assert_eq!((&tried.2, &tried.3, &tried.4, tried.5), (&alone.2, &alone.3, &alone.4, alone.5));
    assert_eq!(value(&alone.3), 11);
    assert_eq!(alone.2.0, Status::OK);
}

/// A deadlock: B (INIT STATUS GROUPB, dynamic backout) updated K002 and waits for K001,
/// which A updated; A then asks for K002 and closes the cycle. The victim is B (waiting,
/// prepared for BC; see docs/engineering-notes.md); A gets K002 as committed. `inline`: A's request
/// goes through `call_now` first.
fn deadlock(inline: bool) -> ((Status, Option<String>, u64), (Status, Option<String>), (u64, u64)) {
    let e = engine();
    let mut a = sched(&e, Batch::default());
    let mut b = sched(&e, Batch { bko: true, disk_log: true });
    groupb(&e, &mut b);
    update(&e, &mut a, 1, 11);
    update(&e, &mut b, 2, 22);
    let w0 = waits(&e);
    let e2 = e.clone();
    let tb = answer(move || {
        let mut io = vec![vec![0u8; 12], q(1)];
        let c = call(&e2, &mut b, b"GHU ", &mut io);
        (c.status, c.abend, b)
    });
    until_waits(&e, w0 + 1);
    let waiting = snapshot(&e);
    assert!(waiting.contains("(1 edges)"), "{waiting}");
    let mut io = vec![vec![0u8; 12], q(2)];
    let inline_victim = if inline {
        assert!(e.call_now(&mut a, b"GHU ", 1, None, &mut io).unwrap().is_none());
        // B can consume its victim marker as soon as A's attempt wakes it. Observe B's
        // answer before resuming A, so only the inline attempt could have chosen B.
        Some(within(&tb))
    } else {
        None
    };
    let e3 = e.clone();
    let ta = answer(move || {
        let c = e3.call(&mut a, b"GHU ", 1, None, &mut io, None).unwrap();
        (c.status, c.abend, value(&io[0]), a)
    });
    let (st, abend, v, mut a) = within(&ta);
    let (bst, babend, b) = inline_victim.unwrap_or_else(|| within(&tb));
    e.commit(&mut a, true, None).unwrap();
    drop(b);
    ((st, abend, v), (bst, babend), (committed(&e, 1), committed(&e, 2)))
}

#[test]
fn a_deadlock_closed_without_waiting_chooses_the_same_victim() {
    let alone = deadlock(false);
    let tried = deadlock(true);
    assert_eq!(alone, ((Status::OK, None, 0), (Status::BC, None), (11, 0)));
    assert_eq!(tried, alone);
}

#[test]
fn a_deadlock_whose_requester_is_the_victim_ends_it_inline_as_call_does() {
    // Neither program prepared for BC: the requester that closes the cycle ends with U0777
    // (tests/engine.rs), whether its request is tried without waiting or not.
    for inline in [false, true] {
        let e = engine();
        let mut a = sched(&e, Batch::default());
        let mut b = sched(&e, Batch::default());
        update(&e, &mut a, 1, 11);
        update(&e, &mut b, 2, 22);
        let w0 = waits(&e);
        let e2 = e.clone();
        let t = answer(move || {
            let mut io = vec![vec![0u8; 12], q(2)];
            let c = call(&e2, &mut a, b"GHU ", &mut io);
            e2.commit(&mut a, true, None).unwrap();
            (c.status, c.abend, value(&io[0]))
        });
        until_waits(&e, w0 + 1);
        let mut io = vec![vec![0u8; 12], q(1)];
        let c = if inline {
            e.call_now(&mut b, b"GHU ", 1, None, &mut io).unwrap().expect("a deadlock answers at once")
        } else {
            call(&e, &mut b, b"GHU ", &mut io)
        };
        assert_eq!(c.abend.as_deref(), Some("U0777"), "inline {inline}");
        assert_eq!(within(&t), (Status::OK, None, 0));
        assert_eq!((committed(&e, 1), committed(&e, 2)), (11, 0));
        drop(b);
    }
}

#[test]
fn an_inline_retrieval_does_not_pass_the_holder_or_a_waiter() {
    let e = engine();
    let mut a = sched(&e, Batch::default());
    let mut b = sched(&e, Batch::default());
    let mut c = sched(&e, Batch::default());
    // A updated K001; B waits for it to update it too.
    update(&e, &mut a, 1, 11);
    let w0 = waits(&e);
    let e2 = e.clone();
    let tb = answer(move || {
        let mut io = vec![vec![0u8; 12], q(1)];
        let st = call(&e2, &mut b, b"GHU ", &mut io).status;
        let v = value(&io[0]);
        let mut r = vec![format!("K001{:08}", v + 100).into_bytes()];
        assert_eq!(call(&e2, &mut b, b"REPL", &mut r).status, Status::OK);
        (st, v, b)
    });
    until_waits(&e, w0 + 1);
    // C's inline GU of K001 waits (None) rather than reading A's uncommitted update; its
    // GU of another record is answered at once.
    let mut io = vec![vec![0u8; 12], q(1)];
    assert!(e.call_now(&mut c, b"GU  ", 1, None, &mut io).unwrap().is_none());
    let mut other = vec![vec![0u8; 12], q(3)];
    assert_eq!(e.call_now(&mut c, b"GU  ", 1, None, &mut other).unwrap().expect("no wait").status, Status::OK);
    let e3 = e.clone();
    let tc = answer(move || {
        let st = e3.call(&mut c, b"GU  ", 1, None, &mut io, None).unwrap().status;
        (st, value(&io[0]), c)
    });
    e.commit(&mut a, true, None).unwrap();
    // B and C now take K001 in the lock manager's order (either may be first: the engine
    // keeps no queue, the same for a call tried inline as for one on the pool); each one's
    // commit point lets the other go on.
    let (mut b_done, mut c_done) = (None, None);
    let t0 = Instant::now();
    while b_done.is_none() || c_done.is_none() {
        assert!(t0.elapsed() < Duration::from_secs(30), "B or C was not answered");
        if b_done.is_none()
            && let Ok((st, v, mut b)) = tb.recv_timeout(Duration::from_millis(1))
        {
            // B read A's committed update, and holds K001 changed (111) until its commit.
            assert_eq!((st, v), (Status::OK, 11));
            e.commit(&mut b, true, None).unwrap();
            b_done = Some(());
        }
        if c_done.is_none()
            && let Ok((st, v, mut c)) = tc.recv_timeout(Duration::from_millis(1))
        {
            // C read a committed value: A's (before B) or B's (after B's commit point).
            assert_eq!(st, Status::OK);
            assert!(v == 11 || v == 111, "C read {v}: not a committed value");
            e.commit(&mut c, true, None).unwrap();
            c_done = Some(());
        }
    }
    assert_eq!(committed(&e, 1), 111);
}
