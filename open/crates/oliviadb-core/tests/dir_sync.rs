// SPDX-License-Identifier: Apache-2.0
//! A file's name is durable only after its directory is synced: "Calling fsync() does not
//! necessarily ensure that the entry in the directory containing the file has also reached
//! disk. For that an explicit fsync() on a file descriptor for the directory is also needed."
//! (fsync(2), <https://man7.org/linux/man-pages/man2/fsync.2.html>). [`SimVfs`] undoes at a
//! crash what no directory sync covered, or, with `keep_some_directory_changes`, any part of
//! it. Each test cuts the power at every changing operation of one path (so also between a
//! file's sync and its directory's), with unordered directory writes, until the call
//! completes. The expected contents are the writes the test made.

use oliviadb_core::clock::ManualClock;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_core::{Db, Options};
use std::sync::Arc;

fn try_open(vfs: &Arc<SimVfs>, dir: &str, o: Options) -> oliviadb_core::Result<Db> {
    Db::open(vfs.clone(), dir, o, Arc::new(ManualClock::new(1000)))
}

fn open(vfs: &Arc<SimVfs>, dir: &str, o: Options) -> Db {
    try_open(vfs, dir, o).unwrap_or_else(|e| panic!("the store {dir} does not open after the crash: {e}"))
}

/// A simulator whose store directory is on the disk already, so that each path shows its
/// own syncs (a new store's directory has its own test).
fn sim(seed: u64) -> Arc<SimVfs> {
    let vfs = SimVfs::new(seed);
    vfs.mkdir_all("db").unwrap();
    vfs.sync_dir("").unwrap();
    vfs
}

fn options() -> Options {
    Options { background: false, l0_compaction_trigger: 1000, l0_stop_trigger: 2000, ..Options::tiny() }
}

fn background() -> Options {
    Options { background: true, ..Options::tiny() }
}

fn key(i: u32) -> Vec<u8> {
    format!("k{i:05}").into_bytes()
}

fn fill(db: &mut Db, from: u32, to: u32) {
    for i in from..to {
        db.commit(&[(key(i), Some(vec![b'v'; 200]))]).unwrap();
    }
}

fn count(db: &Db, n: u32) -> u32 {
    (0..n).filter(|&i| db.get(&key(i), u64::MAX).unwrap().is_some()).count() as u32
}

/// `setup` makes a store holding keys 0..n; `op` runs under a power cut after `cut` changing
/// operations; after the crash the store opens with all n keys. The cut moves until `op`
/// completes, for several choices of which unsynced directory changes reach the disk.
fn sweep(n: u32, o: fn() -> Options, setup: impl Fn(&mut Db), op: impl Fn(&mut Db) -> bool) {
    for seed in 0..24u64 {
        for cut in 0.. {
            assert!(cut < 5_000, "the call never completes");
            let vfs = sim(seed * 10_000 + cut);
            // Seed 0: nothing unsynced reaches the disk.
            if seed > 0 {
                vfs.keep_some_directory_changes();
            }
            let mut db = open(&vfs, "db", o());
            setup(&mut db);
            vfs.power_off_after(Some(cut));
            let done = op(&mut db);
            drop(db);
            vfs.crash();
            let db = open(&vfs, "db", o());
            assert_eq!(count(&db, n), n, "seed {seed}, cut {cut}, completed {done}");
            if done {
                break;
            }
        }
    }
}

#[test]
fn a_flush_in_line_and_its_log_switch() {
    sweep(10, options, |db| fill(db, 0, 10), |db| db.flush().is_ok() && !db.is_poisoned());
}

/// A flush the background thread did: the log it replaced is removed, so its table must be
/// there by name.
#[test]
fn a_background_flush() {
    let o = || Options { l0_compaction_trigger: 1000, l0_stop_trigger: 2000, ..background() };
    for seed in 0..50u64 {
        let vfs = sim(seed);
        if seed > 0 {
            vfs.keep_some_directory_changes();
        }
        let mut db = open(&vfs, "db", o());
        fill(&mut db, 0, 400);
        db.wait_background().unwrap();
        assert!(db.stats.flushes > 0, "{:?}", db.stats);
        drop(db);
        vfs.crash();
        assert_eq!(count(&open(&vfs, "db", o()), 400), 400, "seed {seed}");
    }
}

#[test]
fn a_compaction_in_line() {
    sweep(
        60,
        options,
        |db| {
            for part in 0..3 {
                fill(db, part * 20, part * 20 + 20);
                db.flush().unwrap();
            }
        },
        |db| db.compact_all().is_ok() && !db.is_poisoned(),
    );
}

#[test]
fn a_compaction_in_the_background() {
    for seed in 0..50u64 {
        let vfs = sim(seed);
        if seed > 0 {
            vfs.keep_some_directory_changes();
        }
        let mut db = open(&vfs, "db", background());
        fill(&mut db, 0, 800);
        db.wait_background().unwrap();
        assert!(db.stats.compactions > 0, "{:?}", db.stats);
        drop(db);
        vfs.crash();
        assert_eq!(count(&open(&vfs, "db", background()), 800), 800, "seed {seed}");
    }
}

/// The power goes at any operation while the background threads flush and compact: every
/// commit that returned is there.
#[test]
fn a_power_cut_during_background_work() {
    for seed in 0..24u64 {
        for cut in (0..600).step_by(3) {
            let vfs = sim(seed * 10_000 + cut);
            if seed > 0 {
                vfs.keep_some_directory_changes();
            }
            let mut db = open(&vfs, "db", background());
            vfs.power_off_after(Some(cut));
            let mut acked = 0;
            while acked < 400 && db.commit(&[(key(acked), Some(vec![b'v'; 200]))]).is_ok() {
                acked += 1;
            }
            let _ = db.wait_background();
            drop(db);
            vfs.crash();
            let db = open(&vfs, "db", background());
            assert_eq!(count(&db, acked), acked, "seed {seed}, cut {cut}");
        }
    }
}

#[test]
fn a_manifest_rotation() {
    let o = || Options { manifest_rotate_bytes: 1, manifest_replay_bytes: 0, ..options() };
    sweep(3, o, |db| fill(db, 0, 3), |db| db.flush().is_ok() && !db.is_poisoned());
}

/// The edit that installs a bulk load: the whole load or nothing, and the whole load if the
/// call returned. With `retain`, under WAL retention, where the load logs itself in a log of
/// its own and starts the next one.
fn bulk(retain: bool) {
    for seed in 0..24u64 {
        for cut in 0.. {
            let vfs = sim(seed * 10_000 + cut);
            if seed > 0 {
                vfs.keep_some_directory_changes();
            }
            let mut db = open(&vfs, "db", options());
            if retain {
                db.checkpoint("cp", Some("id:0\n")).unwrap();
            }
            let mut load = db.bulk_load().unwrap();
            for i in 0..200 {
                load.add(&key(i), 100_000, Some(&[b'v'; 200])).unwrap();
            }
            vfs.power_off_after(Some(cut));
            let done = db.finish_bulk_load(load, 100_000, 0).is_ok();
            drop(db);
            vfs.crash();
            let present = count(&open(&vfs, "db", options()), 200);
            assert!(present == 200 || (present == 0 && !done), "seed {seed}, cut {cut}: {present} of 200 keys, returned {done}");
            if done {
                break;
            }
        }
    }
}

#[test]
fn a_bulk_load() {
    bulk(false);
}

#[test]
fn a_bulk_load_under_wal_retention() {
    bulk(true);
}

/// A new store, in a directory and parents that are new too: after a power loss during its
/// creation it opens (empty, or is created again); once a commit returned, the commit is there.
#[test]
fn a_new_store_and_its_parent_directories() {
    for seed in 0..24u64 {
        for cut in 0.. {
            let vfs = SimVfs::new(seed * 10_000 + cut);
            if seed > 0 {
                vfs.keep_some_directory_changes();
            }
            vfs.power_off_after(Some(cut));
            let mut acked = false;
            if let Ok(mut db) = try_open(&vfs, "srv/memory/db", options()) {
                acked = db.commit(&[(key(0), Some(b"v".to_vec()))]).is_ok();
            }
            vfs.crash();
            let db = open(&vfs, "srv/memory/db", options());
            assert!(!acked || count(&db, 1) == 1, "seed {seed}, cut {cut}: an acknowledged commit is gone");
            if acked {
                break;
            }
        }
    }
}

/// A checkpoint that returned is complete on the disk, its directory included; and the source
/// is whole wherever the power went.
#[test]
fn a_checkpoint() {
    for seed in 0..24u64 {
        for cut in 0.. {
            let vfs = sim(seed * 10_000 + cut);
            if seed > 0 {
                vfs.keep_some_directory_changes();
            }
            let mut db = open(&vfs, "db", options());
            fill(&mut db, 0, 10);
            db.flush().unwrap();
            fill(&mut db, 10, 20);
            vfs.power_off_after(Some(cut));
            let done = db.checkpoint("backups/cp", Some("id:0\n")).is_ok();
            drop(db);
            vfs.crash();
            assert_eq!(count(&open(&vfs, "db", options()), 20), 20, "seed {seed}, cut {cut}: the source");
            if done {
                assert!(vfs.exists("backups/cp/CURRENT"), "seed {seed}, cut {cut}: the finished checkpoint is gone");
                assert_eq!(count(&open(&vfs, "backups/cp", options()), 20), 20, "seed {seed}, cut {cut}: the checkpoint");
                break;
            }
        }
    }
}

/// A store left by a version without these syncs, or by a process stopped before one: what a
/// later open removes must not outlive what replaced it.
#[test]
fn an_open_syncs_the_names_before_it_removes_anything() {
    let vfs = sim(7);
    let mut db = open(&vfs, "db", options());
    fill(&mut db, 0, 30);
    db.flush().unwrap();
    // A table whose name is not yet on the disk, as a background flush left it: the same
    // bytes under the same name, created again and only file-synced.
    drop(db);
    let table = vfs.list("db").unwrap().into_iter().find(|n| n.ends_with(".sst")).unwrap();
    let path = format!("db/{table}");
    let old = vfs.open(&path).unwrap();
    let mut bytes = vec![0; old.len().unwrap() as usize];
    old.read_at(0, &mut bytes).unwrap();
    vfs.remove(&path).unwrap();
    vfs.sync_dir("db").unwrap();
    let mut new = vfs.create(&path).unwrap();
    new.append(&bytes).unwrap();
    new.sync().unwrap();
    drop(open(&vfs, "db", options()));
    vfs.crash();
    assert_eq!(count(&open(&vfs, "db", options()), 30), 30);
}

/// A process that is killed leaves its writes with the operating system, unsynced. The next
/// open reads them, serves them and removes what they replace, so it must make them durable
/// first: otherwise a later power loss takes back what a client has already read.
#[test]
fn what_an_open_recovered_survives_a_power_loss() {
    let vfs = sim(11);
    let unsynced = || Options { sync: false, ..options() };
    let mut db = open(&vfs, "db", unsynced());
    fill(&mut db, 0, 10);
    drop(db); // killed: nothing is synced, and no crash of the machine
    let db = open(&vfs, "db", options());
    assert_eq!(count(&db, 10), 10);
    drop(db);
    vfs.crash();
    assert_eq!(count(&open(&vfs, "db", options()), 10), 10);
}

/// The same for a kill at any operation of a flush: a manifest edit that was appended and not
/// synced is read at the next open, which then removes the log it replaced.
#[test]
fn a_kill_in_a_flush_and_a_later_power_loss() {
    for seed in 0..12u64 {
        for cut in 0.. {
            let vfs = sim(seed * 10_000 + cut);
            if seed > 0 {
                vfs.keep_some_directory_changes();
            }
            let mut db = open(&vfs, "db", options());
            fill(&mut db, 0, 10);
            vfs.power_off_after(Some(cut));
            let done = db.flush().is_ok() && !db.is_poisoned();
            drop(db);
            // The process is gone, the machine is not: what was written stays, unsynced.
            vfs.power_off_after(None);
            let db = open(&vfs, "db", options());
            assert_eq!(count(&db, 10), 10, "seed {seed}, cut {cut}: after the kill");
            drop(db);
            vfs.crash();
            assert_eq!(count(&open(&vfs, "db", options()), 10), 10, "seed {seed}, cut {cut}: after the power loss");
            if done {
                break;
            }
        }
    }
}
