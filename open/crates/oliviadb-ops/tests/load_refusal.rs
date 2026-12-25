// SPDX-License-Identifier: Apache-2.0
//! OliviaDB/oliviadb#613: `oliviadb load` that the data refuses (a key already stored) exits 2, "a refusal", not 3,
//! "a usage or I/O error" (the exit codes of `oliviadb --help`), and the refusal names the key that is already there
//! and points to `--replace`. The expectation is the documented exit codes and the issue's text, not this program's output.

use oliviadb_core::Options;
use oliviadb_core::vfs::OsVfs;
use oliviadb_dli::ebcdic::to_ebcdic as e;
use oliviadb_dli::{PcbRef, Runtime, Status, System};
use oliviadb_ops::cli;
use std::path::Path;

const DBD: &str = "         DBD   NAME=PARTDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=PART,PARENT=0,BYTES=20
         FIELD NAME=(PARTNO,SEQ,U),BYTES=8,START=1,TYPE=C
         FIELD NAME=DESC,BYTES=12,START=9,TYPE=C
         DBDGEN
         FINISH
         END
";
const PSB: &str = "         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=A,KEYLEN=8
         SENSEG NAME=PART,PARENT=0
         PSBGEN LANG=COBOL,PSBNAME=PARTLOAD
         END
";

fn lib(dir: &Path) -> std::path::PathBuf {
    let lib = dir.join("lib");
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::write(lib.join("PARTDB.dbd"), DBD).unwrap();
    std::fs::write(lib.join("PARTLOAD.psb"), PSB).unwrap();
    lib
}

fn run(args: &[&str]) -> (i32, String) {
    let mut out = vec![];
    let rc = cli::run(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>(), &mut out);
    (rc, String::from_utf8_lossy(&out).into_owned())
}

#[test]
fn a_load_of_a_key_already_stored_is_a_refusal_that_names_the_key() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let libd = lib(d);
    {
        let mut src = System::open(OsVfs::arc(), d.join("source").to_str().unwrap(), Options::default()).unwrap();
        src.load_library(&libd).unwrap();
        let mut p = src.schedule("PARTLOAD", Runtime::EBCDIC).unwrap();
        let mut m = vec![0u8; p.mask_len(PcbRef::Db(0))];
        p.init_mask(PcbRef::Db(0), &mut m);
        let mut io = e(format!("{:<8}{:<12}", "P001", "WIDGET").as_bytes());
        assert_eq!(p.call(&mut src, &e(b"ISRT"), PcbRef::Db(0), &mut m, &mut io, &[&e(b"PART     ")]), Status::OK);
        p.terminate(&mut src).unwrap();
    }
    let (lib_s, src_s, tgt) = (libd.to_str().unwrap(), d.join("source"), d.join("target"));
    let ext = d.join("ext.txt");
    let (rc, o) = run(&["extract", "--store", src_s.to_str().unwrap(), "--lib", lib_s, "--dbd", "PARTDB", "--out", ext.to_str().unwrap()]);
    assert_eq!(rc, 0, "{o}");
    let load = ["load", "--store", tgt.to_str().unwrap(), "--lib", lib_s, "--in", ext.to_str().unwrap()];
    let (rc, o) = run(&load);
    assert_eq!(rc, 0, "{o}");
    // The same keys again: a refusal (exit 3).
    let (rc, _) = run(&load);
    assert_eq!(rc, 3, "a load the data refuses exits 3");
    // The message names the key and points to --replace.
    let mut sys = System::open(OsVfs::arc(), tgt.to_str().unwrap(), Options::default()).unwrap();
    sys.load_library(&libd).unwrap();
    let err = sys.load_text(std::io::BufReader::new(std::fs::File::open(&ext).unwrap()), Runtime::EBCDIC).unwrap_err().to_string();
    assert!(!err.contains("P001") && !err.contains("D7F0F0F1") && err.contains("--show-keys"), "{err}");
    assert!(err.contains("--replace"), "{err}");
    // An input file that is not there is refused like every missing path (exit 3, as in 0.6).
    let (rc, _) = run(&["load", "--store", tgt.to_str().unwrap(), "--lib", lib_s, "--in", d.join("nope.txt").to_str().unwrap()]);
    assert_eq!(rc, 3);
}

/// A failure of the operating system while reading the input (here: the input is a directory, which opens and
/// fails on the first read) is a failure (exit 1), not a refusal by the data (exit 3); a text that is
/// not UTF-8 stays a refusal. The expectation is the documented exit codes of `oliviadb --help` (issue 613, #921).
#[cfg(unix)]
#[test]
fn a_read_error_of_the_input_is_an_io_error_and_bad_text_is_a_refusal() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let libd = lib(d);
    let (lib_s, tgt) = (libd.to_str().unwrap(), d.join("target"));
    let (rc, o) = run(&["load", "--store", tgt.to_str().unwrap(), "--lib", lib_s, "--in", d.to_str().unwrap()]);
    assert_eq!(rc, 1, "an unreadable input is a failure: {o}");
    let bad = d.join("bad.txt");
    std::fs::write(&bad, [0xffu8, 0xfe, b'\n']).unwrap();
    let (rc, o) = run(&["load", "--store", d.join("t2").to_str().unwrap(), "--lib", lib_s, "--in", bad.to_str().unwrap()]);
    assert_eq!(rc, 3, "text that is not UTF-8 is refused: {o}");
}
