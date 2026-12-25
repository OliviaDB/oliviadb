// SPDX-License-Identifier: Apache-2.0
//! `restore` without `--lib` reads no DL/I data: for a store that holds DL/I databases it says
//! so, with exit 0; for one that holds none it says nothing about them.

use oliviadb_core::vfs::OsVfs;
use oliviadb_dli::{PcbRef, Runtime, Status, System};
use oliviadb_ops::cli;

const DBD: &str = "         DBD   NAME=PDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=S01,PARENT=0,BYTES=12
         FIELD NAME=(K01,SEQ,U),BYTES=4,START=1
         DBDGEN
         FINISH
         END
";
const PSB: &str = "         PCB   TYPE=DB,DBDNAME=PDB,PROCOPT=AP,KEYLEN=4
         SENSEG NAME=S01,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=PPSB,CMPAT=YES
         END
";

fn run(args: &[&str]) -> (i32, String) {
    let a: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let (mut out, mut err) = (vec![], vec![]);
    let code = cli::run_capturing(&a, &mut out, &mut err);
    (code, format!("{}{}", String::from_utf8_lossy(&out), String::from_utf8_lossy(&err)))
}

#[test]
fn restore_without_lib_says_that_dli_data_was_not_checked() {
    let d = std::env::temp_dir().join(format!("olv-restore-nolib-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let path = |n: &str| d.join(n).to_str().unwrap().to_string();
    for (tag, records) in [("dli", true), ("none", false)] {
        let store = path(tag);
        let mut sys = System::open(OsVfs::arc(), &store, oliviadb_dli::store_options(None)).unwrap();
        if records {
            sys.define_dbd(DBD).unwrap();
            sys.define_psb(PSB).unwrap();
            let mut p = sys.schedule("PPSB", Runtime::ASCII_BE).unwrap();
            let mut mask = vec![0u8; p.mask_len(PcbRef::Db(0))];
            p.init_mask(PcbRef::Db(0), &mut mask);
            let mut io = b"A001rootroot".to_vec();
            assert_eq!(p.call(&mut sys, b"ISRT", PcbRef::Db(0), &mut mask, &mut io, &[b"S01      "]), Status::OK);
            p.terminate(&mut sys).unwrap();
        } else {
            sys.db.commit(&[(b"some key".to_vec(), Some(b"v".to_vec()))]).unwrap();
        }
        drop(sys);
        let backup = path(&format!("{tag}-backup"));
        let (code, out) = run(&["backup", "--store", &store, "--out", &backup]);
        assert_eq!(code, 0, "{out}");
        let (code, out) = run(&["restore", "--backup", &backup, "--store", &path(&format!("{tag}-again"))]);
        assert_eq!(code, 0, "{out}");
        assert_eq!(out.contains("DL/I databases not checked: give --lib"), records, "{out}");
    }
    let _ = std::fs::remove_dir_all(&d);
}
