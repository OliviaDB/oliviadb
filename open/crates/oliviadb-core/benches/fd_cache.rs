// SPDX-License-Identifier: Apache-2.0
//! File-descriptor cache miss and hit cost at 64, 1,024 and 4,096 descriptors (issue #469).
//!
//! Uses a lock-free in-memory `Vfs` so `Vfs::open` and `VFile::read_at` do not contend on a
//! shared simulator mutex, isolating the descriptor cache's own hit, miss, eviction and
//! multi-threaded scaling costs.
//!
//! `cargo bench -p oliviadb-core --bench fd_cache`

use oliviadb_core::Node;
use oliviadb_core::error::Result;
use oliviadb_core::vfs::{VFile, Vfs};
use std::sync::Arc;
use std::time::Instant;

struct FastFile;

impl VFile for FastFile {
    fn len(&self) -> Result<u64> {
        Ok(16)
    }
    fn read_at(&self, _off: u64, buf: &mut [u8]) -> Result<()> {
        buf.fill(0xA5);
        Ok(())
    }
    fn append(&mut self, _data: &[u8]) -> Result<()> {
        Ok(())
    }
    fn sync(&mut self) -> Result<()> {
        Ok(())
    }
    fn truncate(&mut self, _len: u64) -> Result<()> {
        Ok(())
    }
}

/// Lock-free VFS for measuring descriptor-cache overhead directly.
struct FastVfs;

impl Vfs for FastVfs {
    fn create(&self, _path: &str) -> Result<Box<dyn VFile>> {
        Ok(Box::new(FastFile))
    }
    fn open(&self, _path: &str) -> Result<Box<dyn VFile>> {
        Ok(Box::new(FastFile))
    }
    fn exists(&self, _path: &str) -> bool {
        true
    }
    fn remove(&self, _path: &str) -> Result<()> {
        Ok(())
    }
    fn rename(&self, _from: &str, _to: &str) -> Result<()> {
        Ok(())
    }
    fn list(&self, _dir: &str) -> Result<Vec<String>> {
        Ok(Vec::new())
    }
    fn mkdir_all(&self, _dir: &str) -> Result<()> {
        Ok(())
    }
    fn sync_dir(&self, _dir: &str) -> Result<()> {
        Ok(())
    }
}

fn median(mut xs: Vec<f64>) -> f64 {
    xs.sort_by(|a, b| a.total_cmp(b));
    xs[xs.len() / 2]
}

fn bench_cap(cap: usize) {
    let vfs = Arc::new(FastVfs);
    let trials = 5usize;
    let total_files = cap * 4;
    let paths: Vec<String> = (0..total_files).map(|i| format!("t-{i:06}.sst")).collect();
    let mut buf = [0u8; 8];

    // 1. Cold eviction misses (working set = 4 * cap).
    let mut cold_miss_ns = Vec::with_capacity(trials);
    for _ in 0..trials {
        let node = Node::new(1 << 16, cap, usize::MAX);
        // Fill cache first so every measured read evicts.
        for p in &paths[..cap] {
            node.read(vfs.as_ref(), p, 0, &mut buf).unwrap();
        }
        let ops = (cap * 8).max(8_192);
        let opens_before = node.file_opens();
        let t0 = Instant::now();
        for i in 0..ops {
            node.read(vfs.as_ref(), &paths[(cap + i) % total_files], 0, &mut buf).unwrap();
        }
        let dt = t0.elapsed().as_nanos() as f64;
        assert!(node.file_opens() > opens_before, "expected misses");
        cold_miss_ns.push(dt / ops as f64);
    }

    // 2. Warm eviction misses: fill `cap`, hit every cached descriptor once, then evict all
    //    `cap` descriptors with fresh files.
    let mut warm_miss_ns = Vec::with_capacity(trials);
    for _ in 0..trials {
        let node = Node::new(1 << 16, cap, usize::MAX);
        let rounds = (4_096 / cap).max(2);
        let mut total_ns = 0f64;
        let mut total_ops = 0usize;
        for r in 0..rounds {
            let base = (r % 2) * cap;
            let next = ((r + 1) % 2) * cap;
            // Populate and warm all `cap` descriptors.
            for i in 0..cap {
                node.read(vfs.as_ref(), &paths[base + i], 0, &mut buf).unwrap();
            }
            for i in 0..cap {
                node.read(vfs.as_ref(), &paths[base + i], 0, &mut buf).unwrap();
            }
            let t0 = Instant::now();
            for i in 0..cap {
                node.read(vfs.as_ref(), &paths[next + i], 0, &mut buf).unwrap();
            }
            total_ns += t0.elapsed().as_nanos() as f64;
            total_ops += cap;
        }
        warm_miss_ns.push(total_ns / total_ops as f64);
    }

    // 3. Single-threaded hits (hot working set = cap / 2, zero misses).
    let hot_n = (cap / 2).max(1);
    let hot: Vec<String> = (0..hot_n).map(|i| format!("h-{i:06}.sst")).collect();
    let hit_ops = 400_000usize;
    let mut hit_1t_ns = Vec::with_capacity(trials);
    for _ in 0..trials {
        let node = Node::new(1 << 16, cap, usize::MAX);
        // Fill with hot descriptors; verify all stay resident (no shard overflow).
        let mut resident = Vec::with_capacity(hot_n);
        for p in &hot {
            node.read(vfs.as_ref(), p, 0, &mut buf).unwrap();
            resident.push(p.as_str());
        }
        let opens_before = node.file_opens();
        // Warm pass so any shard-imbalance eviction happens before measurement.
        for &p in &resident {
            node.read(vfs.as_ref(), p, 0, &mut buf).unwrap();
        }
        let opens_after_warm = node.file_opens();
        let _ = opens_before;
        let t0 = Instant::now();
        for i in 0..hit_ops {
            node.read(vfs.as_ref(), resident[i % resident.len()], 0, &mut buf).unwrap();
        }
        let dt = t0.elapsed().as_nanos() as f64;
        assert_eq!(node.file_opens(), opens_after_warm, "unexpected miss during 1T hit bench at cap={cap}");
        hit_1t_ns.push(dt / hit_ops as f64);
    }

    // 4. Multi-threaded hits (4 threads hitting the same hot working set).
    let threads = 4usize;
    let per_thread = 100_000usize;
    let mut hit_4t_ns = Vec::with_capacity(trials);
    for _ in 0..trials {
        let node = Node::new(1 << 16, cap, usize::MAX);
        for p in &hot {
            node.read(vfs.as_ref(), p, 0, &mut buf).unwrap();
        }
        let opens_after_warm = node.file_opens();
        let t0 = Instant::now();
        std::thread::scope(|s| {
            for tid in 0..threads {
                let node = node.clone();
                let vfs = vfs.clone();
                let hot = &hot;
                s.spawn(move || {
                    let mut b = [0u8; 8];
                    let start = (tid * 31) % hot.len();
                    for i in 0..per_thread {
                        node.read(vfs.as_ref(), &hot[(start + i) % hot.len()], 0, &mut b).unwrap();
                    }
                });
            }
        });
        let dt = t0.elapsed().as_nanos() as f64;
        assert_eq!(node.file_opens(), opens_after_warm, "unexpected miss during 4T hit bench at cap={cap}");
        hit_4t_ns.push(dt / (threads * per_thread) as f64);
    }

    println!("{:<10} {:>14.1} {:>14.1} {:>14.1} {:>14.1}", cap, median(cold_miss_ns), median(warm_miss_ns), median(hit_1t_ns), median(hit_4t_ns),);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).filter(|a| a != "--bench").collect();
    let caps: Vec<usize> = if args.is_empty() { vec![64, 1024, 4096] } else { args.iter().filter_map(|s| s.parse().ok()).collect() };

    println!("file-descriptor cache benchmark (FastVfs, median of 5 trials, ns/op)");
    println!("{:<10} {:>14} {:>14} {:>14} {:>14}", "cap", "cold_miss(ns)", "warm_miss(ns)", "hit_1t(ns)", "hit_4t(ns)");
    for cap in caps {
        bench_cap(cap);
    }
}
