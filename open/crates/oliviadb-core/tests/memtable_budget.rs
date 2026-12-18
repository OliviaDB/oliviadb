// SPDX-License-Identifier: Apache-2.0
//! The memtable budget of a node shared by several trees (issue #205). What is asserted is
//! counted work: the bytes the trees hold in memtables at their peak and the flushes that
//! the budget caused, never a time. The expected bounds follow from the rule in
//! `Db`'s documentation (a tree flushes early when the node is over budget and it holds at
//! least an eighth of its own memtable size), not from a run.

use oliviadb_core::clock::ManualClock;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::Vfs;
use oliviadb_core::{Db, Node, Options};
use std::sync::Arc;

const TREES: usize = 4;
const OWN: usize = 64 << 10; // a tree's own memtable size

/// Write `rounds` batches to every tree in turn; return the peak of `node.mem_used()` after a
/// commit and the flushes made by all trees.
fn run(budget: usize, rounds: usize) -> (usize, u64) {
    let vfs = SimVfs::new(3);
    let v: Arc<dyn Vfs> = vfs.clone();
    let node = Node::new(1 << 20, 64, budget);
    let mut dbs: Vec<Db> = (0..TREES)
        .map(|i| {
            let o = Options { memtable_bytes: OWN, node: Some(node.clone()), ..Options::tiny() };
            Db::open(v.clone(), &format!("t{i}"), o, Arc::new(ManualClock::new(1000))).unwrap()
        })
        .collect();
    let mut peak = 0;
    for r in 0..rounds {
        for (i, db) in dbs.iter_mut().enumerate() {
            let ops: Vec<_> = (0..16).map(|k| (format!("k{r:05}-{k:03}").into_bytes(), Some(vec![i as u8; 200]))).collect();
            db.commit(&ops).unwrap();
            peak = peak.max(node.mem_used());
        }
    }
    (peak, dbs.iter().map(|d| d.stats.flushes).sum())
}

#[test]
fn a_shared_budget_bounds_the_memtables_of_all_trees_together() {
    // Each round writes about 4 KiB to each tree; 12 rounds leave under 50 KiB in a tree, below
    // its own limit of 64 KiB: with no shared budget no tree flushes and the node holds all.
    let (peak_free, flushes_free) = run(usize::MAX, 12);
    assert_eq!(flushes_free, 0, "the trees' own limits are not reached");
    assert!(peak_free > 100 << 10, "the node holds the memtables of all trees: {peak_free}");
    // With a shared budget of 64 KiB the same writes are flushed early: the node never holds
    // more than the budget plus what one commit (about 4 KiB) adds before its tree flushes.
    let budget = 64 << 10;
    let (peak, flushes) = run(budget, 12);
    assert!(flushes > 0, "the budget made trees flush");
    assert!(peak <= budget + (8 << 10), "peak {peak} over the budget {budget} plus one commit");
    assert!(peak < peak_free);
}
