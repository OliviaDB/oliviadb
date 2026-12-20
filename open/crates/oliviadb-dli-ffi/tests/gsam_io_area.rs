// SPDX-License-Identifier: Apache-2.0
//! A GSAM ISRT made through the IMS-style entry points, whose I/O area is given by address only
//! (as a COBOL `CALL 'CBLTDLI' USING ISRT-FUNC GSAM-PCB RECORD-AREA` gives it), writes the I/O
//! area: a fixed-length GSAM record is the I/O area's first RECORD= bytes (Application
//! Programming, IMS 15.5, "GSAM record formats", p.287). Found running AWS CardDemo's DBUNLDGS
//! (docs/carddemo-ims.md): the library took the area's length from the PCB's segments, of
//! which a GSAM PCB has none, and wrote records of blanks.

use oliviadb_dli_ffi::*;
use std::ffi::{CString, c_void};

const DBD: &str = "         DBD   NAME=GOUTDBD,ACCESS=(GSAM,BSAM)\n         DATASET DD1=GIN,DD2=GOUT,RECORD=(20),RECFM=F\n";
const PSB: &str = "         PCB   TYPE=GSAM,DBDNAME=GOUTDBD,PROCOPT=LS\n         PSBGEN LANG=COBOL,PSBNAME=GOUTPSB,CMPAT=NO\n";

#[test]
fn a_gsam_isrt_by_address_writes_the_io_area() {
    let d = std::env::temp_dir().join(format!("oliviadb-gsam-io-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let dir = CString::new(d.to_str().unwrap()).unwrap();
    let sys = unsafe { oliviadb_open(dir.as_ptr(), 0) };
    assert!(!sys.is_null());
    for t in [DBD, PSB] {
        assert_eq!(unsafe { oliviadb_define(sys, t.as_ptr() as *const _, t.len()) }, 0);
    }
    let psb = CString::new("GOUTPSB").unwrap();
    let p = unsafe {
        oliviadb_schedule(sys, psb.as_ptr(), 1 /* ASCII, big-endian */)
    };
    assert!(!p.is_null());
    // The I/O area of a call on the GSAM PCB is its record.
    assert_eq!(unsafe { oliviadb_io_size(p, 1) }, 20);
    let pcb = unsafe { oliviadb_pcb_address(p, 1) };
    let mut func = *b"ISRT";
    for rec in [b"FIRST RECORD 0000001", b"SECOND RECORD 000002"] {
        let mut io = *rec;
        let argv = [func.as_mut_ptr() as *mut c_void, pcb, io.as_mut_ptr() as *mut c_void];
        assert_eq!(unsafe { oliviadb_dli_call(p, 3, argv.as_ptr()) }, 0);
    }
    assert_eq!(unsafe { oliviadb_terminate(p) }, 0);
    let out = CString::new("GOUT").unwrap();
    let mut buf = [0u8; 40];
    assert_eq!(unsafe { oliviadb_dataset_read(sys, out.as_ptr(), buf.as_mut_ptr() as *mut c_void, 40, 20) }, 2);
    assert_eq!(&buf, b"FIRST RECORD 0000001SECOND RECORD 000002");
    unsafe { oliviadb_close(sys) };
    let _ = std::fs::remove_dir_all(d);
}
