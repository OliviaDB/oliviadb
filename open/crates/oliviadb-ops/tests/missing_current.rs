// SPDX-License-Identifier: Apache-2.0

//! A store that lost `CURRENT` is not called an empty directory (OliviaDB/oliviadb#1042).

use std::fs;
use std::process::Command;

#[test]
fn check_says_that_current_is_missing_and_what_is_left() {
    let d = std::env::temp_dir().join(format!("omc{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(d.join("lib")).unwrap();
    fs::create_dir_all(d.join("s")).unwrap();
    fs::write(d.join("s/MANIFEST-00000001"), "x").unwrap();
    fs::write(d.join("s/wal-00000001.log"), "x").unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_oliviadb")).current_dir(&d).args(["check", "--store", "s", "--lib", "lib"]).output().unwrap();
    let said = String::from_utf8_lossy(&o.stderr);
    assert_eq!(o.status.code(), Some(3), "{said}");
    assert!(said.contains("CURRENT is missing") && said.contains("MANIFEST-00000001, wal-00000001.log"), "{said}");
    assert!(!d.join("s/CURRENT").exists());

    // With --json, the same refusal is printed as a JSON report on stdout with result and exit_code.
    let oj = Command::new(env!("CARGO_BIN_EXE_oliviadb")).current_dir(&d).args(["check", "--store", "s", "--lib", "lib", "--json"]).output().unwrap();
    let out = String::from_utf8_lossy(&oj.stdout);
    assert_eq!(oj.status.code(), Some(3), "stdout: {out}\nstderr: {}", String::from_utf8_lossy(&oj.stderr));
    let j = oliviadb_core::json::Json::parse(out.trim()).unwrap_or_else(|e| panic!("{e}: {out}"));
    assert_eq!(j.get("result").and_then(|v| v.as_str()), Some("error"), "{out}");
    assert_eq!(j.get("exit_code").and_then(|v| v.as_int()), Some(3), "{out}");
    assert!(out.contains("CURRENT is missing") && out.contains("MANIFEST-00000001, wal-00000001.log"), "{out}");
    let _ = fs::remove_dir_all(&d);
}
