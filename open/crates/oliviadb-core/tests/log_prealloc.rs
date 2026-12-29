// SPDX-License-Identifier: Apache-2.0
//! A preallocated write-ahead log (`Options::log_prealloc`): the file holds zero-filled space
//! ahead of the commits, a reopened store reads exactly what was committed and cuts the zeros
//! off, and a log that outgrows its space grows by whole steps. The expected values are the
//! commits themselves and the documented rule of the log (wal.rs: recovery reads up to the
//! first record that does not check out), not what the code printed.

use oliviadb_core::clock::ManualClock;
use oliviadb_core::vfs::OsVfs;
use oliviadb_core::{Db, Options};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const STEP: u64 = 64 << 10;

struct Dir(PathBuf);
impl Dir {
    fn new(tag: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("oliviadb-prealloc-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn open(dir: &Path, prealloc: u64) -> Db {
    let o = Options { log_prealloc: prealloc, memtable_bytes: 64 << 20, ..Options::tiny() };
    Db::open(OsVfs::arc(), dir.to_str().unwrap(), o, Arc::new(ManualClock::new(1000))).unwrap()
}

fn log_len(dir: &Path) -> u64 {
    let mut logs: Vec<_> =
        std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).filter(|p| p.file_name().unwrap().to_string_lossy().starts_with("wal-")).collect();
    logs.sort();
    std::fs::metadata(logs.last().unwrap()).unwrap().len()
}

fn put(k: &str, v: &str) -> (Vec<u8>, Option<Vec<u8>>) {
    (k.as_bytes().to_vec(), Some(v.as_bytes().to_vec()))
}

#[cfg(unix)]
#[test]
fn the_log_keeps_zero_filled_space_ahead_and_a_reopen_reads_only_the_commits() {
    let d = Dir::new("reopen");
    {
        let mut db = open(&d.0, STEP);
        db.commit(&[put("a", "1")]).unwrap();
        db.commit(&[put("b", "2")]).unwrap();
        assert_eq!(log_len(&d.0), STEP, "the first append grows the log by one step");
    }
    // The file still has its zero tail when the store is reopened (a crash leaves it so).
    assert_eq!(log_len(&d.0), STEP);
    {
        let mut db = open(&d.0, STEP);
        // The zeros of the preallocated space are not a cut record (Recovery::bytes_cut).
        assert_eq!(db.recovery().bytes_cut, 0);
        assert_eq!(db.recovery().commits, 2);
        assert_eq!(db.get(b"a", u64::MAX).unwrap(), Some(b"1".to_vec()));
        assert_eq!(db.get(b"b", u64::MAX).unwrap(), Some(b"2".to_vec()));
        db.commit(&[put("c", "3")]).unwrap();
    }
    let db = open(&d.0, STEP);
    for (k, v) in [("a", "1"), ("b", "2"), ("c", "3")] {
        assert_eq!(db.get(k.as_bytes(), u64::MAX).unwrap(), Some(v.as_bytes().to_vec()), "{k}");
    }
}

#[cfg(unix)]
#[test]
fn a_log_that_outgrows_its_space_grows_by_whole_steps_and_loses_nothing() {
    let d = Dir::new("grow");
    let big = "x".repeat(10_000);
    {
        let mut db = open(&d.0, STEP);
        for i in 0..20 {
            db.commit(&[put(&format!("k{i:02}"), &big)]).unwrap();
        }
    }
    let n = log_len(&d.0);
    assert!(n > STEP && n.is_multiple_of(STEP), "log length {n}");
    let db = open(&d.0, STEP);
    for i in 0..20 {
        assert_eq!(db.get(format!("k{i:02}").as_bytes(), u64::MAX).unwrap(), Some(big.as_bytes().to_vec()), "k{i:02}");
    }
}

#[test]
fn without_the_option_the_log_is_as_long_as_its_records() {
    let d = Dir::new("off");
    {
        let mut db = open(&d.0, 0);
        db.commit(&[put("a", "1")]).unwrap();
    }
    assert!(log_len(&d.0) < STEP);
}

/// A log that is replaced by the next one (the memtable was switched) gives its zero tail back:
/// with the retention marker the sealed logs stay, and each is exactly as long as its records
/// (a multiple of the step would be a log with its tail), while the current one keeps its space.
#[cfg(unix)]
#[test]
fn a_sealed_log_has_no_zero_tail() {
    let d = Dir::new("seal");
    // The marker is read when an existing store is opened.
    drop(open(&d.0, STEP));
    std::fs::write(d.0.join(oliviadb_core::db::WAL_RETENTION_MARKER), b"").unwrap();
    let val = "y".repeat(1000);
    {
        let o = Options { log_prealloc: STEP, ..Options::tiny() };
        let mut db = Db::open(OsVfs::arc(), d.0.to_str().unwrap(), o, Arc::new(ManualClock::new(1000))).unwrap();
        for i in 0..100 {
            db.commit(&[put(&format!("k{i:03}"), &val)]).unwrap();
        }
    }
    let mut lens: Vec<(String, u64)> = std::fs::read_dir(&d.0)
        .unwrap()
        .map(|e| e.unwrap())
        .filter(|e| e.file_name().to_string_lossy().starts_with("wal-"))
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.metadata().unwrap().len()))
        .collect();
    lens.sort();
    assert!(lens.len() >= 3, "the memtable was switched at least twice: {lens:?}");
    let (last, sealed) = lens.split_last().unwrap();
    for (name, n) in sealed {
        assert!(!n.is_multiple_of(STEP), "{name} kept its zero tail ({n} bytes)");
        assert!(*n > 14_000, "{name} is {n} bytes: the records of one memtable (16 KiB) are all in it");
    }
    assert!(last.1.is_multiple_of(STEP), "the current log keeps its space");
    let db = open(&d.0, STEP);
    for i in 0..100 {
        assert_eq!(db.get(format!("k{i:03}").as_bytes(), u64::MAX).unwrap(), Some(val.as_bytes().to_vec()));
    }
}

/// Damaged bytes appended after the preallocated zero tail of an unsealed log count only the
/// damaged bytes in `Recovery::bytes_cut`, not the zero tail (OliviaDB/oliviadb-enterprise#46 item 8).
#[cfg(unix)]
#[test]
fn damaged_bytes_after_preallocated_zero_tail_count_only_the_damage() {
    use std::io::Write;
    let d = Dir::new("damage-tail");
    {
        let mut db = open(&d.0, STEP);
        db.commit(&[put("a", "1")]).unwrap();
    }
    let mut logs: Vec<_> =
        std::fs::read_dir(&d.0).unwrap().map(|e| e.unwrap().path()).filter(|p| p.file_name().unwrap().to_string_lossy().starts_with("wal-")).collect();
    logs.sort();
    let wal = logs.last().unwrap().clone();
    assert_eq!(std::fs::metadata(&wal).unwrap().len(), STEP);
    let mut f = std::fs::OpenOptions::new().append(true).open(&wal).unwrap();
    f.write_all(b"0123456789abcdef01234567").unwrap();
    drop(f);

    let db = open(&d.0, STEP);
    assert_eq!(db.recovery().bytes_cut, 24, "preallocated zero tail must not be counted as damaged");
    assert_eq!(db.get(b"a", u64::MAX).unwrap(), Some(b"1".to_vec()));
}
