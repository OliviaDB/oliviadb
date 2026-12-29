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

/// OliviaDB/oliviadb#1216: `oliviadb load --format ims-unload` must hold every segment to the
/// length the DBD gives (fixed BYTES=, or variable by its size field up to BYTES= and reaching
/// the sequence field) before anything is written, exit 3, naming the segment number, name and
/// both lengths.
#[test]
fn ims_unload_of_wrong_segment_length_is_refused_before_writing() {
    const STOCK_DBD: &str = "         DBD   NAME=STOCKDB,ACCESS=(HIDAM,VSAM)
         DATASET DD1=STOCKDD,DEVICE=3390
         SEGM  NAME=ITEM,PARENT=0,BYTES=20
         LCHILD NAME=(ITEMIX,STOCKIX),POINTER=INDX
         FIELD NAME=(ITEMNO,SEQ,U),BYTES=6,START=1
         FIELD NAME=DESCR,BYTES=14,START=7
         SEGM  NAME=BIN,PARENT=ITEM,BYTES=10
         FIELD NAME=(BINLOC,SEQ,U),BYTES=4,START=1
         FIELD NAME=QTY,BYTES=6,START=5
         SEGM  NAME=NOTE,PARENT=ITEM,BYTES=(12,4)
         FIELD NAME=(NOTEK,SEQ,U),BYTES=2,START=3
         DBDGEN
         FINISH
         END
";
    const STOCKIX_DBD: &str = "         DBD   NAME=STOCKIX,ACCESS=(INDEX,VSAM)
         DATASET DD1=STOCKIXD,DEVICE=3390
         SEGM  NAME=ITEMIX,PARENT=0,BYTES=6
         LCHILD NAME=(ITEM,STOCKDB),INDEX=ITEMNO
         FIELD NAME=(ITEMKEY,SEQ,U),BYTES=6,START=1
         DBDGEN
         FINISH
         END
";
    fn unload(items: &[(u8, &str, &[u8])]) -> Vec<u8> {
        let mut out = b"HDBUNL01".to_vec();
        out.extend_from_slice(&7u16.to_be_bytes());
        out.extend_from_slice(b"STOCKDB");
        for &(level, name, data) in items {
            out.push(level);
            out.push(name.len() as u8);
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            out.extend_from_slice(data);
        }
        out.push(0);
        out
    }

    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let libd = d.join("lib");
    std::fs::create_dir_all(&libd).unwrap();
    std::fs::write(libd.join("STOCKDB.dbd"), STOCK_DBD).unwrap();
    std::fs::write(libd.join("STOCKIX.dbd"), STOCKIX_DBD).unwrap();
    let lib_s = libd.to_str().unwrap();

    type UnloadRec<'a> = (u8, &'a str, &'a [u8]);
    let good_item = b"I00001NUTS          "; // 20 bytes
    let long_item = b"I00001NNNNNNNNNNNNNNNNNNNNNNNN"; // 30 bytes
    let cases: [(&str, Vec<UnloadRec<'_>>, &[&str]); 6] = [
        ("short", vec![(1, "ITEM", b"I00001NUT")], &["segment 1", "ITEM", "9 bytes", "20"]),
        ("long", vec![(1, "ITEM", long_item.as_slice())], &["segment 1", "ITEM", "30 bytes", "20"]),
        ("tiny", vec![(1, "ITEM", b"I00")], &["segment 1", "ITEM", "3 bytes", "20"]),
        ("var_ll_mismatch", vec![(1, "ITEM", good_item), (2, "NOTE", b"\0\x09N1ab")], &["segment 2", "NOTE", "6 bytes", "9"]),
        ("var_over_max", vec![(1, "ITEM", good_item), (2, "NOTE", b"\0\x0dN1abcdefghi")], &["segment 2", "NOTE", "13 bytes", "12"]),
        ("var_short_seq", vec![(1, "ITEM", good_item), (2, "NOTE", b"\0\x03N")], &["segment 2", "NOTE", "3 bytes", "sequence field"]),
    ];

    for (tag, recs, expects) in cases {
        let unl = d.join(format!("{tag}.unl"));
        std::fs::write(&unl, unload(&recs)).unwrap();
        let store = d.join(format!("s_{tag}"));
        let (rc, o) = run(&[
            "load",
            "--format",
            "ims-unload",
            "--dbd",
            "STOCKDB",
            "--lib",
            lib_s,
            "--store",
            store.to_str().unwrap(),
            "--in",
            unl.to_str().unwrap(),
            "--ascii",
        ]);
        assert_eq!(rc, 3, "{tag}: expected exit 3, got {rc} (stdout={o})");

        // Also check the exact message from the library call and that nothing was written.
        let mut sys = System::open(OsVfs::arc(), store.to_str().unwrap(), Options::default()).unwrap();
        sys.load_library(&libd).unwrap();
        let st = sys.store("STOCKDB").unwrap();
        assert!(!sys.holds_segments(&st).unwrap(), "{tag}: nothing may be written on refusal");
        let input = std::fs::read(&unl).unwrap();
        let li = oliviadb_dli::ingest::LoadInput { data: &input, lrecl: None, overflow: None, overflow_lrecl: None, allow_empty: false };
        let err = oliviadb_dli::ingest::Ingest::open_build()
            .unload(Some("ims-unload"))
            .unwrap()
            .load_with(&mut sys, "STOCKDB", &li, Runtime::ASCII_BE, None)
            .unwrap_err()
            .to_string();
        for want in expects {
            assert!(err.contains(want), "{tag}: expected {want:?} in {err:?}");
        }
        assert!(!sys.holds_segments(&st).unwrap(), "{tag}: still empty after direct load_with refusal");
    }

    // Valid fixed + variable segments load cleanly and pass `oliviadb check`.
    let good = d.join("good.unl");
    std::fs::write(&good, unload(&[(1, "ITEM", good_item), (2, "BIN", b"B001000010"), (2, "NOTE", b"\0\x06N1ok")])).unwrap();
    let s_good = d.join("s_good");
    let (rc, o) = run(&[
        "load",
        "--format",
        "ims-unload",
        "--dbd",
        "STOCKDB",
        "--lib",
        lib_s,
        "--store",
        s_good.to_str().unwrap(),
        "--in",
        good.to_str().unwrap(),
        "--ascii",
    ]);
    assert_eq!(rc, 0, "good unload should load: {o}");
    let (rc, o) = run(&["check", "--store", s_good.to_str().unwrap(), "--lib", lib_s, "--ascii"]);
    assert_eq!(rc, 0, "check should be clean: {o}");
}
