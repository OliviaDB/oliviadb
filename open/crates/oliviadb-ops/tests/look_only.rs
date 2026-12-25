// SPDX-License-Identifier: Apache-2.0
//! A command that only looks leaves the store byte for byte as it was, healthy or damaged: the
//! lock file and a log's preallocated zeros too. It also says when it cannot read the store.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

const DBD: &str = "         DBD   NAME=BANKDB,ACCESS=(HIDAM,VSAM)
         DATASET DD1=BANKDD,DEVICE=3390
         SEGM  NAME=CUST,PARENT=0,BYTES=60
         FIELD NAME=(CUSTNO,SEQ,U),BYTES=8,START=1,TYPE=C
         DBDGEN
         FINISH
         END
";

fn oliviadb(args: &[&str]) -> (i32, String) {
    let argv: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let (mut out, mut err) = (vec![], vec![]);
    let code = oliviadb_ops::cli::run_capturing(&argv, &mut out, &mut err);
    out.extend(err);
    (code, String::from_utf8_lossy(&out).into_owned())
}

fn records(path: &Path, first: u32, n: u32) {
    let mut s = "{\"dbd\": \"BANKDB\", \"oliviadb_extract\": 1, \"version\": \"1\"}\n".to_string();
    for i in first..first + n {
        let key: String = format!("C{i:07}").bytes().map(|b| format!("{:02X}", if b == b'C' { 0xC3 } else { 0xF0 + (b - b'0') })).collect();
        s += &format!("{{\"children\": [], \"data\": \"x:{key}{}\", \"dbd\": \"BANKDB\", \"layout\": null, \"segment\": \"CUST\"}}\n", "40".repeat(52));
    }
    fs::write(path, s).unwrap();
}

fn tree(d: &Path) -> BTreeMap<String, Vec<u8>> {
    fs::read_dir(d).unwrap().map(|e| e.unwrap()).map(|e| (e.file_name().into_string().unwrap(), fs::read(e.path()).unwrap())).collect()
}

fn newest(d: &Path, prefix: &str) -> PathBuf {
    let mut v: Vec<PathBuf> =
        fs::read_dir(d).unwrap().map(|e| e.unwrap().path()).filter(|p| p.file_name().unwrap().to_str().unwrap().starts_with(prefix)).collect();
    v.sort();
    v.pop().unwrap()
}

fn flip(p: &Path, at: impl Fn(usize) -> usize) {
    let mut b = fs::read(p).unwrap();
    let i = at(b.len());
    b[i] ^= 0x55;
    fs::write(p, b).unwrap();
}

#[test]
fn looking_changes_nothing() {
    let root = std::env::temp_dir().join(format!("oliviadb-look-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("lib")).unwrap();
    fs::write(root.join("lib/BANKDB.dbd"), DBD).unwrap();
    fs::write(root.join("s.olv"), "schema s version 1\naggregate A { key id: string(4)\n  1 a: int32 }\n").unwrap();
    let p = |x: &str| root.join(x).to_str().unwrap().to_string();
    let (master, lib, schema) = (p("dli"), p("lib"), p("s.olv"));
    records(&root.join("a.txt"), 0, 500);
    records(&root.join("b.txt"), 60_000, 10);
    for extra in [&["--in", &p("a.txt")][..], &["--in", &p("b.txt"), "--unsorted"][..]] {
        let (code, said) = oliviadb(&[&["load", "--store", &master, "--lib", &lib], extra].concat());
        assert_eq!(code, 0, "{said}");
    }
    assert!(!tree(Path::new(&master)).keys().all(|n| !n.ends_with(".sst")), "the load made no table");
    type Damage = fn(&Path);
    // (name, the damage, whether every command that opens the store must refuse it)
    let states: [(&str, Damage, bool); 7] = [
        ("healthy", |_| (), false),
        ("zeros", |d| std::io::Write::write_all(&mut fs::OpenOptions::new().append(true).open(newest(d, "wal-")).unwrap(), &[0; 4096]).unwrap(), false),
        ("manifest-byte", |d| flip(&newest(d, "MANIFEST-"), |n| n - 1), true),
        ("no-current", |d| fs::remove_file(d.join("CURRENT")).unwrap(), true),
        ("table-byte", |d| flip(&newest(d, "t-"), |n| n / 2), false),
        ("log-byte", |d| flip(&newest(d, "wal-"), |_| 40), false),
        ("retained-unmarked", |d| fs::write(d.join("wal-00000000.log"), b"history").unwrap(), false),
    ];
    let mut bad = vec![];
    for (state, damage, must_refuse) in states {
        for command in ["check", "check-online", "extract", "layouts", "schema-plan", "backup"] {
            let dir = root.join(format!("{state}-{command}"));
            fs::create_dir(&dir).unwrap();
            for (n, b) in tree(Path::new(&master)) {
                fs::write(dir.join(n), b).unwrap();
            }
            damage(&dir);
            let before = tree(&dir);
            let store = dir.to_str().unwrap();
            let out = p(&format!("{state}-{command}.out"));
            let args: Vec<&str> = match command {
                "check" => vec!["check", "--store", store, "--lib", &lib],
                "check-online" => vec!["check", "--store", store, "--lib", &lib, "--online"],
                "extract" => vec!["extract", "--store", store, "--lib", &lib, "--dbd", "BANKDB", "--out", &out],
                "layouts" => vec!["layouts", "list", "--store", store, "--lib", &lib],
                "schema-plan" => vec!["schema", "plan", &schema, "--against", store, "--lib", &lib],
                _ => vec!["backup", "--store", store, "--out", &out],
            };
            let (code, said) = oliviadb(&args);
            let after = tree(&dir);
            if after != before {
                let names: Vec<&String> = before.keys().chain(after.keys()).filter(|n| before.get(*n) != after.get(*n)).collect();
                bad.push(format!("{state} {command} (exit {code}) changed {names:?}"));
            }
            if must_refuse && code == 0 {
                bad.push(format!("{state} {command}: exit 0: {said}"));
            }
            // (`schema plan` refuses this schema, which would orphan the database: exit 3, a
            // refusal by a check, docs/operations.md "Exit codes")
            if state == "healthy" && code != if command == "schema-plan" { 3 } else { 0 } {
                bad.push(format!("{state} {command}: exit {code}: {said}"));
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
    fs::remove_dir_all(root).unwrap();
}
