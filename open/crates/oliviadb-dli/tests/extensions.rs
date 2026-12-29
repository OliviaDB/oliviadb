// SPDX-License-Identifier: Apache-2.0
//! Without the Fast Path and HALDB extensions (`oliviadb_dli::ext`) the DL/I layer parses
//! DEDB, MSDB, PHIDAM, PHDAM and PSINDEX DBDs but refuses to use such a database, with
//! an error that names the missing extension; the FLD call fails the same way.

use oliviadb_core::Options;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_dli::{PcbRef, Runtime, Status, System};
use std::sync::Arc;

const RT: Runtime = Runtime::ASCII_BE;

fn open(tag: &str) -> System {
    let v: Arc<dyn Vfs> = SimVfs::new(7);
    System::open(v, tag, Options::tiny()).unwrap()
}

fn psb(dbd: &str, name: &str) -> String {
    format!(
        "         PCB   TYPE=DB,DBDNAME={dbd},PROCOPT=A,KEYLEN=4\n         SENSEG NAME=ROOT,PARENT=0\n         PSBGEN LANG=COBOL,PSBNAME={name}\n         END\n"
    )
}

#[test]
fn fast_path_and_haldb_databases_need_their_extension() {
    let cases = [
        ("DEDB", "FPDB", "         DBD   NAME=FPDB,ACCESS=DEDB,RMNAME=OLVHASH1\n         AREA  DD1=FPAREA,SIZE=1024,ROOT=(10,5),UOW=(15,10)\n", "Fast Path"),
        ("MSDB", "MSDB1", "         DBD   NAME=MSDB1,ACCESS=MSDB\n         DATASET REL=NO\n", "Fast Path"),
        ("PHIDAM", "PHDB", "         DBD   NAME=PHDB,ACCESS=PHIDAM\n", "HALDB"),
        ("PHDAM", "PHDB2", "         DBD   NAME=PHDB2,ACCESS=PHDAM,RMNAME=(OLVHASH1,1,10)\n", "HALDB"),
    ];
    for (access, name, head, feature) in cases {
        let mut sys = open(name);
        let src = format!(
            "{head}         SEGM  NAME=ROOT,PARENT=0,BYTES=8\n         FIELD NAME=(KEY,SEQ,U),BYTES=4,START=1,TYPE=C\n         DBDGEN\n         FINISH\n         END\n"
        );
        sys.define_dbd(&src).unwrap_or_else(|e| panic!("{access}: the DBD parses: {e}"));
        sys.define_psb(&psb(name, "P1")).unwrap();
        let e = sys.schedule("P1", RT).err().unwrap_or_else(|| panic!("{access}: scheduled without the extension")).to_string();
        assert!(
            e.contains(&format!("{feature} extension")) && e.contains(access) && e.contains("Fast Path and HALDB databases are served in process only"),
            "{access}: {e}"
        );
        let e = sys.store(name).err().unwrap_or_else(|| panic!("{access}: store opened without the extension")).to_string();
        assert!(e.contains(&format!("{feature} extension")) && e.contains("Fast Path and HALDB databases are served in process only"), "{access}: {e}");
    }
}

#[test]
fn fld_and_subset_pointers_without_fast_path() {
    let mut sys = open("ff");
    sys.define_dbd("         DBD   NAME=HIDB,ACCESS=(HIDAM,OSAM)\n         SEGM  NAME=ROOT,PARENT=0,BYTES=8,POINTER=TWINBWD\n         FIELD NAME=(KEY,SEQ,U),BYTES=4,START=1,TYPE=C\n         LCHILD NAME=(INDX,HIX),POINTER=INDX\n         DBDGEN\n         FINISH\n         END\n").unwrap();
    sys.define_dbd("         DBD   NAME=HIX,ACCESS=INDEX\n         SEGM  NAME=INDX,BYTES=4\n         FIELD NAME=(KEY,SEQ,U),BYTES=4,START=1\n         LCHILD NAME=(ROOT,HIDB),INDEX=KEY\n         DBDGEN\n         FINISH\n         END\n").unwrap();
    sys.define_psb(&psb("HIDB", "P2")).unwrap();
    let mut p = sys.schedule("P2", RT).unwrap();
    let mut m = vec![0u8; p.mask_len(PcbRef::Db(0))];
    p.init_mask(PcbRef::Db(0), &mut m);
    let mut io = *b"A001DATA";
    assert_eq!(p.call(&mut sys, b"ISRT", PcbRef::Db(0), &mut m, &mut io, &[b"ROOT     "]), Status::OK);
    // FLD is a Fast Path call: without the extension it fails (AO) and says why.
    let mut fsa = *b"KEY      E A001 ";
    assert_eq!(p.call(&mut sys, b"FLD ", PcbRef::Db(0), &mut m, &mut fsa, &[b"ROOT     "]), Status::AO);
    assert!(p.last_error().is_some_and(|e| e.contains("Fast Path extension")), "{:?}", p.last_error());
    // A subset pointer command code: no segment of a full-function database has subset
    // pointers, so the SSA is invalid (AJ).
    let mut io = [b' '; 8];
    assert_eq!(p.call(&mut sys, b"GU  ", PcbRef::Db(0), &mut m, &mut io, &[b"ROOT    *R1"]), Status::AJ);
    p.terminate(&mut sys).unwrap();
}
