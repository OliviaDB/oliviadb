// SPDX-License-Identifier: Apache-2.0
//! A switch to a new log, then a power loss. Expected: what a sync has covered is there, and
//! nothing of a later log survives what an earlier one lost (fsync(2),
//! <https://man7.org/linux/man-pages/man2/fsync.2.html>: what was not synced may be gone).
//! The simulated power cut drops every byte no sync covered.

use oliviadb_core::clock::ManualClock;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_core::{Db, Options};
use std::sync::Arc;

fn open(vfs: &Arc<SimVfs>, sync: bool) -> Db {
    let v: Arc<dyn Vfs> = vfs.clone();
    let opts = Options { sync, background: true, memtable_bytes: 4 << 10, ..Options::tiny() };
    Db::open(v, "t", opts, Arc::new(ManualClock::new(1000))).unwrap()
}

fn op(k: &str, len: usize) -> [(Vec<u8>, Option<Vec<u8>>); 1] {
    [(k.as_bytes().to_vec(), Some(vec![b'v'; len]))]
}

fn has(db: &Db, k: &str) -> bool {
    db.get(k.as_bytes(), u64::MAX).unwrap().is_some()
}

/// The first commit left unsynced after an open fills the memtable, so the log is switched
/// inside it; the sync its caller then makes must cover it, whichever way it syncs.
#[test]
fn a_commit_that_switches_the_log_is_covered_by_the_sync_after_it() {
    for reopened in [None, Some(false), Some(true)] {
        for way in ["log_syncer", "published handle", "sync_log"] {
            let vfs = SimVfs::new(1);
            let mut db = open(&vfs, true);
            db.commit(&op("a", 1)).unwrap();
            match reopened {
                None => {}
                Some(false) => {
                    drop(db);
                    db = open(&vfs, true);
                }
                Some(true) => db.reopen().unwrap(),
            }
            let v = db.commit_unsynced(&op("x", 8 << 10)).unwrap();
            assert!(db.immutable_memtables() > 0, "the commit did not switch the log");
            let upto = match way {
                "log_syncer" => {
                    let (sync, upto) = db.log_syncer().unwrap();
                    sync().unwrap();
                    upto
                }
                "published handle" => {
                    let (sync, upto) = db.sync_pub().syncer().unwrap();
                    sync().unwrap();
                    upto
                }
                _ => db.sync_log().unwrap(),
            };
            assert!(upto >= v);
            drop(db);
            vfs.crash();
            let db = open(&vfs, true);
            assert!(has(&db, "a") && has(&db, "x"), "{reopened:?} {way}: an acknowledged commit is missing");
        }
    }
}

/// A tree without sync: nothing was synced by a caller, and the log was switched. What the
/// earlier log held is not lost while the later one may survive.
#[test]
fn a_log_is_durable_before_the_next_one_starts() {
    let vfs = SimVfs::new(2);
    let mut db = open(&vfs, false);
    db.commit(&op("early", 1)).unwrap();
    db.commit(&op("big", 8 << 10)).unwrap();
    assert!(db.immutable_memtables() > 0, "the commit did not switch the log");
    drop(db);
    vfs.crash();
    let db = open(&vfs, false);
    assert!(has(&db, "early") && has(&db, "big"));
}
