// SPDX-License-Identifier: Apache-2.0
//! GN and GNP calls run ahead of a program ([`Engine::read_ahead`], spec dli-programs.md
//! 3.6). Every expectation comes from the data the test loads and the manuals' rules:
//!
//! * a GN qualified on the root segment type returns the roots in key sequence and GB after
//!   the last (Application Programming APIs, SC19-3647-04, "GN/GHN call", PDF p.29;
//!   Messages and Codes, Volume 4, GC19-4243-03, "GB", PDF p.146); a GNP returns the
//!   parent's dependents and GE after the last (Messages and Codes, Volume 4, "GE");
//! * program isolation: a program does not read a database record another program has
//!   updated before that program's commit point, and then reads the committed data; a
//!   record the program is positioned on (its share lock) is not updated by another
//!   program until the program moves off it (IMS 15 Database Administration, SC27-6784-00,
//!   chapter 15, "Locking to provide program isolation", PDF p.191);
//! * and a program holds a lock only on the record it has reached: "When an application
//!   program retrieves a segment ... IMS locks the database record for that application",
//!   and "If no updates are performed, the lock is released when the application moves to
//!   another database record" (Application Programming, IMS 15.1, "Preventing a program
//!   from updating data: processing options",
//!   https://www.ibm.com/docs/en/SSEPH2_15.1.0/com.ibm.ims15.doc.apg/ims_processingoptions.htm).
//!   So another program never waits for a record read ahead beyond the program's position,
//!   only for the one the program is on.
//!
//! So a result run ahead must be what the program's own call would return when it makes
//! it: never data another program changed or had uncommitted meanwhile. Waits are observed
//! in the lock table, never with sleeps.

use oliviadb_core::Options as DbOptions;
use oliviadb_core::sim::SimVfs;
use oliviadb_dli::{Runtime, Status, System};
use oliviadb_dli_serve::{AheadResult, Batch, Called, Engine, Options, Scheduled};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const DBD: &str = "         DBD   NAME=RADB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=ROOT,PARENT=0,BYTES=12
         FIELD NAME=(RK,SEQ,U),BYTES=4,START=1
         SEGM  NAME=KID,PARENT=ROOT,BYTES=8
         FIELD NAME=(KK,SEQ,U),BYTES=4,START=1
";
const PSB: &str = "         PCB   TYPE=DB,DBDNAME=RADB,PROCOPT=A,KEYLEN=8
         SENSEG NAME=ROOT,PARENT=0
         SENSEG NAME=KID,PARENT=ROOT
         PSBGEN LANG=COBOL,PSBNAME=RAPSB,CMPAT=YES
";
const PSB_GO: &str = "         PCB   TYPE=DB,DBDNAME=RADB,PROCOPT=GO,KEYLEN=8
         SENSEG NAME=ROOT,PARENT=0
         SENSEG NAME=KID,PARENT=ROOT
         PSBGEN LANG=COBOL,PSBNAME=RAGO,CMPAT=YES
";

const PSB_ONE: &str = "         PCB   TYPE=DB,DBDNAME=RADB,PROCOPT=A,KEYLEN=4
         SENSEG NAME=ROOT,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=RAONE,CMPAT=YES
";

const RT: Runtime = Runtime::ASCII_BE;
/// The roots loaded: K001, K003, ..., K019 (odd keys, so a test can insert between them),
/// each with two dependents A001 and A002, value 0.
const ROOTS: [u64; 10] = [1, 3, 5, 7, 9, 11, 13, 15, 17, 19];

fn engine() -> Arc<Engine> {
    engine_with(None)
}

fn engine_with(lock_timeout: Option<Duration>) -> Arc<Engine> {
    engine_opts(Options { lock_timeout, ..Options::default() })
}

fn engine_opts(opts: Options) -> Arc<Engine> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!("olv-ra-lib-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("radb.dbd"), DBD).unwrap();
    std::fs::write(dir.join("rapsb.psb"), PSB).unwrap();
    std::fs::write(dir.join("rago.psb"), PSB_GO).unwrap();
    std::fs::write(dir.join("raone.psb"), PSB_ONE).unwrap();
    let sys = System::open(SimVfs::new(11), "sys", DbOptions::default()).unwrap();
    let e = Engine::new(sys, Options { libraries: vec![dir.clone()], ..opts }).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let mut p = sched(&e);
    for k in ROOTS {
        let mut a = vec![root_io(k, 0), b"ROOT     ".to_vec()];
        assert_eq!(call(&e, &mut p, b"ISRT", &mut a).status, Status::OK);
        for c in 1..=2 {
            let mut a = vec![format!("A{c:03}0000").into_bytes(), q(k), b"KID      ".to_vec()];
            assert_eq!(call(&e, &mut p, b"ISRT", &mut a).status, Status::OK);
        }
    }
    e.commit(&mut p, true, None).unwrap();
    e
}

fn sched(e: &Arc<Engine>) -> Scheduled {
    client(e).0
}

/// A program of PSB `psb` with a client (see [`client`]).
fn sched_psb(e: &Arc<Engine>, psb: &str) -> Scheduled {
    let mut s = e.schedule(psb, RT, Batch::default()).unwrap();
    e.set_revoker(&mut s, Arc::new(|_| {}));
    s
}

/// A program with a client as the library is: `given` is how many results of its
/// read-ahead the program has been given (the test sets it); a take-back is answered at
/// once, from another thread, with that number (the library's control connection), and
/// counted in `asked`.
fn client(e: &Arc<Engine>) -> (Scheduled, Arc<AtomicUsize>, Arc<AtomicU64>) {
    let mut s = e.schedule("RAPSB", RT, Batch::default()).unwrap();
    let given = Arc::new(AtomicUsize::new(0));
    let asked = Arc::new(AtomicU64::new(0));
    let (g, a, w) = (given.clone(), asked.clone(), Arc::downgrade(e));
    e.set_revoker(
        &mut s,
        Arc::new(move |r| {
            a.fetch_add(1, Ordering::SeqCst);
            let (n, w) = (g.load(Ordering::SeqCst), w.clone());
            std::thread::spawn(move || {
                if let Some(e) = w.upgrade() {
                    e.revoked(r, n);
                }
            });
        }),
    );
    (s, given, asked)
}

fn call(e: &Engine, p: &mut Scheduled, f: &[u8], areas: &mut [Vec<u8>]) -> Called {
    e.call(p, f, 1, None, areas, None).unwrap()
}

fn root_io(k: u64, v: u64) -> Vec<u8> {
    format!("K{k:03}{v:08}").into_bytes()
}

fn q(k: u64) -> Vec<u8> {
    format!("ROOT    (RK      = K{k:03})").into_bytes()
}

fn key(io: &[u8]) -> String {
    String::from_utf8_lossy(&io[..4]).to_string()
}

fn value(io: &[u8]) -> u64 {
    String::from_utf8_lossy(&io[4..12]).trim().parse().unwrap()
}

/// GN on the root type from the start: the first root, then up to `max` results ahead.
fn sweep(e: &Engine, p: &mut Scheduled, max: usize) -> (Vec<u8>, Vec<AheadResult>) {
    let mut a = vec![vec![0u8; 12], b"ROOT     ".to_vec()];
    assert_eq!(call(e, p, b"GN  ", &mut a).status, Status::OK);
    let r = e.read_ahead(p, b"GN  ", 1, &a[0], &a[1..], max, 1 << 20);
    (a[0].clone(), r)
}

fn waits(e: &Engine) -> u64 {
    e.read_system(|s| s.locks().waits_seen())
}

fn until_waits(e: &Engine, n: u64) {
    let t0 = Instant::now();
    while waits(e) < n {
        assert!(t0.elapsed() < Duration::from_secs(30), "no program waited");
        std::thread::yield_now();
    }
}

fn answer<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> mpsc::Receiver<T> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx
}

fn within<T>(rx: &mpsc::Receiver<T>) -> T {
    rx.recv_timeout(Duration::from_secs(30)).expect("the call was not answered")
}

#[test]
fn a_root_sweep_ahead_gives_the_roots_in_key_sequence_then_gb() {
    let e = engine();
    let mut p = sched(&e);
    let (first, r) = sweep(&e, &mut p, 64);
    assert_eq!(key(&first), "K001");
    let got: Vec<(Status, String)> = r.iter().map(|x| (x.called.status, if x.called.status == Status::OK { key(&x.io) } else { String::new() })).collect();
    let mut want: Vec<(Status, String)> = ROOTS[1..].iter().map(|k| (Status::OK, format!("K{k:03}"))).collect();
    want.push((Status::GB, String::new()));
    assert_eq!(got, want);
    // Key feedback in each result's mask: the root's key (mask offset 36, DB PCB mask
    // layout, Application Programming, "Specifying the DB PCB mask").
    for (x, k) in r.iter().zip(&ROOTS[1..]) {
        assert_eq!(&x.mask[36..40], format!("K{k:03}").as_bytes());
    }
}

#[test]
fn a_gnp_ahead_gives_the_parents_dependents_then_ge() {
    let e = engine();
    let mut p = sched(&e);
    let mut a = vec![vec![0u8; 12], q(5)];
    assert_eq!(call(&e, &mut p, b"GU  ", &mut a).status, Status::OK);
    let mut a = vec![vec![0u8; 8], b"KID      ".to_vec()];
    assert_eq!(call(&e, &mut p, b"GNP ", &mut a).status, Status::OK);
    assert_eq!(key(&a[0]), "A001");
    let r = e.read_ahead(&mut p, b"GNP ", 1, &a[0], &a[1..], 64, 1 << 20);
    let got: Vec<Status> = r.iter().map(|x| x.called.status).collect();
    assert_eq!(got, vec![Status::OK, Status::GE]);
    assert_eq!(key(&r[0].io), "A002");
}

#[test]
fn a_read_ahead_after_a_gu_gives_the_unqualified_gnps_under_the_segment_it_found() {
    // The calls of a program that reads a parent's dependents: GU of a root, then GNP with
    // no SSA until GE (Application Programming APIs, "GNP call"; Messages and Codes, "GE").
    let e = engine();
    let mut p = sched(&e);
    let mut a = vec![vec![0u8; 12], q(5)];
    assert_eq!(call(&e, &mut p, b"GU  ", &mut a).status, Status::OK);
    assert_eq!(key(&a[0]), "K005");
    let r = e.read_ahead(&mut p, b"GU  ", 1, &a[0], &a[1..], 64, 1 << 20);
    let got: Vec<(Status, String)> = r.iter().map(|x| (x.called.status, if x.called.status == Status::OK { key(&x.io) } else { String::new() })).collect();
    assert_eq!(got, vec![(Status::OK, "A001".into()), (Status::OK, "A002".into()), (Status::GE, String::new())]);
    // Given the first only: the program is on A001, so its own GNP gets A002.
    e.settle_ahead(&mut p, Some(1));
    let mut a = vec![vec![0u8; 8]];
    let c = call(&e, &mut p, b"GNP ", &mut a);
    assert_eq!((c.status, key(&a[0])), (Status::OK, "A002".to_string()));
}

/// The calls after a GU of ROOT K005 with the record's results run ahead by `ahead`, read
/// one by one as a program does: (status, key) of each call.
fn dossier(e: &Arc<Engine>, ahead: usize) -> (Vec<(Status, String)>, usize) {
    let mut p = sched(e);
    let mut a = vec![vec![0u8; 12], q(5)];
    assert_eq!(call(e, &mut p, b"GU  ", &mut a).status, Status::OK);
    let r = e.read_ahead(&mut p, b"GU  ", 1, &a[0], &a[1..], ahead, 1 << 20);
    let n = r.len();
    let mut seen = vec![];
    let mut given = 0;
    loop {
        // The program's next GNP: from the results run ahead while there are some (its
        // call is the same, the library gives the next result), else a call of its own.
        if given < n {
            let x = &r[given];
            seen.push((x.called.status, if x.called.status == Status::OK { key(&x.io) } else { String::new() }));
            given += 1;
            if x.called.status == Status::GE {
                break;
            }
            continue;
        }
        e.settle_ahead(&mut p, Some(given));
        let mut b = vec![vec![0u8; 8]];
        let c = call(e, &mut p, b"GNP ", &mut b);
        seen.push((c.status, if c.status == Status::OK { key(&b[0]) } else { String::new() }));
        if c.status == Status::GE {
            break;
        }
        given = n + 1; // from here on the program's own calls
    }
    e.settle_ahead(&mut p, Some(given.min(n)));
    e.commit(&mut p, true, None).unwrap();
    (seen, n)
}

#[test]
fn the_record_run_ahead_after_a_gu_is_what_the_calls_one_by_one_give() {
    // Spec dli-programs.md 3.6: the program is given the same statuses and segments with the
    // record run ahead in full, in part, or not at all.
    let e = engine();
    let (whole, n) = dossier(&e, 64);
    assert_eq!(n, 3);
    assert_eq!(whole, vec![(Status::OK, "A001".into()), (Status::OK, "A002".into()), (Status::GE, String::new())]);
    for ahead in [0, 1, 2] {
        let (seen, n) = dossier(&e, ahead);
        assert_eq!(n, ahead, "ahead {ahead}");
        assert_eq!(seen, whole, "ahead {ahead}");
    }
}

#[test]
fn the_bytes_of_a_record_run_ahead_are_bounded_and_the_switch_turns_it_off() {
    // A result is the bytes the call returned (8 of the dependent), the PCB mask and a
    // fixed overhead; the record stops when the bytes reach the limit (the results so far
    // are given). 0 turns the record's read-ahead off; a GN's is not affected.
    let (whole, _) = dossier(&engine(), 64);
    for (limit, results) in [(Some(0), 0), (Some(1), 1), (None, 3)] {
        let e = engine_opts(Options { record_prefetch_bytes: limit, ..Options::default() });
        let (seen, n) = dossier(&e, 64);
        assert_eq!(n, results, "limit {limit:?}");
        assert_eq!(seen, whole, "limit {limit:?}");
    }
    let e = engine_opts(Options { record_prefetch_bytes: Some(0), ..Options::default() });
    let mut p = sched(&e);
    let (_, r) = sweep(&e, &mut p, 64);
    assert_eq!(r.len(), ROOTS.len(), "a GN's read-ahead does not depend on the record switch");
    e.commit(&mut p, true, None).unwrap();
}

#[test]
fn a_gu_on_a_pcb_sensitive_to_one_segment_type_runs_nothing_ahead() {
    // No dependent is visible through the PCB: a GNP under the segment would only give GE.
    let e = engine();
    let mut p = sched_psb(&e, "RAONE");
    let mut a = vec![vec![0u8; 12], q(5)];
    assert_eq!(call(&e, &mut p, b"GU  ", &mut a).status, Status::OK);
    assert!(e.read_ahead(&mut p, b"GU  ", 1, &a[0], &a[1..], 64, 1 << 20).is_empty());
    e.commit(&mut p, true, None).unwrap();
}

#[test]
fn a_partly_given_read_ahead_puts_the_position_and_locks_back() {
    let e = engine();
    let mut p = sched(&e);
    let (_, r) = sweep(&e, &mut p, 64);
    assert_eq!(r.len(), ROOTS.len());
    // Every root read ahead is locked for the program until it is given the results.
    assert_eq!(e.read_system(|s| s.locks().locked()), ROOTS.len());
    // Given two (K003, K005): the next GN returns K007, and the program holds K005's record
    // only, as after its own three calls.
    e.settle_ahead(&mut p, Some(2));
    assert_eq!(e.read_system(|s| s.locks().locked()), 1);
    let mut a = vec![vec![0u8; 12], b"ROOT     ".to_vec()];
    assert_eq!(call(&e, &mut p, b"GN  ", &mut a).status, Status::OK);
    assert_eq!(key(&a[0]), "K007");
    e.commit(&mut p, true, None).unwrap();
}

#[test]
fn a_record_another_program_updated_stops_the_read_ahead_and_is_read_committed() {
    let e = engine();
    let mut w = sched(&e);
    // W updates K007 and holds it until its commit point.
    let mut a = vec![vec![0u8; 12], q(7)];
    assert_eq!(call(&e, &mut w, b"GHU ", &mut a).status, Status::OK);
    let mut a = vec![root_io(7, 77)];
    assert_eq!(call(&e, &mut w, b"REPL", &mut a).status, Status::OK);
    let mut r = sched(&e);
    let before = waits(&e);
    let (_, ahead) = sweep(&e, &mut r, 64);
    // Ahead: K003 and K005, then the held record stops it without a wait.
    assert_eq!(ahead.iter().map(|x| key(&x.io)).collect::<Vec<_>>(), vec!["K003", "K005"]);
    assert_eq!(waits(&e), before);
    e.settle_ahead(&mut r, None);
    // R's own GN for K007 waits for W's commit point and then reads W's committed value.
    let e2 = e.clone();
    let t = answer(move || {
        let mut a = vec![vec![0u8; 12], b"ROOT     ".to_vec()];
        let c = call(&e2, &mut r, b"GN  ", &mut a);
        (c.status, key(&a[0]), value(&a[0]))
    });
    until_waits(&e, before + 1);
    assert!(t.try_recv().is_err());
    e.commit(&mut w, true, None).unwrap();
    assert_eq!(within(&t), (Status::OK, "K007".to_string(), 77));
}

#[test]
fn an_uncommitted_insert_where_the_calls_look_stops_the_read_ahead() {
    let e = engine();
    let mut w = sched(&e);
    let mut a = vec![root_io(6, 66), b"ROOT     ".to_vec()];
    assert_eq!(call(&e, &mut w, b"ISRT", &mut a).status, Status::OK);
    let mut r = sched(&e);
    let before = waits(&e);
    let (_, ahead) = sweep(&e, &mut r, 64);
    // K003 and K005 lie before the uncommitted K006; the GN after K005 would reach it.
    assert_eq!(ahead.iter().map(|x| key(&x.io)).collect::<Vec<_>>(), vec!["K003", "K005"]);
    assert_eq!(waits(&e), before);
    e.settle_ahead(&mut r, None);
    let e2 = e.clone();
    let t = answer(move || {
        let mut a = vec![vec![0u8; 12], b"ROOT     ".to_vec()];
        let c = call(&e2, &mut r, b"GN  ", &mut a);
        (c.status, key(&a[0]), value(&a[0]))
    });
    until_waits(&e, before + 1);
    e.commit(&mut w, true, None).unwrap();
    // After W's commit point the inserted root is the next one.
    assert_eq!(within(&t), (Status::OK, "K006".to_string(), 66));
}

/// W updates K009 and commits while R, read ahead to the end, has been given only K003
/// (it is on K003): W must not wait for R (R would hold no lock on K009), and R's own next
/// calls read W's committed K009.
#[test]
fn a_record_read_ahead_beyond_the_position_does_not_make_another_program_wait() {
    let e = engine();
    let (mut r, given, asked) = client(&e);
    let (_, ahead) = sweep(&e, &mut r, 64);
    assert_eq!(ahead.len(), ROOTS.len());
    given.store(1, Ordering::SeqCst);
    let before = waits(&e);
    let e2 = e.clone();
    let t = answer(move || {
        let mut w = sched(&e2);
        let mut a = vec![vec![0u8; 12], q(9)];
        let c = call(&e2, &mut w, b"GHU ", &mut a);
        let mut b = vec![root_io(9, 99)];
        let d = call(&e2, &mut w, b"REPL", &mut b);
        e2.commit(&mut w, true, None).unwrap();
        (c.status, d.status)
    });
    // Answered while R makes no call at all.
    assert_eq!(within(&t), (Status::OK, Status::OK));
    assert_eq!(waits(&e), before, "W waited for a lock");
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    // R holds K003's record only, as after its own two calls.
    assert_eq!(e.read_system(|s| s.locks().locked()), 1);
    e.settle_ahead(&mut r, None);
    let mut seen = vec![];
    loop {
        let mut a = vec![vec![0u8; 12], b"ROOT     ".to_vec()];
        if call(&e, &mut r, b"GN  ", &mut a).status != Status::OK {
            break;
        }
        seen.push((key(&a[0]), value(&a[0])));
    }
    assert_eq!(seen[..3], [("K005".to_string(), 0), ("K007".to_string(), 0), ("K009".to_string(), 99)]);
}

/// The record of a GU run ahead is the record the program is on: another program that
/// updates a dependent in it waits for the program (it is not a record beyond the position,
/// nothing is taken back), as without read-ahead; the program reads the data as it was, and
/// the writer goes on after the program's commit point.
#[test]
fn a_dependent_read_ahead_after_a_gu_is_in_the_record_the_program_is_on() {
    let e = engine();
    let (mut r, given, asked) = client(&e);
    let mut a = vec![vec![0u8; 12], q(5)];
    assert_eq!(call(&e, &mut r, b"GU  ", &mut a).status, Status::OK);
    let ahead = e.read_ahead(&mut r, b"GU  ", 1, &a[0], &a[1..], 64, 1 << 20);
    assert_eq!(ahead.len(), 3);
    given.store(1, Ordering::SeqCst);
    let before = waits(&e);
    let e2 = e.clone();
    let t = answer(move || {
        let mut w = sched(&e2);
        let mut a = vec![vec![0u8; 8], q(5), b"KID     (KK      = A002)".to_vec()];
        let c = call(&e2, &mut w, b"GHU ", &mut a);
        let mut b = vec![b"A0020099".to_vec()];
        let d = call(&e2, &mut w, b"REPL", &mut b);
        e2.commit(&mut w, true, None).unwrap();
        (c.status, d.status)
    });
    until_waits(&e, before + 1);
    assert_eq!(asked.load(Ordering::SeqCst), 0, "nothing of the record the program is on is taken back");
    // R, given A001, makes its own GNPs: A002 as it was, then GE.
    e.settle_ahead(&mut r, Some(1));
    let mut b = vec![vec![0u8; 8]];
    let c = call(&e, &mut r, b"GNP ", &mut b);
    assert_eq!((c.status, String::from_utf8_lossy(&b[0]).to_string()), (Status::OK, "A0020000".to_string()));
    let mut b = vec![vec![0u8; 8]];
    assert_eq!(call(&e, &mut r, b"GNP ", &mut b).status, Status::GE);
    e.commit(&mut r, true, None).unwrap();
    assert_eq!(within(&t), (Status::OK, Status::OK));
}

/// The record R is on (given K001 and K003: on K003) is R's: W's GHU of it waits until R's
/// next call moves R off it, as without the read-ahead.
#[test]
fn the_record_the_program_is_on_still_makes_another_program_wait() {
    let e = engine();
    let (mut r, given, _) = client(&e);
    let (_, ahead) = sweep(&e, &mut r, 64);
    assert_eq!(ahead.len(), ROOTS.len());
    given.store(1, Ordering::SeqCst);
    let before = waits(&e);
    let e2 = e.clone();
    let t = answer(move || {
        let mut w = sched(&e2);
        let mut a = vec![vec![0u8; 12], q(3)];
        let c = call(&e2, &mut w, b"GHU ", &mut a);
        e2.commit(&mut w, true, None).unwrap();
        c.status
    });
    until_waits(&e, before + 1);
    assert!(t.try_recv().is_err());
    // R's next GN (the read-ahead settled as taken back: one given) returns K005 and moves
    // R off K003.
    e.settle_ahead(&mut r, None);
    let mut a = vec![vec![0u8; 12], b"ROOT     ".to_vec()];
    assert_eq!(call(&e, &mut r, b"GN  ", &mut a).status, Status::OK);
    assert_eq!(key(&a[0]), "K005");
    assert_eq!(within(&t), Status::OK);
}

/// W inserts K010 where R's read-ahead looked, beyond R's position (given K003): W does not
/// wait, and R's own calls then reach K010 after K009.
#[test]
fn an_insert_where_a_read_ahead_looked_beyond_the_position_does_not_wait() {
    let e = engine();
    let (mut r, given, asked) = client(&e);
    let (_, ahead) = sweep(&e, &mut r, 64);
    assert_eq!(ahead.len(), ROOTS.len());
    given.store(1, Ordering::SeqCst);
    let before = waits(&e);
    let e2 = e.clone();
    let t = answer(move || {
        let mut w = sched(&e2);
        let mut a = vec![root_io(10, 10), b"ROOT     ".to_vec()];
        let c = call(&e2, &mut w, b"ISRT", &mut a);
        e2.commit(&mut w, true, None).unwrap();
        c.status
    });
    assert_eq!(within(&t), Status::OK);
    assert_eq!(waits(&e), before, "W waited for a lock");
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    e.settle_ahead(&mut r, None);
    let mut seen = vec![];
    loop {
        let mut a = vec![vec![0u8; 12], b"ROOT     ".to_vec()];
        if call(&e, &mut r, b"GN  ", &mut a).status != Status::OK {
            break;
        }
        seen.push(key(&a[0]));
    }
    assert_eq!(seen, ["K005", "K007", "K009", "K010", "K011", "K013", "K015", "K017", "K019"]);
}

#[test]
fn no_read_ahead_without_locks_procopt_go() {
    let e = engine();
    let mut p = e.schedule("RAGO", RT, Batch::default()).unwrap();
    let (_, r) = sweep(&e, &mut p, 64);
    assert!(r.is_empty(), "PROCOPT=GO reads take no locks: nothing may be read ahead");
}

#[test]
fn results_not_given_are_not_counted_as_calls() {
    let e = engine();
    let mut p = sched(&e);
    let gn = |e: &Engine| {
        e.read_system(|s| s.stats.snapshot().rows.iter().filter(|(k, _)| k.program == "RAPSB" && k.func == "GN").map(|(_, c)| c.calls).sum::<u64>())
    };
    let (_, r) = sweep(&e, &mut p, 64);
    assert!(r.len() > 3);
    assert_eq!(gn(&e), 1);
    e.settle_ahead(&mut p, Some(3));
    assert_eq!(gn(&e), 4);
}

/// W's GHU tried without waiting ([`Engine::call_now`]: the network server's attempt on the
/// task that received the call) meets K009, which only R's read-ahead holds, beyond R's
/// position (given K003). That first attempt already asks R's client to take the read-ahead
/// back, as every attempt of [`Engine::call`] does; W's call then goes on as on the server's
/// blocking pool and gets the record while R makes no call, without waiting for R in the
/// lock table (the program isolation rule of the module comment: R holds only the record it
/// is on).
#[test]
fn a_call_tried_without_waiting_asks_for_the_read_ahead_back() {
    let e = engine();
    let (mut r, given, asked) = client(&e);
    let (_, ahead) = sweep(&e, &mut r, 64);
    assert_eq!(ahead.len(), ROOTS.len());
    given.store(1, Ordering::SeqCst);
    let before = waits(&e);
    let mut w = sched(&e);
    let mut a = vec![vec![0u8; 12], q(9)];
    assert!(e.call_now(&mut w, b"GHU ", 1, None, &mut a).unwrap().is_none(), "K009 is R's read-ahead's until taken back");
    assert_eq!(asked.load(Ordering::SeqCst), 1, "the attempt without waiting asked for no take-back");
    let e2 = e.clone();
    let t = answer(move || {
        // The rest of W's call, as the server runs it: the same areas, no mask.
        let c = e2.call(&mut w, b"GHU ", 1, None, &mut a, None).unwrap();
        e2.commit(&mut w, true, None).unwrap();
        (c.status, key(&a[0]))
    });
    // Answered while R makes no call at all.
    assert_eq!(within(&t), (Status::OK, "K009".to_string()));
    assert_eq!(waits(&e), before, "W waited for R");
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    e.settle_ahead(&mut r, None);
}

/// Retrievals and read-aheads of several programs hold the system shared: a program's call
/// and another's read-ahead run while a third thread holds it shared. (With the system
/// behind one mutex the call without waiting finds it held, and the read-ahead waits for it.)
#[test]
fn calls_and_read_aheads_of_several_programs_run_while_the_system_is_held_shared() {
    let e = engine();
    let mut b = sched(&e);
    let mut c = sched(&e);
    let e2 = e.clone();
    let inside = e.read_system(|_| {
        let t = answer(move || {
            let mut a = vec![vec![0u8; 12], q(5)];
            let tried = e2.call_now(&mut b, b"GU  ", 1, None, &mut a).unwrap();
            // The program goes back out with the answer: ending it backs it out, which holds the
            // system alone.
            ((tried.map(|x| x.status), key(&a[0])), b)
        });
        let (first, ahead) = sweep(&e, &mut c, 64);
        (within(&t), key(&first), ahead.len())
    });
    let (answer, b) = inside.0;
    drop(b);
    assert_eq!(answer, (Some(Status::OK), "K005".to_string()), "a retrieval did not run beside another's hold");
    assert_eq!((inside.1.as_str(), inside.2), ("K001", ROOTS.len()));
    e.settle_ahead(&mut c, None);
}

/// Programs read ahead on their own threads while another updates and commits: every program
/// is given the roots in key sequence (up to the record the updater holds) and the updater's
/// values are read committed only (each a number the updater committed), as for one program
/// at a time.
#[test]
fn read_aheads_of_many_programs_at_once_give_each_its_own_sequence() {
    let e = engine();
    let stop = Arc::new(AtomicBool::new(false));
    let writer = {
        let (e, stop) = (e.clone(), stop.clone());
        std::thread::spawn(move || {
            let mut w = sched(&e);
            let mut n = 0u64;
            while !stop.load(Ordering::SeqCst) {
                n += 1;
                let mut g = vec![vec![0u8; 12], q(11)];
                assert_eq!(e.call(&mut w, b"GHU ", 1, None, &mut g, None).unwrap().status, Status::OK);
                let mut a = [root_io(11, n)];
                assert_eq!(e.call(&mut w, b"REPL", 1, None, &mut a, None).unwrap().status, Status::OK);
                e.commit(&mut w, false, None).unwrap();
            }
            n
        })
    };
    let readers: Vec<_> = (0..8)
        .map(|_| {
            let e = e.clone();
            std::thread::spawn(move || {
                let mut seen = vec![];
                for _ in 0..40 {
                    let mut p = sched(&e);
                    let (first, ahead) = sweep(&e, &mut p, 64);
                    let mut keys = vec![key(&first)];
                    let mut vals = vec![];
                    for x in &ahead {
                        if x.called.status != Status::OK {
                            assert_eq!(x.called.status, Status::GB);
                            break;
                        }
                        keys.push(key(&x.io));
                        if key(&x.io) == "K011" {
                            vals.push(value(&x.io));
                        }
                    }
                    // The updater's record stops a read-ahead that reaches it while it holds it.
                    let want: Vec<String> = ROOTS.iter().map(|k| format!("K{k:03}")).collect();
                    assert_eq!(keys, want[..keys.len()], "the sequence run ahead");
                    e.settle_ahead(&mut p, None);
                    e.commit(&mut p, true, None).unwrap();
                    seen.extend(vals);
                }
                seen
            })
        })
        .collect();
    let seen: Vec<Vec<u64>> = readers.into_iter().map(|t| t.join().unwrap()).collect();
    stop.store(true, Ordering::SeqCst);
    let committed = writer.join().unwrap();
    // Every value read ahead is one the updater committed (0 is the loaded one).
    assert!(committed > 0, "the updater made no progress");
    assert!(seen.iter().flatten().all(|&v| v <= committed), "a value no one committed");
}

/// An unqualified GN run ahead walks the hierarchy top to bottom, left to right: each root,
/// then its dependents (Application Programming APIs, "GN/GHN call", hierarchic sequence). The
/// run crosses the 64 entries the engine reads from its cursor at a time (more than 64
/// segments are stored), and every result is what the program's own GN gives next.
#[test]
fn an_unqualified_gn_ahead_walks_the_hierarchy_across_the_scan_buffer() {
    let e = engine();
    let mut p = sched(&e);
    // 50 more roots without dependents: K021, K023, ..., K119 (80 segments in all).
    let extra: Vec<u64> = (0..50).map(|n| 21 + 2 * n).collect();
    for k in &extra {
        let mut a = vec![root_io(*k, 0), b"ROOT     ".to_vec()];
        assert_eq!(call(&e, &mut p, b"ISRT", &mut a).status, Status::OK);
    }
    e.commit(&mut p, true, None).unwrap();
    let mut want: Vec<String> = vec![];
    for k in ROOTS {
        want.push(format!("K{k:03}"));
        want.push("A001".into());
        want.push("A002".into());
    }
    for k in &extra {
        want.push(format!("K{k:03}"));
    }
    let mut q = sched(&e);
    let mut a = vec![vec![0u8; 12]];
    assert_eq!(call(&e, &mut q, b"GN  ", &mut a).status, Status::OK);
    assert_eq!(key(&a[0]), want[0]);
    let r = e.read_ahead(&mut q, b"GN  ", 1, &a[0], &[], 64, 1 << 20);
    assert_eq!(r.len(), 64);
    let got: Vec<String> = r.iter().map(|x| key(&x.io)).collect();
    assert_eq!(got, want[1..65].to_vec());
    // The program then makes the same calls itself and gets the same: the rest of the walk.
    for w in &want[65..] {
        let mut a = vec![vec![0u8; 12]];
        let st = call(&e, &mut q, b"GN  ", &mut a).status;
        assert!(matches!(st, Status::OK | Status::GA | Status::GK), "{st:?}");
        assert_eq!(&key(&a[0]), w);
    }
}

// ---- a hold walk (GHN) read ahead, and carried on across REPLs ----
//
// Rules: a get hold call locks the segment for update until the program moves to another
// one without changing it, and a REPL changes the segment the last get hold call returned
// (IMS 15 Application Programming APIs, "GHN call" and "REPL call"; Database
// Administration, "Locking to provide program isolation": the locks of updated segments are
// held to the sync point, the others released when the program moves on; PROCOPT=A / U allow
// the replace). What the manuals leave open: whether a server may take the hold locks of the
// next segments before the program's calls reach them. The server does, and gives them up
// whenever another program needs the record (the program does not hold them yet), so no other
// program ever waits for a record the program has not reached (spec/dli-programs.md 3.6).

fn ghn(e: &Engine, p: &mut Scheduled) -> (Status, Vec<u8>) {
    let mut a = vec![vec![0u8; 12], b"ROOT     ".to_vec()];
    let c = call(e, p, b"GHN ", &mut a);
    (c.status, a[0].clone())
}

/// GHN from the start: the first root, then up to `max` results ahead.
fn hold_sweep(e: &Engine, p: &mut Scheduled, max: usize) -> (Vec<u8>, Vec<AheadResult>) {
    let (st, io) = ghn(e, p);
    assert_eq!(st, Status::OK);
    let a = [io, b"ROOT     ".to_vec()];
    let r = e.read_ahead(p, b"GHN ", 1, &a[0], &a[1..], max, 1 << 20);
    (a[0].clone(), r)
}

fn repl(e: &Engine, p: &mut Scheduled, k: u64, v: u64) -> Status {
    let mut a = vec![root_io(k, v)];
    call(e, p, b"REPL", &mut a).status
}

#[test]
fn a_ghn_read_ahead_gives_the_roots_in_sequence_with_their_hold_locks_taken() {
    let e = engine();
    let mut p = sched(&e);
    let (first, r) = hold_sweep(&e, &mut p, 64);
    assert_eq!(key(&first), "K001");
    // Nine roots and GB.
    assert_eq!(r.len(), 10);
    assert_eq!(r.iter().take(9).map(|x| key(&x.io)).collect::<Vec<_>>(), ["K003", "K005", "K007", "K009", "K011", "K013", "K015", "K017", "K019"]);
    assert_eq!(r[9].called.status, Status::GB);
    assert_eq!(e.read_system(|s| s.locks().locked()), ROOTS.len());
    // The sync point gives up what the program never reached.
    e.commit(&mut p, true, None).unwrap();
    assert_eq!(e.read_system(|s| s.locks().locked()), 0);
}

#[test]
fn another_program_gets_a_record_only_held_ahead_without_waiting() {
    let e = engine();
    let (mut r, given, asked) = client(&e);
    let (_, ahead) = hold_sweep(&e, &mut r, 64);
    assert_eq!(ahead.len(), ROOTS.len());
    given.store(1, Ordering::SeqCst);
    let before = waits(&e);
    let e2 = e.clone();
    let t = answer(move || {
        let mut w = sched(&e2);
        let mut a = vec![vec![0u8; 12], q(9)];
        let c = call(&e2, &mut w, b"GHU ", &mut a);
        let d = repl(&e2, &mut w, 9, 99);
        e2.commit(&mut w, true, None).unwrap();
        (c.status, d)
    });
    assert_eq!(within(&t), (Status::OK, Status::OK));
    assert_eq!(waits(&e), before, "W waited for a lock");
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    // R holds K003 only, as after its own two calls; its next calls read W's committed K009.
    assert_eq!(e.read_system(|s| s.locks().locked()), 1);
    e.settle_ahead(&mut r, None);
    let mut seen = vec![];
    loop {
        let (st, io) = ghn(&e, &mut r);
        if st != Status::OK {
            break;
        }
        seen.push((key(&io), value(&io)));
    }
    assert_eq!(seen[..3], [("K005".to_string(), 0), ("K007".to_string(), 0), ("K009".to_string(), 99)]);
}

#[test]
fn a_repl_after_n_read_ahead_calls_keeps_the_read_ahead_and_its_locks() {
    let e = engine();
    let mut p = sched(&e);
    let (_, ahead) = hold_sweep(&e, &mut p, 64);
    assert_eq!(ahead.len(), 10);
    let locked = e.read_system(|s| s.locks().locked());
    // Given K003, K005, K007 (3 results): the program REPLs K007 while K009..K019 stay held.
    let repl_call = b"REPL".to_vec();
    assert_eq!(e.pause_ahead(&mut p, &repl_call, 1, Some(3), false), Some(true));
    assert_eq!(repl(&e, &mut p, 7, 70), Status::OK);
    assert!(e.resume_ahead(&mut p, false));
    // K007 stays locked (updated), K009..K019 still held ahead, K003 and K005 passed.
    assert_eq!(e.read_system(|s| s.locks().locked()), 1 + 6, "K007 updated, K009..K019 held ahead");
    assert!(e.read_system(|s| s.locks().locked()) <= locked);
    // Given two more (K009, K011): REPL K011, again carried across.
    assert_eq!(e.pause_ahead(&mut p, &repl_call, 1, Some(5), false), Some(true));
    assert_eq!(repl(&e, &mut p, 11, 110), Status::OK);
    assert!(e.resume_ahead(&mut p, false));
    // The program's next GHN after K011 returns K013, and the sync point commits both REPLs.
    e.settle_ahead(&mut p, Some(5));
    assert_eq!(ghn(&e, &mut p).1[..4], *b"K013");
    e.commit(&mut p, true, None).unwrap();
    assert_eq!(e.read_system(|s| s.locks().locked()), 0);
    let mut c = sched(&e);
    let mut seen = vec![];
    loop {
        let (st, io) = ghn(&e, &mut c);
        if st != Status::OK {
            break;
        }
        seen.push((key(&io), value(&io)));
    }
    assert_eq!(seen.iter().find(|(k, _)| k == "K007").unwrap().1, 70);
    assert_eq!(seen.iter().find(|(k, _)| k == "K011").unwrap().1, 110);
    assert_eq!(seen.iter().filter(|(_, v)| *v != 0).count(), 2);
}

#[test]
fn a_read_ahead_taken_back_during_a_repl_ends_where_the_program_is() {
    let e = engine();
    let (mut r, given, asked) = client(&e);
    let (_, ahead) = hold_sweep(&e, &mut r, 64);
    assert_eq!(ahead.len(), 10);
    given.store(2, Ordering::SeqCst);
    let repl_call = b"REPL".to_vec();
    assert_eq!(e.pause_ahead(&mut r, &repl_call, 1, Some(2), false), Some(true));
    // While the REPL of K005 is being made, another program needs K013 (held ahead).
    let e2 = e.clone();
    let t = answer(move || {
        let mut w = sched(&e2);
        let mut a = vec![vec![0u8; 12], q(13)];
        let c = call(&e2, &mut w, b"GHU ", &mut a);
        e2.commit(&mut w, true, None).unwrap();
        c.status
    });
    let t0 = Instant::now();
    while asked.load(Ordering::SeqCst) == 0 {
        assert!(t0.elapsed() < Duration::from_secs(30), "the read-ahead was not asked for");
        std::thread::yield_now();
    }
    assert_eq!(repl(&e, &mut r, 5, 50), Status::OK);
    assert!(e.resume_ahead(&mut r, false));
    assert_eq!(within(&t), Status::OK);
    // The read-ahead is settled at the two results given: the next GHN is K007; only K005
    // (updated) and the position are locked.
    assert_eq!(ghn(&e, &mut r).1[..4], *b"K007");
    e.commit(&mut r, true, None).unwrap();
    assert_eq!(e.read_system(|s| s.locks().locked()), 0);
}

#[test]
fn a_repl_is_not_carried_across_when_the_read_ahead_was_taken_back_before() {
    let e = engine();
    let (mut r, given, asked) = client(&e);
    let (_, _) = hold_sweep(&e, &mut r, 64);
    given.store(1, Ordering::SeqCst);
    let e2 = e.clone();
    let t = answer(move || {
        let mut w = sched(&e2);
        let mut a = vec![vec![0u8; 12], q(11)];
        let c = call(&e2, &mut w, b"GHU ", &mut a);
        e2.commit(&mut w, true, None).unwrap();
        c.status
    });
    assert_eq!(within(&t), Status::OK);
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    let repl_call = b"REPL".to_vec();
    // Settled as taken back; REPL of K003 as without a read-ahead.
    assert_eq!(e.pause_ahead(&mut r, &repl_call, 1, Some(1), false), Some(false));
    assert_eq!(repl(&e, &mut r, 3, 30), Status::OK);
    assert!(e.resume_ahead(&mut r, false));
    assert_eq!(ghn(&e, &mut r).1[..4], *b"K005");
    e.commit(&mut r, true, None).unwrap();
}

/// R REPLs K003 (updated: held to its sync point) with the walk held ahead; W updated K009,
/// which R's walk would reach: R's next GHN waits for W, W's GHU of K003 waits for R: the cycle
/// is found as without a read-ahead (R's hold locks ahead made no wait of W's GHU of K009).
#[test]
fn a_deadlock_over_records_a_read_ahead_walk_reached_is_found_as_without_it() {
    let e = engine();
    let mut r = sched(&e);
    let mut w = sched(&e);
    let (_, ahead) = hold_sweep(&e, &mut r, 3);
    assert_eq!(ahead.len(), 3);
    let repl_call = b"REPL".to_vec();
    // Given K003 (1 result): REPL it, then give up the walk.
    assert_eq!(e.pause_ahead(&mut r, &repl_call, 1, Some(1), false), Some(true));
    assert_eq!(repl(&e, &mut r, 3, 30), Status::OK);
    assert!(e.resume_ahead(&mut r, false));
    e.settle_ahead(&mut r, Some(1));
    // W takes K009 (not reached by R) and then asks for K003 (R's, updated): W waits.
    let mut a = vec![vec![0u8; 12], q(9)];
    assert_eq!(call(&e, &mut w, b"GHU ", &mut a).status, Status::OK);
    assert_eq!(repl(&e, &mut w, 9, 90), Status::OK);
    let before = waits(&e);
    let e2 = e.clone();
    let t = answer(move || {
        let mut a = vec![vec![0u8; 12], q(3)];
        let c = call(&e2, &mut w, b"GHU ", &mut a);
        (c.status, c.abend)
    });
    until_waits(&e, before + 1);
    // R walks on to K005, K007, K009: K009 is W's, and W waits for R: R closes the cycle.
    let mut last = (Status::OK, None);
    for _ in 0..3 {
        let mut a = vec![vec![0u8; 12], b"ROOT     ".to_vec()];
        let c = call(&e, &mut r, b"GHN ", &mut a);
        last = (c.status, c.abend);
        if last.1.is_some() {
            break;
        }
    }
    assert_eq!(last.1.as_deref(), Some("U0777"));
    // R was backed out: W gets K003.
    assert_eq!(within(&t).0, Status::OK);
}

#[test]
fn a_lock_wait_limit_ends_a_call_waiting_for_a_record_held_by_a_program_with_a_read_ahead() {
    let e = engine_with(Some(Duration::from_millis(200)));
    let mut r = sched(&e);
    let (_, ahead) = hold_sweep(&e, &mut r, 8);
    assert!(!ahead.is_empty());
    // R REPLs K003 (the first result): updated records are held to the sync point.
    let repl_call = b"REPL".to_vec();
    assert_eq!(e.pause_ahead(&mut r, &repl_call, 1, Some(1), false), Some(true));
    assert_eq!(repl(&e, &mut r, 3, 30), Status::OK);
    assert!(e.resume_ahead(&mut r, false));
    let mut w = sched(&e);
    let mut a = vec![vec![0u8; 12], q(3)];
    let c = e.call(&mut w, b"GHU ", 1, None, &mut a, None);
    // The wait ended by the limit: not granted.
    assert!(c.is_err() || c.as_ref().is_ok_and(|c| c.status != Status::OK || c.abend.is_some()), "{c:?}");
    e.commit(&mut r, true, None).unwrap();
    assert_eq!(e.read_system(|s| s.locks().locked()), 0);
}

// Call patterns (spec/dli-programs.md 3.6, "Patterns"). A pattern read-ahead must give the
// results the program's own calls give, in order, and leave the program where it would be.
// The expectations are what call-by-call execution on a second program of the same database
// returns (the rules of GU, GN and GNP as in Application Programming APIs, SC19-3647-04, and
// the status codes of Messages and Codes, Volume 4, GC19-4243-03: GE after the last dependent
// of a parent, GB after the last root), never what the read-ahead returned.

use oliviadb_dli::pattern::{Call, Pattern, Step};

fn pcall(f: &[u8; 4], io: u32, ssas: &[&[u8]]) -> Call {
    Call { func: *f, io_len: io, ssas: ssas.iter().map(|s| s.to_vec()).collect() }
}

/// GU of root `k`, then its dependents until GE.
fn dossier_pattern(k: u64) -> Pattern {
    Pattern {
        steps: vec![
            Step { call: pcall(b"GU  ", 12, &[&q(k)]), repeat: false, times: 0 },
            Step { call: pcall(b"GNP ", 8, &[b"KID      "]), repeat: true, times: 0 },
        ],
        cycle: false,
    }
}

/// GN of the next root, then its dependents until GE, again and again.
fn walk_pattern() -> Pattern {
    Pattern {
        steps: vec![
            Step { call: pcall(b"GN  ", 12, &[b"ROOT     "]), repeat: false, times: 0 },
            Step { call: pcall(b"GNP ", 8, &[b"KID      "]), repeat: true, times: 0 },
        ],
        cycle: true,
    }
}

/// What a result is, for comparing: status, the bytes of the I/O area it returns, the mask.
type Seen = (Status, Vec<u8>, Vec<u8>);

/// The call the pattern's cursor is on, made call by call on `p`.
fn by_call(e: &Engine, p: &mut Scheduled, pt: &Pattern, mut at: Option<oliviadb_dli::pattern::Pos>, n: usize) -> Vec<Seen> {
    let mut out = vec![];
    while out.len() < n {
        let Some(j) = at else { break };
        let c = &pt.steps[j.step].call;
        let mut areas = vec![vec![0u8; c.io_len as usize]];
        areas.extend(c.ssas.iter().cloned());
        let r = call(e, p, &c.func, &mut areas);
        let used = r.io_used.min(areas[0].len());
        out.push((r.status, areas[0][..used].to_vec(), p.masks[1].clone()));
        at = pt.advance(j, oliviadb_dli::pattern::Outcome::of(r.status.0));
    }
    out
}

fn seen(r: &[AheadResult]) -> Vec<Seen> {
    r.iter().map(|x| (x.called.status, x.io.clone(), x.mask.clone())).collect()
}

fn first_call(e: &Engine, p: &mut Scheduled, pt: &Pattern) {
    let c = &pt.steps[0].call;
    let mut areas = vec![vec![0u8; c.io_len as usize]];
    areas.extend(c.ssas.iter().cloned());
    assert_eq!(call(e, p, &c.func, &mut areas).status, Status::OK);
}

/// A run is not run past the calls the program was seen to make in it (`times`), even where the
/// data goes on: the learned shape bounds the read-ahead.
#[test]
fn a_run_of_a_pattern_stops_at_the_length_the_program_was_seen_to_walk() {
    let e = engine();
    let mut pt = dossier_pattern(5);
    pt.steps[1].times = 1;
    let mut a = sched(&e);
    first_call(&e, &mut a, &pt);
    let ahead = e.read_ahead_pattern(&mut a, 1, &pt, 64, 1 << 20);
    // The root has two dependents and then GE; the run was seen to be one call long.
    assert_eq!(ahead.len(), 1, "{:?}", seen(&ahead));
    pt.steps[1].times = 0;
    let mut b = sched(&e);
    first_call(&e, &mut b, &pt);
    assert_eq!(e.read_ahead_pattern(&mut b, 1, &pt, 64, 1 << 20).len(), 3);
}

#[test]
fn a_pattern_gives_the_results_of_the_calls_made_one_by_one() {
    let e = engine();
    let pt = dossier_pattern(5);
    let (mut a, mut b) = (sched(&e), sched(&e));
    first_call(&e, &mut a, &pt);
    first_call(&e, &mut b, &pt);
    let ahead = e.read_ahead_pattern(&mut a, 1, &pt, 64, 1 << 20);
    let want = by_call(&e, &mut b, &pt, pt.advance(pt.first(), oliviadb_dli::pattern::Outcome::Found), 3);
    // A001, A002 and GE after them: the run of GNPs ends where the data does.
    assert_eq!(want.iter().map(|x| x.0).collect::<Vec<_>>(), vec![Status::OK, Status::OK, Status::GE]);
    assert_eq!(seen(&ahead), want);
    // Given in full, the program is where its own calls left it: the next call is the same.
    e.settle_ahead(&mut a, None);
    let (mut x, mut y) = ([vec![0u8; 12], q(7)], [vec![0u8; 12], q(7)]);
    let (cx, cy) = (call(&e, &mut a, b"GU  ", &mut x), call(&e, &mut b, b"GU  ", &mut y));
    assert_eq!((cx.status, &x[0], &a.masks[1]), (cy.status, &y[0], &b.masks[1]));
}

#[test]
fn a_pattern_given_in_part_leaves_the_program_after_the_results_it_was_given() {
    let e = engine();
    let pt = dossier_pattern(9);
    let (mut a, mut b) = (sched(&e), sched(&e));
    first_call(&e, &mut a, &pt);
    first_call(&e, &mut b, &pt);
    let ahead = e.read_ahead_pattern(&mut a, 1, &pt, 64, 1 << 20);
    assert_eq!(ahead.len(), 3);
    // The program took the first dependent and then made another call.
    e.settle_ahead(&mut a, Some(1));
    by_call(&e, &mut b, &pt, pt.advance(pt.first(), oliviadb_dli::pattern::Outcome::Found), 1);
    let (mut x, mut y) = ([vec![0u8; 8], b"KID      ".to_vec()], [vec![0u8; 8], b"KID      ".to_vec()]);
    let (cx, cy) = (call(&e, &mut a, b"GNP ", &mut x), call(&e, &mut b, b"GNP ", &mut y));
    assert_eq!((cx.status, &x[0], &a.masks[1]), (cy.status, &y[0], &b.masks[1]));
    assert_eq!(&x[0][..4], b"A002");
}

#[test]
fn a_cycling_pattern_walks_every_dossier_and_ends_with_gb_as_the_calls_do() {
    let e = engine();
    let pt = walk_pattern();
    let (mut a, mut b) = (sched(&e), sched(&e));
    first_call(&e, &mut a, &pt);
    first_call(&e, &mut b, &pt);
    let ahead = e.read_ahead_pattern(&mut a, 1, &pt, 1024, 1 << 20);
    let at = pt.advance(pt.first(), oliviadb_dli::pattern::Outcome::Found);
    // Nine more dossiers of three calls each (two dependents and GE), a GN and its
    // dependents for each root, then GB for the GN after the last.
    let want = by_call(&e, &mut b, &pt, at, ahead.len());
    assert_eq!(seen(&ahead), want);
    assert_eq!(ahead.len(), 3 + 9 * 4 + 1, "the rest of the first dossier, nine more, and GB");
    assert_eq!(ahead.last().unwrap().called.status, Status::GB);
}

#[test]
fn a_pattern_with_a_step_that_holds_or_changes_runs_nothing() {
    let e = engine();
    let mut pt = dossier_pattern(5);
    pt.steps[1].call.func = *b"GHNP";
    let mut a = sched(&e);
    first_call(&e, &mut a, &pt);
    assert!(e.read_ahead_pattern(&mut a, 1, &pt, 64, 1 << 20).is_empty());
    pt.steps[1].call.func = *b"REPL";
    assert!(e.read_ahead_pattern(&mut a, 1, &pt, 64, 1 << 20).is_empty());
    // And nothing was taken: the program goes on as without it.
    let mut x = vec![vec![0u8; 8], b"KID      ".to_vec()];
    assert_eq!(call(&e, &mut a, b"GNP ", &mut x).status, Status::OK);
    assert_eq!(&x[0][..4], b"A001");
}

#[test]
fn a_pattern_is_bounded_by_bytes_and_by_the_number_of_calls() {
    let e = engine();
    let pt = walk_pattern();
    let mut a = sched(&e);
    first_call(&e, &mut a, &pt);
    assert_eq!(e.read_ahead_pattern(&mut a, 1, &pt, 5, 1 << 20).len(), 5);
    let mut b = sched(&e);
    first_call(&e, &mut b, &pt);
    // The budget is checked before each call: a result is given while the bytes so far are under it.
    let few = e.read_ahead_pattern(&mut b, 1, &pt, 1024, 200);
    assert!(!few.is_empty() && few.len() < 12, "{}", few.len());
}

/// OliviaDB/oliviadb#610: a pattern whose first step is a GU, cut by its byte cap, is answered
/// with the cut run (the results of its own steps), not with the ordinary read-ahead of the GU:
/// that runs unqualified GNPs, which the client would give to the qualified calls of the
/// pattern's next steps (spec/dli-programs.md 3.6: results belong to the step they are of).
#[test]
fn a_cut_pattern_that_starts_with_a_gu_is_not_answered_by_the_record_walk() {
    let e = engine_opts(Options { pattern_bytes: Some(1), ..Options::default() });
    let pt = dossier_pattern(5);
    let (mut a, mut b) = (sched(&e), sched(&e));
    first_call(&e, &mut a, &pt);
    first_call(&e, &mut b, &pt);
    let ahead = e.read_ahead_pattern(&mut a, 1, &pt, 64, 1 << 20);
    assert_eq!(seen(&ahead), by_call(&e, &mut b, &pt, pt.advance(pt.first(), oliviadb_dli::pattern::Outcome::Found), 1));
    assert_eq!(ahead.len(), 1, "{:?}", seen(&ahead));
}

#[test]
fn the_switch_of_the_server_runs_no_pattern() {
    let e = engine_opts(Options { pattern_bytes: Some(0), ..Options::default() });
    let pt = dossier_pattern(5);
    let mut a = sched(&e);
    first_call(&e, &mut a, &pt);
    assert!(e.read_ahead_pattern(&mut a, 1, &pt, 64, 1 << 20).is_empty());
}

#[test]
fn a_record_another_program_updated_after_the_pattern_was_learned_is_read_as_committed() {
    let e = engine();
    let pt = walk_pattern();
    // A writer changed K005 and committed after the program's first pass (when a client
    // learns the pattern): the next pass reads the new value, as its own calls do.
    let mut w = sched(&e);
    let mut a = vec![vec![0u8; 12], q(5)];
    assert_eq!(call(&e, &mut w, b"GHU ", &mut a).status, Status::OK);
    let mut a = vec![root_io(5, 55)];
    assert_eq!(call(&e, &mut w, b"REPL", &mut a).status, Status::OK);
    e.commit(&mut w, true, None).unwrap();
    let (mut r, mut c) = (sched(&e), sched(&e));
    first_call(&e, &mut r, &pt);
    first_call(&e, &mut c, &pt);
    let ahead = e.read_ahead_pattern(&mut r, 1, &pt, 1024, 1 << 20);
    assert_eq!(seen(&ahead), by_call(&e, &mut c, &pt, pt.advance(pt.first(), oliviadb_dli::pattern::Outcome::Found), ahead.len()));
    let k5 = ahead.iter().filter(|x| x.io.len() == 12).find(|x| key(&x.io) == "K005").expect("K005 was read");
    assert_eq!(value(&k5.io), 55);
}

#[test]
fn a_pattern_stops_at_a_record_another_program_holds_for_update_and_waits_for_it_in_the_calls() {
    let e = engine();
    let pt = walk_pattern();
    let mut w = sched(&e);
    let mut a = vec![vec![0u8; 12], q(7)];
    assert_eq!(call(&e, &mut w, b"GHU ", &mut a).status, Status::OK);
    let mut a = vec![root_io(7, 77)];
    assert_eq!(call(&e, &mut w, b"REPL", &mut a).status, Status::OK);
    let mut r = sched(&e);
    first_call(&e, &mut r, &pt);
    let before = waits(&e);
    let ahead = e.read_ahead_pattern(&mut r, 1, &pt, 1024, 1 << 20);
    // K003 and K005 with their dependents, then the held K007 stops it without a wait.
    let keys: Vec<String> = ahead.iter().filter(|x| x.io.len() == 12).map(|x| key(&x.io)).collect();
    assert_eq!(keys, vec!["K003", "K005"]);
    assert_eq!(waits(&e), before);
    // Give all of it; the program's next GN waits for the writer's commit point and reads its data.
    e.settle_ahead(&mut r, None);
    let e2 = e.clone();
    let t = answer(move || {
        let mut a = vec![vec![0u8; 12], b"ROOT     ".to_vec()];
        let c = call(&e2, &mut r, b"GN  ", &mut a);
        (c.status, key(&a[0]), value(&a[0]))
    });
    until_waits(&e, before + 1);
    assert!(t.try_recv().is_err());
    e.commit(&mut w, true, None).unwrap();
    assert_eq!(within(&t), (Status::OK, "K007".to_string(), 77));
}
