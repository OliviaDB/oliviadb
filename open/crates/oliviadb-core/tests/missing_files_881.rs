// SPDX-License-Identifier: Apache-2.0
//! OliviaDB/oliviadb#881 (part 1): when a file named by the manifest is missing or unreadable,
//! opening the store names the store, every missing file and what it held (level N table,
//! manifest, or WAL log), notes that a power loss on a version before 0.6.6 can cause it, and
//! points to restoring a backup.

use oliviadb_core::clock::SystemClock;
use oliviadb_core::vfs::{OsVfs, Vfs};
use oliviadb_core::{Db, Error, Options};
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("olv-missing881-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn open_db(dir: &Path) -> oliviadb_core::Result<Db> {
    let vfs: Arc<dyn Vfs> = Arc::new(OsVfs);
    let mut opts = Options::tiny();
    opts.l0_compaction_trigger = 2;
    Db::open(vfs, dir.to_str().unwrap(), opts, Arc::new(SystemClock))
}

#[test]
fn missing_tables_across_levels_all_named_with_store_level_and_advice() {
    let dir = scratch("tables");
    {
        let mut db = open_db(&dir).unwrap();
        // Flush two batches and compact into L1, then flush one more into L0 so both L0 and L1 hold tables.
        for batch in 0..3u32 {
            let ops: Vec<_> = (0..40u32).map(|i| (format!("k-{batch:02}-{i:04}").into_bytes(), Some(vec![b'x'; 256]))).collect();
            db.commit(&ops).unwrap();
            db.flush().unwrap();
            if batch == 1 {
                db.compact_all().unwrap();
            }
        }
    }
    let mut ssts: Vec<String> =
        std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()?.file_name().into_string().ok()).filter(|n| n.ends_with(".sst")).collect();
    ssts.sort();
    assert!(ssts.len() >= 2, "expected at least 2 tables (L0 + L1), got {ssts:?}");
    let first = ssts[0].clone();
    let last = ssts[ssts.len() - 1].clone();
    std::fs::remove_file(dir.join(&first)).unwrap();
    std::fs::remove_file(dir.join(&last)).unwrap();

    let err = match open_db(&dir) {
        Ok(_) => panic!("store with missing SST tables must fail to open"),
        Err(e) => e,
    };
    let msg = err.to_string();
    assert!(matches!(err, Error::Corruption(_)), "expected Corruption error, got: {err:?}");
    assert!(msg.contains(dir.to_str().unwrap()), "must name store: {msg}");
    assert!(msg.contains(&first), "must name first missing file {first}: {msg}");
    assert!(msg.contains(&last), "must name second missing file {last} (not stop at first): {msg}");
    let bottom = format!("level {}", Options::tiny().max_levels - 1);
    assert!(msg.contains("level 0") && msg.contains(&bottom), "must name both levels (level 0 and {bottom}): {msg}");
    assert!(msg.contains("0.6.6") && msg.contains("power loss"), "must mention pre-0.6.6 power loss: {msg}");
    assert!(msg.contains("backup") && msg.contains("restore"), "must point to restoring a backup: {msg}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn missing_manifest_and_missing_wal_name_store_file_role_and_advice() {
    // Missing manifest named by CURRENT.
    let dir = scratch("manifest");
    {
        let mut db = open_db(&dir).unwrap();
        db.commit(&[(b"a".to_vec(), Some(b"1".to_vec()))]).unwrap();
    }
    let mname = std::fs::read_to_string(dir.join("CURRENT")).unwrap().trim().to_string();
    std::fs::remove_file(dir.join(&mname)).unwrap();
    let err = open_db(&dir).err().expect("missing manifest must fail");
    let msg = err.to_string();
    assert!(matches!(err, Error::Corruption(_)), "expected Corruption, got: {err:?}");
    assert!(msg.contains(dir.to_str().unwrap()) && msg.contains(&mname) && msg.contains("manifest"), "{msg}");
    assert!(msg.contains("0.6.6") && msg.contains("backup"), "{msg}");
    let _ = std::fs::remove_dir_all(&dir);

    // Missing active WAL named by the manifest's LogNumber.
    let wdir = scratch("wal");
    {
        let mut db = open_db(&wdir).unwrap();
        db.commit(&[(b"a".to_vec(), Some(b"1".to_vec()))]).unwrap();
    }
    let wal: String = std::fs::read_dir(&wdir)
        .unwrap()
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .find(|n| n.starts_with("wal-") && n.ends_with(".log"))
        .unwrap();
    std::fs::remove_file(wdir.join(&wal)).unwrap();
    let err = open_db(&wdir).err().expect("missing active WAL must fail");
    let msg = err.to_string();
    assert!(matches!(err, Error::Corruption(_)), "expected Corruption, got: {err:?}");
    assert!(msg.contains(wdir.to_str().unwrap()) && msg.contains(&wal) && msg.contains("WAL"), "{msg}");
    assert!(msg.contains("0.6.6") && msg.contains("backup"), "{msg}");
    let _ = std::fs::remove_dir_all(&wdir);
}
