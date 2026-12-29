// SPDX-License-Identifier: Apache-2.0
//! Issue 619: forms the SQL projection answered wrongly or refused. Every expected value is from the
//! PostgreSQL 16 documentation page named at the test, never from what the projection printed.

use oliviadb_core::clock::ManualClock;
use oliviadb_memory::*;
use oliviadb_sql::exec::Limits;
use oliviadb_sql::memsql;
use std::collections::HashMap;
use std::sync::Arc;

const T0: u64 = 1_700_000_000_000;

fn session(name: &str, bodies: &[&str]) -> oliviadb_sql::exec::Session {
    let d = std::env::temp_dir().join(format!("oliviadb-p619-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mut c = Config::new(&d, oliviadb_testkit::key("master-p619"));
    c.clock = Arc::new(ManualClock::new(T0));
    let m = Arc::new(Memory::open(c).unwrap());
    for (i, b) in bodies.iter().enumerate() {
        m.remember(&Remember {
            tenant: "acme".into(),
            principal: "agent-a".into(),
            thread: "t".into(),
            step_id: format!("s{i}"),
            text: (*b).into(),
            at_ms: Some(T0 + i as u64),
            entities: vec![],
            claims: vec![],
            durability: Durability::Durable,
            visibility: Visibility::Private,
        })
        .unwrap();
    }
    let v = Viewer { tenant: "acme".into(), principal: "agent-a".into(), teams: vec![] };
    memsql::session(m, v, Policy::allow_all(), HashMap::new(), None, None, Limits::default())
}

fn one(s: &mut oliviadb_sql::exec::Session, sql: &str) -> String {
    let rs = memsql::run(s, sql, 10).unwrap_or_else(|e| panic!("{sql}: {e}")).0;
    rs.rows[0][0].as_text().unwrap_or_else(|| "NULL".into())
}

/// PostgreSQL 16 documentation, 9.9.1 "EXTRACT, date_part": the examples for interval values.
#[test]
fn extract_from_an_interval() {
    let mut s = session("ext", &[]);
    for (sql, want) in [
        ("SELECT EXTRACT(DAY FROM INTERVAL '40 days 1 minute')", "40"),
        ("SELECT EXTRACT(CENTURY FROM INTERVAL '2001 years')", "20"),
        ("SELECT EXTRACT(MILLENNIUM FROM INTERVAL '2001 years')", "2"),
        ("SELECT EXTRACT(EPOCH FROM INTERVAL '5 days 3 hours')", "442800.000000"),
        ("SELECT EXTRACT(MONTH FROM INTERVAL '2 years 3 months')", "3"),
        ("SELECT EXTRACT(MONTH FROM INTERVAL '2 years 13 months')", "1"),
        ("SELECT EXTRACT(MINUTES FROM INTERVAL '80 minutes')", "20"),
    ] {
        assert_eq!(one(&mut s, sql), want, "{sql}");
    }
    // A field the page gives no rule for is refused by name, not answered with a made-up value.
    let e = memsql::run(&mut s, "SELECT EXTRACT(QUARTER FROM INTERVAL '5 months')", 10).unwrap_err();
    assert!(e.starts_with("0A000:"), "{e}");
}

/// PostgreSQL 16 documentation, 9.21 "Aggregate Functions": sum of smallint or int is bigint (so what follows it is
/// integer arithmetic) and sum of an interval is an interval.
#[test]
fn sum_of_an_integer_is_bigint_and_of_an_interval_an_interval() {
    let mut s = session("sum", &["abc", "abcd"]);
    // chars is int4: 3 + 4 = 7; 7 * 10 / 4 is integer division in bigint: 17.
    assert_eq!(one(&mut s, "SELECT sum(chars) * 10 / 4 FROM episodes"), "17");
    assert_eq!(one(&mut s, "SELECT sum(chars) FROM episodes"), "7");
    // 3 hours + 4 hours.
    assert_eq!(one(&mut s, "SELECT sum(interval '1 hour' * chars) FROM episodes"), "07:00:00");
}

/// PostgreSQL 16 documentation, 4.2.7 "Aggregate Expressions": `FILTER` and `ORDER BY` inside the call.
#[test]
fn filter_and_ordered_string_agg() {
    let mut s = session("agg", &["abc", "abcd", "ab"]);
    assert_eq!(one(&mut s, "SELECT count(*) FILTER (WHERE chars > 2) FROM episodes"), "2");
    assert_eq!(one(&mut s, "SELECT sum(chars) FILTER (WHERE chars > 2) FROM episodes"), "7");
    assert_eq!(one(&mut s, "SELECT count(*) AS unfiltered, count(*) FILTER (WHERE chars < 4) AS filtered FROM episodes"), "3");
    let rs = memsql::run(&mut s, "SELECT count(*), count(*) FILTER (WHERE chars < 4) FROM episodes", 10).unwrap().0;
    assert_eq!(rs.rows[0][1].as_text().unwrap(), "2");
    assert_eq!(one(&mut s, "SELECT string_agg(body, ',' ORDER BY chars DESC) FROM episodes"), "abcd,abc,ab");
    assert_eq!(one(&mut s, "SELECT string_agg(body, ',' ORDER BY chars) FROM episodes"), "ab,abc,abcd");
}

/// PostgreSQL 16 documentation, 8.19 "Object Identifier Types": `regclass` is a relation's oid, shown as its name.
#[test]
fn regclass_compares_as_an_oid() {
    let mut s = session("reg", &[]);
    assert_eq!(one(&mut s, "SELECT 'memory.episodes'::regclass"), "memory.episodes");
    assert_eq!(one(&mut s, "SELECT count(*) FROM pg_attribute a WHERE a.attrelid = 'memory.episodes'::regclass AND a.attnum > 0"), "11");
}

/// PostgreSQL 16 documentation, 8.19 "Object Identifier Types": the input of `regclass` follows the rules of SQL
/// identifiers (4.1.1: unquoted folds to lower case, a quoted identifier keeps its case and loses its quotes), and
/// `::oid` of it is the object id, the `oid` of the relation's `pg_class` row (OliviaDB/oliviadb#619).
#[test]
fn regclass_reads_quoted_identifiers_and_casts_to_oid() {
    let mut s = session("regq", &[]);
    let count = |s: &mut oliviadb_sql::exec::Session, name: &str| {
        one(s, &format!("SELECT count(*) FROM pg_attribute a WHERE a.attrelid = '{name}'::regclass AND a.attnum > 0"))
    };
    for name in ["memory.\"episodes\"", "\"memory\".\"episodes\"", "Memory.EPISODES", "\"episodes\""] {
        assert_eq!(count(&mut s, name), "11", "{name}");
    }
    let oid = one(&mut s, "SELECT oid FROM pg_class WHERE relname = 'episodes'");
    assert_eq!(one(&mut s, "SELECT 'memory.episodes'::regclass::oid"), oid);
    assert_eq!(one(&mut s, "SELECT 'memory.\"episodes\"'::pg_catalog.regclass::oid"), oid);
    for sql in ["SELECT 'memory.\"Episodes\"'::regclass::oid", "SELECT count(*) FROM pg_attribute a WHERE a.attrelid = 'memory.nope'::regclass"] {
        let e = memsql::run(&mut s, sql, 10).unwrap_err();
        assert!(e.starts_with("42P01:"), "{sql}: {e}");
    }
}

/// PostgreSQL 16 documentation, 5.8 "Privileges": the access privileges of a table are `grantee=privileges/grantor`
/// and `r` is SELECT. The projection is read-only, so the owner holds SELECT and nothing else, in `relacl`,
/// `attacl` and the information schema views; ODBC and JDBC then report SELECT for a table, not every privilege
/// (OliviaDB/oliviadb#619).
#[test]
fn the_privileges_of_the_read_only_projection_are_select_only() {
    let mut s = session("priv", &["a"]);
    assert_eq!(one(&mut s, "SELECT relacl FROM pg_class WHERE relname = 'episodes'"), "{oliviadb=r/oliviadb}");
    assert_eq!(
        one(&mut s, "SELECT attacl FROM pg_attribute a JOIN pg_class c ON c.oid = a.attrelid WHERE c.relname = 'episodes' AND a.attnum = 1"),
        "{oliviadb=r/oliviadb}"
    );
    assert_eq!(one(&mut s, "SELECT count(*) FROM information_schema.column_privileges WHERE privilege_type <> 'SELECT'"), "0");
    assert_eq!(one(&mut s, "SELECT count(*) FROM information_schema.column_privileges WHERE privilege_type = 'SELECT' AND table_name = 'episodes'"), "11");
    // 35.57 "table_privileges": one SELECT row per table.
    assert_eq!(one(&mut s, "SELECT count(*) FROM information_schema.table_privileges WHERE privilege_type <> 'SELECT'"), "0");
    assert_eq!(one(&mut s, "SELECT is_grantable FROM information_schema.table_privileges WHERE table_name = 'episodes'"), "NO");
}

/// Chapter 54 "System Views" and 35.20 "constraint_column_usage": views tools query exist, empty where the
/// projection has nothing of the kind; `pg_available_extensions()` is the function psql 19's `\dx` calls.
#[test]
fn catalog_views_tools_query_exist() {
    let mut s = session("views", &["a"]);
    assert_eq!(one(&mut s, "SELECT count(*) FROM pg_matviews"), "0");
    assert_eq!(one(&mut s, "SELECT count(*) FROM pg_available_extensions()"), "0");
    assert_eq!(one(&mut s, "SELECT count(*) FROM pg_catalog.pg_available_extensions"), "0");
    // Every key column of a table is used by its constraint.
    assert_eq!(
        one(
            &mut s,
            "SELECT count(*) FROM information_schema.constraint_column_usage u JOIN information_schema.key_column_usage k ON k.constraint_name = u.constraint_name AND k.column_name = u.column_name AND k.table_name = u.table_name"
        ),
        one(&mut s, "SELECT count(*) FROM information_schema.key_column_usage k WHERE k.position_in_unique_constraint IS NULL"),
    );
}

/// PostgreSQL 16 documentation, 9.21 "Aggregate Functions", Table 9.57: `array_agg` collects all
/// the input values, including nulls. Over other types than strings it would answer `int4[]` and
/// the like, which is not served: refused, not answered as text.
#[test]
fn array_agg_keeps_nulls_and_refuses_other_types() {
    let mut s = session("arr", &["abc", "NULL"]);
    let q = "SELECT array_agg(x ORDER BY x) FROM (VALUES ('b'), (NULL), ('a'), ('NULL')) t(x)";
    assert_eq!(one(&mut s, q), r#"{"NULL",a,b,NULL}"#);
    assert_eq!(one(&mut s, "SELECT array_agg(x) FROM (VALUES (CAST(NULL AS text))) t(x)"), "{NULL}");
    for q in ["SELECT array_agg(chars) FROM episodes", "SELECT array_agg(1) FROM episodes"] {
        let e = memsql::run(&mut s, q, 10).unwrap_err();
        assert!(e.starts_with("0A000:") && e.contains("array_agg"), "{q}: {e}");
    }
}
