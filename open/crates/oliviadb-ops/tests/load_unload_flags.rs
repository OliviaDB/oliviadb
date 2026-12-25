// SPDX-License-Identifier: Apache-2.0
//! `oliviadb load --format ims-unload` uses or refuses every option of `load`: `--unsorted`
//! was dropped, so a file whose roots are not in key order could not be loaded offline.
//! The expected order is that of the ASCII code values (digits, upper case, lower case); the
//! file is written by hand from `spec/unload-format.md`; the exit codes are those of
//! `oliviadb --help`.

use std::path::Path;
use std::process::Command;

const DBD: &str = "         DBD   NAME=PARTDB,ACCESS=(HISAM,VSAM)
         SEGM  NAME=PART,PARENT=0,BYTES=8
         FIELD NAME=(PARTNO,SEQ,U),BYTES=2,START=1,TYPE=C
         DBDGEN
         FINISH
         END
";

fn unload(file: &Path, keys: &[&str]) {
    let mut v = b"HDBUNL01\x00\x06PARTDB".to_vec();
    for k in keys {
        v.extend_from_slice(b"\x01\x04PART\x00\x00\x00\x08");
        v.extend_from_slice(format!("{k}      ").as_bytes());
    }
    v.push(0);
    std::fs::write(file, v).unwrap();
}

fn run(args: &[&str]) -> (i32, String) {
    let o = Command::new(env!("CARGO_BIN_EXE_oliviadb")).args(args).output().unwrap();
    (o.status.code().unwrap(), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
}

struct Setup {
    dir: tempfile::TempDir,
}

impl Setup {
    fn new() -> Setup {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("lib")).unwrap();
        std::fs::write(dir.path().join("lib/PARTDB.dbd"), DBD).unwrap();
        unload(&dir.path().join("mixed.unl"), &["a1", "A1", "ZZ", "1A"]);
        unload(&dir.path().join("sorted.unl"), &["1A", "A1", "ZZ", "a1"]);
        Setup { dir }
    }

    fn path(&self, name: &str) -> String {
        self.dir.path().join(name).to_str().unwrap().to_string()
    }

    fn load(&self, store: &str, input: &str, more: &[&str]) -> (i32, String) {
        let (store, lib, input) = (self.path(store), self.path("lib"), self.path(input));
        let mut a = vec!["load", "--store", &store, "--lib", &lib, "--in", &input, "--ascii", "--format", "ims-unload", "--dbd", "PARTDB"];
        a.extend_from_slice(more);
        run(&a)
    }

    /// The keys of the store's roots, in the order they are read.
    fn keys(&self, store: &str) -> Vec<String> {
        let (store, lib, out) = (self.path(store), self.path("lib"), self.path("extract.txt"));
        let (rc, o) = run(&["extract", "--store", &store, "--lib", &lib, "--dbd", "PARTDB", "--out", &out]);
        assert_eq!(rc, 0, "{o}");
        std::fs::read_to_string(out)
            .unwrap()
            .lines()
            .filter_map(|l| l.split_once("\"data\":\"x:"))
            .map(|(_, h)| (0..2).map(|i| u8::from_str_radix(&h[2 * i..2 * i + 2], 16).unwrap() as char).collect())
            .collect()
    }
}

#[test]
fn unsorted_is_used() {
    let s = Setup::new();
    let (rc, o) = s.load("t", "mixed.unl", &["--unsorted"]);
    assert_eq!(rc, 0, "{o}");
    assert_eq!(s.keys("t"), ["1A", "A1", "ZZ", "a1"]);
}

#[test]
fn an_input_out_of_order_is_refused_without_it() {
    let s = Setup::new();
    for (store, more) in [("t", &[][..]), ("u", &["--sorted"][..])] {
        let (rc, o) = s.load(store, "mixed.unl", more);
        assert_eq!(rc, 3, "{o}");
        assert!(o.contains("load unsorted"), "{o}");
    }
    let (rc, o) = s.load("v", "sorted.unl", &["--sorted"]);
    assert_eq!(rc, 0, "{o}");
}

#[test]
fn a_loaded_database_is_not_replaced() {
    let s = Setup::new();
    let (rc, o) = s.load("t", "sorted.unl", &[]);
    assert_eq!(rc, 0, "{o}");
    let (rc, o) = s.load("t", "sorted.unl", &[]);
    assert_eq!(rc, 3, "{o}");
    assert!(o.contains("empty store") && !o.contains("--replace"), "{o}");
}

#[test]
fn options_it_does_not_use_are_refused() {
    let s = Setup::new();
    let file = s.path("sorted.unl");
    for more in [&["--replace"][..], &["--allow-empty"], &["--lrecl", "80"], &["--overflow", &file], &["--overflow-lrecl", "80"], &["--chunk", "5"]] {
        let (rc, o) = s.load("t", "sorted.unl", more);
        assert_eq!(rc, 2, "{more:?}: {o}");
        assert!(o.contains(more[0]), "{more:?}: {o}");
        assert!(!s.dir.path().join("t").exists(), "{more:?}");
    }
}

#[test]
fn the_text_format_refuses_what_it_does_not_use() {
    let s = Setup::new();
    let (store, lib, file) = (s.path("t"), s.path("lib"), s.path("sorted.unl"));
    for more in [&["--dbd", "PARTDB"][..], &["--lrecl", "80"], &["--overflow", &file], &["--overflow-lrecl", "80"], &["--allow-empty"]] {
        for format in [&[][..], &["--format", "text"]] {
            let mut a = vec!["load", "--store", &store, "--lib", &lib, "--in", &file];
            a.extend_from_slice(format);
            a.extend_from_slice(more);
            let (rc, o) = run(&a);
            assert_eq!(rc, 2, "{a:?}: {o}");
            assert!(o.contains(more[0]), "{a:?}: {o}");
            assert!(!s.dir.path().join("t").exists(), "{a:?}");
        }
    }
}
