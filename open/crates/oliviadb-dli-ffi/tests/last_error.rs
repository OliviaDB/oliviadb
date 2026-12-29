// SPDX-License-Identifier: Apache-2.0
//! `oliviadb_last_error` is the last call's: a successful DL/I call after a refused one leaves no
//! message (OliviaDB/oliviadb-enterprise#6).

use oliviadb_dli_ffi::*;
use std::ffi::{CStr, CString, c_void};

fn last_error() -> String {
    unsafe { CStr::from_ptr(oliviadb_last_error()) }.to_string_lossy().into_owned()
}

#[test]
fn a_call_that_succeeds_leaves_no_message() {
    let d = std::env::temp_dir().join(format!("oliviadb-ffi-last-error-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let dir = CString::new(d.to_str().unwrap()).unwrap();
    let s = unsafe { oliviadb_open(dir.as_ptr(), 0) };
    assert!(!s.is_null(), "{}", last_error());
    let dbd =
        "         DBD   NAME=CUSTDB,ACCESS=(HIDAM,VSAM)\n         SEGM  NAME=CUST,PARENT=0,BYTES=4\n         FIELD NAME=(CNO,SEQ,U),BYTES=4,START=1,TYPE=C\n";
    let psb = "         PCB   TYPE=DB,DBDNAME=CUSTDB,PROCOPT=A,KEYLEN=4\n         SENSEG NAME=CUST,PARENT=0\n         PSBGEN LANG=COBOL,PSBNAME=CPSB\n";
    for t in [dbd, psb] {
        assert_eq!(unsafe { oliviadb_define(s, t.as_ptr() as *const _, t.len()) }, 0, "{}", last_error());
    }
    let name = CString::new("CPSB").unwrap();
    // ASCII areas.
    let p = unsafe { oliviadb_schedule(s, name.as_ptr(), 1) };
    assert!(!p.is_null(), "{}", last_error());
    let (func, mut mask) = (*b"ISRT", vec![0u8; 256]);
    let mut io = *b"0001";
    let mut ssa = *b"CUST     ";
    let args = [OliviaDbArg { ptr: io.as_mut_ptr() as *mut c_void, len: io.len() }, OliviaDbArg { ptr: ssa.as_mut_ptr() as *mut c_void, len: ssa.len() }];
    let ml = mask.len();
    let call =
        |pcb: i32, mask: &mut Vec<u8>| unsafe { oliviadb_call(p, pcb, func.as_ptr() as *const c_void, mask.as_mut_ptr() as *mut c_void, ml, args.as_ptr(), 2) };
    assert_eq!(call(99, &mut mask), -1);
    assert!(!last_error().is_empty());
    call(1, &mut mask);
    assert_eq!(&mask[10..12], b"  ");
    assert_eq!(last_error(), "");
    // oliviadb_sync clears an earlier failure's message too (OliviaDB/oliviadb-enterprise#46 item 3).
    assert_eq!(call(99, &mut mask), -1);
    assert!(!last_error().is_empty());
    assert_eq!(unsafe { oliviadb_sync(p) }, 0);
    assert_eq!(last_error(), "", "oliviadb_sync must clear oliviadb_last_error()");
    assert_eq!(unsafe { oliviadb_terminate(p) }, 0);
    unsafe { oliviadb_close(s) };
    let _ = std::fs::remove_dir_all(&d);
}
