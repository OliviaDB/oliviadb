// SPDX-License-Identifier: Apache-2.0
//! A store that an earlier version left with a hole in its log (a failed fsync, a restart, new
//! commits, a power loss: the unwritten record reads as zeros with good records after it). The
//! hole is made here by writing zeros over a record. What the operations guide says happens, and
//! the way out ("A store left with a hole in a log").

use oliviadb_core::clock::ManualClock;
use oliviadb_core::vfs::OsVfs;
use oliviadb_core::{Db, Options};
use std::fs;
use std::path::Path;
use std::sync::Arc;

fn open(p: &Path) -> oliviadb_core::Result<Db> {
    Db::open(OsVfs::arc(), p.to_str().unwrap(), Options::default(), Arc::new(ManualClock::new(12)))
}

fn put(db: &mut Db, key: &str) {
    db.commit(&[(key.as_bytes().to_vec(), Some(b"v".to_vec()))]).unwrap();
}

fn oliviadb(args: &[&str]) -> (i32, String) {
    let argv: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let (mut out, mut err) = (vec![], vec![]);
    let code = oliviadb_ops::cli::run_capturing(&argv, &mut out, &mut err);
    out.extend(err);
    (code, String::from_utf8(out).unwrap())
}

#[test]
fn check_refuses_it_and_the_baseline_with_the_archived_log_brings_it_back() {
    let dir = std::env::temp_dir().join(format!("oliviadb-hole-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir(&dir).unwrap();
    let path = |n: &str| dir.join(n).to_str().unwrap().to_string();
    let (store, base, log, out) = (path("store"), path("base"), path("log"), path("recovered"));
    drop(open(Path::new(&store)).unwrap());
    let (code, said) = oliviadb(&["pitr", "begin", "--store", &store, "--out", &base]);
    assert_eq!(code, 0, "{said}");
    let wal = || {
        let mut logs: Vec<_> =
            fs::read_dir(&store).unwrap().map(|e| e.unwrap().path()).filter(|p| p.file_name().unwrap().to_str().unwrap().starts_with("wal-")).collect();
        logs.sort();
        logs.pop().unwrap()
    };
    let (at, before, after) = {
        let mut db = open(Path::new(&store)).unwrap();
        put(&mut db, "a");
        drop(db);
        let (code, said) = oliviadb(&["pitr", "archive", "--store", &store, "--backup", &base, "--out", &log]);
        assert_eq!(code, 0, "{said}");
        let at: String = said.split("through version ").nth(1).unwrap().chars().take_while(char::is_ascii_digit).collect();
        let mut db = open(Path::new(&store)).unwrap();
        let before = fs::metadata(wal()).unwrap().len() as usize;
        put(&mut db, "lost");
        let after = fs::metadata(wal()).unwrap().len() as usize;
        put(&mut db, "after");
        (at, before, after)
    };
    let mut bytes = fs::read(wal()).unwrap();
    bytes[before..after].fill(0);
    fs::write(wal(), bytes).unwrap();

    let e = open(Path::new(&store)).err().expect("refused").to_string();
    assert!(e.contains("damaged record at offset") && e.contains("followed by valid records"), "{e}");
    let (code, said) = oliviadb(&["check", "--store", &store]);
    assert!(code != 0 && said.contains("followed by valid records"), "{code}: {said}");
    let (code, said) = oliviadb(&["pitr", "archive", "--store", &store, "--backup", &base, "--out", &path("log2")]);
    assert!(code != 0, "nothing is archived from a damaged log: {said}");

    let (code, said) = oliviadb(&["pitr", "restore", "--backup", &base, "--log", &log, "--at", &at, "--out", &out]);
    assert_eq!(code, 0, "{said}");
    // (a DL/I store comes back as `dli/0` under the new directory)
    let db = open(&Path::new(&out).join("dli").join("0")).unwrap();
    assert!(db.get(b"a", u64::MAX).unwrap().is_some(), "archived before the hole");
    assert!(db.get(b"after", u64::MAX).unwrap().is_none(), "committed after the last archive: not in it");
    let _ = fs::remove_dir_all(&dir);
}

/// Commits that waited for one sync, a power cut that kept a later one and not an earlier one:
/// the open refuses, naming the log and the offset, and cutting there (the operations guide's
/// last resort) leaves every synced commit.
#[test]
fn cutting_the_log_at_the_named_offset_keeps_what_was_synced() {
    let dir = std::env::temp_dir().join(format!("oliviadb-hole-cut-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let log = dir.join("wal-00000001.log");
    let (from, to) = {
        let mut db = open(&dir).unwrap();
        put(&mut db, "synced");
        let from = fs::metadata(&log).unwrap().len() as usize;
        db.commit_unsynced(&[(b"waiting-1".to_vec(), Some(b"v".to_vec()))]).unwrap();
        let to = fs::metadata(&log).unwrap().len() as usize;
        db.commit_unsynced(&[(b"waiting-2".to_vec(), Some(b"v".to_vec()))]).unwrap();
        (from, to)
    };
    let mut bytes = fs::read(&log).unwrap();
    bytes[from..to].fill(0);
    fs::write(&log, &bytes).unwrap();

    let e = open(&dir).err().expect("refused").to_string();
    assert!(e.contains("wal-00000001.log") && e.contains(&format!("damaged record at offset {from} followed")), "{e}");
    assert!(e.contains("A store left with a hole in a log"), "{e}");
    assert_eq!(fs::read(&log).unwrap(), bytes, "a refused open changes nothing");
    fs::File::options().write(true).open(&log).unwrap().set_len(from as u64).unwrap();
    // (the engine's check: `oliviadb check` also wants a catalog, which these raw keys have none of)
    let db = open(&dir).unwrap();
    let problems = db.check().problems;
    assert!(problems.is_empty(), "{problems:?}");
    assert!(db.get(b"synced", u64::MAX).unwrap().is_some());
    assert!(db.get(b"waiting-2", u64::MAX).unwrap().is_none());
    let _ = fs::remove_dir_all(&dir);
}

/// A log a flush retired ends, after a power cut, in the zeros that were preallocated for it:
/// its records are archived; bytes that are not zeros are still refused.
#[test]
fn the_zeros_preallocated_after_a_retired_log_are_not_archived() {
    let dir = std::env::temp_dir().join(format!("oliviadb-zeros-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir(&dir).unwrap();
    let path = |n: &str| dir.join(n).to_str().unwrap().to_string();
    let (store, base) = (path("store"), path("base"));
    drop(open(Path::new(&store)).unwrap());
    let (code, said) = oliviadb(&["pitr", "begin", "--store", &store, "--out", &base]);
    assert_eq!(code, 0, "{said}");
    {
        let mut db = open(Path::new(&store)).unwrap();
        put(&mut db, "a");
        db.flush().unwrap();
        put(&mut db, "b");
    }
    let mut logs: Vec<_> =
        fs::read_dir(&store).unwrap().map(|e| e.unwrap().path()).filter(|p| p.file_name().unwrap().to_str().unwrap().starts_with("wal-")).collect();
    logs.sort();
    let retired = logs[logs.len() - 2].clone();
    let records = fs::read(&retired).unwrap();
    let with = |tail: &[u8]| fs::write(&retired, [&records[..], tail].concat()).unwrap();
    with(&[0, 0, 1, 0]);
    let (code, said) = oliviadb(&["pitr", "archive", "--store", &store, "--backup", &base, "--out", &path("torn")]);
    assert_ne!(code, 0, "{said}");
    with(&[0; 4096]);
    let (code, said) = oliviadb(&["pitr", "archive", "--store", &store, "--backup", &base, "--out", &path("log")]);
    assert_eq!(code, 0, "{said}");
    let at: String = said.split("through version ").nth(1).unwrap().chars().take_while(char::is_ascii_digit).collect();
    let (code, said) = oliviadb(&["pitr", "restore", "--backup", &base, "--log", &path("log"), "--at", &at, "--out", &path("recovered")]);
    assert_eq!(code, 0, "{said}");
    let db = open(&Path::new(&path("recovered")).join("dli").join("0")).unwrap();
    for k in ["a", "b"] {
        assert!(db.get(k.as_bytes(), u64::MAX).unwrap().is_some(), "{k}");
    }
    drop(db);
    fs::remove_dir_all(dir).unwrap();
}
