// SPDX-License-Identifier: Apache-2.0
//! OliviaDB/oliviadb#1046: a tree of a server's memory directory, backed up and restored with
//! `--store`, gets the marks a server needs to start on it: the format mark of the directory it
//! came from.

use std::path::Path;

fn run(args: &[&str]) -> (i32, String) {
    let argv: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let (mut out, mut err) = (vec![], vec![]);
    let code = oliviadb_ops::cli::run_capturing(&argv, &mut out, &mut err);
    (code, String::from_utf8_lossy(&out).into_owned() + &String::from_utf8_lossy(&err))
}

fn s(p: &Path) -> &str {
    p.to_str().unwrap()
}

#[test]
fn a_restored_server_tree_has_the_format_mark() {
    let dir = std::env::temp_dir().join(format!("oliviadb-restore-marks-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (old, new, backup) = (dir.join("old/memory"), dir.join("new/memory"), dir.join("bk"));
    std::fs::create_dir_all(&old).unwrap();
    // The mark a server writes when it first opens its memory directory.
    oliviadb_memory::format::open(&old, false).unwrap();
    drop(oliviadb_dli::System::open(oliviadb_core::vfs::OsVfs::arc(), s(&old.join("state")), oliviadb_dli::store_options(None)).unwrap());

    let (code, said) = run(&["backup", "--store", s(&old.join("state")), "--out", s(&backup)]);
    assert_eq!(code, 0, "{said}");
    let (code, said) = run(&["restore", "--backup", s(&backup), "--store", s(&new.join("state"))]);
    assert_eq!(code, 0, "{said}");

    // The directory opens without an upgrade.
    assert_eq!(oliviadb_memory::format::pending(&new).unwrap(), None);
    assert!(new.join("FORMAT").is_file(), "no format mark");

    // A directory that is not a server's gets nothing.
    let plain = dir.join("plain/state");
    let (code, said) = run(&["restore", "--backup", s(&backup), "--store", s(&plain)]);
    assert_eq!(code, 0, "{said}");
    assert!(!dir.join("plain/FORMAT").exists());
    let _ = std::fs::remove_dir_all(&dir);
}
