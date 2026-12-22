// SPDX-License-Identifier: Apache-2.0
//! Where a dossier read's time goes, in process (no HTTP, no TLS): the benchmark's schema
//! and data (bench/bench.olv; a customer with 2 accounts of 100 transactions and a card),
//! and for a sample of customers each stage of `tree=true&each=100` measured on its own,
//! each stage including the ones before it:
//!
//! 1. the iterator: seek to the customer's key and step through its subtree (the merge
//!    over the memtable and every table that holds the range);
//! 2. + copying each key and value out (what `keys::children` returns);
//! 3. + parsing the key into its path (`steps_of`) and decoding the value by its layout;
//! 4. + writing the JSON (`render_into`, the general writer);
//! 5. instead of 3 and 4: the planned writer (`render_planned`, `native/fast.rs`);
//! 6. the whole read through `native::handle_reply`.
//!
//! Each stage also counts its heap allocations per node (a counting allocator in this
//! test build).
//!
//! Run: `cargo test --release -p oliviadb-server --lib probe -- --ignored --nocapture`
//! (OLIVIADB_PROBE_CUSTOMERS, default 2000; OLIVIADB_PROBE_REPS, default 20).

#![allow(clippy::needless_range_loop, clippy::collapsible_if)]

use super::*;
use crate::auth::{AuthConfig, Caller};
use crate::{AccessProfiles, App, MemoryOnly};
use oliviadb_mcp::{Core, Identity, Profile};
use oliviadb_memory::{Config, Memory};
use std::collections::HashMap;
use std::time::Instant;

/// Counts allocations (the probe's per-stage count; every other test of this crate runs
/// with it too, at the cost of one relaxed atomic add per allocation).
struct Counting;
static ALLOCS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Off while threads run at once: one counter written by every thread would itself be the
/// contention the multi-thread stage measures.
static COUNT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
unsafe impl std::alloc::GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: std::alloc::Layout) -> *mut u8 {
        if COUNT.load(std::sync::atomic::Ordering::Relaxed) {
            ALLOCS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        unsafe { std::alloc::System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: std::alloc::Layout) {
        unsafe { std::alloc::System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: std::alloc::Layout, n: usize) -> *mut u8 {
        if COUNT.load(std::sync::atomic::Ordering::Relaxed) {
            ALLOCS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        unsafe { std::alloc::System.realloc(p, l, n) }
    }
}
#[global_allocator]
static COUNTING: Counting = Counting;

const SCHEMA: &str = include_str!("../../../../../bench/bench.olv");

fn ts(k: u64) -> String {
    // Distinct, newest last; seconds within one day are enough for the probe.
    format!("2026-01-{:02}T{:02}:{:02}:00.000000Z", 1 + k / 1440 % 28, k / 60 % 24, k % 60)
}

/// User plus system CPU time of this process, in seconds (getrusage(2), RUSAGE_SELF = 0:
/// two timevals then 14 longs; a timeval's microseconds read from its low 32 bits, which
/// holds on 64-bit Linux and macOS).
#[cfg(unix)]
fn cpu_seconds() -> f64 {
    unsafe extern "C" {
        fn getrusage(who: i32, usage: *mut [i64; 18]) -> i32;
    }
    let mut ru = [0i64; 18];
    unsafe { getrusage(0, &mut ru) };
    let tv = |i: usize| ru[i] as f64 + (ru[i + 1] as i32) as f64 * 1e-6;
    tv(0) + tv(2)
}

/// User plus kernel CPU time of this process, in seconds: GetProcessTimes, whose FILETIMEs
/// count 100-nanosecond units.
#[cfg(windows)]
fn cpu_seconds() -> f64 {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut std::ffi::c_void;
        fn GetProcessTimes(p: *mut std::ffi::c_void, creation: *mut u64, exit: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
    }
    let (mut c, mut e, mut k, mut u) = (0u64, 0u64, 0u64, 0u64);
    unsafe { GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u) };
    (k + u) as f64 * 1e-7
}

#[test]
#[ignore]
fn probe_dossier_stages() {
    let n: u64 = std::env::var("OLIVIADB_PROBE_CUSTOMERS").ok().and_then(|s| s.parse().ok()).unwrap_or(2000);
    let reps: usize = std::env::var("OLIVIADB_PROBE_REPS").ok().and_then(|s| s.parse().ok()).unwrap_or(20);
    let d = std::env::temp_dir().join(format!("oliviadb-probe-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mut cfg = Config::new(&d, oliviadb_testkit::key("master-3"));
    // One block cache of this many MiB for every tree, as the benchmark's server
    // (OLIVIADB_CACHE_MB 512); default: each tree its own.
    cfg.cache_bytes = std::env::var("OLIVIADB_PROBE_CACHE_MB").ok().and_then(|s| s.parse::<usize>().ok()).map(|m| m << 20);
    let mem = Arc::new(Memory::open(cfg).unwrap());
    let app = App::new(Core::new(mem.clone()), AuthConfig { jwt: None, api_keys: vec![] }, Arc::new(MemoryOnly))
        .with_profiles(AccessProfiles::new(oliviadb_schema::load(SCHEMA).unwrap(), false).unwrap())
        .with_native_data()
        .unwrap();
    let caller = Caller {
        key_id: None,
        identity: Identity { tenant: "bench".into(), principal: "bench".into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] },
        user: None,
        attrs: HashMap::new(),
        method: "api-key",
    };
    let none = BTreeMap::new();
    let t = Instant::now();
    for i in 0..n {
        let cu = format!("C{i:011}");
        let mut ops = vec![json!({"op": "insert", "path": format!("Customer/{cu}"), "fields": {"name": format!("Customer {i}"), "branch": "B001"}})];
        for j in 0..2u64 {
            let ap = format!("Customer/{cu}/Account/A{i:011}-{j}");
            ops.push(json!({"op": "insert", "path": ap, "fields": {"currency": "EUR", "balance": "10000.00"}}));
            for k in 0..100u64 {
                let amt = format!("{}.{:02}", (i * 31 + j * 17 + k * 13) % 500 + 1, k % 100);
                ops.push(json!({"op": "insert", "path": format!("{ap}/Txn/{},{k}", keys::pct_encode(&ts(k))),
                    "fields": {"amount": amt, "merchant": format!("M{:06}", (i + k) % 5000), "note": format!("payment {k}")}}));
            }
        }
        ops.push(json!({"op": "insert", "path": format!("Customer/{cu}/Card/4{i:015}"), "fields": {"account": format!("A{i:011}-0")}}));
        let body = json!({ "ops": ops }).to_string();
        handle_reply(&app, &caller, "POST", "/v1/txn", &none, body.as_bytes()).unwrap().unwrap();
    }
    eprintln!("probe: loaded {n} customers in {:.1} s", t.elapsed().as_secs_f64());
    let native = app.native.clone().unwrap();
    // The listing index the schema declares on Customer is built (as the server's
    // maintenance pass builds it).
    native.maintain().unwrap();
    let agg = &native.aggs["Customer"];
    let sample: Vec<u64> = (0..200).map(|k| k * n / 200).collect();
    let q: BTreeMap<String, String> = [("tree".to_string(), "true".to_string()), ("each".to_string(), "100".to_string())].into_iter().collect();
    let view = native.view(&app, &caller).unwrap();
    let d_all = Decision { allowed: true, observed: false, reason: String::new(), fields: None, except: vec![], status: 200, limit: None, txn: None };

    for (label, compact) in [("as loaded (memtable and the tables flushed so far)", false), ("after a full compaction", true)] {
        if compact {
            mem.state.with_tree(|db| {
                db.flush().unwrap();
                db.compact_all().unwrap();
            });
        }
        let chk = mem.state.with_tree(|db| db.check());
        // The tree's entries and the sampled prefixes, for a scan of the same data elsewhere
        // (OLIVIADB_PROBE_DUMP: a file of [u32 LE key length][key][u32 LE value length][value]).
        if compact && let Ok(path) = std::env::var("OLIVIADB_PROBE_DUMP") {
            let mut f = Vec::new();
            mem.state.native_read(|db, vis| {
                let txn = Txn::new(vis);
                let mut it = txn.iter(db);
                it.seek(b"").unwrap();
                while it.valid() {
                    for x in [it.key(), it.value()] {
                        f.extend_from_slice(&(x.len() as u32).to_le_bytes());
                        f.extend_from_slice(x);
                    }
                    it.next().unwrap();
                }
            });
            std::fs::write(&path, &f).unwrap();
            let mut p = Vec::new();
            for (i, &c) in sample.iter().enumerate() {
                let (_, ps, _) = native.parse(&format!("Customer/C{c:011}"), false).unwrap();
                let k = mem.state.native_read(|db, vis| {
                    let mut src = Snap { db, txn: Txn::new(vis) };
                    let (steps, _) = agg.resolve(&mut src, "bench", &ps, false).unwrap();
                    agg.key("bench", &steps).unwrap()
                });
                let _ = i;
                p.extend_from_slice(&(k.len() as u32).to_le_bytes());
                p.extend_from_slice(&k);
            }
            std::fs::write(format!("{path}.prefixes"), &p).unwrap();
            eprintln!("probe: dumped {} bytes of entries to {path}", f.len());
        }
        // Key prefix of each sampled customer.
        let prefixes: Vec<Vec<u8>> = sample
            .iter()
            .map(|&i| {
                let (_, ps, _) = native.parse(&format!("Customer/C{i:011}"), false).unwrap();
                mem.state.native_read(|db, vis| {
                    let mut src = Snap { db, txn: Txn::new(vis) };
                    let (steps, _) = agg.resolve(&mut src, "bench", &ps, false).unwrap();
                    agg.key("bench", &steps).unwrap()
                })
            })
            .collect();
        let mut nodes = 0usize;
        let mut bytes = 0usize;
        let mut times = [0f64; 7];
        let mut allocs = [0u64; 7];
        let mut plans = fast::Plans::default();
        for r in 0..reps {
            for (s, pre) in prefixes.iter().enumerate() {
                let ns = agg.ns("bench").len();
                // 1-4 inside one snapshot, each stage on its own pass.
                mem.state.native_read(|db, vis| {
                    for stage in 0..6 {
                        let a0 = ALLOCS.load(std::sync::atomic::Ordering::Relaxed);
                        let t = Instant::now();
                        let txn = Txn::new(vis);
                        let mut it = txn.iter(db);
                        it.seek(pre).unwrap();
                        let mut src = Snap { db, txn: Txn::new(vis) };
                        let mut out: Vec<u8> = Vec::with_capacity(64 << 10);
                        let mut count = 0;
                        let mut sink = 0usize;
                        while it.valid() && it.key().starts_with(pre) {
                            count += 1;
                            match stage {
                                0 => sink += it.key().len() + it.value().len(),
                                _ => {
                                    let (k, v) = (it.key().to_vec(), it.value().to_vec());
                                    if stage >= 2 {
                                        let steps = agg.steps_of(&k[ns..]).unwrap();
                                        if stage == 2 {
                                            sink += steps.len();
                                        } else if stage == 3 {
                                            if let Ok(Opened::Fields(f, _)) = native.open_value(&mut src, agg, "bench", &k, &v, true) {
                                                sink += f.len();
                                            }
                                        } else if stage == 4 {
                                            native.render_into(&mut out, &view, &mut src, agg, &steps, &k, &v, &d_all, None).unwrap();
                                        } else {
                                            native.render_planned(&mut plans, &mut out, &view, &mut src, agg, &steps, None, &k, &v, &d_all, None).unwrap();
                                        }
                                    }
                                    sink += k.len() + v.len();
                                }
                            }
                            it.next().unwrap();
                        }
                        std::hint::black_box((sink, &out));
                        times[stage] += t.elapsed().as_secs_f64();
                        allocs[stage] += ALLOCS.load(std::sync::atomic::Ordering::Relaxed) - a0;
                        if r == 0 && stage == 0 {
                            nodes += count;
                        }
                    }
                });
                let a0 = ALLOCS.load(std::sync::atomic::Ordering::Relaxed);
                let t = Instant::now();
                let (_, rep) = handle_reply(&app, &caller, "GET", &format!("/v1/aggregates/Customer/C{:011}", sample[s]), &q, b"").unwrap().unwrap();
                times[6] += t.elapsed().as_secs_f64();
                allocs[6] += ALLOCS.load(std::sync::atomic::Ordering::Relaxed) - a0;
                if r == 0 {
                    if let Reply::Raw(b) = rep {
                        bytes += b.len();
                    }
                }
            }
        }
        let per = |x: f64| x * 1e9 / (reps * nodes) as f64;
        eprintln!(
            "probe {label}: {} tables ({} entries in tables, {} in memtables); {} customers sampled, {:.1} entries each, response {:.0} bytes each",
            chk.tables,
            chk.entries,
            chk.memtable_entries,
            sample.len(),
            nodes as f64 / sample.len() as f64,
            bytes as f64 / sample.len() as f64
        );
        let names = [
            "1 iterator (seek + next over the subtree)",
            "2 + copy key and value",
            "3 + parse the key into its path (steps_of)",
            "4 + decode the value by its layout (open_value)",
            "5 + write JSON (render_into, decoding again)",
            "5' 3 + write JSON planned (render_planned)",
            "6 whole read (handle_reply)",
        ];
        let pa = |x: u64| x as f64 / (reps * nodes) as f64;
        for (k, nm) in names.iter().enumerate() {
            let (delta, adelta) = match k {
                0 | 6 => (per(times[k]), pa(allocs[k])),
                4 | 5 => (per(times[k]) - per(times[2]), pa(allocs[k]) - pa(allocs[2])),
                _ => (per(times[k]) - per(times[k - 1]), pa(allocs[k]) - pa(allocs[k - 1])),
            };
            eprintln!(
                "  {nm:45} {:8.0} ns/node cumulative {:8.0} this stage | allocations/node {:6.1} cumulative {:6.1} this stage",
                per(times[k]),
                delta,
                pa(allocs[k]),
                adelta
            );
        }
        // The benchmark's page: 50 customers after a sampled one (a listing of roots: one
        // seek past each root's subtree).
        let pq = |c: u64| -> BTreeMap<String, String> {
            [("limit".to_string(), "50".to_string()), ("after".to_string(), format!("C{c:011}"))].into_iter().collect()
        };
        let t = Instant::now();
        let mut listed = 0usize;
        for _ in 0..reps {
            for &c in &sample {
                let (_, rep) = handle_reply(&app, &caller, "GET", "/v1/aggregates/Customer", &pq(c), b"").unwrap().unwrap();
                if let Reply::Raw(b) = rep {
                    listed += b.windows(9).filter(|w| w == b"\"type\":\"C").count();
                }
            }
        }
        eprintln!("  page of 50 customers (handle_reply)            {:8.0} ns per listed customer", t.elapsed().as_secs_f64() * 1e9 / listed.max(1) as f64);
        // The page op broken down, per page of 50 (each line on its own pass):
        // a. the listing alone (keys::children: a seek past each customer's subtree);
        // b. the whole JSON answer (handle_reply, above);
        // c. the whole answer in rows (get_rows, the native protocol's GET, frames dropped).
        let cty = agg.types.iter().position(|t| t.name == "Customer").unwrap();
        let base = agg.level_prefix("bench", &[], cty, &[]).unwrap();
        let nsl = agg.ns("bench").len();
        let pages = (reps * sample.len()) as f64;
        let a0 = ALLOCS.load(std::sync::atomic::Ordering::Relaxed);
        let t = Instant::now();
        let mut kv = 0usize;
        for _ in 0..reps {
            for pre in &prefixes {
                mem.state.native_read(|db, vis| {
                    let txn = Txn::new(vis);
                    let page =
                        keys::children(&mut keys::ReadView::Tree(Snap { db, txn }), agg, nsl, &base, None, 1, Some(pre.as_slice()), None, 50, false).unwrap();
                    kv += page.len();
                });
            }
        }
        let la = (ALLOCS.load(std::sync::atomic::Ordering::Relaxed) - a0) as f64 / pages;
        eprintln!(
            "  page a: listing only (keys::children)      {:8.1} us per page ({:.1} roots, {:.0} allocations)",
            t.elapsed().as_secs_f64() * 1e6 / pages,
            kv as f64 / pages,
            la
        );
        // e. the directory design's read: the same 50 roots' values by point reads (their keys
        // gathered once beforehand), against a.
        let mut listed_keys: Vec<Vec<Vec<u8>>> = vec![];
        for pre in &prefixes {
            mem.state.native_read(|db, vis| {
                let txn = Txn::new(vis);
                let page =
                    keys::children(&mut keys::ReadView::Tree(Snap { db, txn }), agg, nsl, &base, None, 1, Some(pre.as_slice()), None, 50, false).unwrap();
                listed_keys.push(page.into_iter().map(|(k, _)| k).collect());
            });
        }
        let t = Instant::now();
        let mut got = 0usize;
        for _ in 0..reps {
            for ks in &listed_keys {
                mem.state.native_read(|db, vis| {
                    let txn = Txn::new(vis);
                    for k in ks {
                        got += txn.get(db, k).unwrap().map_or(0, |v| v.len().min(1));
                    }
                });
            }
        }
        eprintln!(
            "  page e: 50 point reads of the listed roots  {:8.1} us per page ({:.1} found)",
            t.elapsed().as_secs_f64() * 1e6 / pages,
            got as f64 / pages
        );
        let t = Instant::now();
        let a0 = ALLOCS.load(std::sync::atomic::Ordering::Relaxed);
        for _ in 0..reps {
            for &c in &sample {
                handle_reply(&app, &caller, "GET", "/v1/aggregates/Customer", &pq(c), b"").unwrap().unwrap();
            }
        }
        let ja = (ALLOCS.load(std::sync::atomic::Ordering::Relaxed) - a0) as f64 / pages;
        eprintln!("  page b: whole answer, JSON (handle_reply)  {:8.1} us per page ({:.0} allocations)", t.elapsed().as_secs_f64() * 1e6 / pages, ja);
        let descs = std::sync::Mutex::new(rows::Descs::new(1024));
        let mut fb = 0usize;
        let t = Instant::now();
        let a0 = ALLOCS.load(std::sync::atomic::Ordering::Relaxed);
        for _ in 0..reps {
            for &c in &sample {
                let mut emit = |f: Vec<u8>| {
                    fb += f.len();
                    true
                };
                let mut out = rows::RowsOut::new(1, &descs, 1 << 20, &mut emit);
                get_rows(&app, &caller, "Customer", &pq(c), &mut out).unwrap();
                out.release();
            }
        }
        let ra = (ALLOCS.load(std::sync::atomic::Ordering::Relaxed) - a0) as f64 / pages;
        eprintln!(
            "  page c: whole answer, rows (get_rows)      {:8.1} us per page ({:.0} allocations, {:.0} bytes)",
            t.elapsed().as_secs_f64() * 1e6 / pages,
            ra,
            fb as f64 / pages
        );
        // c'. the same with the listing index off: the listing over the nodes.
        super::LISTING_INDEX_OFF.store(true, std::sync::atomic::Ordering::Relaxed);
        let t = Instant::now();
        for _ in 0..reps {
            for &c in &sample {
                let mut emit = |_f: Vec<u8>| true;
                let mut out = rows::RowsOut::new(1, &descs, 1 << 20, &mut emit);
                get_rows(&app, &caller, "Customer", &pq(c), &mut out).unwrap();
                out.release();
            }
        }
        super::LISTING_INDEX_OFF.store(false, std::sync::atomic::Ordering::Relaxed);
        eprintln!("  page c': rows, listing index off             {:8.1} us per page", t.elapsed().as_secs_f64() * 1e6 / pages);
        // d. c on several threads at once (the benchmark's server has 4 CPUs and 16 clients):
        // process CPU time per page, from getrusage, against the single-thread figure.
        // The benchmark's range: an account's transactions of a window (8 of its 100), newest
        // first in pages of 16 from after the window's end, as the benchmark reads them
        // without an end bound (rows, until a transaction older than the window); then with
        // `to` (the window's start: one request, the window's nodes only).
        for with_to in [false, true] {
            let descs = std::sync::Mutex::new(rows::Descs::new(1024));
            let t = Instant::now();
            let (mut ops, mut reqs, mut nodes_seen) = (0usize, 0usize, 0usize);
            for _ in 0..reps {
                for (s, &c) in sample.iter().enumerate() {
                    let j = (s * 11) % 90;
                    let path = format!("Customer/C{c:011}/Account/A{c:011}-{}/Txn", s % 2);
                    let mut q: BTreeMap<String, String> = [
                        ("limit".to_string(), "16".to_string()),
                        // Txn is `unique` (bench/bench.olv, since #247), so it has no ~ordinal.
                        ("after".to_string(), format!("{},2147483647", keys::pct_encode(&ts(j as u64 + 8)))),
                    ]
                    .into_iter()
                    .collect();
                    if with_to {
                        q.insert("to".to_string(), keys::pct_encode(&ts(j as u64)));
                    }
                    let mut f = 0usize;
                    let mut emit = |b: Vec<u8>| {
                        f += b.len();
                        true
                    };
                    let mut out = rows::RowsOut::new(1, &descs, 1 << 20, &mut emit);
                    get_rows(&app, &caller, &path, &q, &mut out).unwrap();
                    out.release();
                    nodes_seen += f;
                    reqs += 1;
                    ops += 1;
                }
            }
            eprintln!(
                "  range{}: {:8.1} us per op ({:.1} requests per op, {:.0} bytes)",
                if with_to { " with to" } else { "        " },
                t.elapsed().as_secs_f64() * 1e6 / ops as f64,
                reqs as f64 / ops as f64,
                nodes_seen as f64 / ops as f64
            );
        }
        // OLIVIADB_PROBE_SPIN=<seconds>: 16 threads of page reads for that long first (for a
        // sampling profiler attached to this process).
        if let Some(secs) = std::env::var("OLIVIADB_PROBE_SPIN").ok().and_then(|s| s.parse::<u64>().ok()) {
            eprintln!("  spinning 16 threads for {secs} s, pid {}", std::process::id());
            let end = Instant::now() + std::time::Duration::from_secs(secs);
            std::thread::scope(|sc| {
                for th in 0..16usize {
                    let (app, caller, sample, pq) = (&app, &caller, &sample, &pq);
                    sc.spawn(move || {
                        let descs = std::sync::Mutex::new(rows::Descs::new(1024));
                        let mut k = th;
                        while Instant::now() < end {
                            let c = sample[k % sample.len()];
                            k += 7;
                            let mut emit = |_f: Vec<u8>| true;
                            let mut out = rows::RowsOut::new(1, &descs, 1 << 20, &mut emit);
                            get_rows(app, caller, "Customer", &pq(c), &mut out).unwrap();
                            out.release();
                        }
                    });
                }
            });
        }
        COUNT.store(false, std::sync::atomic::Ordering::Relaxed);
        for threads in [1usize, 4, 16] {
            let cpu0 = cpu_seconds();
            let t = Instant::now();
            let per_thread = (reps * sample.len()).div_ceil(threads);
            std::thread::scope(|sc| {
                for th in 0..threads {
                    let (app, caller, sample, pq) = (&app, &caller, &sample, &pq);
                    sc.spawn(move || {
                        let descs = std::sync::Mutex::new(rows::Descs::new(1024));
                        for k in 0..per_thread {
                            let c = sample[(k * 7 + th * 13) % sample.len()];
                            let mut emit = |_f: Vec<u8>| true;
                            let mut out = rows::RowsOut::new(1, &descs, 1 << 20, &mut emit);
                            get_rows(app, caller, "Customer", &pq(c), &mut out).unwrap();
                            out.release();
                        }
                    });
                }
            });
            let n = (per_thread * threads) as f64;
            eprintln!(
                "  page d: rows on {threads:2} threads                {:8.1} us CPU per page, {:8.0} pages/s",
                (cpu_seconds() - cpu0) * 1e6 / n,
                n / t.elapsed().as_secs_f64()
            );
        }
        COUNT.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}
