// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Through the C ABI: an HDAM database whose RMNAME= module is not registered is refused
//! when first used, naming the module (IMS places the roots with the module the DBD names:
//! Database Administration, "Determining which randomizing module to use (HDAM and PHDAM
//! only)"); `oliviadb_register_olvhash1(sys, "*")` (C ABI 15) is the host's explicit choice of
//! OliviaDB's own module for it.

use oliviadb_dli_ffi::*;
use std::ffi::{CStr, CString, c_void};

const DBD: &str = "         DBD   NAME=HDB3,ACCESS=(HDAM,VSAM),RMNAME=(NOSUCH,2,5,100)\n         SEGM  NAME=R,PARENT=0,BYTES=8\n         FIELD NAME=(K,SEQ,U),BYTES=4,START=1\n";
const PSB: &str = "         PCB   TYPE=DB,DBDNAME=HDB3,PROCOPT=A,KEYLEN=4\n         SENSEG NAME=R,PARENT=0\n         PSBGEN LANG=COBOL,PSBNAME=HP3\n";

#[test]
fn an_unregistered_module_is_refused_until_the_host_chooses_olvhash1() {
    assert_eq!(oliviadb_abi_version(), 15);
    let d = std::env::temp_dir().join(format!("oliviadb-ffi-rand-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let dir = CString::new(d.to_str().unwrap()).unwrap();
    let s = unsafe { oliviadb_open(dir.as_ptr(), 0) };
    assert!(!s.is_null());
    for t in [DBD, PSB] {
        assert_eq!(unsafe { oliviadb_define(s, t.as_ptr() as *const _, t.len()) }, 0);
    }
    let psb = CString::new("HP3").unwrap();
    let p = unsafe { oliviadb_schedule(s, psb.as_ptr(), 1) };
    let isrt = |p: *mut OliviaDbProgram| {
        let (mut io, ssa) = (*b"K001DATA", b"R        ");
        let mut args = [OliviaDbArg { ptr: io.as_mut_ptr() as *mut c_void, len: 8 }, OliviaDbArg { ptr: ssa.as_ptr() as *mut c_void, len: ssa.len() }];
        unsafe { oliviadb_call(p, 1, b"ISRT".as_ptr() as *const _, std::ptr::null_mut(), 0, args.as_mut_ptr(), 2) }
    };
    if p.is_null() {
        let e = unsafe { CStr::from_ptr(oliviadb_last_error()) }.to_string_lossy().into_owned();
        assert!(e.contains("randomizing module NOSUCH is not registered"), "{e}");
    } else {
        assert_ne!(isrt(p), 0, "not run with another module");
        unsafe { oliviadb_abort(p) };
    }
    let star = CString::new("*").unwrap();
    assert_eq!(unsafe { oliviadb_register_olvhash1(s, star.as_ptr()) }, 0);
    let p = unsafe { oliviadb_schedule(s, psb.as_ptr(), 1) };
    assert!(!p.is_null());
    assert_eq!(isrt(p), 0);
    assert_eq!(unsafe { oliviadb_terminate(p) }, 0);
    unsafe { oliviadb_close(s) };
    let _ = std::fs::remove_dir_all(&d);
}
