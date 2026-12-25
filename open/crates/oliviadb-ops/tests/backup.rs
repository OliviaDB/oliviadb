// SPDX-License-Identifier: Apache-2.0
//! Online backup and restore. Expected contents come from a model of the acknowledged
//! commits (what the writer was told was committed, at which version), never from the
//! backup's own output.

use oliviadb_core::clock::SystemClock;
use oliviadb_core::vfs::{OsVfs, Vfs};
use oliviadb_core::{Db, Options};
use oliviadb_ops::backup;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "oliviadb-ops-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn open(dir: &Path, opts: Options) -> Db {
    let v: Arc<dyn Vfs> = Arc::new(OsVfs);
    Db::open(v, dir.to_str().unwrap(), opts, Arc::new(SystemClock)).unwrap()
}

/// Every acknowledged commit: version -> its batch.
type Log = Arc<Mutex<BTreeMap<u64, Vec<(Vec<u8>, Option<Vec<u8>>)>>>>;

fn wait_logged(log: &Log, v: u64) {
    let t0 = std::time::Instant::now();
    while log.lock().unwrap().keys().next_back().copied().unwrap_or(0) < v {
        assert!(t0.elapsed().as_secs() < 30, "the writer never acknowledged version {v}");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

fn state_at(log: &Log, at: u64) -> BTreeMap<Vec<u8>, Vec<u8>> {
    let mut m = BTreeMap::new();
    for (_, b) in log.lock().unwrap().range(..=at) {
        for (k, v) in b {
            match v {
                Some(v) => m.insert(k.clone(), v.clone()),
                None => m.remove(k),
            };
        }
    }
    m
}

/// Equal maps, or a short description of the first difference.
fn same(a: &BTreeMap<Vec<u8>, Vec<u8>>, b: &BTreeMap<Vec<u8>, Vec<u8>>, what: &str) {
    if a == b {
        return;
    }
    let s = |k: &Vec<u8>| String::from_utf8_lossy(k).to_string();
    let only_a: Vec<String> = a.keys().filter(|k| !b.contains_key(*k)).take(3).map(s).collect();
    let only_b: Vec<String> = b.keys().filter(|k| !a.contains_key(*k)).take(3).map(s).collect();
    let differ: Vec<String> = a
        .iter()
        .filter(|(k, v)| b.get(*k).is_some_and(|w| w != *v))
        .take(3)
        .map(|(k, v)| format!("{}={} vs {}", s(k), String::from_utf8_lossy(&v[..8.min(v.len())]), String::from_utf8_lossy(&b[k][..8.min(b[k].len())])))
        .collect();
    panic!("{what}: {} vs {} keys; only left {only_a:?}, only right {only_b:?}, differ {differ:?}", a.len(), b.len());
}

fn contents(db: &Db, at: u64) -> BTreeMap<Vec<u8>, Vec<u8>> {
    let mut it = db.iter(at);
    it.seek(b"").unwrap();
    let mut m = BTreeMap::new();
    while it.valid() {
        m.insert(it.key().to_vec(), it.value().to_vec());
        it.next().unwrap();
    }
    m
}

/// A writer that commits batches (puts and deletes) as fast as it can into the trees,
/// flushing and compacting as it goes (small memtables), and logs what was acknowledged.
fn writer(dirs: Vec<PathBuf>, stop: Arc<AtomicBool>) -> (std::thread::JoinHandle<()>, Vec<Log>) {
    let logs: Vec<Log> = dirs.iter().map(|_| Log::default()).collect();
    let l2 = logs.clone();
    let h = std::thread::spawn(move || {
        let opts = Options { memtable_bytes: 8 << 10, table_target_bytes: 8 << 10, level1_bytes: 32 << 10, sync: false, ..Options::default() };
        let mut dbs: Vec<Db> = dirs.iter().map(|d| open(d, opts.clone())).collect();
        let mut n = 0u64;
        while !stop.load(Ordering::Relaxed) {
            for (i, db) in dbs.iter_mut().enumerate() {
                let ops: Vec<_> = (0..8)
                    .map(|j| {
                        let k = format!("k{:05}", (n * 7 + j * 13) % 3000).into_bytes();
                        if (n + j).is_multiple_of(5) { (k, None) } else { (k, Some(format!("v{n}-{j}-{}", "x".repeat(40)).into_bytes())) }
                    })
                    .collect();
                let ts = db.commit(&ops).unwrap_or_else(|e| panic!("writer commit {n}: {e} (background {:?})", db.background_error()));
                l2[i].lock().unwrap().insert(ts, ops);
            }
            n += 1;
        }
    });
    // The writer thread creates the stores: return once each has acknowledged commits, so
    // a backup never starts before a store exists (a fixed sleep did not hold under load).
    let t0 = std::time::Instant::now();
    while logs.iter().any(|l| l.lock().unwrap().len() < 50) {
        assert!(!h.is_finished(), "the writer stopped before its first commits");
        assert!(t0.elapsed().as_secs() < 120, "the writer made no progress");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    (h, logs)
}

#[test]
fn backup_under_load_holds_exactly_the_acknowledged_commits_up_to_its_version() {
    let root = tmp("load");
    let src = root.join("store");
    let stop = Arc::new(AtomicBool::new(false));
    let (h, logs) = writer(vec![src.clone()], stop.clone());
    let mut checked = 0;
    for i in 0..5 {
        let out = root.join(format!("b{i}"));
        let acked_before = logs[0].lock().unwrap().keys().next_back().copied().unwrap_or(0);
        let info = backup::backup(std::slice::from_ref(&src), &out).unwrap();
        assert!(info.problems.is_empty(), "{:?}", info.problems);
        // Every commit acknowledged before the backup started is in it.
        assert!(acked_before <= info.version);
        // A commit in flight during the copy may be in it (it is acknowledged once the
        // writer returns): wait until the model has every commit up to the version.
        wait_logged(&logs[0], info.version);
        let copy = open(&out.join("0"), Options::default());
        assert_eq!(copy.last_ts(), info.version);
        // Every commit acknowledged at or below the backup's version, and nothing else.
        same(&contents(&copy, u64::MAX), &state_at(&logs[0], info.version), &format!("backup {i}"));
        // Restore at the backup's version and at an older one (versions kept: no GC).
        let dst = root.join(format!("r{i}"));
        backup::restore(&out, std::slice::from_ref(&dst), None).unwrap();
        same(&contents(&open(&dst, Options::default()), u64::MAX), &state_at(&logs[0], info.version), "restore");
        let older = *logs[0].lock().unwrap().range(..info.version).nth_back(50).map(|(v, _)| v).unwrap_or(&info.version);
        let dst2 = root.join(format!("p{i}"));
        let r = backup::restore(&out, std::slice::from_ref(&dst2), Some(older)).unwrap();
        assert!(older == info.version || r.stores[0].1 > 0, "versions above the cut were dropped: older {older}, version {}, {:?}", info.version, r.stores);
        let pitr = open(&dst2, Options::default());
        same(&contents(&pitr, u64::MAX), &state_at(&logs[0], older), &format!("restore at {older}"));
        assert!(pitr.check().problems.is_empty());
        // Older than anything in the backup: the restore says that nothing is left (#1115).
        let none = backup::restore(&out, &[root.join(format!("n{i}"))], Some(1)).unwrap();
        assert!(none.warnings.iter().any(|w| w.contains("the restored store is empty")), "{:?}", none.warnings);
        checked += 1;
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    stop.store(true, Ordering::Relaxed);
    h.join().unwrap();
    assert_eq!(checked, 5);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn several_stores_are_cut_at_the_backup_start() {
    let root = tmp("multi");
    let dirs = vec![root.join("a"), root.join("b")];
    let stop = Arc::new(AtomicBool::new(false));
    let (h, logs) = writer(dirs.clone(), stop.clone());
    let out = root.join("bk");
    let info = backup::backup(&dirs, &out).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(50));
    for l in &logs {
        wait_logged(l, info.version);
    }
    stop.store(true, Ordering::Relaxed);
    h.join().unwrap();
    let dst = vec![root.join("ra"), root.join("rb")];
    backup::restore(&out, &dst, None).unwrap();
    for i in 0..2 {
        let db = open(&dst[i], Options::default());
        same(&contents(&db, u64::MAX), &state_at(&logs[i], info.version), &format!("store {i}"));
        assert!(db.last_ts() <= info.version);
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_damaged_copy_is_refused() {
    let root = tmp("damaged");
    let src = root.join("s");
    {
        let mut db = open(&src, Options { memtable_bytes: 4 << 10, ..Options::default() });
        for n in 0..200u32 {
            db.commit(&[(format!("k{n:04}").into_bytes(), Some(vec![b'v'; 64]))]).unwrap();
        }
        db.flush().unwrap();
    }
    // Flip a byte of a table in the source: the backup's check of its copy finds it.
    let t = std::fs::read_dir(&src).unwrap().map(|e| e.unwrap().path()).find(|p| p.file_name().unwrap().to_string_lossy().starts_with("t-")).unwrap();
    let mut b = std::fs::read(&t).unwrap();
    b[20] ^= 0x10;
    std::fs::write(&t, b).unwrap();
    let out = root.join("bk");
    let info = backup::backup(std::slice::from_ref(&src), &out).unwrap();
    assert_eq!(info.problems.len(), 1, "{:?}", info.problems);
    assert!(info.problems[0].contains("block 0") && info.problems[0].contains("checksum"), "{:?}", info.problems);
    let e = backup::restore(&out, &[root.join("r")], None).unwrap_err();
    assert!(e.contains("problems"), "{e}");
    let _ = std::fs::remove_dir_all(&root);
}

/// A hostile backup: BACKUP.json naming a directory outside the backup, a store directory
/// that is a symbolic link out of it, and a store holding a symbolic link to a file outside.
/// Each is refused before anything is written, and nothing outside the backup is copied.
#[test]
fn a_backup_that_points_outside_itself_is_refused() {
    let root = tmp("hostile");
    let src = root.join("s");
    {
        let mut db = open(&src, Options::default());
        db.commit(&[(b"k".to_vec(), Some(b"v".to_vec()))]).unwrap();
        db.flush().unwrap();
    }
    let out = root.join("bk");
    backup::backup(std::slice::from_ref(&src), &out).unwrap();
    let secret = root.join("secret");
    std::fs::create_dir_all(&secret).unwrap();
    std::fs::write(secret.join("private.key"), b"not for the restore").unwrap();
    let manifest = std::fs::read_to_string(out.join("BACKUP.json")).unwrap();
    let store = backup::read_manifest(&out).unwrap().stores[0].0.clone();
    let rewrite =
        |dir: &str| std::fs::write(out.join("BACKUP.json"), manifest.replace(&format!("\"dir\":\"{store}\""), &format!("\"dir\":\"{dir}\""))).unwrap();
    // Path traversal and absolute paths in BACKUP.json.
    for bad in ["../secret", "/etc", "a/b", ".", ".."] {
        rewrite(bad);
        let e = backup::restore(&out, &[root.join("r")], None).unwrap_err();
        assert!(e.contains("not a name inside the backup"), "{bad}: {e}");
        assert!(!root.join("r").exists(), "{bad}");
    }
    // Symbolic links (creating one needs a privilege on Windows): Unix only.
    #[cfg(unix)]
    {
        // The store directory is a symbolic link out of the backup.
        rewrite("evil");
        std::os::unix::fs::symlink(&secret, out.join("evil")).unwrap();
        let e = backup::restore(&out, &[root.join("r")], None).unwrap_err();
        assert!(e.contains("not a directory"), "{e}");
        assert!(!root.join("r").exists());
        // A symbolic link inside the store.
        rewrite(&store);
        std::os::unix::fs::symlink(secret.join("private.key"), out.join(&store).join("MANIFEST-evil")).unwrap();
        let e = backup::restore(&out, &[root.join("r")], None).unwrap_err();
        assert!(e.contains("not a regular file"), "{e}");
        assert!(!root.join("r").exists());
    }
    // Without it the backup restores.
    rewrite(&store);
    #[cfg(unix)]
    std::fs::remove_file(out.join(&store).join("MANIFEST-evil")).unwrap();
    backup::restore(&out, &[root.join("r")], None).unwrap();
    let _ = std::fs::remove_dir_all(&root);
}

fn table_of(dir: &Path) -> PathBuf {
    std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).find(|p| p.file_name().unwrap().to_string_lossy().starts_with("t-")).unwrap()
}

fn store_with_tables(src: &Path) {
    let mut db = open(src, Options { memtable_bytes: 4 << 10, ..Options::default() });
    for n in 0..200u32 {
        db.commit(&[(format!("k{n:04}").into_bytes(), Some(vec![b'v'; 64]))]).unwrap();
    }
    db.flush().unwrap();
}

/// OliviaDB/oliviadb#156: a backup on the same file system is a copy; a damaged live table
/// does not reach it. `--link` (`backup_with(.., true)`) is the opt-in for hard links.
#[cfg(unix)]
#[test]
fn a_backup_shares_no_file_with_the_live_store_unless_linked() {
    use std::os::unix::fs::MetadataExt;
    let root = tmp("nolink");
    let src = root.join("s");
    store_with_tables(&src);
    let live = table_of(&src);
    let out = root.join("copy");
    backup::backup(std::slice::from_ref(&src), &out).unwrap();
    let copy = out.join("0").join(live.file_name().unwrap());
    assert_eq!(std::fs::metadata(&copy).unwrap().nlink(), 1, "the backup's table is a file of its own");
    assert_ne!(std::fs::metadata(&copy).unwrap().ino(), std::fs::metadata(&live).unwrap().ino());
    // Damage the live table in place: the backup still restores clean.
    let mut b = std::fs::read(&live).unwrap();
    b[20] ^= 0x10;
    std::fs::write(&live, b).unwrap();
    let r = root.join("r");
    backup::restore(&out, std::slice::from_ref(&r), None).unwrap();
    assert!(open(&r, Options::default()).check().problems.is_empty());
    // Linked on request.
    let src2 = root.join("s2");
    store_with_tables(&src2);
    let out2 = root.join("linked");
    backup::backup_with(std::slice::from_ref(&src2), &out2, true).unwrap();
    let t = table_of(&src2);
    assert_eq!(std::fs::metadata(out2.join("0").join(t.file_name().unwrap())).unwrap().nlink(), 2);
    let _ = std::fs::remove_dir_all(&root);
}

/// OliviaDB/oliviadb#156: restore reads what it restores; a backup damaged after it was taken
/// is refused and leaves nothing behind. An incomplete backup says so.
#[test]
fn restore_verifies_checksums_and_names_an_incomplete_backup() {
    let root = tmp("restore-verify");
    let src = root.join("s");
    store_with_tables(&src);
    let out = root.join("bk");
    let info = backup::backup(std::slice::from_ref(&src), &out).unwrap();
    assert!(info.problems.is_empty());
    let t = table_of(&out.join("0"));
    let mut b = std::fs::read(&t).unwrap();
    b[20] ^= 0x10;
    std::fs::write(&t, b).unwrap();
    let r = root.join("r");
    let e = backup::restore(&out, std::slice::from_ref(&r), None).unwrap_err();
    assert!(e.contains("damaged") && e.contains("checksum"), "{e}");
    assert!(!r.exists(), "a failed restore leaves no directory");
    // No BACKUP.json: the message names it, not the os error of a path.
    let half = root.join("half");
    std::fs::create_dir_all(half.join("0")).unwrap();
    let e = backup::restore(&half, &[root.join("x")], None).unwrap_err();
    assert!(e.contains("incomplete backup") && e.contains("BACKUP.json"), "{e}");
    assert!(!e.contains("os error"), "{e}");
    let _ = std::fs::remove_dir_all(&root);
}
