// SPDX-License-Identifier: Apache-2.0
//! `oliviadb load --format ims-unload` and `oliviadb apply` (the portable change file,
//! `spec/change-file-format.md`): an initial load from an unload, then the changes committed
//! since it was taken. The expected database is the source's own, after the same changes made
//! with DL/I calls (IMS 15.5 Application Programming APIs: ISRT, GHU, REPL, DLET), not the
//! applier's output read back.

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
         SEGM  NAME=NOTE,PARENT=PART,BYTES=10
         FIELD NAME=TEXT,BYTES=10,START=1,TYPE=C
         DBDGEN
         FINISH
         END
";

const PSB: &str = "         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=A,KEYLEN=8
         SENSEG NAME=PART,PARENT=0
         SENSEG NAME=NOTE,PARENT=PART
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

fn open(dir: &Path, store: &str) -> System {
    let mut sys = System::open(OsVfs::arc(), dir.join(store).to_str().unwrap(), Options::default()).unwrap();
    sys.load_library(&lib(dir)).unwrap();
    sys
}

fn call(sys: &mut System, func: &[u8], io: &[u8], ssas: &[&[u8]]) -> (Status, Vec<u8>) {
    let mut p = sys.schedule("PARTLOAD", Runtime::EBCDIC).unwrap();
    let mut m = vec![0u8; p.mask_len(PcbRef::Db(0))];
    p.init_mask(PcbRef::Db(0), &mut m);
    let mut io = io.to_vec();
    let st = p.call(sys, &e(func), PcbRef::Db(0), &mut m, &mut io, ssas);
    p.terminate(sys).unwrap();
    (st, io)
}

fn part(no: &str, desc: &str) -> Vec<u8> {
    e(format!("{no:<8}{desc:<12}").as_bytes())
}

fn q(no: &str) -> Vec<u8> {
    e(format!("PART    (PARTNO  = {no:<8})").as_bytes())
}

fn isrt_part(sys: &mut System, no: &str, desc: &str) {
    assert_eq!(call(sys, b"ISRT", &part(no, desc), &[&e(b"PART     ")]).0, Status::OK);
}

fn hex(b: &[u8]) -> String {
    format!("x:{}", b.iter().map(|x| format!("{x:02X}")).collect::<String>())
}

fn change(op: &str, seg: &str, ckey: &[u8], data: &[u8], time: u64) -> String {
    format!(r#"{{"op":"{op}","dbd":"PARTDB","segment":"{seg}","ckey":"{}","data":"{}","time":{time}}}"#, hex(ckey), hex(data))
}

fn commit(time: u64) -> String {
    format!(r#"{{"commit":true,"time":{time}}}"#)
}

fn unload(sys: &mut System, path: &Path) {
    sys.export_database("PARTDB", &mut std::fs::File::create(path).unwrap()).unwrap();
}

fn run(args: &[&str]) -> (i32, String) {
    let mut out = vec![];
    let rc = cli::run(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>(), &mut out);
    (rc, String::from_utf8_lossy(&out).into_owned())
}

#[test]
fn initial_load_then_changes_since_the_unload_equal_the_source() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let (libd, store) = (lib(d), d.join("target"));
    let mut src = open(d, "source");
    isrt_part(&mut src, "P001", "WIDGET");
    isrt_part(&mut src, "P002", "GADGET");
    unload(&mut src, &d.join("t0.unl")); // taken at source time 10

    // The changes the source commits afterwards (and one before the unload, time 5, that the
    // unload already holds: a load of it again would find P001 there).
    let mut file = vec![];
    file.extend([change("ISRT", "PART", b"", &part("P001", "WIDGET"), 5), commit(5)]);
    file.extend([change("ISRT", "NOTE", &e(b"P001    "), &e(b"FIRST     "), 11)]);
    file.extend([change("REPL", "PART", b"", &part("P001", "WIDGET-2"), 11), commit(11)]);
    file.extend([change("DLET", "PART", b"", &part("P002", "GADGET"), 12)]);
    file.extend([change("ISRT", "PART", b"", &part("P004", "SPROCKET"), 12), commit(12)]);
    // Not committed: not applied.
    file.extend([change("ISRT", "PART", b"", &part("P005", "LOST"), 13)]);
    std::fs::write(d.join("changes.ndjson"), file.join("\n")).unwrap();

    let (store_s, lib_s) = (store.to_str().unwrap(), libd.to_str().unwrap());
    let (rc, o) = run(&["load", "--store", store_s, "--lib", lib_s, "--format", "ims-unload", "--dbd", "PARTDB", "--in", d.join("t0.unl").to_str().unwrap()]);
    assert_eq!(rc, 0, "{o}");
    // P001 and P002, both roots.
    assert!(o.contains("loaded 2 segments into PARTDB (2 roots, 0 deleted segments dropped, 0 control records)"), "{o}");
    let changes = d.join("changes.ndjson");
    let apply = ["apply", "--store", store_s, "--lib", lib_s, "--in", changes.to_str().unwrap(), "--after", "10"];
    let (rc, o) = run(&apply);
    assert_eq!(rc, 0, "{o}");
    assert!(o.contains("applied 2 units (4 changes), 0 units already applied skipped"), "{o}");
    // The same file again changes nothing.
    let (rc, o) = run(&apply);
    assert_eq!(rc, 0, "{o}");
    assert!(o.contains("applied 0 units (0 changes), 2 units already applied skipped"), "{o}");

    // The source makes the same changes with DL/I calls.
    assert_eq!(call(&mut src, b"ISRT", &e(b"FIRST     "), &[&q("P001"), &e(b"NOTE     ")]).0, Status::OK);
    let mut io = part("P001", "WIDGET-2");
    let mut p = src.schedule("PARTLOAD", Runtime::EBCDIC).unwrap();
    let mut m = vec![0u8; p.mask_len(PcbRef::Db(0))];
    p.init_mask(PcbRef::Db(0), &mut m);
    let mut buf = vec![0u8; 20];
    assert_eq!(p.call(&mut src, &e(b"GHU "), PcbRef::Db(0), &mut m, &mut buf, &[&q("P001")]), Status::OK);
    assert_eq!(p.call(&mut src, &e(b"REPL"), PcbRef::Db(0), &mut m, &mut io, &[]), Status::OK);
    assert_eq!(p.call(&mut src, &e(b"GHU "), PcbRef::Db(0), &mut m, &mut buf, &[&q("P002")]), Status::OK);
    assert_eq!(p.call(&mut src, &e(b"DLET"), PcbRef::Db(0), &mut m, &mut buf, &[]), Status::OK);
    p.terminate(&mut src).unwrap();
    isrt_part(&mut src, "P004", "SPROCKET");
    unload(&mut src, &d.join("want.unl"));

    let mut tgt = open(d, "target");
    unload(&mut tgt, &d.join("got.unl"));
    assert_eq!(std::fs::read(d.join("got.unl")).unwrap(), std::fs::read(d.join("want.unl")).unwrap());
}

#[test]
fn a_change_the_copy_does_not_match_is_counted_and_returns_4() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let libd = lib(d);
    drop(open(d, "target"));
    // A delete of a segment the copy does not hold (the copy and the source differed before).
    let f = [change("DLET", "PART", b"", &part("P009", "GONE"), 1), commit(1)].join("\n");
    std::fs::write(d.join("c.ndjson"), f).unwrap();
    let (rc, o) = run(&["apply", "--store", d.join("target").to_str().unwrap(), "--lib", libd.to_str().unwrap(), "--in", d.join("c.ndjson").to_str().unwrap()]);
    assert_eq!(rc, 4, "{o}");
    assert!(o.contains("1 changes found the copy different"), "{o}");
}

/// OliviaDB/oliviadb#1217: a `ckey` longer than the parents' keys, or a non-empty `ckey` on a
/// root segment, is refused naming the segment and both lengths, the unit is not applied, and
/// `oliviadb apply` exits 1 (as for data of the wrong length).
#[test]
fn a_ckey_longer_than_parents_or_non_empty_for_root_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let libd = lib(d);
    let mut tgt = open(d, "target");
    isrt_part(&mut tgt, "P001", "WIDGET");
    drop(tgt);

    let store_s = d.join("target").to_str().unwrap().to_string();
    let lib_s = libd.to_str().unwrap().to_string();

    // Child NOTE has parent PART with an 8-byte sequence field; give a 10-byte ckey (and a valid
    // change before it in the same unit, which must not be applied either).
    let long_ck = [e(b"P001    "), e(b"zz")].concat();
    let f1 = [change("ISRT", "PART", b"", &part("P009", "UNAPPLIED"), 10), change("ISRT", "NOTE", &long_ck, &e(b"HELLO     "), 10), commit(10)].join("\n");
    let p1 = d.join("long_ckey.jsonl");
    std::fs::write(&p1, &f1).unwrap();
    let (rc, o) = run(&["apply", "--store", &store_s, "--lib", &lib_s, "--in", p1.to_str().unwrap()]);
    assert_eq!(rc, 1, "long ckey must exit 1: {o}");

    // Root PART has no parent (0 bytes); a non-empty ckey (whether junk or even the root's own key)
    // must also be refused with exit 1.
    for (tag, root_ck) in [("root_junk", e(b"zz")), ("root_self", e(b"P002    "))] {
        let f2 = [change("ISRT", "PART", &root_ck, &part("P002", "GADGET"), 11), commit(11)].join("\n");
        let p2 = d.join(format!("{tag}.jsonl"));
        std::fs::write(&p2, &f2).unwrap();
        let (rc, o) = run(&["apply", "--store", &store_s, "--lib", &lib_s, "--in", p2.to_str().unwrap()]);
        assert_eq!(rc, 1, "{tag}: root with non-empty ckey must exit 1: {o}");
    }

    // Check the exact error messages from System::apply_changes (via ChangeFile) and confirm P009,
    // P002, and NOTE were NOT applied.
    let mut sys = open(d, "target");
    let reader = oliviadb_dli::capture_file::ChangeFile { after: None };
    let e1 = sys.apply_changes(&mut *oliviadb_dli::ingest::LogReader::source(&reader, f1.as_bytes()), Runtime::EBCDIC).unwrap_err().to_string();
    assert!(e1.contains("ckey of segment NOTE is 10 bytes, the parents' keys are 8") && e1.contains("not applied"), "{e1}");
    let f_root = [change("ISRT", "PART", &e(b"zz"), &part("P002", "GADGET"), 11), commit(11)].join("\n");
    let e2 = sys.apply_changes(&mut *oliviadb_dli::ingest::LogReader::source(&reader, f_root.as_bytes()), Runtime::EBCDIC).unwrap_err().to_string();
    assert!(e2.contains("ckey of segment PART is 2 bytes, the parents' keys are 0") && e2.contains("not applied"), "{e2}");
    // No key contents leaked.
    assert!(!e1.contains("P001") && !e2.contains("zz"), "{e1} | {e2}");

    // Only P001 is in the store.
    let mut count = 0;
    sys.for_each_record("PARTDB", &mut |_, _| {
        count += 1;
        true
    })
    .unwrap();
    assert_eq!(count, 1, "refused units must leave the store unchanged");
}
