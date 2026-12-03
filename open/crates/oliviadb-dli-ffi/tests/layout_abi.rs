// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! The layout functions of ABI version 6 through the C ABI: register (the same layout gives
//! the same number), a default, registration refused on a node that may not register, a
//! program name and a layout for the next call accepted.

use oliviadb_dli_ffi::*;
use std::ffi::CString;

const DBD: &str =
    "         DBD   NAME=CUSTDB,ACCESS=(HIDAM,VSAM)\n         SEGM  NAME=CUST,PARENT=0,BYTES=8\n         FIELD NAME=(CNO,SEQ,U),BYTES=4,START=1,TYPE=C\n";
const PSB: &str = "         PCB   TYPE=DB,DBDNAME=CUSTDB,PROCOPT=A,KEYLEN=4\n         SENSEG NAME=CUST,PARENT=0\n         PSBGEN LANG=COBOL,PSBNAME=CPSB\n";
const LAYOUT: &str = "{\"fields\":[{\"encoding\":\"char(37)\",\"length\":4,\"name\":\"CNO\",\"number\":1,\"offset\":0}],\"ims\":{\"dbd\":\"CUSTDB\"},\"length\":8,\"node_type\":\"CUST\",\"variants\":[]}";

#[test]
fn layout_functions() {
    assert!(oliviadb_abi_version() >= 6);
    let d = std::env::temp_dir().join(format!("oliviadb-layout-abi-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let dir = CString::new(d.to_str().unwrap()).unwrap();
    let s = unsafe { oliviadb_open(dir.as_ptr(), 0) };
    assert!(!s.is_null());
    for t in [DBD, PSB] {
        assert_eq!(unsafe { oliviadb_define(s, t.as_ptr() as *const _, t.len()) }, 0);
    }
    let db = CString::new("CUSTDB").unwrap();
    let seg = CString::new("CUST").unwrap();
    let n = unsafe { oliviadb_register_layout(s, db.as_ptr(), LAYOUT.as_ptr() as *const _, LAYOUT.len()) };
    assert_eq!(n, 1);
    assert_eq!(unsafe { oliviadb_register_layout(s, db.as_ptr(), LAYOUT.as_ptr() as *const _, LAYOUT.len()) }, 1);
    assert_eq!(unsafe { oliviadb_set_segment_layout(s, std::ptr::null(), db.as_ptr(), seg.as_ptr(), 1) }, 0);
    assert_eq!(unsafe { oliviadb_set_segment_layout(s, std::ptr::null(), db.as_ptr(), seg.as_ptr(), 7) }, -1, "no layout 7");
    assert_eq!(unsafe { oliviadb_set_layout_registration(s, 0) }, 0);
    let other = LAYOUT.replace("char(37)", "bytes");
    assert_eq!(unsafe { oliviadb_register_layout(s, db.as_ptr(), other.as_ptr() as *const _, other.len()) }, -1, "refused on this node");
    let psb = CString::new("CPSB").unwrap();
    let p = unsafe { oliviadb_schedule(s, psb.as_ptr(), 0) };
    assert!(!p.is_null());
    let name = CString::new("PAYROLL").unwrap();
    assert_eq!(unsafe { oliviadb_set_program_name(p, name.as_ptr()) }, 0);
    assert_eq!(unsafe { oliviadb_set_write_layout(p, seg.as_ptr(), 1, -1) }, 0);
    assert_eq!(unsafe { oliviadb_terminate(p) }, 0);
    unsafe { oliviadb_close(s) };
    let _ = std::fs::remove_dir_all(&d);
}
