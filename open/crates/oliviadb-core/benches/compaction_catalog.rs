// SPDX-License-Identifier: Apache-2.0
//! Compaction picking, overlap planning and catalog install cost at 10k, 100k and 1M tables
//! per level on a synthetic catalog with no data I/O (issue #471).
//!
//! Compares:
//! - original linear level-size sum, full-level overlap scan, and `retain` + `sort_by`;
//! - flat sorted `Vec` `remove` + `splice` (still O(N) pointer shift, and O(N log N) fallback on gaps);
//! - B-tree `Level::Sorted` with maintained per-level byte counters (O(1) size check, O(log N) pick,
//!   overlap, contiguous install and gapped install).
//!
//! `cargo bench -p oliviadb-core --bench compaction_catalog`

use oliviadb_core::db::catalog_bench;
use std::time::Duration;

fn fmt_dur(d: Duration) -> String {
    let ns = d.as_nanos();
    if ns < 1_000 {
        format!("{ns} ns")
    } else if ns < 1_000_000 {
        format!("{:.2} us", ns as f64 / 1e3)
    } else {
        format!("{:.2} ms", ns as f64 / 1e6)
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).filter(|a| a != "--bench").collect();
    let sizes: Vec<u64> = if args.is_empty() { vec![10_000, 100_000, 1_000_000] } else { args.iter().filter_map(|s| s.parse().ok()).collect() };

    println!("compaction catalog benchmark (synthetic levels 1 & 2, no data I/O)");
    println!(
        "{:>10}  {:>10} {:>10} {:>11} {:>11}  |  {:>9} {:>9} {:>10} {:>10}",
        "tables/lvl", "old_pick", "old_plan", "old_sort", "vec_splice", "pick", "plan", "install", "gap_inst"
    );
    for n in sizes {
        let r = catalog_bench::measure(n, 200);
        println!(
            "{:>10}  {:>10} {:>10} {:>11} {:>11}  |  {:>9} {:>9} {:>10} {:>10}",
            r.n,
            fmt_dur(r.old_pick),
            fmt_dur(r.old_plan),
            fmt_dur(r.old_install),
            fmt_dur(r.splice_install),
            fmt_dur(r.pick),
            fmt_dur(r.plan),
            fmt_dur(r.install),
            fmt_dur(r.gapped_install),
        );
    }
}
