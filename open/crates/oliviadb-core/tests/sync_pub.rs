// SPDX-License-Identifier: Apache-2.0
//! The version and the sync handle a group-commit waiter needs are taken from the tree's
//! `SyncPub`, not under its lock (`oliviadb_core::syncpub`). The contract: a sync through a
//! published handle covers every commit up to the published version, across log switches and
//! flushes; waiting does not need the tree's lock; and every write whose wait returned is in
//! the store after a power loss. The expected values are the commits themselves.

use oliviadb_core::clock::ManualClock;
use oliviadb_core::gcommit::Group;
use oliviadb_core::sim::{Faults, SimVfs};
use oliviadb_core::syncpub::{SyncPub, sync_through};
use oliviadb_core::{Db, Options};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

fn open(vfs: &Arc<SimVfs>) -> Db {
    open_with(vfs, false)
}

fn open_with(vfs: &Arc<SimVfs>, background: bool) -> Db {
    Db::open(vfs.clone(), "db", Options { sync: false, background, ..Options::tiny() }, Arc::new(ManualClock::new(1000))).unwrap()
}

fn put(k: &str) -> (Vec<u8>, Option<Vec<u8>>) {
    (k.as_bytes().to_vec(), Some(vec![b'v'; 200]))
}

fn present(db: &Db, k: &str) -> bool {
    db.get(k.as_bytes(), u64::MAX).unwrap().is_some()
}

// Group commit: a successful barrier covers the prefix captured before it
// began (POSIX.1-2024 fsync, DESCRIPTION). Counts are per physical WAL.
#[test]
fn ha_and_local_handles_share_success_not_timestamps() {
    for local_first in [true, false] {
        let vfs = SimVfs::with_faults(7, Faults::NONE);
        let mut db = open(&vfs);
        let ts = db.commit_unsynced(&[put("a")]).unwrap();
        let (local, a) = db.sync_pub().syncer().unwrap();
        let (ha, b) = db.log_syncer().unwrap();
        assert_eq!((a, b), (ts, ts));
        let before = vfs.stats().syncs;
        let (first, second) = if local_first { (local, ha) } else { (ha, local) };
        first().unwrap();
        second().unwrap();
        assert_eq!(vfs.stats().syncs - before, 1);
        // A grouped replication append can extend this exact timestamp.
        db.apply_replicated_group(ts, &[put("b")]).unwrap();
        let (after, covered) = db.sync_pub().syncer().unwrap();
        assert_eq!(covered, ts);
        after().unwrap();
        assert_eq!(vfs.stats().syncs - before, 2);
        drop(db);
        vfs.crash();
        let db = open(&vfs);
        assert!(present(&db, "a") && present(&db, "b"));
    }
}

#[test]
fn a_reopen_retires_detached_barriers() {
    let vfs = SimVfs::with_faults(9, Faults::NONE);
    let mut db = open(&vfs);
    db.commit_unsynced(&[put("a")]).unwrap();
    let (old, _) = db.log_syncer().unwrap();
    db.reopen().unwrap();
    assert!(old().is_err());
    let before = vfs.stats().syncs;
    db.sync_pub().syncer().unwrap().0().unwrap();
    assert!(vfs.stats().syncs > before);
}

#[test]
fn failed_detached_sync_does_not_publish_a_prefix() {
    let vfs = SimVfs::with_faults(19, Faults::NONE);
    let mut db = open(&vfs);
    db.commit_unsynced(&[put("a")]).unwrap();
    let (local, _) = db.sync_pub().syncer().unwrap();
    let (ha, _) = db.log_syncer().unwrap();
    vfs.power_off_after(Some(0));
    assert!(local().is_err());
    assert!(ha().is_err());
}

#[test]
fn the_version_and_the_handle_are_taken_while_the_tree_is_locked() {
    let vfs = SimVfs::with_faults(1, Faults::NONE);
    let mut db = open(&vfs);
    let p = db.sync_pub();
    let v = db.commit_unsynced(&[put("a")]).unwrap();
    let tree = Mutex::new(db);
    let held = tree.lock().unwrap(); // a writer holds the tree (and others queue behind it)
    let (tx, rx) = mpsc::channel();
    let p2 = p.clone();
    std::thread::spawn(move || {
        let upto = p2.appended();
        let (sync, covers) = p2.syncer().expect("a handle");
        sync().unwrap();
        tx.send((upto, covers)).unwrap();
    });
    let (upto, covers) = rx.recv_timeout(Duration::from_secs(10)).expect("taken without the tree's lock");
    assert!(upto >= v && covers >= v);
    drop(held);
}

#[test]
fn a_sync_through_the_published_handle_covers_commits_across_log_switches() {
    covers_across_switches(false);
}

/// Background mode switches the log when a memtable is full and flushes it later.
#[test]
fn a_sync_through_the_published_handle_covers_commits_across_background_log_switches() {
    covers_across_switches(true);
}

fn covers_across_switches(background: bool) {
    for seed in 0..20u64 {
        let vfs = SimVfs::with_faults(seed, Faults { torn_tail: true, ..Faults::NONE });
        let mut db = open_with(&vfs, background);
        let p = db.sync_pub();
        // Enough data to switch the log and flush several times (tiny memtable).
        let mut last = 0;
        for i in 0..400 {
            last = db.commit_unsynced(&[put(&format!("k{i:04}"))]).unwrap();
        }
        assert!(p.appended() >= last);
        let covered = sync_through(&p, || panic!("a handle is published")).unwrap();
        assert!(covered >= last, "seed {seed}: the handle covers {covered}, the last commit is {last}");
        drop(db);
        vfs.crash();
        let db = open_with(&vfs, background);
        for i in 0..400 {
            assert!(present(&db, &format!("k{i:04}")), "seed {seed}: k{i:04} was covered by the sync");
        }
    }
}

/// Writers commit under the tree's lock and wait through the published handle only; the power
/// goes off at a random moment. Every write whose wait returned Ok is in the reopened store.
#[test]
fn every_acknowledged_write_survives_a_power_loss_with_published_handles() {
    for seed in 0..12u64 {
        let vfs = SimVfs::with_faults(seed, Faults { torn_tail: true, ..Faults::NONE });
        let db = open(&vfs);
        let p: Arc<SyncPub> = db.sync_pub();
        let db = Arc::new(Mutex::new(db));
        let group = Arc::new(Group::default());
        let acked: Arc<Mutex<Vec<String>>> = Arc::default();
        let stop = Arc::new(AtomicBool::new(false));
        let hs: Vec<_> = (0..8)
            .map(|t| {
                let (db, p, group, acked, stop) = (db.clone(), p.clone(), group.clone(), acked.clone(), stop.clone());
                std::thread::spawn(move || {
                    let mut n = 0;
                    while !stop.load(Ordering::SeqCst) {
                        let key = format!("t{t}-{n:05}");
                        n += 1;
                        if db.lock().unwrap().commit_unsynced(&[put(&key)]).is_err() {
                            return;
                        }
                        // The version a waiter takes after its commit, without the tree's lock.
                        let r = group.wait(p.appended(), || sync_through(&p, || db.lock().unwrap().sync_log()));
                        if r.is_ok() {
                            acked.lock().unwrap().push(key);
                        }
                    }
                })
            })
            .collect();
        while acked.lock().unwrap().len() < 20 + (seed as usize * 7) {
            std::thread::yield_now();
        }
        vfs.power_off_after(Some(0));
        stop.store(true, Ordering::SeqCst);
        for h in hs {
            h.join().unwrap();
        }
        drop(db);
        vfs.crash();
        let db = open(&vfs);
        let acked = acked.lock().unwrap();
        assert!(acked.len() >= 20);
        for k in acked.iter() {
            assert!(present(&db, k), "seed {seed}: {k} was acknowledged and is lost");
        }
    }
}

#[test]
fn the_published_object_follows_the_tree_across_a_reopen_and_refuses_a_failed_tree() {
    let vfs = SimVfs::with_faults(3, Faults::NONE);
    let mut db = open(&vfs);
    let p = db.sync_pub();
    db.commit_unsynced(&[put("a")]).unwrap();
    sync_through(&p, || panic!("handle")).unwrap();
    db.reopen().unwrap();
    assert!(Arc::ptr_eq(&p, &db.sync_pub()));
    let v = db.commit_unsynced(&[put("b")]).unwrap();
    let covered = sync_through(&p, || panic!("handle after reopen")).unwrap();
    assert!(covered >= v);
    // A tree whose own write failed hands out no handle: the waiter syncs through the tree
    // and gets its error.
    vfs.power_off_after(Some(0));
    assert!(db.commit_unsynced(&[put("c")]).is_err());
    assert!(p.syncer().is_none());
}
