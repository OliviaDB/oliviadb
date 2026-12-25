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
    let _ = fs::remove_dir_all(&d);
}
