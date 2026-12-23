// SPDX-License-Identifier: Apache-2.0
//! After a log sync has failed, no later sync of that log succeeds: group commit without the
//! tree's lock (`log_syncer`) acknowledges nothing afterwards, though the failure was only
//! returned to the waiter that saw it.

use oliviadb_core::clock::ManualClock;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::{Db, Options};
use std::sync::Arc;

fn commits_after_a_failed_sync(db: &mut Db, vfs: &Arc<SimVfs>) {
    let put = |db: &mut Db, k: &[u8]| db.commit(&[(k.to_vec(), Some(b"v".to_vec()))]);
    put(db, b"a").unwrap();
    let (sync, _) = db.log_syncer().unwrap();
    vfs.lose_next_sync("wal-");
    assert!(sync().is_err());
    let later = put(db, b"b").and_then(|_| match db.log_syncer() {
        Some((sync, _)) => sync(),
        None => db.sync_log().map(|_| ()),
    });
    assert!(later.is_err(), "a commit was acknowledged after a failed sync");
}

fn options() -> Options {
    Options { sync: false, ..Options::default() }
}

#[test]
fn nothing_is_acknowledged_after_a_failed_log_sync() {
    let vfs = SimVfs::new(1);
    let mut db = Db::open(vfs.clone(), "db", options(), Arc::new(ManualClock::new(12))).unwrap();
    commits_after_a_failed_sync(&mut db, &vfs);
}

/// The log a bulk load under WAL retention leaves behind is such a log too.
#[test]
fn nor_on_the_log_a_retained_bulk_load_starts() {
    let vfs = SimVfs::new(2);
    let mut db = Db::open(vfs.clone(), "db", options(), Arc::new(ManualClock::new(12))).unwrap();
    db.checkpoint("cp", Some("id:0\n")).unwrap();
    let mut load = db.bulk_load().unwrap();
    load.add(b"k", 100_000, Some(b"v")).unwrap();
    db.finish_bulk_load(load, 100_000, 0).unwrap();
    commits_after_a_failed_sync(&mut db, &vfs);
}
