// SPDX-License-Identifier: Apache-2.0
//! `CLOSED` (OliviaDB/oliviadb#960): a tree that no longer holds what its last close held is
//! refused, by a reading open as by a writing one; a run that wrote nothing writes nothing.

use oliviadb_core::clock::SystemClock;
use oliviadb_core::vfs::OsVfs;
use oliviadb_core::{Db, Options};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("oliviadb-closed-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    d
}

fn open(d: &Path) -> oliviadb_core::Result<Db> {
    let opts = Options { close_record: true, ..Options::tiny() };
    Db::open(Arc::new(OsVfs), d.to_str().unwrap(), opts, Arc::new(SystemClock))
}

fn write(d: &Path, from: u32, to: u32) {
    let mut db = open(d).unwrap();
    for i in from..to {
        db.commit(&[(format!("k{i:06}").into_bytes(), Some(vec![7; 200]))]).unwrap();
    }
}

fn newest_log(d: &Path) -> PathBuf {
    let mut logs: Vec<PathBuf> = fs::read_dir(d).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|x| x == "log")).collect();
    logs.sort();
    logs.pop().unwrap()
}

fn refused(d: &Path) -> String {
    match open(d) {
        Ok(_) => panic!("opened"),
        Err(e) => e.to_string(),
    }
}

#[test]
fn a_cut_removed_or_emptied_log_is_refused() {
    let d = dir("cut");
    write(&d, 0, 3);
    let log = newest_log(&d);
    let whole = fs::read(&log).unwrap();
    for bad in [Some(whole.len() - 1), Some(whole.len() / 3), Some(0), None] {
        match bad {
            Some(n) => fs::write(&log, &whole[..n]).unwrap(),
            None => fs::remove_file(&log).unwrap(),
        }
        for _ in 0..2 {
            let why = refused(&d);
            assert!(why.contains("since the last orderly close") || why.contains("is not there"), "{bad:?}: {why}");
        }
        if let Some(n) = bad {
            assert_eq!(fs::read(&log).unwrap(), &whole[..n], "a refused open writes nothing");
        }
        fs::write(&log, &whole).unwrap();
    }
    // The documented way on.
    fs::write(&log, &whole[..whole.len() - 1]).unwrap();
    fs::remove_file(d.join("CLOSED")).unwrap();
    open(&d).unwrap();
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn a_damaged_record_is_refused_and_a_reading_run_leaves_it() {
    let d = dir("damaged");
    write(&d, 0, 3);
    let file = d.join("CLOSED");
    let record = fs::read(&file).unwrap();
    let before = fs::metadata(&file).unwrap().modified().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    drop(open(&d).unwrap());
    assert_eq!(fs::metadata(&file).unwrap().modified().unwrap(), before, "a run that wrote nothing");
    for bad in [&record[..record.len() - 3], b"", b"garbage\n"] {
        fs::write(&file, bad).unwrap();
        assert!(refused(&d).contains("is damaged"));
    }
    let _ = fs::remove_dir_all(&d);
}

/// Logs retired and tables compacted after the record was taken, by runs that leave no record
/// (an earlier version, or a killed process): no refusal.
#[test]
fn a_record_left_behind_stays_true() {
    let d = dir("behind");
    write(&d, 0, 3);
    let record = fs::read(d.join("CLOSED")).unwrap();
    for round in 0..4 {
        write(&d, round * 2000, round * 2000 + 2000);
        let newer = fs::read(d.join("CLOSED")).unwrap();
        fs::write(d.join("CLOSED"), &record).unwrap();
        drop(open(&d).unwrap());
        fs::write(d.join("CLOSED"), newer).unwrap();
        drop(open(&d).unwrap());
    }
    let _ = fs::remove_dir_all(&d);
}

fn copy(from: &Path, to: &Path) {
    let _ = fs::remove_dir_all(to);
    fs::create_dir_all(to).unwrap();
    for e in fs::read_dir(from).unwrap() {
        let p = e.unwrap().path();
        if p.file_name().is_some_and(|n| n != "LOCK") {
            fs::copy(&p, to.join(p.file_name().unwrap())).unwrap();
        }
    }
}

/// A crash after an open and more writes, and again: the record of the last close stays true.
/// (The copy of the directory of an open tree is what a crash leaves.)
#[test]
fn crashes_after_a_close_are_not_refused() {
    let d = dir("crash");
    let (one, two) = (dir("crash-one"), dir("crash-two"));
    write(&d, 0, 3);
    for (from, to, first) in [(&d, &one, 100), (&one, &two, 2000)] {
        let mut db = open(from).unwrap();
        for i in first..first + 500 {
            db.commit(&[(format!("k{i:06}").into_bytes(), Some(vec![7; 200]))]).unwrap();
        }
        copy(from, to);
    }
    drop(open(&two).unwrap());
    for d in [&d, &one, &two] {
        let _ = fs::remove_dir_all(d);
    }
}

/// The whole directory replaced by an older copy of itself, its record with it: an older state,
/// which nothing in the directory can show (docs/operations.md says so).
#[test]
fn an_older_copy_of_the_whole_store_opens() {
    let d = dir("older");
    let old = dir("older-copy");
    write(&d, 0, 3);
    copy(&d, &old);
    write(&d, 3, 2000);
    copy(&old, &d);
    drop(open(&d).unwrap());
    let _ = fs::remove_dir_all(&d);
    let _ = fs::remove_dir_all(&old);
}

/// OliviaDB/oliviadb#881: a table that is gone is named with what it held, and its keys only when
/// asked for.
#[test]
fn a_missing_table_is_named_without_its_keys() {
    let d = dir("table");
    write(&d, 0, 2000);
    // Every table in turn: which one `read_dir` gives first depends on the file system, and only the
    // table of the first keys starts at k000.
    let mut tables: Vec<PathBuf> = fs::read_dir(&d).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|x| x == "sst")).collect();
    tables.sort();
    assert!(tables.len() > 1, "{tables:?}");
    for table in &tables {
        let held = fs::read(table).unwrap();
        fs::remove_file(table).unwrap();
        let name = table.file_name().unwrap().to_str().unwrap();
        let why = refused(&d);
        assert!(why.contains(name) && why.contains("table; it held ") && why.contains(" entries"), "{why}");
        assert!(!why.contains("\"k0"), "{why}");
        oliviadb_core::db::SHOW_KEYS.store(true, std::sync::atomic::Ordering::Relaxed);
        let why = refused(&d);
        oliviadb_core::db::SHOW_KEYS.store(false, std::sync::atomic::Ordering::Relaxed);
        assert!(why.contains("keys \"k0"), "{why}");
        fs::write(table, held).unwrap();
    }
    let _ = fs::remove_dir_all(&d);
}
