// SPDX-License-Identifier: Apache-2.0
//! Memtable policy over many trees (issue #205): a limit per tree against one budget shared by
//! the node, at the same writes. Measures the commit latency of the writer (p50, p99, p99.9, max)
//! while flushes and compactions run in the background, the most the node's memtables held, and
//! the flushes and compactions made.
//!
//! `cargo bench -p oliviadb-core --bench memtable_policy -- [trees] [commits] [dir]`
//! (defaults 64 trees, 200000 commits); each policy is run in turn, repeat the whole run to see
//! the spread. Latency numbers are only worth quoting from a quiet host.

use oliviadb_core::clock::SystemClock;
use oliviadb_core::vfs::OsVfs;
use oliviadb_core::{Db, Node, Options};
use std::sync::Arc;
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).filter(|a| a != "--bench").collect();
    let trees: usize = args.first().and_then(|s| s.parse().ok()).unwrap_or(64);
    let commits: usize = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(200_000);
    let base =
        args.get(2).cloned().unwrap_or_else(|| std::env::temp_dir().join(format!("oliviadb-memtable-policy-{}", std::process::id())).display().to_string());
    let own: usize = 4 << 20; // each tree's own memtable size
    println!("{trees} trees, {commits} commits (2 keys of about 100 B each), own memtable {} MiB, files under {base}", own >> 20);
    // Policies: no shared budget (each tree flushes at its own size, the memtables add up to
    // trees x own at most) and shared budgets of a quarter and a sixteenth of that sum.
    for (name, budget) in [("per-tree", usize::MAX), ("shared 1/4", trees * own / 4), ("shared 1/16", trees * own / 16)] {
        let dir = format!("{base}/{}", name.replace(' ', "_").replace('/', "-"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let node = Node::new(64 << 20, 1024, budget);
        let opts = Options { memtable_bytes: own, sync: false, background: true, node: Some(node.clone()), ..Options::default() };
        let mut dbs: Vec<Db> = (0..trees).map(|i| Db::open(OsVfs::arc(), &format!("{dir}/t{i:04}"), opts.clone(), Arc::new(SystemClock)).unwrap()).collect();
        let mut lat = Vec::with_capacity(commits);
        let mut peak = 0usize;
        let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
        let t = Instant::now();
        for i in 0..commits {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            // Skewed: a quarter of the trees take three quarters of the writes.
            let tree = if !x.is_multiple_of(4) { (x >> 8) as usize % (trees / 4).max(1) } else { (x >> 8) as usize % trees };
            let ops = vec![
                (format!("acct/{:08}", x % 1_000_000).into_bytes(), Some(format!("balance {i:012} {}", "b".repeat(60)).into_bytes())),
                (format!("acct/{:08}/txn/{i:012}", x % 1_000_000).into_bytes(), Some(format!("amount 1.25 {}", "t".repeat(70)).into_bytes())),
            ];
            let t0 = Instant::now();
            dbs[tree].commit(&ops).unwrap();
            lat.push(t0.elapsed().as_nanos() as u64);
            if i % 64 == 0 {
                peak = peak.max(node.mem_used());
            }
        }
        let secs = t.elapsed().as_secs_f64();
        lat.sort_unstable();
        let q = |p: f64| lat[((lat.len() as f64 * p) as usize).min(lat.len() - 1)] as f64 / 1e6;
        let flushes: u64 = dbs.iter().map(|d| d.stats.flushes).sum();
        let compactions: u64 = dbs.iter().map(|d| d.stats.compactions).sum();
        let stalls: u64 = dbs.iter().map(|d| d.stats.stalls).sum();
        println!(
            "{name:12}: {:>8.0} commits/s  p50 {:.3} ms  p99 {:.3} ms  p99.9 {:.3} ms  max {:.1} ms  peak memtables {:.1} MiB  flushes {flushes} compactions {compactions} stalls {stalls}",
            commits as f64 / secs,
            q(0.5),
            q(0.99),
            q(0.999),
            *lat.last().unwrap() as f64 / 1e6,
            peak as f64 / (1 << 20) as f64,
        );
        drop(dbs);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
