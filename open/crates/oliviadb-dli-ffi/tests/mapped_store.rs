// SPDX-License-Identifier: Apache-2.0
//! Through the C ABI: a mapped store that holds a store's files but no `CURRENT` is refused when it
//! is mapped, as the system store is when it is opened, and not at the first PSB that uses the
//! database (OliviaDB/oliviadb#1053). Nothing is written by the refusal.

use oliviadb_dli_ffi::*;
use std::ffi::{CStr, CString, c_void};
use std::path::Path;

const DBD: &str =
    "         DBD   NAME=KDB,ACCESS=(HIDAM,VSAM)\n         SEGM  NAME=R,PARENT=0,BYTES=8\n         FIELD NAME=(K,SEQ,U),BYTES=4,START=1\n         DBDGEN\n";
const PSB: &str = "         PCB   TYPE=DB,DBDNAME=KDB,PROCOPT=A,KEYLEN=4\n         SENSEG NAME=R,PARENT=0\n         PSBGEN LANG=COBOL,PSBNAME=KP\n";

fn c(p: &Path) -> CString {
    CString::new(p.to_str().unwrap()).unwrap()
}

fn last() -> String {
    unsafe { CStr::from_ptr(oliviadb_last_error()) }.to_string_lossy().into_owned()
}

fn open(dir: &Path) -> *mut OliviaDbSystem {
    let s = unsafe { oliviadb_open(c(dir).as_ptr(), 0) };
    assert!(!s.is_null(), "{}", last());
    for t in [DBD, PSB] {
        assert_eq!(unsafe { oliviadb_define(s, t.as_ptr() as *const _, t.len()) }, 0, "{}", last());
    }
    s
}

fn map(s: *mut OliviaDbSystem, dir: &Path) -> i32 {
    unsafe { oliviadb_map_database(s, c"KDB".as_ptr(), c(dir).as_ptr()) }
}

/// One root written through a scheduled program.
fn write(s: *mut OliviaDbSystem) {
    let p = unsafe { oliviadb_schedule(s, c"KP".as_ptr(), 1) };
    assert!(!p.is_null(), "{}", last());
    let (mut io, ssa) = (*b"K001DATA", b"R        ");
    let mut args = [OliviaDbArg { ptr: io.as_mut_ptr() as *mut c_void, len: 8 }, OliviaDbArg { ptr: ssa.as_ptr() as *mut c_void, len: ssa.len() }];
    assert_eq!(unsafe { oliviadb_call(p, 1, b"ISRT".as_ptr() as *const _, std::ptr::null_mut(), 0, args.as_mut_ptr(), 2) }, 0);
    assert_eq!(unsafe { oliviadb_terminate(p) }, 0);
}

#[test]
fn a_mapped_store_without_current_is_refused_at_the_mapping() {
    let base = std::env::temp_dir().join(format!("oliviadb-ffi-mapped-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let mapped = base.join("mapped");

    let s = open(&base.join("sys"));
    assert_eq!(map(s, &mapped), 0, "a directory that does not exist is a new database");
    write(s);
    unsafe { oliviadb_close(s) };
    std::fs::remove_file(mapped.join("CURRENT")).unwrap();

    let s = open(&base.join("other"));
    assert_eq!(map(s, &mapped), -1);
    assert!(last().contains("corruption: ") && last().contains("CURRENT"), "{}", last());
    assert!(!mapped.join("CURRENT").exists(), "nothing was changed");
    unsafe { oliviadb_close(s) };
    let _ = std::fs::remove_dir_all(&base);
}
