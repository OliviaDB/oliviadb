// SPDX-License-Identifier: Apache-2.0
//! A file or directory named on the command line that is not there is refused with exit 3, the code
//! of the exit-code table (docs/operations.md) and of 0.6.x; one that is there and cannot be read
//! is a failure, exit 1.

use std::path::Path;

const SCHEMA: &str = "schema shelf version 1\n\naggregate Shelf {\n  key id: string(16)\n  1 label: string(40)\n}\n\nprofile app for service \"app\" {\n  consistency strong\n  get Shelf/{id}/**\n}\n";
const DBD: &str = "         DBD   NAME=CUSTDB,ACCESS=(HIDAM,VSAM)\n         SEGM  NAME=CUST,PARENT=0,BYTES=20\n         FIELD NAME=(CUSTNO,SEQ,U),BYTES=6,START=1,TYPE=C\n         DBDGEN\n         FINISH\n         END\n";
const PSB: &str =
    "         PCB   TYPE=DB,DBDNAME=CUSTDB,PROCOPT=A,KEYLEN=6\n         SENSEG NAME=CUST,PARENT=0\n         PSBGEN LANG=COBOL,PSBNAME=CUSTPGM\n         END\n";

fn run(args: &[&str]) -> (i32, String) {
    let argv: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let (mut out, mut err) = (vec![], vec![]);
    let code = oliviadb_ops::cli::run_capturing(&argv, &mut out, &mut err);
    (code, format!("{}{}", String::from_utf8_lossy(&out), String::from_utf8_lossy(&err)))
}

fn s(p: &Path) -> &str {
    p.to_str().unwrap()
}

#[test]
fn a_path_that_is_not_there_exits_3() {
    let d = std::env::temp_dir().join(format!("oliviadb-missing-path-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let lib = d.join("lib");
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::write(lib.join("custdb.dbd"), DBD).unwrap();
    std::fs::write(lib.join("custpgm.psb"), PSB).unwrap();
    let ok = d.join("ok.olv");
    std::fs::write(&ok, SCHEMA).unwrap();
    let key = d.join("key");
    std::fs::write(&key, "k").unwrap();
    let data = d.join("in.txt");
    // A text extract of CUSTDB with no segment: enough to make a store.
    std::fs::write(&data, "{\"oliviadb_extract\":1,\"dbd\":\"CUSTDB\"}\n").unwrap();
    let store = d.join("store");
    let (c, o) = run(&["load", "--store", s(&store), "--lib", s(&lib), "--in", s(&data)]);
    assert_eq!(c, 0, "setup: {o}");
    let gone = d.join("gone");
    let out = d.join("out");
    let fresh = d.join("fresh");
    let (ok, lib, key, data, store) = (s(&ok), s(&lib), s(&key), s(&data), s(&store));
    let (g, o, n) = (s(&gone), s(&out), s(&fresh));
    let dbd = d.join("lib/custdb.dbd");
    let dbd = s(&dbd);
    let rand = format!("R={g}");
    let map = format!("CUSTDB={g}");
    let cases: &[&[&str]] = &[
        &["schema", "check", g],
        &["schema", "check", ok, g],
        &["schema", "fmt", g],
        &["schema", "json", g],
        &["schema", "export", "--lib", g],
        &["schema", "plan", g, "--against", ok],
        &["schema", "plan", ok, "--against", g],
        &["schema", "apply", g, "--store", n],
        &["schema", "apply", ok, "--store", store, "--lib", g],
        &["schema", "lock", g],
        &["schema", "import-ddl", g],
        &["schema", "client", g, "--lang", "rust", "--profile", "app", "--out", o],
        &["profile", "check", g],
        &["codegen", g, "--lang", "rust", "--out", o],
        &["codegen", "java", "--dbd", g, "--psb", lib, "--out", o],
        &["codegen", "java", "--dbd", lib, "--psb", g, "--out", o],
        &["codegen", "java", "--dbd", lib, "--psb", lib, "--copybook-map", g, "--out", o],
        &["migrate", "--dir", g],
        &["layouts", "copybook", "--from", g],
        &["layouts", "list", "--store", store, "--lib", g],
        &["restore", "--backup", g, "--verify-only"],
        &["restore", "--backup", g, "--store", n],
        &["restore", "--backup", g, "--server-dir", n],
        &["upgrade", "--server-dir", g, "--no-backup"],
        &["check", "--server-dir", g],
        &["check", "--store", g, "--lib", lib],
        &["check", "--store", store, "--lib", g],
        &["backup", "--server-dir", g, "--out", o],
        &["backup", "--store", g, "--out", o],
        &["pitr", "restore", "--backup", g, "--log", g, "--at", "1", "--out", n],
        &["pitr", "check-archive", "--backup", g, "--log", g],
        &["extract", "--store", store, "--lib", g, "--dbd", "CUSTDB"],
        &["load", "--store", n, "--lib", g, "--in", data],
        &["load", "--store", n, "--lib", lib, "--in", g],
        &["apply", "--store", store, "--lib", g, "--in", data],
        &["apply", "--store", store, "--lib", lib, "--in", g],
        &["serve", "--store", store, "--lib", g, "--listen", "127.0.0.1:0"],
        &["serve", "--store", store, "--lib", lib, "--listen", "127.0.0.1:0", "--schema", g],
        &["serve", "--store", store, "--lib", lib, "--listen", "127.0.0.1:0", "--randomizer", &rand],
        &["check", "--store", store, "--map", &map, "--lib", lib],
        &["bulk", "convert", "--dbd", g, "--from", "ndjson", "--to", "ims-unload", "--in", data, "--out", o],
        &["bulk", "convert", "--dbd", dbd, "--from", "ndjson", "--to", "ims-unload", "--in", g, "--out", o],
        &["import", "--server", "https://127.0.0.1:1", "--in", g, "--key-file", key],
        &["import", "--server", "https://127.0.0.1:1", "--in", data, "--key-file", g],
        &["export", "--server", "https://127.0.0.1:1", "--aggregate", "A", "--out", o, "--key-file", g],
        &["export", "--server", "https://127.0.0.1:1", "--aggregate", "A", "--out", o, "--key-file", key, "--ca-file", g],
        &["pitr", "verify", "--server-dir", g, "--restored", g],
        &["dev", g, "--dir", n, "--no-start"],
    ];
    let mut wrong = vec![];
    for args in cases {
        let (code, text) = run(args);
        // Windows has no `bulk` (docs/operations.md): it says so, whatever the paths.
        if cfg!(windows) && args[0] == "bulk" {
            assert!(code == 1 && text.contains("bulk needs a native Unix socket"), "{args:?} -> {code}: {text}");
            continue;
        }
        if code != 3 || !text.contains(g) {
            wrong.push(format!("{} -> {code}: {}", args.join(" "), text.lines().next().unwrap_or("")));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));

    // There, but not a file that can be read: a failure, not a refusal.
    let dir = d.join("a-directory.olv");
    std::fs::create_dir_all(&dir).unwrap();
    for args in [["schema", "check", s(&dir)], ["schema", "fmt", s(&dir)], ["profile", "check", s(&dir)]] {
        let (code, text) = run(&args);
        assert_eq!(code, 1, "{args:?}: {text}");
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// The messages of OliviaDB/oliviadb#1115: they name the value given and what to do.
#[test]
fn a_path_of_the_wrong_kind_is_told_by_its_name() {
    let d = std::env::temp_dir().join(format!("oliviadb-wrong-kind-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let lib = d.join("lib");
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::write(lib.join("custdb.dbd"), DBD).unwrap();
    std::fs::write(lib.join("custpgm.psb"), PSB).unwrap();
    let file = d.join("file");
    std::fs::write(&file, "x").unwrap();
    let (c, o) = run(&["demo", "--out", s(&file)]);
    assert!(c != 0 && o.contains("not a directory") && o.contains("--out"), "{c} {o}");

    let store = d.join("store");
    let data = d.join("in.txt");
    std::fs::write(&data, "{\"oliviadb_extract\":1,\"dbd\":\"CUSTDB\"}\n").unwrap();
    let (c, o) = run(&["load", "--store", s(&store), "--lib", s(&lib), "--in", s(&data)]);
    assert_eq!(c, 0, "setup: {o}");
    #[cfg(unix)]
    {
        let sock = d.join("missing/dir/sock");
        let (c, o) = run(&["serve", "--store", s(&store), "--lib", s(&lib), "--listen", "127.0.0.1:0", "--local", s(&sock)]);
        assert!(c != 0 && o.contains("--local") && o.contains("there is no directory") && !o.contains(".slots"), "{c} {o}");
    }
    let _ = std::fs::remove_dir_all(&d);
}
