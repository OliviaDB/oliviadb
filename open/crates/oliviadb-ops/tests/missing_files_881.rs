// SPDX-License-Identifier: Apache-2.0
//! OliviaDB/oliviadb#881 (part 1): `backup` and `oliviadb check` report every missing or
//! unreadable file named by the manifest with store, level, file, pre-0.6.6 power-loss note,
//! and restore-from-backup advice.

use oliviadb_core::clock::SystemClock;
use oliviadb_core::vfs::{OsVfs, Vfs};
use oliviadb_core::{Db, Options};
use oliviadb_memory::{Config, Memory};
use oliviadb_ops::backup;
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("olv-ops-missing881-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn make_store_with_tables(dir: &Path) -> Vec<String> {
    let vfs: Arc<dyn Vfs> = Arc::new(OsVfs);
    let mut opts = Options::tiny();
    opts.l0_compaction_trigger = 2;
    let mut db = Db::open(vfs, dir.to_str().unwrap(), opts, Arc::new(SystemClock)).unwrap();
    for batch in 0..3u32 {
        let ops: Vec<_> = (0..40u32).map(|i| (format!("k-{batch:02}-{i:04}").into_bytes(), Some(vec![b'y'; 256]))).collect();
        db.commit(&ops).unwrap();
        db.flush().unwrap();
        if batch == 1 {
            db.compact_all().unwrap();
        }
    }
    drop(db);
    let mut ssts: Vec<String> =
        std::fs::read_dir(dir).unwrap().filter_map(|e| e.ok()?.file_name().into_string().ok()).filter(|n| n.ends_with(".sst")).collect();
    ssts.sort();
    ssts
}

#[test]
fn backup_names_missing_store_level_file_and_advice() {
    let dir = scratch("backup");
    let store = dir.join("store");
    let ssts = make_store_with_tables(&store);
    assert!(ssts.len() >= 2);
    let first = ssts[0].clone();
    let last = ssts[ssts.len() - 1].clone();
    std::fs::remove_file(store.join(&first)).unwrap();
    std::fs::remove_file(store.join(&last)).unwrap();

    let out = dir.join("bak");
    let err = backup::backup(std::slice::from_ref(&store), &out).unwrap_err();
    assert!(err.contains(store.to_str().unwrap()), "must name store: {err}");
    assert!(err.contains(&first) && err.contains(&last), "must list all missing tables: {err}");
    let bottom = format!("level {}", Options::tiny().max_levels - 1);
    assert!(err.contains("level 0") && err.contains(&bottom), "must name levels (level 0 and {bottom}): {err}");
    assert!(err.contains("0.6.6") && err.contains("backup") && err.contains("restore"), "{err}");
    assert!(!err.contains("kept changing"), "must not misreport a missing file as concurrent churn: {err}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn check_server_lists_missing_files_across_all_trees() {
    let dir = scratch("check-server");
    std::fs::write(dir.join("master.key"), [3u8; 32]).unwrap();
    let cfg = Config::new(dir.join("memory"), [3u8; 32]);
    let mem = Memory::open(cfg).unwrap();
    // Flush a table into both durable and state trees.
    mem.with_tree(true, |d| {
        d.commit(&[(b"d1".to_vec(), Some(vec![b'a'; 256]))]).unwrap();
        d.flush().unwrap();
    });
    mem.state.with_tree(|d| {
        d.commit(&[(b"s1".to_vec(), Some(vec![b'b'; 256]))]).unwrap();
        d.flush().unwrap();
    });
    drop(mem);

    let dur_dir = dir.join("memory/durable");
    let st_dir = dir.join("memory/state");
    let dur_sst = std::fs::read_dir(&dur_dir).unwrap().filter_map(|e| e.ok()?.file_name().into_string().ok()).find(|n| n.ends_with(".sst")).unwrap();
    let st_sst = std::fs::read_dir(&st_dir).unwrap().filter_map(|e| e.ok()?.file_name().into_string().ok()).find(|n| n.ends_with(".sst")).unwrap();
    std::fs::remove_file(dur_dir.join(&dur_sst)).unwrap();
    std::fs::remove_file(st_dir.join(&st_sst)).unwrap();

    let rep = backup::check_server(&dir, false).expect("check_server must return report listing all problems, not abort on first tree");
    assert_eq!(rep.exit_code(), 2);
    let joined = rep.problems.join("\n");
    assert!(joined.contains("memory/durable") && joined.contains(&dur_sst) && joined.contains("level 0"), "{joined}");
    assert!(joined.contains("memory/state") && joined.contains(&st_sst) && joined.contains("level 0"), "{joined}");
    assert!(joined.contains("0.6.6") && joined.contains("restore"), "{joined}");
    let _ = std::fs::remove_dir_all(&dir);
}
