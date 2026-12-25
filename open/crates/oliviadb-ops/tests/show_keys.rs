// SPDX-License-Identifier: Apache-2.0
use oliviadb_ops::cli;

const DBD: &str = "         DBD   NAME=PARTDB,ACCESS=(HIDAM,VSAM)
         SEGM  NAME=PART,PARENT=0,BYTES=20
         FIELD NAME=(PNO,SEQ,U),BYTES=8,START=1,TYPE=C
         DBDGEN
         FINISH
         END
";

/// Keys can be names or account numbers: `bulk convert` prints none unless `--show-keys` asks.
/// (The option is the process's: this test is a binary of its own.)
#[test]
fn a_marker_key_is_printed_only_with_show_keys() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let libd = d.join("lib");
    std::fs::create_dir_all(&libd).unwrap();
    std::fs::write(libd.join("PARTDB.dbd"), DBD).unwrap();
    let dbd = libd.join("PARTDB.dbd");
    let (line, unl) = (d.join("in.ndjson"), d.join("out.unl"));
    std::fs::write(&line, "{\"path\":\"PARTDB/PART/MARKERKY\",\"fields\":{\"MARKERFD\":\"MARKERVL\"}}\n").unwrap();
    let all = |args: &[&str]| {
        let (mut out, mut err) = (vec![], vec![]);
        cli::run_capturing(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>(), &mut out, &mut err);
        String::from_utf8_lossy(&[out, err].concat()).into_owned()
    };
    let load = [
        "bulk",
        "convert",
        "--dbd",
        dbd.to_str().unwrap(),
        "--from",
        "ndjson",
        "--to",
        "ims-unload",
        "--in",
        line.to_str().unwrap(),
        "--out",
        unl.to_str().unwrap(),
    ];
    let said = all(&load);
    // Windows has no `bulk` (docs/operations.md): it says so and prints nothing of the input.
    if cfg!(windows) {
        assert!(said.contains("bulk needs a native Unix socket") && !said.contains("MARKER"), "{said}");
        return;
    }
    assert!(said.contains("line 1") && !said.contains("MARKER") && said.contains("--show-keys"), "{said}");
    let said = all(&[&load[..], &["--show-keys"]].concat());
    assert!(said.contains("MARKER"), "{said}");
}
