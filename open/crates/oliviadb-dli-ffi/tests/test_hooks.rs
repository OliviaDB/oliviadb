// SPDX-License-Identifier: Apache-2.0
//! C ABI 21, `oliviadb_test_schedule`, `oliviadb_test_reset`, `oliviadb_test_end`: a test program
//! scheduled on a store, a unit of work backed out between test cases, a fresh program for the
//! next suite. The status codes are those of IMS: GE for a GU that finds no segment (IMS 15.5
//! Messages and Codes, Volume 4, chapter 9 "DL/I status codes", GE) and II for an insert of a
//! segment that exists (II). The calls are the explicit-call entry of the library, not the COBOL
//! CALL (samples/cobol-check runs the real COBOL Check through it).

use oliviadb_dli_ffi::*;
use std::ffi::{CString, c_void};

const DBD: &str = "         DBD   NAME=TDB,ACCESS=(HDAM,VSAM),RMNAME=(OLVHASH1,2,5,100)\n         SEGM  NAME=R,PARENT=0,BYTES=8\n         FIELD NAME=(K,SEQ,U),BYTES=4,START=1\n         DBDGEN\n         FINISH\n         END\n";
const PSB: &str =
    "         PCB   TYPE=DB,DBDNAME=TDB,PROCOPT=A,KEYLEN=4\n         SENSEG NAME=R,PARENT=0\n         PSBGEN LANG=COBOL,PSBNAME=TPSB\n         END\n";

fn call(p: *mut OliviaDbProgram, func: &[u8; 4], io: &mut [u8; 8], ssa: &[u8]) -> i32 {
    let mut args = [OliviaDbArg { ptr: io.as_mut_ptr() as *mut c_void, len: 8 }, OliviaDbArg { ptr: ssa.as_ptr() as *mut c_void, len: ssa.len() }];
    unsafe { oliviadb_call(p, 1, func.as_ptr() as *const _, std::ptr::null_mut(), 0, args.as_mut_ptr(), 2) }
}

fn status(s: &[u8; 2]) -> i32 {
    ((s[0] as i32) << 8) | s[1] as i32
}

#[test]
fn a_reset_between_test_cases_backs_out_the_unit_of_work() {
    let base = std::env::temp_dir().join(format!("oliviadb-ffi-testhooks-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("lib")).unwrap();
    std::fs::write(base.join("lib/TDB.dbd"), DBD).unwrap();
    std::fs::write(base.join("lib/TPSB.psb"), PSB).unwrap();
    let store = CString::new(base.join("store").to_str().unwrap()).unwrap();
    let lib = CString::new(base.join("lib").to_str().unwrap()).unwrap();
    let psb = CString::new("TPSB").unwrap();

    // No test program yet: the reset says so.
    assert_eq!(unsafe { oliviadb_test_reset() }, -1);

    let p = unsafe { oliviadb_test_schedule(store.as_ptr(), lib.as_ptr(), psb.as_ptr(), 1) };
    assert!(!p.is_null());
    let key = *b"R        ";
    let q = *b"R       (K        =K001)";
    // Case 1: insert, find.
    let mut io = *b"K001DATA";
    assert_eq!(call(p, b"ISRT", &mut io, &key), 0);
    assert_eq!(call(p, b"GU  ", &mut io, &q), 0);
    // A second insert of the same key is II.
    assert_eq!(call(p, b"ISRT", &mut io, &key), status(b"II"));
    // The reset: the segment is gone.
    assert_eq!(unsafe { oliviadb_test_reset() }, 0);
    assert_eq!(call(p, b"GU  ", &mut io, &q), status(b"GE"));
    // Case 2 starts clean: the insert works again.
    assert_eq!(call(p, b"ISRT", &mut io, &key), 0);

    // Scheduling again ends the program (its insert is discarded) and gives a fresh one on the same store.
    let p2 = unsafe { oliviadb_test_schedule(store.as_ptr(), std::ptr::null(), psb.as_ptr(), 1) };
    assert!(!p2.is_null());
    assert_eq!(call(p2, b"GU  ", &mut io, &q), status(b"GE"));

    assert_eq!(unsafe { oliviadb_test_end() }, 0);
    assert_eq!(unsafe { oliviadb_test_reset() }, -1);
    let _ = std::fs::remove_dir_all(&base);
}
