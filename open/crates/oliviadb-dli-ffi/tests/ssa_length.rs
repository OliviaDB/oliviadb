// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! SSAs passed by address alone (no length): their length comes from the segment's field
//! lengths, as IMS takes it (Application Programming APIs, IMS 15.5, "Segment search
//! arguments": a qualification statement is the field name, the operator and a value as long
//! as the field; "O command code", p.207: two binary fullwords, position and length, in place
//! of the field name). A value may hold X'5D', the EBCDIC `)`: the SSA does not end there.

use oliviadb_dli::ebcdic::A2E;
use oliviadb_dli_ffi::*;
use std::ffi::{CString, c_void};

const DBD: &str = "         DBD   NAME=BINDB,ACCESS=(HIDAM,VSAM)\n         SEGM  NAME=REC,PARENT=0,BYTES=100\n         FIELD NAME=(RKEY,SEQ,U),BYTES=4,START=1,TYPE=C\n         FIELD NAME=BIN,BYTES=2,START=93,TYPE=X\n";
const PSB: &str = "         PCB   TYPE=DB,DBDNAME=BINDB,PROCOPT=A,KEYLEN=4\n         SENSEG NAME=REC,PARENT=0\n         PSBGEN LANG=COBOL,PSBNAME=BINPSB\n";

fn e(s: &str) -> Vec<u8> {
    s.bytes().map(|c| A2E[c as usize]).collect()
}

/// One record: its key, and BIN at bytes 93-94.
fn rec(key: &str, bin: [u8; 2]) -> Vec<u8> {
    let mut v = e(&format!("{key:<100}"));
    v[92..94].copy_from_slice(&bin);
    v
}

struct Prog {
    p: *mut OliviaDbProgram,
    mask: Vec<u8>,
}

impl Prog {
    /// A call on the DB PCB; each SSA given by address only (length 0) when `by_address`.
    fn call(&mut self, func: &str, io: &mut [u8], ssas: &mut [Vec<u8>], by_address: bool) -> String {
        let f = e(func);
        let mut args = vec![OliviaDbArg { ptr: io.as_mut_ptr() as *mut c_void, len: io.len() }];
        for s in ssas.iter_mut() {
            args.push(OliviaDbArg { ptr: s.as_mut_ptr() as *mut c_void, len: if by_address { 0 } else { s.len() } });
        }
        let ml = self.mask.len();
        unsafe { oliviadb_call(self.p, 1, f.as_ptr() as *const c_void, self.mask.as_mut_ptr() as *mut c_void, ml, args.as_ptr(), args.len() as i32) };
        let st = &self.mask[10..12];
        st.iter().map(|&b| if b == 0x40 { ' ' } else { oliviadb_dli::ebcdic::E2A[b as usize] as char }).collect()
    }
}

/// The SSA followed by bytes that a scan for `)` would stop at or run into.
fn padded(mut ssa: Vec<u8>) -> Vec<u8> {
    ssa.extend_from_slice(&[0x5D, 0x5D, 0xC1, 0x5D, 0x40, 0x40]);
    ssa
}

#[test]
fn a_value_holding_x5d_is_read_to_the_field_length() {
    let d = std::env::temp_dir().join(format!("oliviadb-ssa-length-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let dir = CString::new(d.to_str().unwrap()).unwrap();
    let s = unsafe { oliviadb_open(dir.as_ptr(), 0) };
    assert!(!s.is_null());
    for t in [DBD, PSB] {
        assert_eq!(unsafe { oliviadb_define(s, t.as_ptr() as *const _, t.len()) }, 0);
    }
    let psb = CString::new("BINPSB").unwrap();
    let p = unsafe { oliviadb_schedule(s, psb.as_ptr(), 0) };
    assert!(!p.is_null());
    let n = unsafe { oliviadb_mask_len(p, 1) };
    let mut mask = vec![0u8; n];
    assert_eq!(unsafe { oliviadb_mask_init(p, 1, mask.as_mut_ptr() as *mut c_void, n) }, 0);
    let mut prog = Prog { p, mask };
    for (k, bin) in [("K001", [0x01, 0x02]), ("K002", [0x5D, 0x01]), ("K003", [0x01, 0x5D])] {
        let mut io = rec(k, bin);
        assert_eq!(prog.call("ISRT", &mut io, &mut [e("REC      ")], true), "  ");
    }
    let mut io = vec![0u8; 100];
    // By field name: BIN = X'5D01', then X'015D' with the connector after it.
    let q = |bin: [u8; 2]| [e("REC     (BIN     = "), bin.to_vec(), e(")")].concat();
    for (bin, key) in [([0x5D, 0x01], "K002"), ([0x01, 0x5D], "K003")] {
        assert_eq!(prog.call("GU  ", &mut io, &mut [padded(q(bin))], true), "  ", "{bin:02X?}");
        assert_eq!(&io[..4], e(key).as_slice());
    }
    let two = [e("REC     (BIN     = "), vec![0x01, 0x5D], e("&RKEY    = K003)")].concat();
    assert_eq!(prog.call("GU  ", &mut io, &mut [padded(two)], true), "  ");
    assert_eq!(&io[..4], e("K003").as_slice());
    // Command code O: position 93 (X'0000005D') and length 2 in place of the field name.
    let o = [e("REC     *O("), vec![0, 0, 0, 0x5D, 0, 0, 0, 2], e("= "), vec![0x5D, 0x01], e(")")].concat();
    assert_eq!(prog.call("GU  ", &mut io, &mut [padded(o)], true), "  ");
    assert_eq!(&io[..4], e("K002").as_slice());
    // The same SSAs with their lengths given read alike.
    assert_eq!(prog.call("GU  ", &mut io, &mut [q([0x01, 0x5D])], false), "  ");
    assert_eq!(&io[..4], e("K003").as_slice());
    assert_eq!(unsafe { oliviadb_terminate(prog.p) }, 0);
    unsafe { oliviadb_close(s) };
    let _ = std::fs::remove_dir_all(&d);
}
