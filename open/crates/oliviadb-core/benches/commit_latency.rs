// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Commit latency of one tree with memtable flushes and compactions in the committing
//! thread (`background: false`) and on background threads (`background: true`), on the
//! operating system's file system (docs/benchmarks.md, "Write stalls").
//!
//!   cargo bench -p oliviadb-core --bench commit_latency [-- COMMITS [DIR]]
//!
//! Each commit is a payment-like batch (a balance and a new transaction record, about
//! 200 bytes) over 100 000 accounts, without a log sync per commit (as the server's trees
//! with group commit: what is measured is the work a commit does under the tree's lock,
//! not the sync). Prints per mode the throughput, p50, p99.9, p99.99, the maximum, how many
//! commits took over 10 ms and over 100 ms, and the flushes, compactions and stalls.

use oliviadb_core::clock::SystemClock;
use oliviadb_core::vfs::OsVfs;
use oliviadb_core::{Db, Options};
use std::sync::Arc;
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).filter(|a| a != "--bench").collect();
    let commits: usize = args.first().and_then(|s| s.parse().ok()).unwrap_or(1_000_000);
    let base =
        args.get(1).cloned().unwrap_or_else(|| std::env::temp_dir().join(format!("oliviadb-commit-latency-{}", std::process::id())).display().to_string());
    println!("{commits} commits per mode, files under {base}");
    for background in [false, true] {
        let dir = format!("{base}/{}", if background { "background" } else { "inline" });
        let _ = std::fs::remove_dir_all(&dir);
        let opts = Options { sync: false, background, ..Options::default() };
        let mut db = Db::open(OsVfs::arc(), &dir, opts, Arc::new(SystemClock)).unwrap();
        let mut lat: Vec<u64> = Vec::with_capacity(commits);
        let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
        let t = Instant::now();
        for i in 0..commits {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let acct = x % 100_000;
            let ops = vec![
                (format!("acct/{acct:08}").into_bytes(), Some(format!("balance {i:012} {}", "b".repeat(40)).into_bytes())),
                (format!("acct/{acct:08}/txn/{i:012}").into_bytes(), Some(format!("amount 1.25 merchant M{:06} {}", x % 5000, "t".repeat(60)).into_bytes())),
            ];
            let t0 = Instant::now();
            db.commit(&ops).unwrap();
            lat.push(t0.elapsed().as_nanos() as u64);
        }
        let secs = t.elapsed().as_secs_f64();
        lat.sort_unstable();
        let q = |p: f64| lat[((lat.len() as f64 * p) as usize).min(lat.len() - 1)] as f64 / 1e6;
        println!(
            "background {background:5}: {:>9.0} commits/s  p50 {:.3} ms  p99.9 {:.3} ms  p99.99 {:.3} ms  max {:.1} ms  over 10 ms {}  over 100 ms {}  flushes {} compactions {} stalls {} ({:.1} ms)",
            commits as f64 / secs,
            q(0.5),
            q(0.999),
            q(0.9999),
            *lat.last().unwrap() as f64 / 1e6,
            lat.iter().filter(|&&n| n > 10_000_000).count(),
            lat.iter().filter(|&&n| n > 100_000_000).count(),
            db.stats.flushes,
            db.stats.compactions,
            db.stats.stalls,
            db.stats.stall_micros as f64 / 1e3
        );
        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
