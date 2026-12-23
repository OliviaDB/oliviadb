// SPDX-License-Identifier: Apache-2.0
//! The memory of one statement is bounded while its rows are built, and given back when it
//! ends: SQLSTATE 53200 out_of_memory (PostgreSQL 16 documentation, Appendix A). Measured
//! as the bytes allocated, by a counting allocator.
use oliviadb_sql::exec::Limits;
use oliviadb_sql::memsql;
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

struct Counting;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let now = LIVE.fetch_add(l.size(), SeqCst) + l.size();
        PEAK.fetch_max(now, SeqCst);
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        LIVE.fetch_sub(l.size(), SeqCst);
        unsafe { System.dealloc(p, l) }
    }
}

#[global_allocator]
static A: Counting = Counting;

const MIB: usize = 1 << 20;

/// Ten rows of 1000 characters each.
fn ten() -> String {
    let v = "x".repeat(1000);
    format!("(VALUES {})", vec![format!("('{v}')"); 10].join(", "))
}

#[test]
fn a_statements_memory_is_bounded_and_given_back() {
    let d = std::env::temp_dir().join(format!("oliviadb-stmt-mem-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(oliviadb_memory::Memory::open(oliviadb_memory::Config::new(&d, oliviadb_testkit::key("master-mem"))).unwrap());
    let v = oliviadb_memory::Viewer { tenant: "acme".into(), principal: "a".into(), teams: vec![] };
    let limits = Limits { scan_rows: None, timeout_ms: Some(60_000) };
    // A smaller limit than the default, so that the test itself stays small.
    oliviadb_sql::meter::set_limits(Some(256 * MIB), None);
    let mut s = memsql::session(mem, v, oliviadb_memory::Policy::allow_all(), Default::default(), None, None, limits);
    let from = |t: &str, n: usize| (0..n).map(|i| format!("{t} v{i}(x{i})")).collect::<Vec<_>>().join(", ");
    // 100,000 joined rows of 5,000 bytes each.
    let cross = format!("SELECT 1 FROM {}", from(&ten(), 5));
    // Twenty derived tables of 10,000 rows of 4,000 bytes each, all held before the join.
    let inner = format!("(SELECT v0.x0 AS a, v1.x1 AS b, v2.x2 AS c, v3.x3 AS e FROM {})", from(&ten(), 4));
    let tables = (0..20).map(|i| format!("{inner} d{i}")).collect::<Vec<_>>().join(", ");
    let derived = format!("SELECT 1 FROM {tables} WHERE false");
    for (tag, q) in [("join", cross), ("derived", derived)] {
        let before = LIVE.load(SeqCst);
        PEAK.store(before, SeqCst);
        let r = memsql::run(&mut s, &q, 10).map(|_| ());
        let (peak, after) = (PEAK.load(SeqCst) - before, LIVE.load(SeqCst).saturating_sub(before));
        let e = r.expect_err(tag);
        assert!(e.starts_with("53200:") && e.contains("statement_memory_bytes"), "{tag}: {e}");
        assert!(peak < 400 * MIB, "{tag}: {} MiB at the peak", peak / MIB);
        assert!(after < MIB, "{tag}: {after} bytes not given back");
        // The session goes on.
        memsql::run(&mut s, "SELECT 1", 10).unwrap();
    }
    // Only a large statement gives the allocator's free memory back (the hook), on its thread.
    static RELEASED: AtomicUsize = AtomicUsize::new(0);
    oliviadb_sql::meter::set_release_hook(|| {
        RELEASED.fetch_add(1, SeqCst);
    });
    oliviadb_sql::meter::release(); // the refused statements above held more than 64 MiB
    assert_eq!(RELEASED.load(SeqCst), 1);
    memsql::run(&mut s, "SELECT 1", 10).unwrap();
    oliviadb_sql::meter::release();
    assert_eq!(RELEASED.load(SeqCst), 1);
    // The limit of all statements together.
    oliviadb_sql::meter::set_limits(None, Some(4 * MIB));
    let e = memsql::run(&mut s, &format!("SELECT 1 FROM {}", from(&ten(), 4)), 10).map(|_| ()).expect_err("total");
    assert!(e.starts_with("53200:") && e.contains("sql_memory_bytes"), "{e}");
    oliviadb_sql::meter::set_limits(None, Some(oliviadb_sql::meter::DEFAULT_TOTAL_BYTES));
    memsql::run(&mut s, &format!("SELECT 1 FROM {}", from(&ten(), 4)), 10).unwrap();
    // With the memory of all statements taken by others, a statement that holds less than
    // 4 MiB runs: a point read, a small GROUP BY, a read of memory (memory_query's engine).
    oliviadb_sql::meter::set_limits(None, Some(1));
    for q in [
        "SELECT x FROM (VALUES (1), (2)) v(x) WHERE x = 1",
        "SELECT v0.x0, count(*) FROM (VALUES ('a'), ('b'), ('a')) v0(x0) GROUP BY v0.x0",
        "SELECT * FROM memory.facts",
    ] {
        memsql::run(&mut s, q, 10).unwrap_or_else(|e| panic!("{q}: {e}"));
    }
    let e = memsql::run(&mut s, &format!("SELECT 1 FROM {}", from(&ten(), 4)), 10).map(|_| ()).expect_err("large");
    assert!(e.starts_with("53200:") && e.contains("sql_memory_bytes"), "{e}");
    oliviadb_sql::meter::set_limits(None, Some(oliviadb_sql::meter::DEFAULT_TOTAL_BYTES));
    let _ = std::fs::remove_dir_all(d);
}
