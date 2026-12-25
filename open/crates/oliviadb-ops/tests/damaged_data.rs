// SPDX-License-Identifier: Apache-2.0
//! What says that a DL/I store holds a path key that does not parse (`bad-path-key`): the mark a
//! check leaves for the next start, and `restore`, which restores such data and says so with
//! exit 5 (docs/operations.md, "Exit codes").

use oliviadb_core::vfs::OsVfs;
use oliviadb_dli::check::DAMAGE_MARK;
use oliviadb_dli::{PcbRef, Runtime, Status, System};
use oliviadb_ops::cli;
use std::path::{Path, PathBuf};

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

fn run(d: &Path, args: &[&str]) -> (i32, String) {
    let mut a: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    // `backup` copies the stores as they are: it takes no library.
    if args[0] != "backup" {
        a.extend(["--lib".into(), d.join("lib").to_str().unwrap().into(), "--ascii".into()]);
    }
    let (mut out, mut err) = (vec![], vec![]);
    let code = cli::run_capturing(&a, &mut out, &mut err);
    (code, format!("{}{}", String::from_utf8_lossy(&out), String::from_utf8_lossy(&err)))
}

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("olv-damaged-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("lib")).unwrap();
    std::fs::write(d.join("lib/pdb.dbd"), DBD).unwrap();
    std::fs::write(d.join("lib/ppsb.psb"), PSB).unwrap();
    d
}

#[test]
fn check_marks_the_damage_and_restore_tells_it_from_a_failure() {
    let d = tmp("restore");
    let store = d.join("store").to_str().unwrap().to_string();
    let open = || {
        let mut s = System::open(OsVfs::arc(), &store, oliviadb_dli::store_options(None)).unwrap();
        s.load_library(&d.join("lib")).unwrap();
        s
    };
    let mut sys = open();
    let mut p = sys.schedule("PPSB", Runtime::ASCII_BE).unwrap();
    let mut mask = vec![0u8; p.mask_len(PcbRef::Db(0))];
    p.init_mask(PcbRef::Db(0), &mut mask);
    let mut io = b"A001rootroot".to_vec();
    assert_eq!(p.call(&mut sys, b"ISRT", PcbRef::Db(0), &mut mask, &mut io, &[b"S01      "]), Status::OK);
    p.sync_point(&mut sys).unwrap();
    let (root, value) = {
        let mut it = sys.db.iter(sys.db.last_ts());
        it.seek(&[0, 1]).unwrap();
        (it.key().to_vec(), it.value().to_vec())
    };
    let bad = [&root[..], &[0xEE, 0xEE, 0, 0]].concat();
    sys.db.commit(&[(bad.clone(), Some(value))]).unwrap();
    drop((p, sys));

    let (code, out) = run(&d, &["check", "--store", &store]);
    assert_eq!(code, 3, "{out}");
    assert!(d.join("store").join(DAMAGE_MARK).exists());

    let backup = d.join("backup").to_str().unwrap().to_string();
    let (code, out) = run(&d, &["backup", "--store", &store, "--out", &backup]);
    assert_eq!(code, 0, "{out}");
    let restored = d.join("restored").to_str().unwrap().to_string();
    let (code, out) = run(&d, &["restore", "--backup", &backup, "--store", &restored]);
    assert_eq!(code, 5, "{out}");
    assert!(out.contains("database PDB holds 1 damaged entries (bad-path-key)") && out.contains("check --remove-bad-paths"), "{out}");
    // The comparison it cannot make is said, not left to look as if it had passed.
    assert!(out.contains("database PDB: not exported (damaged)"), "{out}");
    assert!(!out.contains("export equal"), "{out}");
    // restore prints no JSON report: --json is refused, not ignored.
    let (json, out) = run(&d, &["restore", "--backup", &backup, "--store", d.join("again").to_str().unwrap(), "--json"]);
    assert_eq!(json, 2, "{out}");
    assert!(d.join("restored").join(DAMAGE_MARK).exists());
    assert!(!d.join("backup").join(DAMAGE_MARK).exists(), "the backup is not written to");

    // A clean check takes the mark away.
    let mut sys = open();
    sys.db.commit(&[(bad, None)]).unwrap();
    drop(sys);
    let (code, out) = run(&d, &["check", "--store", &store]);
    assert_eq!(code, 0, "{out}");
    assert!(!d.join("store").join(DAMAGE_MARK).exists());
    let _ = std::fs::remove_dir_all(&d);
}
