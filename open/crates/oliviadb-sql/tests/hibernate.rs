// SPDX-License-Identifier: Apache-2.0
//! What Hibernate 6 and pgJDBC read before and while an application runs (OliviaDB/oliviadb#657,
//! #656): keywords, sequences, and row-value comparisons. Expected results are PostgreSQL 16's, by
//! its documentation (sections named at each test).

use oliviadb_core::clock::ManualClock;
use oliviadb_memory::*;
use oliviadb_sql::exec::Limits;
use oliviadb_sql::memsql;
use std::collections::HashMap;
use std::sync::Arc;

fn session(name: &str) -> oliviadb_sql::exec::Session {
    let d = std::env::temp_dir().join(format!("oliviadb-hib-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mut c = Config::new(&d, oliviadb_testkit::key("master-hib"));
    c.clock = Arc::new(ManualClock::new(1_700_000_000_000));
    let m = Arc::new(Memory::open(c).unwrap());
    let v = Viewer { tenant: "acme".into(), principal: "agent-a".into(), teams: vec![] };
    memsql::session(m, v, Policy::allow_all(), HashMap::new(), None, None, Limits::default())
}

fn rows(s: &mut oliviadb_sql::exec::Session, sql: &str) -> Vec<Vec<String>> {
    let rs = memsql::run(s, sql, 1000).unwrap_or_else(|e| panic!("{sql}: {e}")).0;
    rs.rows.iter().map(|r| r.iter().map(|v| v.as_text().unwrap_or_else(|| "NULL".into())).collect()).collect()
}

/// pgJDBC's `DatabaseMetaData.getSQLKeywords()` (every 42.7.x; the text is taken from the driver's
/// class file) reads `pg_get_keywords()`: PostgreSQL 16 documentation, 9.26.4 "System Catalog
/// Information Functions" (columns word, catcode, barelabel, catdesc, baredesc) and Appendix C
/// "SQL Key Words" for the words and their status.
#[test]
fn pg_get_keywords_in_from() {
    let mut s = session("kw");
    let r = rows(
        &mut s,
        "SELECT word, catcode, barelabel FROM pg_catalog.pg_get_keywords() WHERE word IN ('as', 'abort', 'between', 'authorization', 'user', 'char') ORDER BY word",
    );
    assert_eq!(r, [["abort", "U", "t"], ["as", "R", "f"], ["authorization", "T", "t"], ["between", "C", "t"], ["char", "C", "f"], ["user", "R", "t"],]);
    // The statement of pgJDBC 42.7.x removes the SQL:2003 words with `<> ALL (array literal)`;
    // `abort` is a key word of PostgreSQL, `a` and `abs` are not.
    let all = rows(&mut s, "SELECT count(*) FROM pg_get_keywords()")[0][0].parse::<i64>().unwrap();
    assert!(all > 400, "{all}");
    let r = rows(&mut s, "select string_agg(word, ',') from pg_catalog.pg_get_keywords() where word <> ALL ('{a,abs,abort}'::text[]) and word < 'absolute'");
    assert_eq!(r, [["absent"]]);
}

/// Hibernate's `ddl-auto=validate` reads `information_schema.sequences`, and PostgreSQL's catalog has
/// `pg_sequences` (documentation 37.47 "sequences", 54.23 "pg_sequences"): the projection has no
/// sequences, so both are empty.
#[test]
fn sequences_views_are_empty() {
    let mut s = session("seq");
    assert!(rows(&mut s, "SELECT sequence_schema, sequence_name FROM information_schema.sequences").is_empty());
    assert!(rows(&mut s, "SELECT schemaname, sequencename, last_value FROM pg_catalog.pg_sequences").is_empty());
    assert!(rows(&mut s, "SELECT * FROM pg_sequences").is_empty());
}

/// Hibernate 6 writes the comparison of a composite id as a row value
/// (`(a.customer_id, a.number) = (?, ?)`, `... in ((?, ?))`). PostgreSQL 16 documentation, 9.25.5
/// "Row and Array Comparisons" (row constructor comparison): `=` and `<>` pairwise, `<`, `<=`, `>`,
/// `>=` by the first pair that differs; the rows here are those of `memory.facts` (entity, attr).
#[test]
fn row_value_comparisons() {
    let mut s = session("row");
    let probe = |s: &mut oliviadb_sql::exec::Session, rows_sql: &str| rows(s, &format!("SELECT {rows_sql}"));
    let t = |v: &[&str]| vec![v.iter().map(|x| x.to_string()).collect::<Vec<_>>()];
    for (sql, want) in [
        ("(1, 'a') = (1, 'a')", "t"),
        ("(1, 'a') = (1, 'b')", "f"),
        ("(1, 'a') <> (1, 'b')", "t"),
        ("(1, 'a') <> (1, 'a')", "f"),
        ("(1, 'a') IN ((2, 'a'), (1, 'a'))", "t"),
        ("(1, 'a') IN ((2, 'a'))", "f"),
        ("(1, 'a') NOT IN ((2, 'a'))", "t"),
        ("(1, 2, 3) < (1, 2, 4)", "t"),
        ("(1, 2, 3) < (1, 2, 3)", "f"),
        ("(1, 2, 3) <= (1, 2, 3)", "t"),
        ("(2, 0) > (1, 9)", "t"),
        ("(1, 9) >= (2, 0)", "f"),
        ("(1, 9) > (1, 3)", "t"),
        // A NULL part: a pair that decides decides, else the answer is NULL.
        ("(1, NULL) = (2, 5)", "f"),
        ("(1, NULL) = (1, 5)", "NULL"),
        ("(1, NULL) < (2, 5)", "t"),
        ("(1, NULL) < (1, 5)", "NULL"),
    ] {
        assert_eq!(probe(&mut s, sql), t(&[want]), "{sql}");
    }
    // Against columns, with parameters in the list, as Hibernate writes a lookup by composite id.
    let r = rows(&mut s, "SELECT count(*) FROM memory.facts f WHERE (f.entity, f.attr) = ('x', 'y')");
    assert_eq!(r, t(&["0"]));
    let r = rows(&mut s, "SELECT count(*) FROM memory.facts f WHERE (f.entity, f.attr) IN (('x', 'y'), ('z', 'w'))");
    assert_eq!(r, t(&["0"]));
    // Unequal lengths and a bare row are refused, loudly.
    for q in ["SELECT (1, 2) = (1, 2, 3)", "SELECT (1, 2)", "SELECT (1, 2) = 1"] {
        assert!(memsql::run(&mut s, q, 10).is_err(), "{q}");
    }
}
