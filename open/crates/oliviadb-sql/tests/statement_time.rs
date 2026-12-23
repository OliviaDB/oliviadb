// SPDX-License-Identifier: Apache-2.0
//! The statement time (`timeout_ms`, `statement_timeout`) covers the evaluation of expressions, not only the reading
//! of rows: SQLSTATE 57014 (PostgreSQL 16 documentation, Appendix A), close to the limit.
use oliviadb_sql::exec::{Limits, Session};
use oliviadb_sql::memsql;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn session(tag: &str, timeout_ms: u64) -> (Session, std::path::PathBuf) {
    let d = std::env::temp_dir().join(format!("oliviadb-stmt-time-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(oliviadb_memory::Memory::open(oliviadb_memory::Config::new(&d, oliviadb_testkit::key("master-time"))).unwrap());
    let v = oliviadb_memory::Viewer { tenant: "acme".into(), principal: "a".into(), teams: vec![] };
    let limits = Limits { scan_rows: None, timeout_ms: Some(timeout_ms) };
    (memsql::session(mem, v, oliviadb_memory::Policy::allow_all(), Default::default(), None, None, limits), d)
}

/// Rows of a VALUES list and a condition of many terms: rows times terms evaluations, far more than fit in the limit.
fn heavy(rows: usize, terms: usize, term: &str, shape: &str) -> String {
    let values = (0..rows).map(|i| format!("({i})")).collect::<Vec<_>>().join(", ");
    let cond = vec![term; terms].join(" AND ");
    shape.replace("{t}", &format!("(VALUES {values}) v(x)")).replace("{c}", &cond)
}

#[test]
fn evaluation_ends_at_the_statement_time() {
    let shapes = [
        ("where", "SELECT count(*) FROM {t} WHERE {c}"),
        ("items", "SELECT {c} FROM {t}"),
        ("order", "SELECT x FROM {t} ORDER BY {c}"),
        ("aggregate", "SELECT count({c}) FROM {t}"),
        ("group", "SELECT count(*) FROM {t} GROUP BY {c}"),
        ("join", "SELECT count(*) FROM {t} JOIN (VALUES (1), (2)) w(y) ON {c}"),
        ("subquery", "SELECT count(*) FROM (VALUES (1), (2), (3), (4)) o(z) WHERE (SELECT count(*) FROM {t} WHERE {c}) > 0"),
    ];
    for (tag, shape) in shapes {
        let (mut s, d) = session(tag, 100);
        // Without the limit this is 4,000 x 4,000 = 16 million comparisons or more.
        let q = heavy(4_000, 4_000, "x >= 0", shape);
        let t = Instant::now();
        let r = std::thread::Builder::new().stack_size(64 << 20).spawn(move || memsql::run(&mut s, &q, 10).map(|_| ())).unwrap().join().unwrap();
        let took = t.elapsed();
        let _ = std::fs::remove_dir_all(d);
        let e = r.expect_err(tag);
        assert!(e.starts_with("57014:"), "{tag}: {e}");
        assert!(took < Duration::from_secs(5), "{tag}: {took:?}");
    }
}
