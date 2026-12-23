// SPDX-License-Identifier: Apache-2.0
//! A sync that failed, then a restart on the same machine, then a power loss. The kernel may
//! mark the pages it could not write as clean, so the files still read whole and a later sync
//! of them succeeds without writing them (PostgreSQL wiki, "Fsync Errors",
//! <https://wiki.postgresql.org/wiki/Fsync_Errors>). Expected: what was acknowledged after the
//! restart is there after the power loss.

use oliviadb_core::clock::ManualClock;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_core::wal;
use oliviadb_core::{Db, Options};
use std::sync::Arc;

fn open(vfs: &Arc<SimVfs>) -> oliviadb_core::Result<Db> {
    open_as(vfs, false)
}

fn open_as(vfs: &Arc<SimVfs>, mutant_trust_recovered: bool) -> oliviadb_core::Result<Db> {
    let v: Arc<dyn Vfs> = vfs.clone();
    let opts = Options { mutant_trust_recovered, ..Options::tiny() };
    Db::open(v, "t", opts, Arc::new(ManualClock::new(1000)))
}

fn put(db: &mut Db, k: &str) -> oliviadb_core::Result<u64> {
    db.commit(&[(k.as_bytes().to_vec(), Some(b"v".to_vec()))])
}

fn has(db: &Db, k: &str) -> bool {
    db.get(k.as_bytes(), u64::MAX).unwrap().is_some()
}

/// `break_it` makes one sync fail; then the tree is opened again (in the same process or a new
/// one), writes are acknowledged, the power goes.
fn run(in_process: bool, flush_after: bool, break_it: impl Fn(&Arc<SimVfs>, &mut Db)) {
    let vfs = SimVfs::new(1);
    let mut db = open(&vfs).unwrap();
    put(&mut db, "a").unwrap();
    break_it(&vfs, &mut db);
    assert_eq!(vfs.stats().sync_errors, 1, "the fault was injected");
    db.node().clear_freeze();
    if in_process {
        db.reopen().unwrap();
    } else {
        drop(db);
        db = open(&vfs).unwrap();
    }
    put(&mut db, "c").unwrap();
    if flush_after {
        db.flush().unwrap();
    }
    put(&mut db, "d").unwrap();
    drop(db);
    vfs.crash();
    let db = open(&vfs).expect("the store opens after the power loss");
    for k in ["a", "c", "d"] {
        assert!(has(&db, k), "acknowledged commit {k} is missing");
    }
}

fn lose_a_log_sync(vfs: &Arc<SimVfs>, db: &mut Db) {
    vfs.lose_next_sync("wal-");
    put(db, "b").unwrap_err();
}

fn lose_a_manifest_sync(vfs: &Arc<SimVfs>, db: &mut Db) {
    put(db, "b").unwrap();
    vfs.lose_next_sync("MANIFEST-");
    db.flush().unwrap_err();
}

#[test]
fn a_failed_log_sync_then_reopen() {
    run(true, false, lose_a_log_sync);
}

#[test]
fn a_failed_log_sync_then_a_process_restart() {
    run(false, false, lose_a_log_sync);
}

#[test]
fn a_failed_manifest_sync_then_reopen() {
    run(true, false, lose_a_manifest_sync);
}

#[test]
fn a_failed_manifest_sync_then_a_process_restart() {
    run(false, false, lose_a_manifest_sync);
}

#[test]
fn a_failed_manifest_sync_then_reopen_and_a_flush() {
    run(true, true, lose_a_manifest_sync);
}

#[test]
fn a_failed_manifest_sync_then_a_process_restart_and_a_flush() {
    run(false, true, lose_a_manifest_sync);
}

/// Opening removes the files the manifest no longer names. It may do so only once what it read the
/// manifest to say is on the disk: here the edit that replaced them was never written, and the power
/// goes right after the open, with each removal reaching the disk or not on its own.
/// Returns what went wrong, if anything did.
fn cut_right_after_the_open(mutant: bool, setup: impl Fn(&mut Db), op: impl Fn(&mut Db) -> oliviadb_core::Result<()>) -> Result<(), String> {
    for seed in 0..64 {
        let vfs = SimVfs::new(seed);
        vfs.keep_some_directory_changes();
        let mut db = open_as(&vfs, mutant).unwrap();
        setup(&mut db);
        vfs.lose_next_sync("MANIFEST-");
        op(&mut db).unwrap_err();
        drop(db);
        // the open removes what was replaced; nothing is written after it but by the next test step
        drop(open_as(&vfs, mutant).unwrap());
        // any later directory sync carries the removals to the disk
        vfs.sync_dir("t").unwrap();
        vfs.crash();
        let db = open_as(&vfs, mutant).map_err(|e| format!("seed {seed}: the store does not open: {e}"))?;
        for k in ["a", "b"] {
            if !has(&db, k) {
                return Err(format!("seed {seed}: {k}, durable before the failed sync, is missing"));
            }
        }
    }
    Ok(())
}

fn a_lost_flush_edit(mutant: bool) -> Result<(), String> {
    cut_right_after_the_open(
        mutant,
        |db| {
            put(db, "a").unwrap();
            put(db, "b").unwrap();
        },
        |db| db.flush(),
    )
}

fn a_lost_compaction_edit(mutant: bool) -> Result<(), String> {
    cut_right_after_the_open(
        mutant,
        |db| {
            put(db, "a").unwrap();
            db.flush().unwrap();
            put(db, "b").unwrap();
            db.flush().unwrap();
        },
        |db| db.compact_all(),
    )
}

#[test]
fn a_lost_flush_edit_does_not_lose_the_log_it_replaced() {
    a_lost_flush_edit(false).unwrap();
    // The log stays even for an open that trusted the edit: it removes no retired log.
    a_lost_flush_edit(true).unwrap();
}

#[test]
fn a_lost_compaction_edit_does_not_lose_its_inputs() {
    a_lost_compaction_edit(false).unwrap();
    println!("trusting what was read: {}", a_lost_compaction_edit(true).unwrap_err());
}

/// With the logs kept for point-in-time recovery: the rewrite keeps every sequence number and
/// every record once, in order.
#[test]
fn a_retained_log_chain_has_no_gap_and_no_duplicate_after_the_rewrite() {
    let vfs = SimVfs::new(3);
    drop(open(&vfs).unwrap());
    vfs.create("t/RETAIN-WAL").unwrap().sync().unwrap();
    vfs.sync_dir("t").unwrap();
    let chain = |vfs: &Arc<SimVfs>| {
        let mut logs: Vec<(u64, String)> =
            vfs.list("t").unwrap().into_iter().filter_map(|n| Some((n.strip_prefix("wal-")?.strip_suffix(".log")?.parse().ok()?, n))).collect();
        logs.sort();
        let ts: Vec<u64> = logs.iter().flat_map(|(_, n)| wal::read_all(vfs.open(&format!("t/{n}")).unwrap().as_ref()).unwrap().0).map(|r| r.ts).collect();
        let seqs: Vec<u64> = logs.iter().map(|l| l.0).collect();
        (seqs, ts)
    };
    let mut db = open(&vfs).unwrap();
    assert!(db.retains_wal());
    let mut acked = vec![put(&mut db, "a").unwrap()];
    db.flush().unwrap();
    acked.push(put(&mut db, "b").unwrap());
    lose_a_log_sync_of(&vfs, &mut db);
    db.node().clear_freeze();
    db.reopen().unwrap();
    acked.push(put(&mut db, "c").unwrap());
    db.flush().unwrap();
    acked.push(put(&mut db, "d").unwrap());
    drop(db);
    let before = chain(&vfs);
    vfs.crash();
    drop(open(&vfs).unwrap());
    let (seqs, ts) = chain(&vfs);
    assert_eq!((seqs.clone(), ts.clone()), before);
    assert!(seqs.windows(2).all(|w| w[0] + 1 == w[1]), "gap: {seqs:?}");
    assert!(ts.windows(2).all(|w| w[0] < w[1]), "duplicate or out of order: {ts:?}");
    assert!(acked.iter().all(|t| ts.contains(t)), "{acked:?} not all in {ts:?}");
}

fn lose_a_log_sync_of(vfs: &Arc<SimVfs>, db: &mut Db) {
    vfs.lose_next_sync("wal-");
    put(db, "x").unwrap_err();
}

/// A second sync fails, the one of the rewrite itself: the open fails, the next one finds the same
/// records and nothing is lost.
#[test]
fn a_failure_while_the_log_is_written_anew_leaves_it_as_it_was() {
    let vfs = SimVfs::new(4);
    let mut db = open(&vfs).unwrap();
    put(&mut db, "a").unwrap();
    lose_a_log_sync_of(&vfs, &mut db);
    drop(db);
    vfs.lose_next_sync("wal-");
    let e = open(&vfs).err().expect("nothing is served from a log that could not be written").to_string();
    assert!(e.contains("writes this file anew") && e.contains("wal-"), "{e}");
    let mut db = open(&vfs).unwrap();
    assert!(has(&db, "a"));
    put(&mut db, "c").unwrap();
    drop(db);
    vfs.crash();
    let db = open(&vfs).unwrap();
    assert!(has(&db, "a") && has(&db, "c"));
}
