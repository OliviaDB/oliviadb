// SPDX-License-Identifier: Apache-2.0
//! Latency of single reads of agent state beside one client that lists a large namespace
//! (OliviaDB/oliviadb#1025), in process: N items in one namespace, 16 threads reading single
//! items, alone, beside a listing in pages and beside a search whose filter matches nothing
//! (it reads every item in one call), each without and with one client that writes all the
//! time. `cargo run --release -p oliviadb-memory --example
//! state_read_beside_listing [items] [seconds]` (default 100 000 and 20).

use oliviadb_core::otx::TxPolicy;
use oliviadb_memory::crypto::KeyStore;
use oliviadb_memory::state::{Put, Search};
use oliviadb_memory::*;
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

const READERS: usize = 16;

fn main() {
    let mut args = std::env::args().skip(1).map(|a| a.parse::<u64>().expect("a number"));
    let items = args.next().unwrap_or(100_000);
    let seconds = args.next().unwrap_or(20);
    let dir = std::env::temp_dir().join(format!("oliviadb-state-listing-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let master = KeyStore::master_from_file(&dir.join("master.key")).unwrap();
    let mem = Arc::new(Memory::open(Config::new(dir.join("memory"), master)).unwrap());
    let ns = vec!["big".to_string()];
    let put = Put { index: Some(vec![]), ..Put::default() };
    for from in (0..items).step_by(500) {
        mem.state
            .transact("acme", "ops", TxPolicy::default(), |tx| {
                for i in from..(from + 500).min(items) {
                    tx.put(&ns, &format!("item{i:08}"), json!({"n": i, "note": "a note of some length for one item"}), &put)?;
                }
                Ok(())
            })
            .unwrap();
    }
    println!("{items} items; {READERS} readers; {seconds} s each");
    println!(
        "beside           reads/s      p50 us      p95 us      p99 us      max us   list calls   slowest call ms    writes/s  write p50 us  write p99 us  write max us"
    );
    for (beside, writing) in ["nothing", "listing", "search"].iter().flat_map(|b| [(*b, false), (*b, true)]) {
        let stop = Arc::new(AtomicBool::new(false));
        let calls = Arc::new(AtomicU64::new(0));
        let slowest = Arc::new(AtomicU64::new(0));
        let lister = (beside != "nothing").then(|| {
            let (mem, stop, calls, slowest, ns) = (mem.clone(), stop.clone(), calls.clone(), slowest.clone(), ns.clone());
            std::thread::spawn(move || {
                let all = Search { prefix: ns.clone(), filter: [("n".to_string(), json!(-1))].into(), limit: 10, ..Search::default() };
                let mut after: Option<String> = None;
                while !stop.load(Ordering::Relaxed) {
                    let started = Instant::now();
                    if beside == "listing" {
                        after = mem.state.list_page("acme", "ops", &ns, after.as_deref(), 1000, false).unwrap().next;
                    } else {
                        assert!(mem.state.search("acme", "ops", &all).unwrap().is_empty());
                    }
                    calls.fetch_add(1, Ordering::Relaxed);
                    slowest.fetch_max(started.elapsed().as_millis() as u64, Ordering::Relaxed);
                }
            })
        });
        let writer = writing.then(|| {
            let (mem, stop) = (mem.clone(), stop.clone());
            std::thread::spawn(move || {
                let ns = vec!["written".to_string()];
                let mut took = vec![];
                while !stop.load(Ordering::Relaxed) {
                    let started = Instant::now();
                    let key = format!("w{}", took.len() % 1000);
                    mem.state.put("acme", "ops", &ns, &key, json!({"n": took.len()}), &Put { index: Some(vec![]), ..Put::default() }).unwrap();
                    took.push(started.elapsed().as_micros() as u64);
                }
                took.sort_unstable();
                took
            })
        });
        let until = Instant::now() + Duration::from_secs(seconds);
        let readers: Vec<_> = (0..READERS as u64)
            .map(|r| {
                let (mem, ns) = (mem.clone(), ns.clone());
                std::thread::spawn(move || {
                    let mut took = vec![];
                    let mut i = r * 7919;
                    while Instant::now() < until {
                        i = (i * 1_103_515_245 + 12_345) % (1 << 31);
                        let key = format!("item{:08}", i % items);
                        let started = Instant::now();
                        assert!(mem.state.get("acme", "ops", &ns, &key).unwrap().is_some());
                        took.push(started.elapsed().as_micros() as u64);
                    }
                    took
                })
            })
            .collect();
        let mut took: Vec<u64> = readers.into_iter().flat_map(|t| t.join().unwrap()).collect();
        stop.store(true, Ordering::Relaxed);
        if let Some(t) = lister {
            t.join().unwrap();
        }
        let written = writer.map(|t| t.join().unwrap()).unwrap_or_default();
        let write = |p: usize| written.get((written.len().saturating_sub(1)) * p / 100).copied().unwrap_or(0);
        took.sort_unstable();
        let at = |p: usize| took[(took.len() - 1) * p / 100];
        println!(
            "{:<15} {:>8} {:>11} {:>11} {:>11} {:>11} {:>12} {:>17} {:>11} {:>13} {:>13} {:>13}",
            format!("{beside}{}", if writing { "+writes" } else { "" }),
            took.len() as u64 / seconds,
            at(50),
            at(95),
            at(99),
            took[took.len() - 1],
            calls.load(Ordering::Relaxed),
            slowest.load(Ordering::Relaxed),
            written.len() as u64 / seconds,
            write(50),
            write(99),
            write(100)
        );
    }
    drop(mem);
    let _ = std::fs::remove_dir_all(&dir);
}
