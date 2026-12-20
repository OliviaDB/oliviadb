// SPDX-License-Identifier: Apache-2.0
//! Data block compression (OliviaDB/oliviadb#441): file size, load time, point reads and a
//! full scan of the same bank-like records with each codec and block size.
//!
//! `cargo bench -p oliviadb-core --bench compression` (env `OLIVIADB_ROWS`, default 300000;
//! `OLIVIADB_CACHE_MB`, default 8: a cache much smaller than the data, so reads decode blocks).
//! Records: `bank/cust{n}/acct{k}/tx{t}` with a JSON value of names, a random IBAN-like
//! number, an amount, a date, a status and a memo drawn from a short list.

use oliviadb_core::clock::SystemClock;
use oliviadb_core::table::Codec;
use oliviadb_core::vfs::OsVfs;
use oliviadb_core::{Db, Node, Options};
use std::sync::Arc;
use std::time::Instant;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

fn record(i: u64, r: &mut Rng) -> (Vec<u8>, Vec<u8>) {
    const NAMES: [&str; 8] = ["Alvarez", "Brandt", "Chen", "Dubois", "Eriksen", "Fontana", "Gupta", "Haddad"];
    const STATUS: [&str; 4] = ["POSTED", "POSTED", "PENDING", "REVERSED"];
    const MEMO: [&str; 6] = ["Grocery purchase", "Salary payment", "Utility bill", "Transfer to savings", "ATM withdrawal", "Subscription renewal"];
    let (c, a, t) = (i / 40, (i / 10) % 4, i % 10);
    let key = format!("bank/cust{c:07}/acct{a}/tx{t:03}");
    let val = format!(
        "{{\"holder\":\"{} {}\",\"iban\":\"DE{:019}\",\"amount\":{}.{:02},\"currency\":\"EUR\",\"booked\":\"2026-{:02}-{:02}\",\"status\":\"{}\",\"memo\":\"{}\"}}",
        NAMES[(c % 8) as usize],
        NAMES[((c / 8) % 8) as usize],
        r.next() % 10_000_000_000_000_000_000,
        r.next() % 5000,
        r.next() % 100,
        1 + r.next() % 12,
        1 + r.next() % 28,
        STATUS[(r.next() % 4) as usize],
        MEMO[(r.next() % 6) as usize]
    );
    (key.into_bytes(), val.into_bytes())
}

fn dir_bytes(p: &std::path::Path) -> u64 {
    std::fs::read_dir(p).unwrap().flatten().filter(|e| e.path().extension().is_some_and(|x| x == "sst")).map(|e| e.metadata().unwrap().len()).sum()
}

fn main() {
    let rows: u64 = std::env::var("OLIVIADB_ROWS").ok().and_then(|v| v.parse().ok()).unwrap_or(300_000);
    let cache_mb: usize = std::env::var("OLIVIADB_CACHE_MB").ok().and_then(|v| v.parse().ok()).unwrap_or(8);
    let mut raw = 0u64;
    let mut r = Rng(0x9E37_79B9_7F4A_7C15);
    for i in 0..rows {
        let (k, v) = record(i, &mut r);
        raw += (k.len() + v.len()) as u64;
    }
    println!("{rows} records, {:.1} MiB of keys and values; block cache {cache_mb} MiB", raw as f64 / 1048576.0);
    println!("{:>6} {:>6} {:>10} {:>7} {:>9} {:>14} {:>12}", "codec", "block", "tables MiB", "ratio", "load ms", "point read us", "scan MiB/s");
    for block in [4096usize, 16384, 32768] {
        for codec in [Codec::None, Codec::Lz4] {
            let dir = std::env::temp_dir().join(format!("oliviadb-compress-{}-{}-{block}", std::process::id(), codec.name()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let node = Node::new(cache_mb << 20, 1024, 256 << 20);
            let opts = Options {
                block_size: block,
                compression: codec,
                sync: false,
                background: false,
                memtable_bytes: 16 << 20,
                node: Some(node),
                ..Options::default()
            };
            let mut db = Db::open(OsVfs::arc(), dir.to_str().unwrap(), opts, Arc::new(SystemClock)).unwrap();
            let mut r = Rng(0x9E37_79B9_7F4A_7C15);
            let t = Instant::now();
            for b in 0..rows.div_ceil(100) {
                let ops: Vec<_> = (b * 100..((b + 1) * 100).min(rows))
                    .map(|i| {
                        let (k, v) = record(i, &mut r);
                        (k, Some(v))
                    })
                    .collect();
                db.commit(&ops).unwrap();
            }
            db.flush().unwrap();
            db.compact_full().unwrap();
            let load = t.elapsed();
            let size = dir_bytes(&dir);
            // Point reads: random records, the cache far smaller than the data.
            let mut q = Rng(12345);
            let n = 20_000u64;
            let keys: Vec<Vec<u8>> = (0..n).map(|_| record(q.next() % rows, &mut Rng(1)).0).collect();
            for k in keys.iter().take(2000) {
                let _ = db.get(k, u64::MAX).unwrap();
            }
            // The best of five rounds (the machine may be loaded: the minimum is the cost
            // without interference).
            let mut point = f64::MAX;
            for round in 0..5 {
                let part = &keys[round * 4000..(round + 1) * 4000];
                let t = Instant::now();
                for k in part {
                    assert!(db.get(k, u64::MAX).unwrap().is_some());
                }
                point = point.min(t.elapsed().as_secs_f64() * 1e6 / part.len() as f64);
            }
            let mut scan = 0f64;
            for _ in 0..3 {
                let t = Instant::now();
                let mut it = db.iter(u64::MAX);
                it.seek(b"").unwrap();
                let mut bytes = 0usize;
                let mut cnt = 0u64;
                while it.valid() {
                    bytes += it.key().len() + it.value().len();
                    cnt += 1;
                    it.next().unwrap();
                }
                assert_eq!(cnt, rows);
                scan = scan.max(bytes as f64 / 1048576.0 / t.elapsed().as_secs_f64());
            }
            println!(
                "{:>6} {:>6} {:>10.1} {:>7.2} {:>9.0} {:>14.1} {:>12.0}",
                codec.name(),
                block,
                size as f64 / 1048576.0,
                raw as f64 / size as f64,
                load.as_secs_f64() * 1e3,
                point,
                scan
            );
            drop(db);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}
