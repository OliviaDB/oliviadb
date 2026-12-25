// SPDX-License-Identifier: Apache-2.0
//! Cold point-lookup VFS bytes per miss and per hit at 4 KiB and 16 KiB blocks (issue #473).
//!
//! Matches the synthetic setup in OliviaDB/oliviadb#473: one bottom level of 65,536 keys with
//! 512 B values, a 1 MiB block cache, and 1,024 spread lookups of existing keys (hits) and
//! missing neighbouring keys (misses), reporting VFS bytes and block-level counters per lookup.
//!
//! `cargo bench -p oliviadb-core --bench cold_point_lookup`

use oliviadb_core::clock::SystemClock;
use oliviadb_core::error::Result;
use oliviadb_core::sim::SimVfs;
use oliviadb_core::vfs::{VFile, Vfs};
use oliviadb_core::{Db, Node, Options};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

struct CountingVfs {
    inner: Arc<SimVfs>,
    bytes: Arc<AtomicU64>,
    reads: Arc<AtomicU64>,
}

struct CountingFile {
    inner: Box<dyn VFile>,
    bytes: Arc<AtomicU64>,
    reads: Arc<AtomicU64>,
}

impl VFile for CountingFile {
    fn len(&self) -> Result<u64> {
        self.inner.len()
    }
    fn read_at(&self, off: u64, buf: &mut [u8]) -> Result<()> {
        self.bytes.fetch_add(buf.len() as u64, Ordering::Relaxed);
        self.reads.fetch_add(1, Ordering::Relaxed);
        self.inner.read_at(off, buf)
    }
    fn append(&mut self, data: &[u8]) -> Result<()> {
        self.inner.append(data)
    }
    fn sync(&mut self) -> Result<()> {
        self.inner.sync()
    }
    fn truncate(&mut self, len: u64) -> Result<()> {
        self.inner.truncate(len)
    }
}

impl Vfs for CountingVfs {
    fn create(&self, path: &str) -> Result<Box<dyn VFile>> {
        self.inner.create(path)
    }
    fn open(&self, path: &str) -> Result<Box<dyn VFile>> {
        Ok(Box::new(CountingFile { inner: self.inner.open(path)?, bytes: self.bytes.clone(), reads: self.reads.clone() }))
    }
    fn exists(&self, path: &str) -> bool {
        self.inner.exists(path)
    }
    fn remove(&self, path: &str) -> Result<()> {
        self.inner.remove(path)
    }
    fn rename(&self, from: &str, to: &str) -> Result<()> {
        self.inner.rename(from, to)
    }
    fn list(&self, dir: &str) -> Result<Vec<String>> {
        self.inner.list(dir)
    }
    fn mkdir_all(&self, dir: &str) -> Result<()> {
        self.inner.mkdir_all(dir)
    }
    fn sync_dir(&self, dir: &str) -> Result<()> {
        self.inner.sync_dir(dir)
    }
}

struct Measure {
    total_bytes: u64,
    total_reads: u64,
    data_blocks: u64,
    filter_parts: u64,
    index_parts: u64,
}

fn measure_lookups(sim: &Arc<SimVfs>, block_size: usize, cache_bytes: usize, keys: &[Vec<u8>], expect_hit: bool) -> Measure {
    let bytes = Arc::new(AtomicU64::new(0));
    let reads = Arc::new(AtomicU64::new(0));
    let vfs: Arc<dyn Vfs> = Arc::new(CountingVfs { inner: sim.clone(), bytes: bytes.clone(), reads: reads.clone() });
    let node = Node::new(cache_bytes, 1024, usize::MAX);
    let opts = Options { block_size, sync: false, background: false, node: Some(node), ..Options::default() };
    let db = Db::open(vfs, "bench", opts, Arc::new(SystemClock)).unwrap();
    // Reset counters after table open (footer + top-level index).
    bytes.store(0, Ordering::Relaxed);
    reads.store(0, Ordering::Relaxed);
    let ((), stats) = oliviadb_observe::profile(|| {
        for k in keys {
            let got = db.get(k, u64::MAX).unwrap();
            assert_eq!(got.is_some(), expect_hit);
        }
    });
    Measure {
        total_bytes: bytes.load(Ordering::Relaxed),
        total_reads: reads.load(Ordering::Relaxed),
        data_blocks: stats.blocks.data_blocks,
        filter_parts: stats.blocks.filter_partitions,
        index_parts: stats.blocks.index_partitions,
    }
}

fn main() {
    const NKEYS: u32 = 65_536;
    const VAL_LEN: usize = 512;
    const CACHE_BYTES: usize = 1 << 20;
    const LOOKUPS: u32 = 1_024;
    const STRIDE: u32 = NKEYS / LOOKUPS;

    let hit_keys: Vec<Vec<u8>> = (0..LOOKUPS).map(|j| format!("key{:07}", j * STRIDE * 2).into_bytes()).collect();
    let miss_keys: Vec<Vec<u8>> = (0..LOOKUPS).map(|j| format!("key{:07}", j * STRIDE * 2 + 1).into_bytes()).collect();

    println!("cold point lookup benchmark ({NKEYS} keys, {VAL_LEN} B values, {} MiB cache, {LOOKUPS} spread lookups)", CACHE_BYTES >> 20);
    println!("{:<8} {:<10} {:>12} {:>10} {:>10} {:>10} {:>10} {:>10}", "block", "kind", "total_B", "B/lookup", "reads/op", "data_blks", "filt_ops", "idx_ops");

    for block_size in [4096usize, 16384] {
        let sim = SimVfs::new(473);
        let opts = Options {
            block_size,
            bloom_bits_per_key: 10,
            sync: false,
            background: false,
            memtable_bytes: 16 << 20,
            node: Some(Node::new(4 << 20, 1024, usize::MAX)),
            ..Options::default()
        };
        let mut db = Db::open(sim.clone(), "bench", opts, Arc::new(SystemClock)).unwrap();
        let val = vec![0x5Au8; VAL_LEN];
        for batch in 0..(NKEYS / 256) {
            let ops: Vec<(Vec<u8>, Option<Vec<u8>>)> = (0..256).map(|k| (format!("key{:07}", (batch * 256 + k) * 2).into_bytes(), Some(val.clone()))).collect();
            db.commit(&ops).unwrap();
        }
        db.flush().unwrap();
        db.compact_full().unwrap();
        drop(db);

        for (label, keys, expect_hit) in [("cold_hit", &hit_keys, true), ("cold_miss", &miss_keys, false)] {
            let m = measure_lookups(&sim, block_size, CACHE_BYTES, keys, expect_hit);
            println!(
                "{:<8} {:<10} {:>12} {:>10.1} {:>10.2} {:>10} {:>10} {:>10}",
                format!("{} KiB", block_size >> 10),
                label,
                m.total_bytes,
                m.total_bytes as f64 / LOOKUPS as f64,
                m.total_reads as f64 / LOOKUPS as f64,
                m.data_blocks,
                m.filter_parts,
                m.index_parts,
            );
        }
    }
}
