// SPDX-License-Identifier: Apache-2.0
//! OliviaDB/oliviadb#912: the commands that only read refuse a `--store` that does not exist or holds
//! no store (exit 3, the path named) and create nothing; `--out -` is standard output.

use std::path::Path;

const DBD: &str = "         DBD   NAME=CUSTDB,ACCESS=(HIDAM,VSAM)\n         SEGM  NAME=CUST,PARENT=0,BYTES=20\n         FIELD NAME=(CUSTNO,SEQ,U),BYTES=6,START=1,TYPE=C\n         DBDGEN\n         FINISH\n         END\n";

fn run(args: &[&str]) -> (i32, String, String) {
    let argv: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let (mut out, mut err) = (vec![], vec![]);
    let code = oliviadb_ops::cli::run_capturing(&argv, &mut out, &mut err);
    (code, String::from_utf8_lossy(&out).into_owned(), String::from_utf8_lossy(&err).into_owned())
}

fn s(p: &Path) -> &str {
    p.to_str().unwrap()
}

#[test]
fn a_store_that_is_not_there_is_refused_and_nothing_is_created() {
    let dir = std::env::temp_dir().join(format!("oliviadb-missing-store-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let lib = dir.join("lib");
    let empty = dir.join("empty");
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::create_dir_all(&empty).unwrap();
    std::fs::write(lib.join("custdb.dbd"), DBD).unwrap();
    let missing = dir.join("nonexist");
    let out = dir.join("out");
    let good = dir.join("good.txt");
    std::fs::write(&good, "keep").unwrap();
    for store in [&missing, &empty] {
        let cases: [Vec<&str>; 6] = [
            vec!["check", "--store", s(store), "--lib", s(&lib)],
            vec!["check", "--store", s(store), "--lib", s(&lib), "--online"],
            vec!["extract", "--store", s(store), "--lib", s(&lib), "--dbd", "CUSTDB", "--out", s(&good)],
            vec!["extract", "--store", s(store), "--lib", s(&lib), "--dbd", "CUSTDB", "--online"],
            vec!["backup", "--store", s(store), "--out", s(&out)],
            vec!["layouts", "list", "--store", s(store), "--lib", s(&lib)],
        ];
        for args in cases {
            let (code, o, e) = run(&args);
            assert_eq!(code, 3, "{args:?}: {o}{e}");
            assert!(e.contains(s(store)) && e.contains("not a store"), "{args:?}: {e}");
            assert!(!missing.exists() && !out.exists(), "{args:?} created a directory");
            assert_eq!(std::fs::read_dir(&empty).unwrap().count(), 0, "{args:?} wrote into the empty directory");
        }
        // An upgrade of a server directory that is not there is a refusal, not "nothing to do".
        let (code, o, e) = run(&["upgrade", "--server-dir", s(&missing), "--no-backup"]);
        assert_eq!(code, 3, "{o}{e}");
        assert!(e.contains(s(&missing)) && !missing.exists(), "{e}");
        // The source of restore is a backup.
        let restored = dir.join("restored");
        let (code, o, e) = run(&["restore", "--backup", s(store), "--store", s(&restored)]);
        assert_eq!(code, 3, "{o}{e}");
        assert!(e.contains(s(store)), "{e}");
        assert!(!restored.exists() && !missing.exists());
    }
    assert_eq!(std::fs::read_to_string(&good).unwrap(), "keep");

    // A mapped database's store is held to the same rule.
    let store = dir.join("store");
    drop(oliviadb_dli::System::open(oliviadb_core::vfs::OsVfs::arc(), s(&store), oliviadb_dli::store_options(None)).unwrap());
    let (code, _, e) = run(&["check", "--store", s(&store), "--map", &format!("CUSTDB={}", s(&missing)), "--lib", s(&lib)]);
    assert_eq!(code, 3, "{e}");
    assert!(e.contains(s(&missing)) && !missing.exists(), "{e}");

    // `--out -` writes to standard output, not to a file named `-`.
    let (code, plain, e) = run(&["extract", "--store", s(&store), "--lib", s(&lib), "--dbd", "CUSTDB"]);
    assert_eq!(code, 0, "{e}");
    let (code, dash, e) = run(&["extract", "--store", s(&store), "--lib", s(&lib), "--dbd", "CUSTDB", "--out", "-"]);
    assert_eq!(code, 0, "{e}");
    assert_eq!(dash, plain);
    assert!(!Path::new("-").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn schema_migrate_and_load_leave_nothing_behind() {
    let dir = std::env::temp_dir().join(format!("oliviadb-missing-store-schema-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (empty, steps) = (dir.join("empty"), dir.join("steps"));
    std::fs::create_dir_all(&empty).unwrap();
    std::fs::create_dir_all(&steps).unwrap();
    let schema = steps.join("001-bank.olv");
    std::fs::write(&schema, "schema bank version 1\naggregate Customer {\n  key id: string(10)\n  1 name: string(40)\n}\n").unwrap();
    let missing = dir.join("nonexist");
    let nothing = |what: &str| {
        assert!(!missing.exists(), "{what} created the store");
        assert_eq!(std::fs::read_dir(&empty).unwrap().count(), 0, "{what} wrote into the empty directory");
    };

    let (code, o, e) = run(&["schema", "apply", s(&schema), "--store", s(&empty)]);
    assert_eq!(code, 3, "{o}{e}");
    assert!(e.contains("no schema deployed"), "{e}");
    nothing("schema apply");
    for store in [&missing, &empty] {
        let (code, o, e) = run(&["schema", "plan", s(&schema), "--against", s(store)]);
        assert_eq!(code, 3, "{o}{e}");
        assert!(e.contains(s(store)), "{e}");
        nothing("schema plan");
    }
    let (code, o, e) = run(&["schema", "apply", s(&schema), "--store", s(&missing)]);
    assert_eq!(code, 3, "{o}{e}");
    assert!(e.contains("does not exist"), "{e}");
    nothing("schema apply");
    for store in [&missing, &empty] {
        let (code, o, e) = run(&["migrate", "--dir", s(&steps), "--store", s(store), "--dry-run"]);
        // 4: paused; what follows a schema step depends on it being applied.
        assert_eq!(code, 4, "{o}{e}");
        assert!(format!("{o}{e}").contains("dry run"), "{o}{e}");
        nothing("migrate --dry-run");
    }
    // A store that cannot be made: the message says that the directory is not there.
    let file = dir.join("file");
    let data = dir.join("data.txt");
    std::fs::write(&file, "").unwrap();
    std::fs::write(&data, "").unwrap();
    let (code, o, e) = run(&["load", "--store", s(&file.join("store")), "--in", s(&data)]);
    // An I/O failure, not a refusal (OliviaDB/oliviadb#921).
    assert_eq!(code, 1, "{o}{e}");
    assert!(e.contains("does not exist and could not be created"), "{e}");
    let _ = std::fs::remove_dir_all(&dir);
}
