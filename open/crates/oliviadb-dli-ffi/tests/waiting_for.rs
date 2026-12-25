// SPDX-License-Identifier: Apache-2.0
//! C ABI 23: `oliviadb_program_id` and `oliviadb_waiting_for`. A deadlock that goes through a
//! lock of the host's own: program B holds order 77 in the host and waits for a customer
//! record program A changed, while A asks the host for order 77.

use oliviadb_dli_ffi::*;
use std::collections::HashMap;
use std::ffi::{CString, c_void};

const DBD: &str =
    "         DBD   NAME=CUSTDB,ACCESS=(HIDAM,VSAM)\n         SEGM  NAME=CUST,PARENT=0,BYTES=8\n         FIELD NAME=(CNO,SEQ,U),BYTES=4,START=1,TYPE=C\n";
const PSB: &str = "         PCB   TYPE=DB,DBDNAME=CUSTDB,PROCOPT=A,KEYLEN=4\n         SENSEG NAME=CUST,PARENT=0\n         PSBGEN LANG=COBOL,PSBNAME=CPSB\n";

unsafe fn call(p: *mut OliviaDbProgram, func: &[u8; 4], io: &mut [u8; 8], ssa: Option<&str>) -> i32 {
    let mut ssa = ssa.map(|s| s.as_bytes().to_vec());
    let mut args = vec![OliviaDbArg { ptr: io.as_mut_ptr() as *mut c_void, len: io.len() }];
    if let Some(s) = ssa.as_mut() {
        args.push(OliviaDbArg { ptr: s.as_mut_ptr() as *mut c_void, len: s.len() });
    }
    unsafe { oliviadb_call(p, 1, func.as_ptr() as *const _, std::ptr::null_mut(), 0, args.as_ptr(), args.len() as _) }
}

/// The programs the library names, asked for with no room first, then with the room it wants.
unsafe fn waiting_for(p: *const OliviaDbProgram) -> Vec<u64> {
    let n = unsafe { oliviadb_waiting_for(p, std::ptr::null_mut(), 0) };
    assert!(n >= 0);
    let mut ids = vec![0; n as usize];
    assert_eq!(unsafe { oliviadb_waiting_for(p, ids.as_mut_ptr(), n) }, n);
    ids
}

#[test]
fn a_host_sees_a_cycle_through_its_own_lock() {
    let d = std::env::temp_dir().join(format!("oliviadb-ffi-waiting-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let dir = CString::new(d.to_str().unwrap()).unwrap();
    let one = Some("CUST    (CNO     = C001)");
    unsafe {
        let sys = oliviadb_open(dir.as_ptr(), 0);
        assert!(!sys.is_null());
        for t in [DBD, PSB] {
            assert_eq!(oliviadb_define(sys, t.as_ptr() as *const _, t.len()), 0);
        }
        let schedule = || oliviadb_schedule(sys, c"CPSB".as_ptr(), 1);
        let mut io = *b"C001AAAA";
        let load = schedule();
        assert_eq!(call(load, b"ISRT", &mut io, Some("CUST     ")), 0);
        assert_eq!(oliviadb_terminate(load), 0);

        let (a, b) = (schedule(), schedule());
        let (ida, idb) = (oliviadb_program_id(a), oliviadb_program_id(b));
        assert!(ida > 0 && idb > 0 && ida != idb);
        // The host's locks: order number -> the program that holds it.
        let mut orders: HashMap<u32, u64> = HashMap::new();
        assert_eq!(call(a, b"GHU ", &mut io, one), 0);
        assert_eq!(call(a, b"REPL", &mut io, None), 0);
        orders.insert(77, idb);
        assert_eq!(call(b, b"GHU ", &mut io, one), -3);
        assert_eq!(waiting_for(b), [ida]);
        assert_eq!(waiting_for(a), Vec::<u64>::new());
        // A asks for order 77: its holder waits, through DL/I, for A.
        let holder = orders[&77];
        assert_eq!(holder, idb);
        assert!(waiting_for(b).contains(&ida), "the cycle");
        // The host resolves it: B is backed out and gives up its order.
        assert_eq!(oliviadb_backout(b), 0);
        orders.remove(&77);
        assert_eq!(waiting_for(b), Vec::<u64>::new());
        orders.insert(77, ida);
        assert_eq!(oliviadb_terminate(a), 0);
        assert_eq!(call(b, b"GHU ", &mut io, one), 0);

        // Two shared holders and too little room.
        let (c, e) = (schedule(), schedule());
        assert_eq!(oliviadb_backout(b), 0);
        assert_eq!(call(b, b"GU  ", &mut io, one), 0);
        assert_eq!(call(c, b"GU  ", &mut io, one), 0);
        assert_eq!(call(e, b"GHU ", &mut io, one), -3);
        let mut first = [0u64; 2];
        assert_eq!(oliviadb_waiting_for(e, first.as_mut_ptr(), 1), 2, "the full count");
        assert_eq!(first[1], 0, "no more than cap is written");
        let mut both = [idb, oliviadb_program_id(c)];
        both.sort_unstable();
        assert_eq!(waiting_for(e), both);
        assert_eq!(oliviadb_waiting_for(e, std::ptr::null_mut(), 1), -1);
        assert_eq!(oliviadb_program_id(std::ptr::null()), 0);
        for p in [b, c, e] {
            oliviadb_abort(p);
        }
        oliviadb_close(sys);
    }
    let _ = std::fs::remove_dir_all(&d);
}
