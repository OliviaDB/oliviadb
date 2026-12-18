// SPDX-License-Identifier: Apache-2.0
//! `Db::checkpoint`: the baseline of point-in-time recovery taken from a tree that stays open
//! (issue 293). Expected contents are the batches the test committed; the crash sweep cuts the
//! power at every changing operation of the checkpoint.

use oliviadb_core::clock::ManualClock;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_core::{Db, Options};
use std::sync::Arc;

fn open(vfs: &Arc<SimVfs>, dir: &str) -> Db {
    let opts = Options { memtable_bytes: 2048, ..Options::default() };
    Db::open(vfs.clone(), dir, opts, Arc::new(ManualClock::new(12))).unwrap()
}
fn put(k: &str, v: &[u8]) -> (Vec<u8>, Option<Vec<u8>>) {
    (k.as_bytes().to_vec(), Some(v.to_vec()))
}
fn all(db: &Db) -> Vec<(Vec<u8>, Vec<u8>)> {
    let mut it = db.iter(u64::MAX);
    it.seek(b"").unwrap();
    let mut v = vec![];
    while it.valid() {
        v.push((it.key().to_vec(), it.value().to_vec()));
        it.next().unwrap();
    }
    v
}

fn fill(db: &mut Db, n: u8) {
    for i in 0..n {
        db.commit(&[put(&format!("k{i:03}"), &[i; 300])]).unwrap();
    }
}

#[test]
fn a_checkpoint_of_a_running_tree_holds_exactly_its_version_and_retains_the_log_after_it() {
    let vfs = SimVfs::new(1);
    let mut db = open(&vfs, "/db");
    fill(&mut db, 20);
    let at = db.last_ts();
    let want = all(&db);
    let (first, version) = db.checkpoint("/cp", Some("id:0\n")).unwrap();
    assert_eq!(version, at);
    assert_eq!(first, db.wal_sequence());
    assert!(db.retains_wal());
    // The tree goes on; the checkpoint does not move, and compaction of the live tree leaves it be.
    db.commit(&[put("later", b"x")]).unwrap();
    for i in 20..60 {
        db.commit(&[put(&format!("k{i:03}"), &[i; 300])]).unwrap();
    }
    db.flush().unwrap();
    assert!(db.retains_wal());
    for seq in first..=db.wal_sequence() {
        assert!(vfs.exists(&format!("/db/wal-{seq:08}.log")), "log {seq} is retained after the checkpoint");
    }
    let cp = open(&vfs, "/cp");
    assert_eq!(cp.last_ts(), at);
    assert_eq!(all(&cp), want);
    // Retention is already on: a second baseline would restart it, so it is refused.
    assert!(db.checkpoint("/cp2", Some("id:0\n")).is_err());
}

#[test]
fn the_power_cut_at_any_step_of_a_checkpoint_leaves_the_source_whole_and_a_finished_copy_exact() {
    let mut finished = 0;
    for cut in 0..400u64 {
        let vfs = SimVfs::new(cut);
        let mut db = open(&vfs, "/db");
        fill(&mut db, 12);
        db.sync_log().unwrap();
        let want = all(&db);
        let at = db.last_ts();
        vfs.power_off_after(Some(cut));
        let r = db.checkpoint("/cp", Some("id:0\n"));
        drop(db);
        vfs.power_off_after(None);
        vfs.crash();
        // The source keeps every acknowledged commit, with or without the retention marker.
        let source = open(&vfs, "/db");
        assert_eq!(all(&source), want, "cut {cut}: the source lost data");
        drop(source);
        if let Ok((_, v)) = r {
            assert_eq!(v, at);
            let cp = open(&vfs, "/cp");
            assert_eq!(all(&cp), want, "cut {cut}: a finished checkpoint differs");
            finished += 1;
            break;
        }
    }
    assert!(finished > 0, "the sweep never reached a finished checkpoint");
}
