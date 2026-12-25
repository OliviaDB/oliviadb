// SPDX-License-Identifier: Apache-2.0
//! The manifest is rewritten whole at rotation. Once its snapshot (one entry per table)
//! is longer than `manifest_rotate_bytes`, rotating at that size would rewrite the whole
//! snapshot on every flush and compaction: the cost of an edit grows with the number of
//! tables (about 12 million for 100 TB in 8 MiB tables), so a store's writes would slow
//! quadratically (issue 213). The rotation waits for as much new log as the snapshot is long.

use oliviadb_core::clock::ManualClock;
use oliviadb_core::manifest::{self, Edit};
use oliviadb_core::sim::{Faults, SimVfs};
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

/// Options under which every manifest edit rotates (a replay budget of nothing).
fn always_rotate() -> Options {
    Options { manifest_rotate_bytes: 1, manifest_replay_bytes: 0, l0_compaction_trigger: 1000, l0_stop_trigger: 2000, ..Options::tiny() }
}

fn manifests(vfs: &Arc<SimVfs>) -> usize {
    vfs.list("t").unwrap().iter().filter(|n| n.starts_with("MANIFEST-")).count()
}

/// Large keys, so that a snapshot (the tables' boundary keys) is large.
fn big(i: u32) -> Vec<u8> {
    format!("{}{i:04}", "K".repeat(3000)).into_bytes()
}

/// A power loss at every changing operation of a commit and of a flush that rotates the
/// manifest (create, append and sync of the new manifest and of CURRENT.tmp, the rename,
/// the directory sync, the removal of the old manifest), with a torn tail, then a reopen:
/// everything acknowledged is there, one manifest is left, and the store goes on. The cut
/// moves until both calls complete, so no operation is left out.
#[test]
fn a_power_loss_at_every_step_of_a_rotation_loses_nothing() {
    let (mut cut, mut cut_in_flush) = (0u64, 0u32);
    loop {
        let sim = SimVfs::with_faults(100 + cut, Faults { torn_tail: true, torn_garbage: (1, 2), ..Faults::NONE });
        let mut db = Db::open(sim.clone(), "t", always_rotate(), Arc::new(ManualClock::new(1000))).unwrap();
        for i in 0..20u32 {
            db.commit(&[(big(i), Some(vec![3u8; 40]))]).unwrap();
            db.flush().unwrap();
        }
        let before = rotations(&sim);
        sim.power_off_after(Some(cut));
        let committed = db.commit(&[(b"after".to_vec(), Some(b"x".to_vec()))]).is_ok();
        let flushed = committed && db.flush().is_ok();
        let done = flushed && !db.is_poisoned();
        if done {
            assert!(rotations(&sim) > before, "the flush under test rotates the manifest");
        }
        cut_in_flush += u32::from(committed && !flushed);
        drop(db);
        sim.crash();
        let mut db = Db::open(sim.clone(), "t", always_rotate(), Arc::new(ManualClock::new(5000))).unwrap();
        assert_eq!(manifests(&sim), 1, "cut {cut}");
        for i in 0..20u32 {
            assert_eq!(db.get(&big(i), u64::MAX).unwrap(), Some(vec![3u8; 40]), "cut {cut}, key {i}");
        }
        if committed {
            assert_eq!(db.get(b"after", u64::MAX).unwrap(), Some(b"x".to_vec()), "cut {cut}");
        }
        db.commit(&[(b"again".to_vec(), Some(b"y".to_vec()))]).unwrap();
        db.flush().unwrap();
        drop(db);
        let db = Db::open(sim, "t", always_rotate(), Arc::new(ManualClock::new(6000))).unwrap();
        assert_eq!(db.get(b"again", u64::MAX).unwrap(), Some(b"y".to_vec()), "cut {cut}");
        if done {
            break;
        }
        cut += 1;
    }
    assert!(cut_in_flush >= 9, "{cut_in_flush} cuts inside the flush");
}

/// The same for the edit that installs a bulk load: after a power loss at any operation the
/// tree holds the whole load or nothing, and the whole load if the call returned.
#[test]
fn a_power_loss_at_every_step_of_a_bulk_load_rotation_is_all_or_nothing() {
    let mut cut = 0u64;
    loop {
        let sim = SimVfs::with_faults(300 + cut, Faults { torn_tail: true, torn_garbage: (1, 2), ..Faults::NONE });
        let mut db = Db::open(sim.clone(), "t", always_rotate(), Arc::new(ManualClock::new(1000))).unwrap();
        let mut load = db.bulk_load().unwrap();
        for i in 0..400u32 {
            load.add(&big(i), 100, Some(&[7u8; 40])).unwrap();
        }
        let before = rotations(&sim);
        sim.power_off_after(Some(cut));
        let done = db.finish_bulk_load(load, 100, 0).is_ok();
        if done {
            assert!(rotations(&sim) > before, "installing the load rotates the manifest");
        }
        drop(db);
        sim.crash();
        let db = Db::open(sim.clone(), "t", always_rotate(), Arc::new(ManualClock::new(5000))).unwrap();
        let present = (0..400u32).filter(|&i| db.get(&big(i), u64::MAX).unwrap().is_some()).count();
        assert!(present == 400 || (present == 0 && !done), "cut {cut}: {present} of 400 keys, returned {done}");
        assert_eq!(manifests(&sim), 1, "cut {cut}");
        if done {
            break;
        }
        cut += 1;
    }
    assert!(cut >= 8, "the rotation alone is more than {cut} operations");
}

/// Table ids near the top of their range survive a snapshot and its reading back.
#[test]
fn large_table_ids_survive_a_rotation() {
    let sim = SimVfs::new(14);
    drop(Db::open(sim.clone(), "t", always_rotate(), Arc::new(ManualClock::new(1000))).unwrap());
    let mut edit = vec![];
    manifest::encode_batch(&[Edit::NextId(1 << 62)], &mut edit).unwrap();
    let mut f = sim.open("t/MANIFEST-00000001").unwrap();
    f.append(&edit).unwrap();
    f.sync().unwrap();
    for round in 0..3u32 {
        let mut db = Db::open(sim.clone(), "t", always_rotate(), Arc::new(ManualClock::new(2000 + u64::from(round)))).unwrap();
        db.commit(&[(format!("k{round}").into_bytes(), Some(vec![1u8; 8]))]).unwrap();
        db.flush().unwrap();
        for r in 0..=round {
            assert_eq!(db.get(format!("k{r}").as_bytes(), u64::MAX).unwrap(), Some(vec![1u8; 8]), "round {round}");
        }
    }
    let last = sim.list("t").unwrap().into_iter().filter(|n| n.ends_with(".sst")).max().unwrap();
    assert!(last.len() > "t-00000000.sst".len(), "the ids stayed large: {last}");
}
