// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Online use of one system: several programs from several threads (waits retried,
//! no lost update), deadlock victims (BC after INIT STATUS GROUPB), sync point and
//! backout that keep programs scheduled, segment-level locking, unavailable data (BA).

use oliviadb_dli_ffi::*;
use std::ffi::{CString, c_void};

const DBD: &str = "         DBD   NAME=ACCTDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=ACCT,PARENT=0,BYTES=12
         FIELD NAME=(ANO,SEQ,U),BYTES=4,START=1
         SEGM  NAME=TXN,PARENT=ACCT,BYTES=8
         FIELD NAME=(TNO,SEQ,U),BYTES=2,START=1
";
const PSB: &str = "         PCB   TYPE=DB,DBDNAME=ACCTDB,PROCOPT=A,KEYLEN=6
         SENSEG NAME=ACCT,PARENT=0
         SENSEG NAME=TXN,PARENT=ACCT
         PSBGEN LANG=COBOL,PSBNAME=ONLINE,CMPAT=YES
";

const OK: i32 = 0;
const WAIT: i32 = -3;
fn st(s: &str) -> i32 {
    let b = s.as_bytes();
    ((b[0] as i32) << 8) | b[1] as i32
}

struct Sys(*mut OliviaDbSystem);
unsafe impl Send for Sys {}
unsafe impl Sync for Sys {}

struct Prog {
    p: *mut OliviaDbProgram,
    mask: Vec<u8>,
    io_mask: Vec<u8>,
}

impl Prog {
    fn new(sys: &Sys) -> Prog {
        Prog::scheduled(sys, None)
    }

    /// A batch program with its step's BKO= and log (`oliviadb_schedule_batch`).
    fn batch(sys: &Sys, bko: bool, disk_log: bool) -> Prog {
        Prog::scheduled(sys, Some((bko, disk_log)))
    }

    fn scheduled(sys: &Sys, step: Option<(bool, bool)>) -> Prog {
        let name = CString::new("ONLINE").unwrap();
        let p = match step {
            None => unsafe { oliviadb_schedule(sys.0, name.as_ptr(), 1) },
            Some((bko, log)) => unsafe { oliviadb_schedule_batch(sys.0, name.as_ptr(), 1, bko as i32, log as i32) },
        };
        assert!(!p.is_null());
        let mut mask = vec![0u8; unsafe { oliviadb_mask_len(p, 1) }];
        let mut io_mask = vec![0u8; 48];
        unsafe {
            oliviadb_mask_init(p, 1, mask.as_mut_ptr() as *mut c_void, mask.len());
            oliviadb_mask_init(p, 0, io_mask.as_mut_ptr() as *mut c_void, 48);
        }
        Prog { p, mask, io_mask }
    }

    /// One call on the database PCB; `io` in and out.
    fn call(&mut self, f: &str, io: &mut Vec<u8>, ssas: &[&str]) -> i32 {
        let func = format!("{f:<4}");
        let ssa: Vec<CString> = ssas.iter().map(|s| CString::new(*s).unwrap()).collect();
        let mut args = vec![OliviaDbArg { ptr: io.as_mut_ptr() as *mut c_void, len: io.len() }];
        for (s, raw) in ssa.iter().zip(ssas) {
            args.push(OliviaDbArg { ptr: s.as_ptr() as *mut c_void, len: raw.len() });
        }
        unsafe {
            oliviadb_call(self.p, 1, func.as_ptr() as *const c_void, self.mask.as_mut_ptr() as *mut c_void, self.mask.len(), args.as_ptr(), args.len() as i32)
        }
    }

    /// Call until it is not told to wait.
    fn call_retry(&mut self, f: &str, io: &mut Vec<u8>, ssas: &[&str]) -> i32 {
        loop {
            let r = self.call(f, io, ssas);
            if r != WAIT {
                return r;
            }
            std::thread::yield_now();
        }
    }

    fn init(&mut self, what: &str) -> i32 {
        let text = format!("STATUS {what}");
        let mut io = vec![0u8; 4 + text.len()];
        io[1] = io.len() as u8;
        io[4..].copy_from_slice(text.as_bytes());
        let args = [OliviaDbArg { ptr: io.as_mut_ptr() as *mut c_void, len: io.len() }];
        unsafe { oliviadb_call(self.p, 0, b"INIT".as_ptr() as *const c_void, self.io_mask.as_mut_ptr() as *mut c_void, 48, args.as_ptr(), 1) }
    }
}

fn system(name: &str) -> (Sys, std::path::PathBuf) {
    let d = std::env::temp_dir().join(format!("oliviadb-online-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let dir = CString::new(d.to_str().unwrap()).unwrap();
    let s = unsafe { oliviadb_open(dir.as_ptr(), 0) };
    assert!(!s.is_null());
    for t in [DBD, PSB] {
        assert_eq!(unsafe { oliviadb_define(s, t.as_ptr() as *const _, t.len()) }, 0);
    }
    let sys = Sys(s);
    let mut p = Prog::new(&sys);
    for a in ["A001", "A002"] {
        let mut io = format!("{a}00000000").into_bytes();
        assert_eq!(p.call("ISRT", &mut io, &["ACCT     "]), OK);
        for t in ["01", "02"] {
            let mut io = format!("{t}TXNXXX").into_bytes();
            assert_eq!(p.call("ISRT", &mut io, &[&format!("ACCT    (ANO     = {a})"), "TXN      "]), OK);
        }
    }
    assert_eq!(unsafe { oliviadb_terminate(p.p) }, 0);
    (sys, d)
}

#[test]
fn threads_share_a_system_without_lost_updates() {
    let (sys, d) = system("threads");
    let sys = std::sync::Arc::new(sys);
    let hs: Vec<_> = (0..4)
        .map(|_| {
            let sys = sys.clone();
            std::thread::spawn(move || {
                let mut p = Prog::new(&sys);
                for _ in 0..25 {
                    let mut io = vec![b' '; 12];
                    assert_eq!(p.call_retry("GHU", &mut io, &["ACCT    (ANO     = A001)"]), OK);
                    let n: u32 = std::str::from_utf8(&io[4..12]).unwrap().parse().unwrap();
                    io[4..12].copy_from_slice(format!("{:08}", n + 1).as_bytes());
                    assert_eq!(p.call_retry("REPL", &mut io, &[]), OK);
                    assert_eq!(unsafe { oliviadb_sync(p.p) }, 0);
                }
                assert_eq!(unsafe { oliviadb_terminate(p.p) }, 0);
            })
        })
        .collect();
    for h in hs {
        h.join().unwrap();
    }
    let mut p = Prog::new(&sys);
    let mut io = vec![b' '; 12];
    assert_eq!(p.call("GU", &mut io, &["ACCT    (ANO     = A001)"]), OK);
    assert_eq!(&io[4..12], b"00000100", "100 increments from 4 threads");
    unsafe { oliviadb_terminate(p.p) };
    unsafe { oliviadb_close(sys.0) };
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn deadlock_victim_gets_bc_and_sync_backout_keep_programs() {
    let (sys, d) = system("deadlock");
    // b runs with BKO=Y and its log on disk: a victim that has changed the database gets BC
    // only then (Application Programming APIs, SC19-3647-04, "INIT call", PDF p.65).
    let (mut a, mut b) = (Prog::new(&sys), Prog::batch(&sys, true, true));
    assert_eq!(b.init("GROUPB"), OK);
    let mut io = vec![b' '; 12];
    // Each program changes a record (an update lock to the sync point; a get hold alone
    // is positional and would go when the program moves on).
    let touch = |p: &mut Prog, key: &str| {
        let mut io = vec![b' '; 12];
        assert_eq!(p.call("GHU", &mut io, &[&format!("ACCT    (ANO     = {key})")]), OK);
        io[11] = if io[11] == b'9' { b'8' } else { b'9' };
        assert_eq!(p.call("REPL", &mut io, &[]), OK);
    };
    touch(&mut a, "A001");
    touch(&mut b, "A002");
    assert_eq!(a.call("GHU", &mut io, &["ACCT    (ANO     = A002)"]), WAIT);
    // b now waits for a, which waits for b: b, the requester and the one prepared for BC,
    // is the victim, backed out, still scheduled.
    assert_eq!(b.call("GHU", &mut io, &["ACCT    (ANO     = A001)"]), st("BC"));
    assert_eq!(a.call("GHU", &mut io, &["ACCT    (ANO     = A002)"]), OK);
    assert_eq!(unsafe { oliviadb_sync(a.p) }, 0);
    // Backout keeps the program: an insert is undone, the next call works.
    let mut ins = b"A009NEWACCT ".to_vec();
    assert_eq!(b.call_retry("ISRT", &mut ins, &["ACCT     "]), OK);
    assert_eq!(unsafe { oliviadb_backout(b.p) }, 0);
    assert_eq!(b.call("GU", &mut io, &["ACCT    (ANO     = A009)"]), st("GE"));
    assert_eq!(b.call("ISRT", &mut ins, &["ACCT     "]), OK);
    assert_eq!(unsafe { oliviadb_sync(b.p) }, 0);
    assert_eq!(a.call("GU", &mut io, &["ACCT    (ANO     = A009)"]), OK);
    unsafe {
        oliviadb_terminate(a.p);
        oliviadb_terminate(b.p);
        oliviadb_close(sys.0);
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// "When a deadlock occurs in batch and the INIT STATUS GROUPB call has been issued": BC
/// when the program changed nothing, or changed the database with a disk log and BKO=Y; a
/// 777 pseudoabend when it changed the database without them (Application Programming
/// APIs, SC19-3647-04, "Enabling deadlock occurrence status codes: INIT STATUS GROUPB",
/// PDF p.65). Both ways the victim's changes are backed out.
#[test]
fn deadlock_victim_in_batch_needs_dynamic_backout_for_bc_after_changes() {
    for (bko, log, changes, want) in [(false, true, true, -2), (true, false, true, -2), (false, false, false, st("BC")), (true, true, true, st("BC"))] {
        let (sys, d) = system(&format!("victim-{bko}-{log}-{changes}"));
        let (mut a, mut b) = (Prog::new(&sys), Prog::batch(&sys, bko, log));
        assert_eq!(b.init("GROUPB"), OK);
        let mut io = vec![b' '; 12];
        assert_eq!(a.call("GHU", &mut io, &["ACCT    (ANO     = A001)"]), OK);
        io[11] = b'7';
        assert_eq!(a.call("REPL", &mut io, &[]), OK);
        let mut io = vec![b' '; 12];
        assert_eq!(b.call("GHU", &mut io, &["ACCT    (ANO     = A002)"]), OK);
        if changes {
            io[11] = b'5';
            assert_eq!(b.call("REPL", &mut io, &[]), OK);
        } else {
            // A hold without a change: keep the lock with an update of nothing else.
            assert_eq!(b.call("REPL", &mut io, &[]), OK);
        }
        assert_eq!(a.call("GHU", &mut io, &["ACCT    (ANO     = A002)"]), WAIT);
        let r = b.call("GHU", &mut io, &["ACCT    (ANO     = A001)"]);
        assert_eq!(r, want, "bko {bko} log {log} changes {changes}");
        if r == -2 {
            let code = unsafe { std::ffi::CStr::from_ptr(oliviadb_abend_code(b.p)) }.to_string_lossy().into_owned();
            assert_eq!(code, "U0777");
            unsafe { oliviadb_abort(b.p) };
        } else {
            unsafe { oliviadb_terminate(b.p) };
        }
        // The victim's change is gone either way.
        assert_eq!(a.call_retry("GHU", &mut io, &["ACCT    (ANO     = A002)"]), OK);
        assert_eq!(io[11], b'0');
        unsafe {
            oliviadb_terminate(a.p);
            oliviadb_close(sys.0);
        }
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[test]
fn segment_level_locking_and_unavailable_data() {
    let (sys, d) = system("segment");
    let mut io = vec![b' '; 8];
    // Record level (default): a hold on one TXN blocks the other TXN of the account.
    let (mut a, mut b) = (Prog::new(&sys), Prog::new(&sys));
    assert_eq!(a.call("GHU", &mut io, &["ACCT    (ANO     = A001)", "TXN     (TNO     = 01)"]), OK);
    assert_eq!(b.call("GHU", &mut io, &["ACCT    (ANO     = A001)", "TXN     (TNO     = 02)"]), WAIT);
    unsafe {
        oliviadb_sync(a.p);
        oliviadb_sync(b.p);
        oliviadb_set_lock_level(sys.0, 1);
    }
    // Segment level: different dependents of one record proceed together; holding the
    // root waits for the reader below it (a hold on a segment waits for readers of its
    // dependents: ancestors are share-locked by readers).
    assert_eq!(a.call("GHU", &mut io, &["ACCT    (ANO     = A001)", "TXN     (TNO     = 01)"]), OK);
    assert_eq!(b.call("GHU", &mut io, &["ACCT    (ANO     = A001)", "TXN     (TNO     = 02)"]), OK);
    let mut root = vec![b' '; 12];
    assert_eq!(b.call("GHU", &mut root, &["ACCT    (ANO     = A001)"]), WAIT);
    unsafe { oliviadb_sync(a.p) };
    assert_eq!(b.call("GHU", &mut root, &["ACCT    (ANO     = A001)"]), OK);
    assert_eq!(b.call("DLET", &mut root, &[]), OK);
    unsafe { oliviadb_backout(b.p) };
    // Unavailable data: BA after INIT STATUS GROUPA, abend U3303 without.
    let dbd = CString::new("ACCTDB").unwrap();
    unsafe { oliviadb_set_unavailable(sys.0, dbd.as_ptr(), 1) };
    assert_eq!(a.init("GROUPA"), OK);
    assert_eq!(a.call("GU", &mut io, &["ACCT     "]), st("BA"));
    assert_eq!(b.call("GU", &mut io, &["ACCT     "]), -2);
    let code = unsafe { std::ffi::CStr::from_ptr(oliviadb_abend_code(b.p)) };
    assert_eq!(code.to_str().unwrap(), "U3303");
    unsafe {
        oliviadb_set_unavailable(sys.0, dbd.as_ptr(), 0);
    }
    assert_eq!(a.call("GU", &mut io, &["ACCT     "]), OK);
    unsafe {
        oliviadb_terminate(a.p);
        oliviadb_abort(b.p);
        oliviadb_close(sys.0);
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// A reader meeting another program's uncommitted insert waits for its sync point
/// (program isolation: the inserted segment and its database record stay locked until
/// the inserter's sync point).
#[test]
fn readers_wait_for_uncommitted_inserts() {
    let (sys, d) = system("insert");
    let (mut a, mut b) = (Prog::new(&sys), Prog::new(&sys));
    let mut io = b"A005NEWACCT ".to_vec();
    assert_eq!(a.call("ISRT", &mut io, &["ACCT     "]), OK);
    let mut r = vec![b' '; 12];
    // A direct read of the new key and a sequential read passing it both wait.
    assert_eq!(b.call("GU", &mut r, &["ACCT    (ANO     = A005)"]), WAIT);
    assert_eq!(b.call("GU", &mut r, &["ACCT    (ANO     > A002)"]), WAIT);
    // Reads that do not reach it do not wait.
    assert_eq!(b.call("GU", &mut r, &["ACCT    (ANO     = A001)"]), OK);
    unsafe { oliviadb_sync(a.p) };
    assert_eq!(b.call("GU", &mut r, &["ACCT    (ANO     = A005)"]), OK);
    // A backed-out insert: the reader waits, then finds nothing.
    let mut io = b"A006NEWACCT ".to_vec();
    assert_eq!(a.call("ISRT", &mut io, &["ACCT     "]), OK);
    unsafe { oliviadb_sync(b.p) };
    assert_eq!(b.call("GU", &mut r, &["ACCT    (ANO     = A006)"]), WAIT);
    unsafe { oliviadb_backout(a.p) };
    assert_eq!(b.call("GU", &mut r, &["ACCT    (ANO     = A006)"]), st("GE"));
    unsafe {
        oliviadb_terminate(a.p);
        oliviadb_terminate(b.p);
        oliviadb_close(sys.0);
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// A host that closes the system while one of its programs is still scheduled: the program keeps
/// the system alive (it holds a reference of its own), its calls, sync point and termination
/// work, and the store is released when the program ends. Before, the program read the freed
/// system (a use after free; run with `MallocScribble=1` on macOS to see it fail reliably).
#[test]
fn system_closed_while_a_program_runs() {
    let (sys, d) = system("closed-early");
    let mut p = Prog::new(&sys);
    unsafe { oliviadb_close(sys.0) };
    let mut io = vec![0u8; 12];
    assert_eq!(p.call("GU", &mut io, &["ACCT    (ANO     = A001)"]), OK);
    assert_eq!(&io[..4], b"A001");
    let mut io = b"03TXNXXX".to_vec();
    assert_eq!(p.call("ISRT", &mut io, &["ACCT    (ANO     = A001)", "TXN      "]), OK);
    assert_eq!(unsafe { oliviadb_sync(p.p) }, 0);
    assert_eq!(unsafe { oliviadb_terminate(p.p) }, 0);
    // The program ended: the last reference is gone, the store can be opened again.
    let dir = CString::new(d.to_str().unwrap()).unwrap();
    let s = unsafe { oliviadb_open(dir.as_ptr(), 0) };
    assert!(!s.is_null(), "the store is still held after the program ended");
    unsafe { oliviadb_close(s) };
    let _ = std::fs::remove_dir_all(&d);
}
