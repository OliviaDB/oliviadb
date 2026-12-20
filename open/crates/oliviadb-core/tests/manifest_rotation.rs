// SPDX-License-Identifier: Apache-2.0
//! The manifest is rewritten whole at rotation. Once its snapshot (one entry per table)
//! is longer than `manifest_rotate_bytes`, rotating at that size would rewrite the whole
//! snapshot on every flush and compaction: the cost of an edit grows with the number of
//! tables (about 12 million for 100 TB in 8 MiB tables), so a store's writes would slow
//! quadratically (issue 213). The rotation waits for as much new log as the snapshot is long.

use oliviadb_core::clock::ManualClock;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_core::{Db, Options};
use std::sync::Arc;

fn rotations(vfs: &Arc<SimVfs>) -> u64 {
    vfs.list("t").unwrap().iter().filter_map(|n| n.strip_prefix("MANIFEST-")).filter_map(|n| n.parse::<u64>().ok()).max().unwrap_or(0)
}

#[test]
fn a_snapshot_longer_than_the_rotation_size_is_not_rewritten_by_every_edit() {
    let sim = SimVfs::new(11);
    // A threshold below any snapshot: the old rule rotated at every edit.
    let o = Options { manifest_rotate_bytes: 1, l0_compaction_trigger: 1000, l0_stop_trigger: 2000, ..Options::tiny() };
    let mut db = Db::open(sim.clone(), "t", o, Arc::new(ManualClock::new(1000))).unwrap();
    let before = rotations(&sim);
    for i in 0..64u32 {
        db.commit(&[(format!("k{i:04}").into_bytes(), Some(vec![i as u8; 32]))]).unwrap();
        db.flush().unwrap();
    }
    let n = rotations(&sim) - before;
    // One table is added per flush, and the snapshot grows with them: the log after a
    // rotation must double before the next one, so the count is logarithmic, not 64.
    assert!(n <= 12, "{n} manifest rotations for 64 flushes");
    // Everything is still there after a reopen.
    drop(db);
    let db = Db::open(sim, "t", Options::tiny(), Arc::new(ManualClock::new(2000))).unwrap();
    assert_eq!(db.get(b"k0063", u64::MAX).unwrap(), Some(vec![63u8; 32]));
}

fn manifest_len(vfs: &Arc<SimVfs>) -> u64 {
    vfs.open(&format!("t/MANIFEST-{:08}", rotations(vfs))).map(|f| f.len().unwrap()).unwrap_or(0)
}

/// Reopening a store whose snapshot is above the rotation size does not make the next edit
/// rewrite the snapshot: the snapshot's size is read back at open and the edits after it are
/// counted against it. Before: every open cost one rotation (10 opens, 10 rotations).
#[test]
fn a_reopen_does_not_charge_the_snapshot_again() {
    let sim = SimVfs::new(12);
    let o = || Options { manifest_rotate_bytes: 1, l0_compaction_trigger: 1000, l0_stop_trigger: 2000, ..Options::tiny() };
    let mut db = Db::open(sim.clone(), "t", o(), Arc::new(ManualClock::new(1000))).unwrap();
    for i in 0..200u32 {
        db.commit(&[(format!("k{i:04}").into_bytes(), Some(vec![1u8; 16]))]).unwrap();
        db.flush().unwrap();
    }
    drop(db);
    let before = rotations(&sim);
    for round in 0..10u32 {
        let mut db = Db::open(sim.clone(), "t", o(), Arc::new(ManualClock::new(2000 + u64::from(round)))).unwrap();
        db.commit(&[(format!("r{round:04}").into_bytes(), Some(vec![2u8; 16]))]).unwrap();
        db.flush().unwrap();
    }
    let n = rotations(&sim) - before;
    assert_eq!(n, 0, "{n} rotations in 10 reopen-and-flush rounds");
    let db = Db::open(sim, "t", o(), Arc::new(ManualClock::new(9000))).unwrap();
    assert_eq!(db.get(b"k0199", u64::MAX).unwrap(), Some(vec![1u8; 16]));
    assert_eq!(db.get(b"r0009", u64::MAX).unwrap(), Some(vec![2u8; 16]));
}

/// The edits after a large snapshot are bounded by `manifest_replay_bytes`, whatever the
/// snapshot: the replay at open does not grow with the database. The snapshot here (700
/// tables) is far above the 4,000 bytes of the budget.
#[test]
fn the_edits_after_a_snapshot_are_bounded_by_the_replay_budget() {
    let sim = SimVfs::new(13);
    let t = 1000u64;
    let o = Options { manifest_rotate_bytes: t, manifest_replay_bytes: 4 * t, l0_compaction_trigger: 5000, l0_stop_trigger: 6000, ..Options::tiny() };
    let mut db = Db::open(sim.clone(), "t", o, Arc::new(ManualClock::new(1000))).unwrap();
    let mut base = 0u64;
    let (mut prev, mut rot, mut worst) = (0u64, rotations(&sim), 0u64);
    for i in 0..1200u32 {
        db.commit(&[(format!("k{i:05}").into_bytes(), Some(vec![1u8; 8]))]).unwrap();
        db.flush().unwrap();
        let len = manifest_len(&sim);
        if rotations(&sim) != rot {
            rot = rotations(&sim);
            base = len;
        }
        if base > 4 * t {
            worst = worst.max(len - base);
        }
        assert!(len >= prev || rotations(&sim) == rot);
        prev = len;
    }
    assert!(base > 4 * t, "the snapshot ({base} bytes) is above the budget");
    assert!(worst > 0 && worst <= 4 * t + 512, "edits after the snapshot reached {worst} bytes");
}

/// A power loss at every operation of a rotation (create, append, sync of the new manifest and
/// CURRENT.tmp, the rename, the directory sync, the removal of the old manifest), with a torn
/// tail, then a reopen: everything committed before is there, and the store goes on
/// (large keys among the entries).
#[test]
fn a_power_loss_at_every_step_of_a_rotation_loses_nothing() {
    use oliviadb_core::sim::Faults;
    for cut in 0..40u64 {
        let sim = SimVfs::with_faults(100 + cut, Faults { torn_tail: true, ..Faults::NONE });
        let o = || Options { manifest_rotate_bytes: 1, l0_compaction_trigger: 1000, l0_stop_trigger: 2000, ..Options::tiny() };
        let mut db = Db::open(sim.clone(), "t", o(), Arc::new(ManualClock::new(1000))).unwrap();
        let big = |i: u32| format!("{}{i:04}", "K".repeat(3000)).into_bytes();
        for i in 0..20u32 {
            db.commit(&[(big(i), Some(vec![3u8; 40]))]).unwrap();
            db.flush().unwrap();
        }
        sim.power_off_after(Some(cut));
        // Edits that do not complete (the power is off); what completed before is durable.
        let _ = db.commit(&[(b"after".to_vec(), Some(b"x".to_vec()))]);
        let _ = db.flush();
        drop(db);
        sim.crash();
        sim.power_off_after(None);
        let mut db = Db::open(sim.clone(), "t", o(), Arc::new(ManualClock::new(5000))).unwrap();
        for i in 0..20u32 {
            assert_eq!(db.get(&big(i), u64::MAX).unwrap(), Some(vec![3u8; 40]), "cut {cut}, key {i}");
        }
        db.commit(&[(b"again".to_vec(), Some(b"y".to_vec()))]).unwrap();
        db.flush().unwrap();
        drop(db);
        let db = Db::open(sim, "t", o(), Arc::new(ManualClock::new(6000))).unwrap();
        assert_eq!(db.get(b"again", u64::MAX).unwrap(), Some(b"y".to_vec()), "cut {cut}");
    }
}
