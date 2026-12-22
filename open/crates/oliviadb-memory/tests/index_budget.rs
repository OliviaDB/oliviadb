// SPDX-License-Identifier: Apache-2.0
//! The recall index's memory bound (spec memory-index.md, requirement 1): with a budget B,
//! a store holding five times as many episodes as the in-memory index of c111746 needed B
//! for (it held about 5.6 KB per episode: text, postings, vector, node) keeps the index's
//! resident bytes within B, and the process's resident set grows by no more than B plus the
//! trees' own bounds (block cache, memtables) and a fixed slack, while recalls keep reading.
//! Its own process (a test binary of its own), so that the counts are this test's.
//!
//! What is measured is the heap in use (a counting allocator: bytes allocated and not yet
//! freed), not the resident set: the platform allocator keeps freed large blocks (the
//! trees' table and compaction buffers) mapped for reuse, which on macOS made the resident
//! set grow by hundreds of MiB while the heap in use stayed within the bound (vmmap: "Malloc
//! Large (empty)"). The resident set is printed beside it.

use oliviadb_core::clock::SystemClock;
use oliviadb_core::vfs::OsVfs;
use oliviadb_core::{Db, Node, Options};
use oliviadb_memory::*;
use std::sync::Arc;

const MIB: usize = 1 << 20;

struct Counting;
static LIVE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static PEAK: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

unsafe impl std::alloc::GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: std::alloc::Layout) -> *mut u8 {
        let now = LIVE.fetch_add(l.size(), std::sync::atomic::Ordering::Relaxed) + l.size();
        PEAK.fetch_max(now, std::sync::atomic::Ordering::Relaxed);
        unsafe { std::alloc::System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: std::alloc::Layout) {
        LIVE.fetch_sub(l.size(), std::sync::atomic::Ordering::Relaxed);
        unsafe { std::alloc::System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: std::alloc::Layout, n: usize) -> *mut u8 {
        LIVE.fetch_add(n, std::sync::atomic::Ordering::Relaxed);
        LIVE.fetch_sub(l.size(), std::sync::atomic::Ordering::Relaxed);
        unsafe { std::alloc::System.realloc(p, l, n) }
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

fn live() -> usize {
    LIVE.load(std::sync::atomic::Ordering::Relaxed)
}

/// The resident set as `ps` reports it, for the printout only (nothing is asserted on it); 0 where there is no such
/// `ps` (Windows).
fn rss_bytes() -> usize {
    let out = std::process::Command::new("ps").args(["-o", "rss=", "-p", &std::process::id().to_string()]).output();
    out.ok().and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse::<usize>().ok()).unwrap_or(0) * 1024
}

/// Wait until both trees have no flush, compaction or waiting memtable.
fn quiesce(m: &Memory) {
    for durable in [true, false] {
        m.with_tree(durable, |d| d.wait_background()).unwrap();
    }
}

#[test]
fn five_times_the_budget_of_episodes_stays_within_it() {
    let budget = 16 * MIB;
    let cache = 4 * MIB;
    let memtable = MIB;
    // c111746's index: ~5.6 KB per episode; five times the budget's worth of episodes.
    let episodes = 5 * budget / 5600;
    let d = std::env::temp_dir().join(format!("oliviadb-ixbudget-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let node = Node::new(cache, 256, usize::MAX);
    // Every background term of the heap bound is set here, so that the bound follows from
    // the options and not from how far the background threads lag (under a loaded host the
    // flush and a compaction run at the same time as the memtables fill): per tree at most
    // one active and `max_imm` waiting memtables, one table a flush builds (a memtable's
    // worth) and one output table of a compaction (`table_target`).
    let max_imm = 1;
    let table_target = memtable;
    let opts = Options {
        sync: false,
        memtable_bytes: memtable,
        max_immutable_memtables: max_imm,
        table_target_bytes: table_target,
        node: Some(node),
        ..Options::default()
    };
    let open = |t: &str| Db::open(OsVfs::arc(), d.join(t).to_str().unwrap(), opts.clone(), Arc::new(SystemClock)).unwrap();
    let mut c = Config::new(&d, oliviadb_testkit::key("master-8"));
    c.index_budget_bytes = budget;
    c.allow_format_upgrade = true; // trees written without a mark
    let m = Memory::open_with_trees(c, open("durable"), open("session")).unwrap();
    let words = ["harbour", "violin", "orchard", "ledger", "glacier", "pepper", "canyon", "lantern", "meadow", "quartz"];
    let q = |text: &str| Recall {
        tenant: "acme".into(),
        principal: "agent".into(),
        teams: vec![],
        thread: None,
        query: text.into(),
        budget: 500,
        min_ts: None,
        known_at: None,
        valid_at: None,
        already: vec![],
        alternatives: false,
    };
    let mut base = 0;
    let mut peak_resident = 0;
    for i in 0..episodes {
        let text = format!(
            "Note {i}: the {} of {} near the {} was checked by person-{} together with the {} and the {} team; a long enough body of text to look like a conversation turn about item {i}.",
            words[i % 10],
            words[(i / 10) % 10],
            words[(i / 100) % 10],
            i % 97,
            words[(i * 7) % 10],
            words[(i * 3) % 10]
        );
        m.remember(&Remember {
            tenant: "acme".into(),
            principal: "agent".into(),
            thread: format!("t{}", i % 50),
            step_id: format!("s{i}"),
            text,
            at_ms: None,
            entities: vec![format!("person-{}", i % 97)],
            claims: vec![],
            durability: Durability::Session,
            visibility: Visibility::Tenant,
        })
        .unwrap();
        if i % 2000 == 0 && std::env::var("IXB_TRACE").is_ok() {
            let t = m.with_tree(false, |d| (d.level_counts(), d.mem_usage(), d.immutable_memtables(), d.stats.flushes, d.stats.compactions));
            eprintln!(
                "{i}: heap {:.1} MiB rss {:.1} MiB index {:.1} MiB session {t:?}",
                live() as f64 / MIB as f64,
                rss_bytes() as f64 / MIB as f64,
                m.index_resident_bytes() as f64 / MIB as f64
            );
        }
        if i % 200 == 0 && std::env::var("IXB_NORECALL").is_err() {
            m.recall(&q(&format!("{} {} person-{}", words[i % 10], words[(i / 7) % 10], i % 97))).unwrap();
            peak_resident = peak_resident.max(m.index_resident_bytes());
        }
        if i == 2000 {
            // After the trees' memtables and cache have filled once, with no background
            // work in flight (the same state as the final measurement).
            quiesce(&m);
            base = live();
        }
    }
    for w in words {
        m.recall(&q(w)).unwrap();
        peak_resident = peak_resident.max(m.index_resident_bytes());
    }
    quiesce(&m);
    let grown = live().saturating_sub(base);
    let rss = rss_bytes();
    let per_tree = (1 + max_imm) * memtable + memtable + table_target;
    let allowed = budget + cache + 2 * per_tree + 16 * MIB;
    eprintln!(
        "{episodes} episodes; index resident at most {:.1} MiB (budget {} MiB); heap in use grew {:.1} MiB after episode 2000, peak {:.1} MiB (allowed {} MiB; c111746's index alone: about {:.0} MiB); resident set {:.0} MiB",
        peak_resident as f64 / MIB as f64,
        budget / MIB,
        grown as f64 / MIB as f64,
        PEAK.load(std::sync::atomic::Ordering::Relaxed) as f64 / MIB as f64,
        allowed / MIB,
        (episodes * 5600) as f64 / MIB as f64,
        rss as f64 / MIB as f64
    );
    assert!(peak_resident <= budget, "index resident {peak_resident} over the budget {budget}");
    assert!(grown <= allowed, "heap in use grew {grown} bytes, more than {allowed}");
    // Transients included (a compaction holds one output table and its input blocks).
    let peak = PEAK.load(std::sync::atomic::Ordering::Relaxed);
    assert!(peak <= allowed, "heap in use peaked at {peak} bytes, more than {allowed}");
    drop(m);
    let _ = std::fs::remove_dir_all(&d);
}
