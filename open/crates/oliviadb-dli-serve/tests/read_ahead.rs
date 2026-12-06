// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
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
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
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

const RT: Runtime = Runtime::ASCII_BE;
/// The roots loaded: K001, K003, ..., K019 (odd keys, so a test can insert between them),
/// each with two dependents A001 and A002, value 0.
const ROOTS: [u64; 10] = [1, 3, 5, 7, 9, 11, 13, 15, 17, 19];

fn engine() -> Arc<Engine> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!("olv-ra-lib-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("radb.dbd"), DBD).unwrap();
    std::fs::write(dir.join("rapsb.psb"), PSB).unwrap();
    std::fs::write(dir.join("rago.psb"), PSB_GO).unwrap();
    let sys = System::open(SimVfs::new(11), "sys", DbOptions::default()).unwrap();
    let e = Engine::new(sys, Options { libraries: vec![dir.clone()], ..Options::default() }).unwrap();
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
