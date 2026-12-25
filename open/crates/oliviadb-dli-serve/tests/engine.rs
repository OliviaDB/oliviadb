// SPDX-License-Identifier: Apache-2.0
//! The engine with programs on threads of their own, each outcome from the rules of
//! spec dli-programs.md, section 1:
//!
//! * programs that update different database records proceed;
//! * a program that needs the record another one updated waits until the holder's commit
//!   point, and then sees the committed data (program isolation: IMS 15 Database
//!   Administration, SC27-6784-00, chapter 15, "Locking to provide program isolation", PDF
//!   p.191);
//! * a deadlock ends one program of the cycle: U0777, or BC after INIT STATUS GROUPB
//!   (Application Programming APIs, SC27-6779-00, INIT call, PDF p.57; Messages and Codes
//!   Volume 3, GC27-6791-00, abend 0777, PDF p.361), its changes backed out;
//! * the lock wait limit ends the waiting program with U3310 (Messages and Codes Volume 3,
//!   abend 3310, PDF p.632), its changes backed out;
//! * a program that is dropped (its client went away) is backed out, its locks released;
//! * a commit point's sequence number is recorded with its commit.
//!
//! Waits are observed in the lock table (a waiting call is a wait the lock manager saw), not
//! with sleeps.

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

fn engine(lock_timeout: Option<Duration>) -> Arc<Engine> {
    engine_on(SimVfs::new(7), lock_timeout)
}

fn engine_on(vfs: Arc<SimVfs>, lock_timeout: Option<Duration>) -> Arc<Engine> {
    let dir = std::env::temp_dir().join(format!("olv-engine-lib-{}-{}", std::process::id(), rand_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("ctrdb.dbd"), DBD).unwrap();
    std::fs::write(dir.join("ctrpsb.psb"), PSB).unwrap();
    let sys = System::open(vfs, "sys", DbOptions::default()).unwrap();
    let e = Engine::new(sys, Options { libraries: vec![dir.clone()], lock_timeout, ..Options::default() }).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    // Two records, K001 and K002, committed.
    let mut p = sched(&e, Batch::default());
    for k in 1..=2 {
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

/// GHU then REPL of record `k` with `v`: the program then holds the record until its
/// commit point.
fn update(e: &Engine, p: &mut Scheduled, k: u64, v: u64) {
    let mut a = vec![vec![0u8; 12], q(k)];
    assert_eq!(call(e, p, b"GHU ", &mut a).status, Status::OK);
    let mut a = vec![format!("K{k:03}{v:08}").into_bytes()];
    assert_eq!(call(e, p, b"REPL", &mut a).status, Status::OK);
}

fn value(io: &[u8]) -> u64 {
    String::from_utf8_lossy(&io[4..12]).trim().parse().unwrap()
}

/// The committed value of record `k`, read by a program of its own.
fn committed(e: &Arc<Engine>, k: u64) -> u64 {
    let mut p = sched(e, Batch::default());
    let mut a = vec![vec![0u8; 12], q(k)];
    assert_eq!(call(e, &mut p, b"GU  ", &mut a).status, Status::OK);
    e.commit(&mut p, true, None).unwrap();
    value(&a[0])
}

/// The answer of a program's thread, within 30 seconds (a call never answered fails the
/// test instead of hanging it).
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
    e.read_system(|s| s.locks().waits_seen())
}

/// Until the lock manager has seen `n` waits: a program blocked in a call (the wait is
/// counted under the system's lock, which the call gives up only by going to sleep).
fn until_waits(e: &Engine, n: u64) {
    let t0 = Instant::now();
    while waits(e) < n {
        assert!(t0.elapsed() < Duration::from_secs(30), "no program waited");
        std::thread::yield_now();
    }
}

/// INIT STATUS GROUPB on the I/O PCB.
fn groupb(e: &Engine, p: &mut Scheduled) {
    let mut a = vec![b"\x00\x11\x00\x00STATUS GROUPB".to_vec()];
    assert_eq!(e.call(p, b"INIT", 0, None, &mut a, None).unwrap().status, Status::OK);
}

#[test]
fn different_records_proceed() {
    let e = engine(None);
    let mut a = sched(&e, Batch::default());
    let mut b = sched(&e, Batch::default());
    update(&e, &mut a, 1, 11);
    // B updates the other record while A holds its own: no wait.
    update(&e, &mut b, 2, 22);
    assert_eq!(waits(&e), 0);
    e.commit(&mut a, true, None).unwrap();
    e.commit(&mut b, true, None).unwrap();
    assert_eq!((committed(&e, 1), committed(&e, 2)), (11, 22));
}

#[test]
fn the_same_record_waits_for_the_holders_commit_point() {
    let e = engine(None);
    let mut a = sched(&e, Batch::default());
    update(&e, &mut a, 1, 11);
    let e2 = e.clone();
    let t = answer(move || {
        let mut b = sched(&e2, Batch::default());
        let mut io = vec![vec![0u8; 12], q(1)];
        let c = call(&e2, &mut b, b"GHU ", &mut io);
        e2.commit(&mut b, true, None).unwrap();
        (c.status, value(&io[0]))
    });
    until_waits(&e, 1);
    // B is still waiting: its call has not been answered.
    assert!(t.try_recv().is_err());
    e.commit(&mut a, true, None).unwrap();
    // Granted at A's commit point, B sees A's committed update.
    assert_eq!(within(&t), (Status::OK, 11));
}

#[test]
fn a_deadlock_ends_the_requester_with_u0777() {
    let e = engine(None);
    let mut a = sched(&e, Batch::default());
    let mut b = sched(&e, Batch::default());
    update(&e, &mut a, 1, 11);
    update(&e, &mut b, 2, 22);
    let e2 = e.clone();
    // A waits for B's record.
    let t = answer(move || {
        let mut io = vec![vec![0u8; 12], q(2)];
        let c = call(&e2, &mut a, b"GHU ", &mut io);
        e2.commit(&mut a, true, None).unwrap();
        (c.status, c.abend, value(&io[0]))
    });
    until_waits(&e, 1);
    // B asks for A's record: the cycle's requester, without INIT STATUS GROUPB, ends with
    // U0777 and is backed out.
    let mut io = vec![vec![0u8; 12], q(1)];
    let c = call(&e, &mut b, b"GHU ", &mut io);
    assert_eq!(c.abend.as_deref(), Some("U0777"));
    // A gets B's record as committed (B's update is gone) and commits its own.
    assert_eq!(within(&t), (Status::OK, None, 0));
    assert_eq!((committed(&e, 1), committed(&e, 2)), (11, 0));
    drop(b);
}

#[test]
fn a_deadlock_victim_prepared_for_it_gets_bc() {
    let e = engine(None);
    let mut a = sched(&e, Batch::default());
    // B runs with dynamic backout (BKO=Y, log on disk), which a BC after changes needs in
    // batch (Application Programming APIs, INIT call, GROUPB).
    let mut b = sched(&e, Batch { bko: true, disk_log: true });
    groupb(&e, &mut b);
    update(&e, &mut a, 1, 11);
    update(&e, &mut b, 2, 22);
    let e2 = e.clone();
    // B waits for A's record.
    let t = answer(move || {
        let mut io = vec![vec![0u8; 12], q(1)];
        let c = call(&e2, &mut b, b"GHU ", &mut io);
        (c.status, c.abend, b)
    });
    until_waits(&e, 1);
    // A asks for B's record: B, waiting and prepared for BC, is the victim; A waits until
    // B is backed out, then gets the record as committed.
    let e3 = e.clone();
    let ta = answer(move || {
        let mut io = vec![vec![0u8; 12], q(2)];
        let c = call(&e3, &mut a, b"GHU ", &mut io);
        (c.status, c.abend, value(&io[0]), a)
    });
    let (st, abend, v, mut a) = within(&ta);
    assert_eq!((st, abend, v), (Status::OK, None, 0));
    let (st, abend, b) = within(&t);
    assert_eq!((st, abend), (Status::BC, None));
    e.commit(&mut a, true, None).unwrap();
    assert_eq!((committed(&e, 1), committed(&e, 2)), (11, 0));
    drop(b);
}

#[test]
fn the_lock_wait_limit_ends_the_waiter_with_u3310() {
    let e = engine(Some(Duration::from_millis(300)));
    let mut a = sched(&e, Batch::default());
    let mut b = sched(&e, Batch::default());
    update(&e, &mut a, 1, 11);
    update(&e, &mut b, 2, 22);
    let t0 = Instant::now();
    let mut io = vec![vec![0u8; 12], q(1)];
    let c = call(&e, &mut b, b"GHU ", &mut io);
    assert_eq!(c.abend.as_deref(), Some("U3310"));
    assert!(t0.elapsed() >= Duration::from_millis(300));
    // Its unit of work is backed out; a later call gets AD (an abnormal end).
    let mut io = vec![vec![0u8; 12], q(2)];
    assert_eq!(call(&e, &mut b, b"GU  ", &mut io).status, Status::AD);
    e.commit(&mut a, true, None).unwrap();
    assert_eq!((committed(&e, 1), committed(&e, 2)), (11, 0));
}

#[test]
fn a_dropped_program_is_backed_out_and_its_locks_released() {
    let e = engine(None);
    let mut a = sched(&e, Batch::default());
    update(&e, &mut a, 1, 11);
    let e2 = e.clone();
    let t = answer(move || {
        let mut b = sched(&e2, Batch::default());
        let mut io = vec![vec![0u8; 12], q(1)];
        let c = call(&e2, &mut b, b"GU  ", &mut io);
        (c.status, value(&io[0]))
    });
    until_waits(&e, 1);
    drop(a);
    assert_eq!(within(&t), (Status::OK, 0));
}

#[test]
fn commit_points_record_the_sessions_sequence_number() {
    let e = engine(None);
    let mut a = sched(&e, Batch::default());
    update(&e, &mut a, 1, 5);
    // A basic CHKP on the I/O PCB with sequence number 7 of session S1.
    let mut ck = vec![b"CHKP0001".to_vec()];
    assert_eq!(e.call(&mut a, b"CHKP", 0, None, &mut ck, Some(("S1", 7))).unwrap().status, Status::OK);
    assert_eq!(e.outcome("S1", None).unwrap(), 7);
    assert_eq!(committed(&e, 1), 5);
    // A call that is no commit point leaves no tag for a later commit: a CHKP without a
    // number records none, the normal end with number 9 records 9.
    update(&e, &mut a, 1, 6);
    let mut io = vec![vec![0u8; 12], q(2)];
    assert_eq!(e.call(&mut a, b"GU  ", 1, None, &mut io, Some(("S1", 8))).unwrap().status, Status::OK);
    let mut ck = vec![b"CHKP0002".to_vec()];
    assert_eq!(e.call(&mut a, b"CHKP", 0, None, &mut ck, None).unwrap().status, Status::OK);
    assert_eq!(e.outcome("S1", None).unwrap(), 7);
    update(&e, &mut a, 1, 7);
    e.commit(&mut a, true, Some(("S1", 9))).unwrap();
    assert_eq!(e.outcome("S1", None).unwrap(), 9);
    assert_eq!(e.outcome("S2", None).unwrap(), 0);
}

#[test]
fn a_waiting_call_of_a_program_whose_client_went_away_gives_up() {
    let e = engine(None);
    let mut a = sched(&e, Batch::default());
    update(&e, &mut a, 1, 11);
    let mut b = sched(&e, Batch::default());
    let token = b.cancel_token();
    let e2 = e.clone();
    let t = answer(move || {
        let mut io = vec![vec![0u8; 12], q(1)];
        e2.call(&mut b, b"GHU ", 1, None, &mut io, None).map(|c| c.status)
    });
    until_waits(&e, 1);
    e.cancel(&token);
    assert!(within(&t).unwrap_err().error.contains("went away"));
    // A still holds its record and commits it.
    e.commit(&mut a, true, None).unwrap();
    assert_eq!(committed(&e, 1), 11);
}

/// A server's program inserts with `V` as a local one does: under the NOTE (no sequence field)
/// its position is on, not the first ("Command code reference", "V command code").
#[test]
fn isrt_with_v_through_the_server_engine() {
    let dir = std::env::temp_dir().join(format!("olv-engine-v-{}-{}", std::process::id(), rand_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("notedb.dbd"),
        "         DBD   NAME=NOTEDB,ACCESS=(HIDAM,VSAM)\n         SEGM  NAME=CUST,PARENT=0,BYTES=8\n         FIELD NAME=(CUSTNO,SEQ,U),BYTES=4,START=1\n         SEGM  NAME=NOTE,PARENT=CUST,BYTES=8\n         SEGM  NAME=LINE,PARENT=NOTE,BYTES=8\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("notepsb.psb"),
        "         PCB   TYPE=DB,DBDNAME=NOTEDB,PROCOPT=A,KEYLEN=4\n         SENSEG NAME=CUST,PARENT=0\n         SENSEG NAME=NOTE,PARENT=CUST\n         SENSEG NAME=LINE,PARENT=NOTE\n         PSBGEN LANG=COBOL,PSBNAME=NOTEPSB,CMPAT=YES\n",
    )
    .unwrap();
    let sys = System::open(SimVfs::new(9), "sys", DbOptions::default()).unwrap();
    let e = Engine::new(sys, Options { libraries: vec![dir.clone()], ..Options::default() }).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let mut p = e.schedule("NOTEPSB", RT, Batch::default()).unwrap();
    let cust = b"CUST    (CUSTNO   =C001)".to_vec();
    let mut run = |f: &[u8], ssas: &[&[u8]], io: &[u8]| {
        let mut a = vec![format!("{:<8}", String::from_utf8_lossy(io)).into_bytes()];
        a.extend(ssas.iter().map(|s| s.to_vec()));
        let st = call(&e, &mut p, f, &mut a).status;
        (st, a.swap_remove(0))
    };
    assert_eq!(run(b"ISRT", &[b"CUST     "], b"C001").0, Status::OK);
    assert_eq!(run(b"ISRT", &[&cust, b"NOTE     "], b"first").0, Status::OK);
    assert_eq!(run(b"ISRT", &[&cust, b"NOTE     "], b"second").0, Status::OK);
    assert_eq!(run(b"GU  ", &[&cust], b"").0, Status::OK);
    assert_eq!(run(b"GNP ", &[b"NOTE     "], b"").0, Status::OK);
    assert_eq!(run(b"GNP ", &[b"NOTE     "], b"").0, Status::OK);
    assert_eq!(run(b"ISRT", &[&cust, b"NOTE    *V ", b"LINE     "], b"new line").0, Status::OK);
    assert_eq!(run(b"GU  ", &[&cust], b"").0, Status::OK);
    for want in ["first", "second", "new line"] {
        let (st, io) = run(b"GNP ", &[], b"");
        assert!(st == Status::OK || st.0 == *b"GA" || st.0 == *b"GK", "{st:?}");
        assert_eq!(String::from_utf8_lossy(&io[..8]).trim_end(), want);
    }
}

/// A commit whose log sync failed may be on disk or not: the refusal says so instead of
/// "backed out", is not retryable, and the session's outcome is not answered until a
/// restart or the lifting of the freeze settles it.
#[test]
fn a_commit_with_a_failed_sync_is_of_unknown_outcome() {
    let vfs = SimVfs::new(7);
    let e = engine_on(vfs.clone(), None);
    let mut a = sched(&e, Batch::default());
    update(&e, &mut a, 1, 5);
    vfs.lose_next_sync("");
    let r = e.commit(&mut a, false, Some(("S1", 3))).unwrap_err();
    assert!(r.error.starts_with("outcome unknown") && !r.error.contains("backed out"), "{}", r.error);
    assert!(!r.retryable && r.frozen, "{}", r.error);
    let o = e.outcome("S1", None).unwrap_err();
    assert!(o.retryable && o.error.contains("not known"), "{}", o.error);
}
