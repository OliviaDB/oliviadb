// SPDX-License-Identifier: Apache-2.0
//! CLI tests for `oliviadb bulk convert` (ims-unload <-> ndjson).
//! Unix only: on other platforms the command refuses all of `bulk` (it needs a native Unix socket).
#![cfg(unix)]

use oliviadb_core::Options;
use oliviadb_core::vfs::OsVfs;
use oliviadb_dli::ebcdic::to_ebcdic as e;
use oliviadb_dli::{PcbRef, Runtime, Status, System};
use oliviadb_ops::cli;

const DBD: &str = "         DBD   NAME=PARTDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=PART,PARENT=0,BYTES=24
         FIELD NAME=(PARTNO,SEQ,U),BYTES=8,START=1,TYPE=C
         FIELD NAME=DESC,BYTES=12,START=9,TYPE=C
         FIELD NAME=PRICE,BYTES=4,START=21,TYPE=P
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

#[test]
fn bulk_convert_round_trips_unload_file_with_twins() {
    let dir = tempfile::tempdir().unwrap();
    let dbd_path = dir.path().join("PARTDB.dbd");
    let lib = dir.path().join("lib");
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::write(&dbd_path, DBD).unwrap();
    std::fs::write(lib.join("PARTDB.dbd"), DBD).unwrap();
    std::fs::write(lib.join("PARTLOAD.psb"), PSB).unwrap();

    let mut sys = System::open(OsVfs::arc(), dir.path().join("store").to_str().unwrap(), Options::default()).unwrap();
    sys.load_library(&lib).unwrap();
    let mut p = sys.schedule("PARTLOAD", Runtime::EBCDIC).unwrap();
    let mut isrt = |sys: &mut System, io: &[u8], ssas: &[&[u8]]| {
        let mut m = vec![0u8; p.mask_len(PcbRef::Db(0))];
        p.init_mask(PcbRef::Db(0), &mut m);
        let mut io = io.to_vec();
        assert_eq!(p.call(sys, &e(b"ISRT"), PcbRef::Db(0), &mut m, &mut io, ssas), Status::OK);
    };
    let mut root = e(b"P001    WIDGET      ");
    root.extend_from_slice(&[0x00, 0x01, 0x25, 0x0C]);
    isrt(&mut sys, &root, &[&e(b"PART     ")]);
    let q = [&e(b"PART    (PARTNO  = ")[..], &root[..8], &e(b")")[..]].concat();
    isrt(&mut sys, &e(b"FIRST     "), &[&q, &e(b"NOTE     ")]);
    isrt(&mut sys, &e(b"SECOND    "), &[&q, &e(b"NOTE     ")]);
    p.terminate(&mut sys).unwrap();

    let orig_unl = dir.path().join("orig.unl");
    assert_eq!(sys.export_database("PARTDB", &mut std::fs::File::create(&orig_unl).unwrap()).unwrap(), 3);

    let ndjson = dir.path().join("out.ndjson");
    let back_unl = dir.path().join("back.unl");
    let mut out = vec![];
    let rc = cli::run(
        &[
            "bulk".into(),
            "convert".into(),
            "--dbd".into(),
            dbd_path.to_str().unwrap().into(),
            "--from".into(),
            "ims-unload".into(),
            "--to".into(),
            "ndjson".into(),
            "--in".into(),
            orig_unl.to_str().unwrap().into(),
            "--out".into(),
            ndjson.to_str().unwrap().into(),
        ],
        &mut out,
    );
    assert_eq!(rc, 0, "{}", String::from_utf8_lossy(&out));
    #[cfg(unix)]
    assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&ndjson).unwrap().permissions()) & 0o077, 0);
    let lines = std::fs::read_to_string(&ndjson).unwrap();
    assert!(lines.contains("PARTDB/PART/P001/NOTE/~01"), "{lines}");
    assert!(lines.contains("PARTDB/PART/P001/NOTE/~02"), "{lines}");

    out.clear();
    let rc = cli::run(
        &[
            "bulk".into(),
            "convert".into(),
            "--dbd".into(),
            dbd_path.to_str().unwrap().into(),
            "--from".into(),
            "ndjson".into(),
            "--to".into(),
            "ims-unload".into(),
            "--in".into(),
            ndjson.to_str().unwrap().into(),
            "--out".into(),
            back_unl.to_str().unwrap().into(),
        ],
        &mut out,
    );
    assert_eq!(rc, 0, "{}", String::from_utf8_lossy(&out));
    assert_eq!(std::fs::read(&back_unl).unwrap(), std::fs::read(&orig_unl).unwrap());
}
