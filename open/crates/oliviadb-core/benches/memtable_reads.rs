// SPDX-License-Identifier: Apache-2.0
//! Memtable policy over many trees (issue #205): what reads cost while flushes and compactions
//! run, under a limit per tree and under one budget shared by the node. One writer commits to
//! several trees and, between its commits, makes point reads and subtree traversals (a root and
//! the keys under it) of data written before; a read is counted as taken "during flush or
//! compaction" when any tree had one running or waiting to be installed, else "idle". After the
//! writes end and the background work is done, the reads are made again ("after"). Reads and
//! writes are one thread, so the numbers hold no waiting for a lock of the caller.
//!
//! `cargo bench -p oliviadb-core --bench memtable_reads -- [trees] [commits] [dir]`
//! (defaults 64 trees, 1000000 commits, about 200 MB of values: with fewer, a limit
//! per tree flushes too rarely to measure). Latency numbers are only worth quoting from a quiet
//! host, and from several runs.

use oliviadb_core::clock::SystemClock;
use oliviadb_core::vfs::OsVfs;
use oliviadb_core::{Db, Node, Options};
use std::sync::Arc;
use std::time::Instant;

/// Accounts per tree the writes are spread over: a subtree holds the root and, on average,
/// some tens of children at the default sizes.
const ACCOUNTS: u64 = 500;
/// A read of each kind after every so many commits.
const EVERY: usize = 16;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

/// Latencies in nanoseconds: point reads and traversals.
#[derive(Default)]
struct Samples {
    point: Vec<u64>,
    subtree: Vec<u64>,
    rows: u64,
}

impl Samples {
    fn read(&mut self, db: &Db, account: u64) {
        let root = format!("acct/{account:08}").into_bytes();
        let at = db.visible_ts();
        let t = Instant::now();
        let found = db.get(&root, at).unwrap();
        self.point.push(t.elapsed().as_nanos() as u64);
        assert!(found.is_some(), "a written root is not found");
        let t = Instant::now();
        let mut it = db.iter(at);
        it.seek(&root).unwrap();
        while it.valid() && it.key().starts_with(&root) {
            std::hint::black_box(it.value());
            self.rows += 1;
            it.next().unwrap();
        }
        self.subtree.push(t.elapsed().as_nanos() as u64);
    }

    fn line(&mut self, policy: &str, when: &str) {
        let q = |v: &mut Vec<u64>| {
            v.sort_unstable();
            let at = |p: f64| v.get(((v.len() as f64 * p) as usize).min(v.len().saturating_sub(1))).map_or(0.0, |&n| n as f64 / 1e3);
            format!("p50 {:>7.1}  p99 {:>8.1}  p99.9 {:>9.1} us", at(0.5), at(0.99), at(0.999))
        };
        let n = self.point.len();
        let rows = self.rows as f64 / self.subtree.len().max(1) as f64;
        println!("{policy:12} {when:8} n {n:>7}  point: {}  |  subtree ({rows:.0} keys): {}", q(&mut self.point), q(&mut self.subtree));
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).filter(|a| a != "--bench").collect();
    let trees: usize = args.first().and_then(|s| s.parse().ok()).unwrap_or(64);
    let commits: usize = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(1_000_000);
    let base =
        args.get(2).cloned().unwrap_or_else(|| std::env::temp_dir().join(format!("oliviadb-memtable-reads-{}", std::process::id())).display().to_string());
    let own: usize = 4 << 20;
    println!("{trees} trees, {commits} commits (a root and a child of about 100 B each), own memtable {} MiB, files under {base}", own >> 20);
    for (name, budget) in [("per-tree", usize::MAX), ("shared 1/4", trees * own / 4), ("shared 1/16", trees * own / 16)] {
        let dir = format!("{base}/{}", name.replace(' ', "_").replace('/', "-"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let node = Node::new(64 << 20, 1024, budget);
        let opts = Options { memtable_bytes: own, sync: false, background: true, node: Some(node), ..Options::default() };
        let mut dbs: Vec<Db> = (0..trees).map(|i| Db::open(OsVfs::arc(), &format!("{dir}/t{i:04}"), opts.clone(), Arc::new(SystemClock)).unwrap()).collect();
        let (mut busy, mut idle, mut after) = (Samples::default(), Samples::default(), Samples::default());
        let mut written: Vec<(usize, u64)> = Vec::with_capacity(commits);
        let (mut write, mut pick) = (Rng(0x9e37_79b9_7f4a_7c15), Rng(0x2545_f491_4f6c_dd1d));
        for i in 0..commits {
            let x = write.next();
            // Skewed: a quarter of the trees take three quarters of the writes.
            let tree = if !x.is_multiple_of(4) { (x >> 8) as usize % (trees / 4).max(1) } else { (x >> 8) as usize % trees };
            let account = (x >> 20) % ACCOUNTS;
            let ops = vec![
                (format!("acct/{account:08}").into_bytes(), Some(format!("balance {i:012} {}", "b".repeat(60)).into_bytes())),
                (format!("acct/{account:08}/txn/{i:012}").into_bytes(), Some(format!("amount 1.25 {}", "t".repeat(70)).into_bytes())),
            ];
            dbs[tree].commit(&ops).unwrap();
            written.push((tree, account));
            if i % EVERY == 0 {
                let (t, a) = written[pick.next() as usize % written.len()];
                let running = dbs.iter().any(Db::background_busy);
                if running { &mut busy } else { &mut idle }.read(&dbs[t], a);
            }
        }
        for db in &mut dbs {
            db.wait_background().unwrap();
        }
        for _ in 0..commits / EVERY {
            let (t, a) = written[pick.next() as usize % written.len()];
            after.read(&dbs[t], a);
        }
        let flushes: u64 = dbs.iter().map(|d| d.stats.flushes).sum();
        let compactions: u64 = dbs.iter().map(|d| d.stats.compactions).sum();
        println!("{name:12} flushes {flushes} compactions {compactions}");
        busy.line(name, "busy");
        idle.line(name, "idle");
        after.line(name, "after");
        drop(dbs);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
