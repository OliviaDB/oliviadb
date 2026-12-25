// SPDX-License-Identifier: Apache-2.0
//! Table eviction cost from the shared block cache at 64 MiB, 1 GiB and 8 GiB (issue #470).
//!
//! Fills a 64-shard `ShardedCache` to each target capacity with 4 KiB blocks (16k, 262k
//! and ~2.1M live slots across all 64 shards), then times `forget_table` for cold (0-block),
//! small (4-block) and warm (64-block) retired tables, as well as an end-to-end `Db::compact_all`
//! sharing the same populated cache.
//!
//! `cargo bench -p oliviadb-core --bench cache_forget`

use oliviadb_core::clock::SystemClock;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::table::{Block, Table, TableBuilder};
use oliviadb_core::vfs::Vfs;
use oliviadb_core::{Db, Node, Options};
use std::sync::Arc;
use std::time::Instant;

/// Build one real decoded ~4 KiB block using `TableBuilder` + `Table::open`.
fn make_block(seed: u64) -> Arc<Block> {
    let vfs = SimVfs::new(seed);
    let mut tb = TableBuilder::new(4096, 0);
    let val = vec![(seed & 0xFF) as u8; 200];
    for i in 0..16u32 {
        tb.add(format!("k{seed:06}/{i:04}").as_bytes(), 1, Some(&val));
    }
    let (bytes, _) = tb.finish(1);
    let mut f = vfs.create("seed").unwrap();
    f.append(&bytes).unwrap();
    let v: Arc<dyn Vfs> = vfs;
    let node = Node::new(1 << 20, 8, usize::MAX);
    let t = Table::open(1, v, "seed", node.clone()).unwrap();
    let _ = t.get(format!("k{seed:06}/0000").as_bytes(), u64::MAX).unwrap();
    node.cache.get(1, 0).expect("seed block cached")
}

fn percentile_us(sorted_ns: &[u64], p: f64) -> f64 {
    let idx = ((sorted_ns.len() as f64 * p) as usize).min(sorted_ns.len() - 1);
    sorted_ns[idx] as f64 / 1_000.0
}

fn mean_us(ns: &[u64]) -> f64 {
    let sum: u128 = ns.iter().map(|&x| u128::from(x)).sum();
    sum as f64 / ns.len() as f64 / 1_000.0
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).filter(|a| a != "--bench").collect();
    let sizes_mib: Vec<usize> = if args.is_empty() { vec![64, 1024, 8192] } else { args.iter().filter_map(|s| s.parse().ok()).collect() };

    let filler = make_block(1);
    let blk_bytes = filler.mem_size();
    let victim_tables: u64 = 100;
    let blocks_per_bg_table: u32 = 256;

    println!("block cache forget_table benchmark (block ~{blk_bytes} B, {victim_tables} drops per case)");
    println!(
        "{:<10} {:>10} {:>10} {:>18} {:>18} {:>18} {:>12}",
        "cache", "used_MiB", "bg_slots", "cold_0blk(us)", "small_4blk(us)", "warm_64blk(us)", "compact(ms)"
    );

    for mib in sizes_mib {
        let cap = mib << 20;
        // Leave headroom for victim tables + compaction tables so filler does not evict them.
        let headroom = 16 << 20;
        let target_bg = cap.saturating_sub(headroom);
        let bg_slots = target_bg / blk_bytes;

        let node = Node::new(cap, 1024, usize::MAX);
        // Use high table IDs so background filler never collides with `node.cache_id()`.
        let bg_base: u64 = 1u64 << 40;
        for i in 0..bg_slots {
            let t = bg_base + (i / blocks_per_bg_table as usize) as u64;
            let b = (i % blocks_per_bg_table as usize) as u32;
            node.cache.put_prio(t, b, filler.clone(), 1);
        }

        // Prepare distinct blocks for small (4-block) and warm (64-block) victim tables so
        // deallocation work is representative.
        let small_base: u64 = 2u64 << 40;
        for t in 0..victim_tables {
            for b in 0..4u32 {
                node.cache.put_prio(small_base + t, b, make_block(1000 + t * 4 + u64::from(b)), 1);
            }
        }
        let warm_base: u64 = 3u64 << 40;
        let warm_pool: Vec<Arc<Block>> = (0..64u64).map(|b| make_block(5000 + b)).collect();
        for t in 0..victim_tables {
            for (b, blk) in warm_pool.iter().enumerate() {
                node.cache.put_prio(warm_base + t, b as u32, blk.clone(), 1);
            }
        }

        let used_mib = node.cache_used() as f64 / (1 << 20) as f64;

        // 1. Cold tables (0 cached blocks).
        let cold_base: u64 = 4u64 << 40;
        let mut cold_ns = Vec::with_capacity(victim_tables as usize);
        for t in 0..victim_tables {
            let t0 = Instant::now();
            node.cache.forget_table(cold_base + t);
            cold_ns.push(t0.elapsed().as_nanos() as u64);
        }
        cold_ns.sort_unstable();

        // 2. Small tables (4 cached blocks).
        let mut small_ns = Vec::with_capacity(victim_tables as usize);
        for t in 0..victim_tables {
            let t0 = Instant::now();
            node.cache.forget_table(small_base + t);
            small_ns.push(t0.elapsed().as_nanos() as u64);
        }
        small_ns.sort_unstable();

        // 3. Warm tables (64 cached blocks).
        let mut warm_ns = Vec::with_capacity(victim_tables as usize);
        for t in 0..victim_tables {
            let t0 = Instant::now();
            node.cache.forget_table(warm_base + t);
            warm_ns.push(t0.elapsed().as_nanos() as u64);
        }
        warm_ns.sort_unstable();

        // 4. End-to-end Db::compact retiring 4 L0 tables against the populated shared cache.
        let vfs = SimVfs::new(42);
        let opts = Options { sync: false, node: Some(node.clone()), block_size: 4096, ..Options::default() };
        let mut db = Db::open(vfs, "bench", opts, Arc::new(SystemClock)).unwrap();
        let val = vec![0x5Au8; 128];
        for batch in 0..4u32 {
            let ops: Vec<(Vec<u8>, Option<Vec<u8>>)> = (0..200u32).map(|k| (format!("acct/{k:06}/v{batch}").into_bytes(), Some(val.clone()))).collect();
            db.commit(&ops).unwrap();
            db.flush().unwrap();
        }
        // Read a handful of keys so the retiring L0 tables have cached blocks.
        for k in 0..20u32 {
            let _ = db.get(format!("acct/{k:06}/v0").as_bytes(), u64::MAX).unwrap();
        }
        let tc = Instant::now();
        db.compact_all().unwrap();
        let compact_ms = tc.elapsed().as_secs_f64() * 1e3;

        println!(
            "{:<10} {:>10.1} {:>10} {:>8.2} (p99 {:>5.2}) {:>8.2} (p99 {:>5.2}) {:>8.2} (p99 {:>5.2}) {:>12.2}",
            format!("{mib} MiB"),
            used_mib,
            bg_slots,
            mean_us(&cold_ns),
            percentile_us(&cold_ns, 0.99),
            mean_us(&small_ns),
            percentile_us(&small_ns, 0.99),
            mean_us(&warm_ns),
            percentile_us(&warm_ns, 0.99),
            compact_ms,
        );
    }
}
