// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! The store lock through the C ABI (spec/storage-format.md, "Store lock"): opening a system
//! whose store another opener holds returns no system, and scheduling a PSB whose database
//! is mapped to a held store returns no program; `oliviadb_last_error` says the store is in
//! use and names the holder's process. (Across processes: oliviadb-core's tests/store_lock.rs.)

use oliviadb_dli_ffi::*;
use std::ffi::{CStr, CString};

const DBD: &str =
    "         DBD   NAME=CUSTDB,ACCESS=(HIDAM,VSAM)\n         SEGM  NAME=CUST,PARENT=0,BYTES=8\n         FIELD NAME=(CNO,SEQ,U),BYTES=4,START=1,TYPE=C\n";
const PSB: &str = "         PCB   TYPE=DB,DBDNAME=CUSTDB,PROCOPT=A,KEYLEN=4\n         SENSEG NAME=CUST,PARENT=0\n         PSBGEN LANG=COBOL,PSBNAME=CPSB\n";

fn last_error() -> String {
    unsafe { CStr::from_ptr(oliviadb_last_error()) }.to_string_lossy().into_owned()
}

#[test]
fn held_stores_are_refused_with_their_holder() {
    let d = std::env::temp_dir().join(format!("oliviadb-ffi-lock-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let c = |p: &std::path::Path| CString::new(p.to_str().unwrap()).unwrap();
    let a = unsafe { oliviadb_open(c(&d.join("sys")).as_ptr(), 0) };
    assert!(!a.is_null());
    // A second system on the same store.
    let b = unsafe { oliviadb_open(c(&d.join("sys")).as_ptr(), 0) };
    assert!(b.is_null());
    let e = last_error();
    assert!(e.contains("in use") && e.contains(&format!("pid {}", std::process::id())), "{e}");
    // A database mapped to a store another opener holds: refused when scheduled.
    let held = oliviadb_core::Db::open(
        oliviadb_core::vfs::OsVfs::arc(),
        d.join("CUSTDB").to_str().unwrap(),
        oliviadb_core::Options::default(),
        std::sync::Arc::new(oliviadb_core::clock::SystemClock),
    )
    .unwrap();
    for t in [DBD, PSB] {
        assert_eq!(unsafe { oliviadb_define(a, t.as_ptr() as *const _, t.len()) }, 0);
    }
    let db = CString::new("CUSTDB").unwrap();
    assert_eq!(unsafe { oliviadb_map_database(a, db.as_ptr(), c(&d.join("CUSTDB")).as_ptr()) }, 0);
    let psb = CString::new("CPSB").unwrap();
    let p = unsafe { oliviadb_schedule(a, psb.as_ptr(), 0) };
    assert!(p.is_null());
    let e = last_error();
    assert!(e.contains("in use") && e.contains("CUSTDB"), "{e}");
    drop(held);
    let p = unsafe { oliviadb_schedule(a, psb.as_ptr(), 0) };
    assert!(!p.is_null(), "{}", last_error());
    assert_eq!(unsafe { oliviadb_terminate(p) }, 0);
    unsafe { oliviadb_close(a) };
    let _ = std::fs::remove_dir_all(&d);
}
