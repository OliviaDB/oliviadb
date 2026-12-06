// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Memory and file-descriptor cost of many LSM trees on one node (one tree per key
//! range). Opens R trees on the local file system, puts K keys in each (flushed to a
//! table) plus a memtable tail, and measures the process's resident memory, the engine's
//! own accounting and the open file descriptors.
//!
//! `cargo bench -p oliviadb-core --bench lsm_memory` (env `OLIVIADB_RANGES`, default "1000"; run one size per process,
//! `OLIVIADB_KEYS` per range, default 2000).

use oliviadb_core::clock::SystemClock;
use oliviadb_core::vfs::OsVfs;
use oliviadb_core::{Db, Node, Options};
use std::sync::Arc;
use std::time::Instant;

/// Peak resident set size of the process in KiB (it only grows here, so peaks are
/// what each phase reached): getrusage(2) with RUSAGE_SELF (0), `ru_maxrss` in bytes on
/// macOS and KiB elsewhere.
#[cfg(unix)]
fn rss_kib() -> u64 {
    #[repr(C)]
    struct Rusage {
        utime: [i64; 2],
        stime: [i64; 2],
        maxrss: i64,
        rest: [i64; 13],
    }
    unsafe extern "C" {
        fn getrusage(who: i32, usage: *mut Rusage) -> i32;
    }
    let mut u = Rusage { utime: [0; 2], stime: [0; 2], maxrss: 0, rest: [0; 13] };
    unsafe { getrusage(0, &mut u) };
    if cfg!(target_os = "macos") { (u.maxrss / 1024) as u64 } else { u.maxrss as u64 }
}

/// Peak working set of the process in KiB: K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS
/// (`cb`, `PageFaultCount`, then `PeakWorkingSetSize` and seven more sizes).
#[cfg(windows)]
fn rss_kib() -> u64 {
    #[repr(C)]
    struct Counters {
        cb: u32,
        page_faults: u32,
        peak_working_set: usize,
        rest: [usize; 7],
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut std::ffi::c_void;
        fn K32GetProcessMemoryInfo(p: *mut std::ffi::c_void, c: *mut Counters, cb: u32) -> i32;
    }
    let size = std::mem::size_of::<Counters>() as u32;
    let mut c = Counters { cb: size, page_faults: 0, peak_working_set: 0, rest: [0; 7] };
    unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, size) };
    c.peak_working_set as u64 / 1024
}

fn open_fds() -> usize {
    std::fs::read_dir("/dev/fd").map(|d| d.count()).unwrap_or(0)
}

fn main() {
    let ranges: Vec<usize> = std::env::var("OLIVIADB_RANGES").unwrap_or_else(|_| "1000".into()).split(',').filter_map(|x| x.parse().ok()).collect();
    let keys: usize = std::env::var("OLIVIADB_KEYS").ok().and_then(|v| v.parse().ok()).unwrap_or(2000);
    let tail = keys / 10;
    for &r in &ranges {
        let dir = std::env::temp_dir().join(format!("oliviadb-lsm-mem-{}-{r}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // One node for all ranges: a shared block cache (64 MiB), at most 1024 open table
        // files, a memtable budget of 256 MiB; each range a memtable quota of 1 MiB.
        let node = Node::new(64 << 20, 1024, 256 << 20);
        let opts = Options { memtable_bytes: 1 << 20, sync: false, node: Some(node.clone()), ..Options::default() };
        let base_rss = rss_kib();
        let base_fds = open_fds();
        let t = Instant::now();
        let mut dbs: Vec<Db> =
            (0..r).map(|i| Db::open(OsVfs::arc(), dir.join(format!("r{i:05}")).to_str().unwrap(), opts.clone(), Arc::new(SystemClock)).unwrap()).collect();
        let t_open = t.elapsed();
        let empty_rss = rss_kib();
        let t = Instant::now();
        let val = vec![0x5Au8; 100];
        for (i, db) in dbs.iter_mut().enumerate() {
            for b in 0..(keys / 100) {
                let ops: Vec<(Vec<u8>, Option<Vec<u8>>)> =
                    (0..100).map(|k| (format!("ns01/r{i:05}/cust{:08}/acct{:04}", b * 100 + k, k % 7).into_bytes(), Some(val.clone()))).collect();
                db.commit(&ops).unwrap();
            }
            db.flush().unwrap();
            let ops: Vec<(Vec<u8>, Option<Vec<u8>>)> = (0..tail).map(|k| (format!("ns01/r{i:05}/tail{k:08}").into_bytes(), Some(val.clone()))).collect();
            db.commit(&ops).unwrap();
        }
        let t_load = t.elapsed();
        // Touch one key per range so that each range has a block in cache.
        for (i, db) in dbs.iter().enumerate() {
            let _ = db.get(format!("ns01/r{i:05}/cust{:08}/acct{:04}", 5, 5).as_bytes(), u64::MAX).unwrap();
        }
        let full_rss = rss_kib();
        let fds = open_fds() - base_fds;
        let accounted: usize = dbs.iter().map(|d| d.mem_usage()).sum();
        let cache_used = node.cache_used();
        let open_files = node.open_files();
        let tables: usize = dbs.iter().map(|d| d.level_counts().iter().sum::<usize>()).sum();
        let t = Instant::now();
        drop(dbs);
        let dbs: Vec<Db> =
            (0..r).map(|i| Db::open(OsVfs::arc(), dir.join(format!("r{i:05}")).to_str().unwrap(), opts.clone(), Arc::new(SystemClock)).unwrap()).collect();
        let t_reopen = t.elapsed();
        drop(dbs);
        println!("ranges {r}, {keys} keys flushed + {tail} in memtable per range (keys ~40 B, values 100 B)");
        println!(
            "  open empty: {:.1} ms ({:.1} us per range); RSS +{} KiB ({:.1} KiB per range)",
            t_open.as_secs_f64() * 1e3,
            t_open.as_secs_f64() * 1e6 / r as f64,
            empty_rss.saturating_sub(base_rss),
            empty_rss.saturating_sub(base_rss) as f64 / r as f64
        );
        println!(
            "  load: {:.0} ms; reopen with recovery of the memtable tail: {:.0} ms ({:.0} us per range)",
            t_load.as_secs_f64() * 1e3,
            t_reopen.as_secs_f64() * 1e3,
            t_reopen.as_secs_f64() * 1e6 / r as f64
        );
        println!(
            "  loaded: RSS +{} KiB ({:.1} KiB per range); per range memtable + index {:.1} KiB; shared block cache {:.1} MiB",
            full_rss.saturating_sub(base_rss),
            full_rss.saturating_sub(base_rss) as f64 / r as f64,
            accounted as f64 / 1024.0 / r as f64,
            cache_used as f64 / 1048576.0
        );
        println!(
            "  tables {tables} ({:.2} per range); open table files {open_files} (cap 1024); descriptors {fds} ({:.2} per range: log, manifest, cached tables)",
            tables as f64 / r as f64,
            fds as f64 / r as f64
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
