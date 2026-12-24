// SPDX-License-Identifier: Apache-2.0
//! The values expressions build count against the statement's memory, and each has a highest
//! size: SQLSTATE 53200 out_of_memory (PostgreSQL 16 documentation, Appendix A) before the
//! value is made. PostgreSQL bounds a value too: 1 GB per field (Appendix K "PostgreSQL
//! Limits"). Measured as the bytes allocated, by a counting allocator.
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

/// An expression of `1000 * 1000 * k` characters, a few KB of statement.
fn big(k: usize) -> String {
    let s = "x".repeat(1000);
    format!("replace(replace('{s}','x','{s}'),'x','{}')", "x".repeat(k))
}

fn rows(n: usize) -> String {
    format!("(VALUES {}) v(x)", (0..n).map(|i| format!("('{i}')")).collect::<Vec<_>>().join(", "))
}

#[test]
fn values_built_by_expressions_are_bounded() {
    let d = std::env::temp_dir().join(format!("oliviadb-value-mem-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(oliviadb_memory::Memory::open(oliviadb_memory::Config::new(&d, oliviadb_testkit::key("master-mem"))).unwrap());
    let v = oliviadb_memory::Viewer { tenant: "acme".into(), principal: "a".into(), teams: vec![] };
    let limits = Limits { scan_rows: None, timeout_ms: Some(120_000) };
    // A smaller limit than the default, so that the test itself stays small: one value may
    // take a quarter of it, 64 MiB.
    oliviadb_sql::meter::set_limits(Some(256 * MIB), None);
    let mut s = memsql::session(mem, v, oliviadb_memory::Policy::allow_all(), Default::default(), None, None, limits);

    let m = big(10); // 10 MB
    let eight = |sep: &str| vec![m.clone(); 8].join(sep);
    let over = [
        ("replace", format!("SELECT length({})", big(100))),
        ("||", format!("SELECT length({})", eight(" || "))),
        ("concat", format!("SELECT length(concat({}))", eight(", "))),
        ("string_agg", format!("SELECT length(string_agg({m}, '')) FROM {}", rows(8))),
        ("array_to_string", format!("SELECT length(array_to_string(replace({m},'x',','), {m}))")),
        ("array", format!("SELECT length(ARRAY(SELECT {m} FROM {}))", rows(8))),
        ("many columns", format!("SELECT {}", vec![m.clone(); 40].join(", "))),
        ("group by", format!("SELECT count(*) FROM {} GROUP BY {m} || v.x", rows(60))),
        ("count distinct", format!("SELECT count(DISTINCT {m} || v.x) FROM {}", rows(60))),
        ("order by", format!("SELECT v.x FROM {} ORDER BY {m} || v.x", rows(60))),
        ("distinct", format!("SELECT DISTINCT {m} || v.x FROM {}", rows(60))),
    ];
    let mut wrong = vec![];
    for (tag, q) in over {
        let before = LIVE.load(SeqCst);
        PEAK.store(before, SeqCst);
        let r = memsql::run(&mut s, &q, 100).map(|_| ());
        let (peak, after) = (PEAK.load(SeqCst) - before, LIVE.load(SeqCst).saturating_sub(before));
        match r {
            Ok(()) => wrong.push(format!("{tag}: answered, {} MiB at the peak", peak / MIB)),
            Err(e) if !e.starts_with("53200:") => wrong.push(format!("{tag}: {}", &e[..e.len().min(300)])),
            Err(_) if peak >= 400 * MIB => wrong.push(format!("{tag}: {} MiB at the peak", peak / MIB)),
            Err(_) if after >= MIB => wrong.push(format!("{tag}: {after} bytes not given back")),
            Err(_) => {}
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");

    // What a row builds and does not keep is given back with the row: 40 rows of 10 MB each
    // are more than the limit together.
    for q in [
        format!("SELECT count(*) FROM {} WHERE length({m} || v.x) > 0", rows(40)),
        format!("SELECT sum(length({m} || v.x)) FROM {}", rows(40)),
        format!("SELECT length({m} || v.x) FROM {}", rows(40)),
    ] {
        memsql::run(&mut s, &q, 100).unwrap_or_else(|e| panic!("{e}"));
    }
    // A value within the limit is answered.
    let (r, _) = memsql::run(&mut s, &format!("SELECT length({m}), length(concat({m}, {m}))"), 10).unwrap();
    assert_eq!(r.rows[0].iter().map(|v| v.as_text().unwrap_or_default()).collect::<Vec<_>>(), ["10000000", "20000000"]);
    // Values count against the limit of all statements together as well.
    oliviadb_sql::meter::set_limits(None, Some(32 * MIB));
    let e = memsql::run(&mut s, &format!("SELECT length({} || {})", big(20), big(20)), 10).map(|_| ()).expect_err("total");
    assert!(e.starts_with("53200:") && e.contains("sql_memory_bytes"), "{e}");
    let _ = std::fs::remove_dir_all(d);
}
