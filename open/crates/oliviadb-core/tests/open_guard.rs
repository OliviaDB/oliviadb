// SPDX-License-Identifier: Apache-2.0
//! What an open checks before it writes anything: the manifest names a log and tables that
//! must be there, and a new store is made only in a directory that holds none.

use oliviadb_core::clock::ManualClock;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::{OsVfs, Vfs};
use oliviadb_core::{Db, Options};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn open(dir: &Path) -> oliviadb_core::Result<Db> {
    Db::open(OsVfs::arc(), dir.to_str().unwrap(), Options::default(), Arc::new(ManualClock::new(12)))
}

fn put(db: &mut Db, k: &str) {
    db.commit(&[(k.as_bytes().to_vec(), Some(b"v".to_vec()))]).unwrap();
}

fn has(db: &Db, k: &str) -> bool {
    db.get(k.as_bytes(), u64::MAX).unwrap().is_some()
}

fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("oliviadb-guard-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir(&d).unwrap();
    d
}

/// Every file of the store and its bytes (the lock file holds the holder's process id).
fn contents(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap())
        .map(|e| (e.file_name().into_string().unwrap(), fs::read(e.path()).unwrap()))
        .filter(|(n, _)| n != "LOCK")
        .collect()
}

fn refused_and_untouched(dir: &Path, says: &str) {
    let before = contents(dir);
    for _ in 0..2 {
        match open(dir) {
            Ok(_) => panic!("opened; the directory now holds {:?}", contents(dir).keys().collect::<Vec<_>>()),
            Err(e) => assert!(e.to_string().contains(says), "{e}"),
        }
        assert_eq!(contents(dir), before);
    }
}

fn damage_the_last_manifest_record(dir: &Path) {
    let m = dir.join(fs::read_to_string(dir.join("CURRENT")).unwrap().trim());
    let mut b = fs::read(&m).unwrap();
    let n = b.len();
    b[n - 3] ^= 1;
    fs::write(&m, b).unwrap();
}

#[test]
fn the_log_the_manifest_names_is_there() {
    let d = scratch("flush");
    {
        let mut db = open(&d).unwrap();
        put(&mut db, "a");
        db.flush().unwrap();
        put(&mut db, "b");
    }
    damage_the_last_manifest_record(&d);
    refused_and_untouched(&d, "wal-00000001.log");
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn the_tables_the_manifest_names_are_there() {
    let d = scratch("compaction");
    {
        let mut db = open(&d).unwrap();
        for k in ["a", "b"] {
            put(&mut db, k);
            db.flush().unwrap();
        }
        db.compact_all().unwrap();
    }
    damage_the_last_manifest_record(&d);
    refused_and_untouched(&d, ".sst");
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn a_bulk_load_retires_its_log_like_a_flush() {
    for disjoint in [false, true] {
        let d = scratch("bulk");
        {
            let mut db = open(&d).unwrap();
            if disjoint {
                put(&mut db, "a");
            }
            let mut load = if disjoint { db.bulk_load_disjoint() } else { db.bulk_load() }.unwrap();
            load.add(b"m", 100_000, Some(b"v")).unwrap();
            db.finish_bulk_load(load, 100_000, 0).unwrap();
        }
        let db = open(&d).unwrap();
        assert!(has(&db, "m") && has(&db, "a") == disjoint);
        drop(db);
        damage_the_last_manifest_record(&d);
        refused_and_untouched(&d, ".log");
        fs::remove_dir_all(d).unwrap();
    }
}

#[test]
fn no_new_store_over_an_old_one_without_current() {
    for flushed in [false, true] {
        let d = scratch("current");
        {
            let mut db = open(&d).unwrap();
            put(&mut db, "a");
            if flushed {
                db.flush().unwrap();
                put(&mut db, "b");
            }
        }
        fs::remove_file(d.join("CURRENT")).unwrap();
        refused_and_untouched(&d, "CURRENT is missing");
        fs::remove_dir_all(d).unwrap();
    }
}

#[test]
fn single_leftover_files_are_not_overwritten() {
    for (name, bytes) in [
        ("wal-00000001.log", &b"x"[..]),
        ("wal-00000002.log", b""),
        ("t-00000001.sst", b""),
        ("MANIFEST-00000001", b"not the first record"),
        ("MANIFEST-00000002", b""),
        ("RETAIN-WAL", b""),
    ] {
        let d = scratch("leftover");
        fs::write(d.join(name), bytes).unwrap();
        refused_and_untouched(&d, "CURRENT is missing");
        fs::remove_dir_all(d).unwrap();
    }
}

/// A creation stopped after any number of file operations, with what is unsynced lost,
/// partly kept or kept, is finished by the next open.
#[test]
fn an_interrupted_creation_is_finished() {
    for log_prealloc in [0, 64 << 10] {
        let o = || Options { log_prealloc, ..Options::default() };
        let db_open = |vfs: &Arc<SimVfs>| Db::open(vfs.clone(), "db", o(), Arc::new(ManualClock::new(12)));
        for seed in 0..48u64 {
            for cut in 0.. {
                let vfs = SimVfs::with_faults(
                    seed * 1000 + cut,
                    oliviadb_core::sim::Faults { torn_tail: true, torn_garbage: (1, 3), ..oliviadb_core::sim::Faults::NONE },
                );
                if seed % 3 != 0 {
                    vfs.keep_some_directory_changes();
                }
                vfs.power_off_after(Some(cut));
                let done = db_open(&vfs).is_ok();
                // A kill keeps what was written, a power cut does not.
                if seed % 2 == 0 {
                    vfs.crash();
                } else {
                    vfs.power_off_after(None);
                }
                let mut db = db_open(&vfs).unwrap_or_else(|e| panic!("seed {seed}, cut {cut}, {:?}: {e}", vfs.list("db")));
                db.commit(&[(b"k".to_vec(), Some(b"v".to_vec()))]).unwrap();
                drop(db);
                assert!(has(&db_open(&vfs).unwrap(), "k"));
                if done {
                    break;
                }
            }
        }
    }
}
