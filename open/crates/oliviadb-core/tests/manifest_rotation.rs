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
