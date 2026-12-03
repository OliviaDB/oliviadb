// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! ISRT through a field-sensitive view, as Database Administration (SC19-3652-04),
//! "Inserting segments using field-level sensitivity" (PDF p.407) gives it: a field the
//! program is not sensitive to gets the fill value of its TYPE= (X binary zeros, P packed
//! decimal zero, C blanks); space that no FIELD statement defines is binary zeros.

use oliviadb_core::Options;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_dli::{PcbRef, Runtime, Status, System};
use std::sync::Arc;

// Bytes 1-4 key, 5-6 C, 7-8 X, 9-11 P, 12 undefined, 13-16 C (the one field the view adds).
const DBD: &str = "         DBD   NAME=FSDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=REC,PARENT=0,BYTES=16
         FIELD NAME=(RK,SEQ,U),BYTES=4,START=1,TYPE=C
         FIELD NAME=FC,BYTES=2,START=5,TYPE=C
         FIELD NAME=FX,BYTES=2,START=7,TYPE=X
         FIELD NAME=FP,BYTES=3,START=9,TYPE=P
         FIELD NAME=FT,BYTES=4,START=13,TYPE=C
";

const PSB: &str = "         PCB   TYPE=DB,DBDNAME=FSDB,PROCOPT=A,KEYLEN=4
         SENSEG NAME=REC,PARENT=0
         PCB   TYPE=DB,DBDNAME=FSDB,PROCOPT=A,KEYLEN=4
         SENSEG NAME=REC,PARENT=0
         SENFLD NAME=RK,START=1
         SENFLD NAME=FT,START=5
         PSBGEN LANG=COBOL,PSBNAME=FSPSB,CMPAT=YES
";

#[test]
fn fields_outside_the_view_get_their_type_fill() {
    let rt = Runtime::ASCII_BE;
    let vfs = SimVfs::new(8);
    let v: Arc<dyn Vfs> = vfs.clone();
    let mut sys = System::open(v, "fs", Options::tiny()).unwrap();
    sys.define_dbd(DBD).unwrap();
    sys.define_psb(PSB).unwrap();
    let mut p = sys.schedule("FSPSB", rt).unwrap();
    let mut masks: Vec<Vec<u8>> = (0..2)
        .map(|i| {
            let mut m = vec![0u8; p.mask_len(PcbRef::Db(i))];
            p.init_mask(PcbRef::Db(i), &mut m);
            m
        })
        .collect();
    let mut io = b"R001TEXT".to_vec();
    assert_eq!(p.call(&mut sys, b"ISRT", PcbRef::Db(1), &mut masks[1], &mut io, &[b"REC      "]), Status::OK);
    let mut out = vec![0xEEu8; 16];
    assert_eq!(p.call(&mut sys, b"GU  ", PcbRef::Db(0), &mut masks[0], &mut out, &[b"REC     (RK      = R001)"]), Status::OK);
    let want: Vec<u8> = [&b"R001"[..], b"  ", &[0, 0], &[0, 0, 0x0C], &[0], b"TEXT"].concat();
    assert_eq!(out, want);
}
