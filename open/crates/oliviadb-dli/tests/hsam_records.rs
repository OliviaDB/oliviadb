//! An HSAM data set given as fixed-length records (`oliviadb_dataset_write`): each record is
//! padded to the longest one, and a segment is as long as the DBD says.

use oliviadb_core::Options;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_dli::{PcbRef, Runtime, System};
use std::sync::Arc;

const DBD: &str = "         DBD   NAME=SEQDB,ACCESS=HSAM
         DATASET DD1=SEQIN,DD2=SEQOUT
         SEGM  NAME=R,PARENT=0,BYTES=10
         FIELD NAME=(RKEY,SEQ,U),BYTES=4,START=1
         SEGM  NAME=C,PARENT=R,BYTES=4
         FIELD NAME=(CKEY,SEQ,U),BYTES=4,START=1
";

const PSB: &str = "         PCB   TYPE=DB,DBDNAME=SEQDB,PROCOPT=G,KEYLEN=8
         SENSEG NAME=R,PARENT=0
         SENSEG NAME=C,PARENT=R
         PSBGEN LANG=COBOL,PSBNAME=READS
";

#[test]
fn padded_records_of_a_sequential_data_set_load_as_their_segments() {
    let v: Arc<dyn Vfs> = SimVfs::new(9);
    let mut sys = System::open(v, "hs", Options::tiny()).unwrap();
    sys.define_dbd(DBD).unwrap();
    sys.define_psb(PSB).unwrap();
    let recs = vec![b"\x01R001ABCDEF".to_vec(), b"\x02C001      ".to_vec(), b"\x01R002GHIJKL".to_vec()];
    sys.put_dataset_fixed("SEQIN", &recs, 11).unwrap();
    let mut prog = sys.schedule("READS", Runtime::ASCII_BE).unwrap();
    let mut mask = vec![0u8; prog.mask_len(PcbRef::Db(0))];
    prog.init_mask(PcbRef::Db(0), &mut mask);
    for want in ["R001ABCDEF......", "C001............", "R002GHIJKL......"] {
        let mut io = vec![b'.'; 16];
        let st = prog.call(&mut sys, b"GN  ", PcbRef::Db(0), &mut mask, &mut io, &[]);
        assert!(matches!(st.as_str().trim(), "" | "GA" | "GK"), "{st:?}: {:?}", prog.last_error());
        assert_eq!(String::from_utf8_lossy(&io), want);
    }
}
