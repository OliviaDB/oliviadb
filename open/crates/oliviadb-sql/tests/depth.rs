// SPDX-License-Identifier: Apache-2.0
//! A statement nested without end is an error of that statement, not the end of the server
//! (the nightly fuzz run of `sql_text` overflowed the stack). Sessions and `memory_query` run
//! on threads with a stack of 2 MiB. SQLSTATE 54001 is PostgreSQL's `statement_too_complex`
//! (PostgreSQL 16 documentation, Appendix A).
use oliviadb_sql::sql::{MAX_CHAINED, MAX_FROM_ITEMS, MAX_NESTING, Stmt, parse};

/// A debug build's frames are about eight times those of a release build.
const STACK: usize = if cfg!(debug_assertions) { 16 << 20 } else { 2 << 20 };

fn small<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new().stack_size(STACK).spawn(f).unwrap().join().unwrap()
}

/// The error of a statement, or its length as text: printing walks the whole tree.
fn run(q: String) -> Result<usize, String> {
    small(move || parse(&q).map(|s| format!("{:?}", s.clone()).len()))
}

const NESTS: [(&str, &str); 8] =
    [("(", ")"), ("NOT ", ""), ("- ", ""), ("+ ", ""), ("(SELECT ", ")"), ("CASE WHEN ", " THEN 1 END"), ("coalesce(", ")"), ("a IN (", ")")];

#[test]
fn deep_nesting_is_refused() {
    for n in [MAX_NESTING + 1, 100_000] {
        for (open, close) in NESTS {
            let e = run(format!("SELECT {}1{} FROM t", open.repeat(n), close.repeat(n))).expect_err(open);
            assert!(e.starts_with("54001:"), "{open}: {e}");
        }
        let e = run(format!("SELECT 1 FROM {}t{}", "(SELECT * FROM ".repeat(n), ") x".repeat(n))).unwrap_err();
        assert!(e.starts_with("54001:"), "{e}");
        // Parentheses around a table are read in a loop: any number is fine.
        run(format!("SELECT 1 FROM {}t{}", "(".repeat(n), ")".repeat(n))).unwrap();
        assert!(run(format!("{}SELECT 1{}", "(".repeat(n), ")".repeat(n))).unwrap_err().starts_with("54001:"));
    }
}

#[test]
fn nesting_within_the_limit_is_taken() {
    for (open, close) in NESTS {
        let n = if open.contains("SELECT") { 20 } else { 100 };
        run(format!("SELECT {}1{} FROM t", open.repeat(n), close.repeat(n))).expect(open);
    }
}

#[test]
fn long_chains_are_refused_and_long_lists_are_not() {
    for (op, last) in [(" + 1", ""), (" || 'x'", ""), (" * 2", ""), ("::text", "")] {
        assert!(run(format!("SELECT a{}{last} FROM t", op.repeat(MAX_CHAINED + 1))).unwrap_err().starts_with("54001:"), "{op}");
        run(format!("SELECT a{}{last} FROM t", op.repeat(MAX_CHAINED))).expect(op);
    }
    // Chains count along one path, not over the statement: a driver casts every parameter.
    run(format!("SELECT {} FROM t", vec!["a::int + 1"; 5_000].join(", "))).unwrap();
    run(format!("SELECT a FROM t WHERE a IN ({})", vec!["1::int"; 5_000].join(", "))).unwrap();
    let e = run(format!("SELECT (a{0}) * 2{0} FROM t", " + 1".repeat(MAX_CHAINED / 2))).unwrap_err();
    assert!(e.starts_with("54001:"), "{e}");
    assert!(run(format!("SELECT a{} FROM t", "[1]".repeat(200))).unwrap_err().starts_with("54001:"));
    for list in [
        (0..100_000).map(|i| format!("a = {i}")).collect::<Vec<_>>().join(" OR "),
        (0..50_000).map(|i| format!("(a = {i} AND b = 1)")).collect::<Vec<_>>().join(" OR "),
        (0..100_000).map(|i| format!("a <> {i}")).collect::<Vec<_>>().join(" AND "),
        format!("(a, b) IN ({})", (0..50_000).map(|i| format!("({i}, 1)")).collect::<Vec<_>>().join(", ")),
    ] {
        let start = std::time::Instant::now();
        run(format!("SELECT a FROM t WHERE {list}")).unwrap();
        assert!(start.elapsed().as_secs() < 20, "{:?}: {}", start.elapsed(), &list[..40]);
    }
}

#[test]
fn short_lists_keep_their_shape() {
    let w = |q: &str| match parse(q).unwrap() {
        Stmt::Select(s) => format!("{:?}", s.where_),
        _ => panic!(),
    };
    assert_eq!(w("SELECT 1 FROM t WHERE a = 1 OR a = 2 OR a = 3"), w("SELECT 1 FROM t WHERE a IN (1, 2, 3)"));
    assert_eq!(w("SELECT 1 FROM t WHERE a IN (1, 2) OR a = 3"), w("SELECT 1 FROM t WHERE a IN (1, 2, 3)"));
    assert_eq!(w("SELECT 1 FROM t WHERE a = 1 OR b = 2 OR c = 3"), w("SELECT 1 FROM t WHERE (a = 1 OR b = 2) OR c = 3"));
    assert_eq!(w("SELECT 1 FROM t WHERE a = 1 AND b = 2 AND c = 3"), w("SELECT 1 FROM t WHERE (a = 1 AND b = 2) AND c = 3"));
}

/// The items of FROM, joins included, are limited over the whole statement: the executor goes one level deeper for
/// each.
#[test]
fn from_items_are_limited() {
    let q = |n: usize, sep: &str, on: &str| {
        let items: Vec<String> = (0..n).map(|i| format!("(SELECT 1 AS x) t{i}{}", if i > 0 { on } else { "" })).collect();
        format!("SELECT 1 FROM {}", items.join(sep))
    };
    for (sep, on) in [(" JOIN ", " ON true"), (" CROSS JOIN ", ""), (", ", ""), (" LEFT JOIN ", " ON true")] {
        // Each item here is a subquery around a FROM-less SELECT: one FROM item.
        run(q(MAX_FROM_ITEMS, sep, on)).unwrap_or_else(|e| panic!("{sep}: {e}"));
        for n in [MAX_FROM_ITEMS + 1, 20_000] {
            let e = run(q(n, sep, on)).unwrap_err();
            assert!(e.starts_with("54001:"), "{sep}: {e}");
        }
    }
    // The count is of the statement, not of one FROM list.
    let half = vec!["t"; MAX_FROM_ITEMS / 2 + 1].join(", ");
    assert!(run(format!("SELECT (SELECT 1 FROM {half}) FROM {half}")).unwrap_err().starts_with("54001:"));
}
