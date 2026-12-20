// SPDX-License-Identifier: Apache-2.0
//! SQL `interval`: literals, arithmetic with dates and timestamps, comparison, results. Every
//! expected text is the answer of a PostgreSQL 16 server to the same statement (issue #148,
//! `ts >= now() - interval '1 month'` was 42601).

use oliviadb_core::clock::ManualClock;
use oliviadb_memory::*;
use oliviadb_sql::exec::Limits;
use oliviadb_sql::memsql;
use std::collections::HashMap;
use std::sync::Arc;

fn session(name: &str) -> oliviadb_sql::exec::Session {
    let d = std::env::temp_dir().join(format!("oliviadb-interval-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mut c = Config::new(&d, oliviadb_testkit::key("master-interval"));
    c.clock = Arc::new(ManualClock::new(1_700_000_000_000));
    let m = Arc::new(Memory::open(c).unwrap());
    let v = Viewer { tenant: "acme".into(), principal: "agent-a".into(), teams: vec![] };
    memsql::session(m, v, Policy::allow_all(), HashMap::new(), None, None, Limits::default())
}

fn one(s: &mut oliviadb_sql::exec::Session, sql: &str) -> String {
    let rs = memsql::run(s, sql, 10).unwrap_or_else(|e| panic!("{sql}: {e}")).0;
    rs.rows[0][0].as_text().unwrap_or_else(|| "NULL".into())
}

#[test]
fn literals_arithmetic_and_results() {
    let mut s = session("a");
    for (sql, want) in [
        ("SELECT interval '1 month'", "1 mon"),
        ("SELECT interval '1' month", "1 mon"),
        ("SELECT interval '3' day", "3 days"),
        ("SELECT '1 day'::interval", "1 day"),
        ("SELECT cast('2 hours' as interval)", "02:00:00"),
        ("SELECT timestamp '2026-01-31 10:00:00' + interval '1 month'", "2026-02-28 10:00:00"),
        ("SELECT timestamp '2026-03-31 10:00:00' - interval '1 month'", "2026-02-28 10:00:00"),
        ("SELECT timestamp '2026-01-01 00:00:00' + interval '1 day 2 hours'", "2026-01-02 02:00:00"),
        ("SELECT timestamptz '2026-01-01 00:00:00+00' - interval '1 year'", "2025-01-01 00:00:00+00"),
        ("SELECT date '2026-01-31' + interval '1 month'", "2026-02-28 00:00:00"),
        ("SELECT date '2026-01-31' - interval '2 hours'", "2026-01-30 22:00:00"),
        ("SELECT interval '1 month' + timestamp '2026-01-31 10:00:00'", "2026-02-28 10:00:00"),
        ("SELECT timestamp '2026-01-31' + '1 month'", "2026-02-28 00:00:00"),
        ("SELECT interval '1 day' + interval '2 hours'", "1 day 02:00:00"),
        ("SELECT interval '1 day' - interval '2 hours'", "1 day -02:00:00"),
        ("SELECT -interval '1 day 2 hours'", "-1 days -02:00:00"),
        ("SELECT timestamp '2026-03-01' - timestamp '2026-01-01'", "59 days"),
        ("SELECT timestamp '2026-01-01 12:00' - timestamp '2026-01-01 10:30'", "01:30:00"),
        ("SELECT timestamptz '2026-03-01+00' - timestamptz '2026-01-01+00'", "59 days"),
        ("SELECT date '2026-03-01' - date '2026-01-01'", "59"),
        ("SELECT timestamp '2026-01-31 10:00' - date '2026-01-01'", "30 days 10:00:00"),
        ("SELECT date '2026-01-31' + 2", "2026-02-02"),
        ("SELECT interval '1 hour' * 2", "02:00:00"),
        ("SELECT 2 * interval '1 day'", "2 days"),
        ("SELECT interval '1 day' * 1.5", "1 day 12:00:00"),
        ("SELECT interval '1 day' / 2", "12:00:00"),
        ("SELECT interval '1 month' / 7", "4 days 06:51:25.6896"),
        ("SELECT interval '1 month' * 0.5", "15 days"),
        ("SELECT interval '1.5 days' * 3", "3 days 36:00:00"),
        ("SELECT (timestamp '2026-03-01' - interval '1 month')::date", "2026-02-01"),
        ("SELECT timestamp '2026-03-31' - (interval '1 month' + interval '1 day')", "2026-02-27 00:00:00"),
        ("SELECT interval '1 day 12 hours' = interval '36 hours'", "t"),
        ("SELECT interval '1 month' = '30 days'", "t"),
        ("SELECT interval '1 month' < interval '31 days'", "t"),
        ("SELECT interval '1 day' > interval '23 hours'", "t"),
        ("SELECT interval '1 day' BETWEEN interval '23 hours' AND interval '25 hours'", "t"),
        ("SELECT interval '1 day 12 hours' <> interval '36 hours'", "f"),
        ("SELECT interval '1 day' IN (interval '24 hours', interval '2 days')", "t"),
        ("SELECT interval '-1 year 1 day'", "-1 years +1 day"),
        ("SELECT interval '1 year -2 months'", "10 mons"),
    ] {
        assert_eq!(one(&mut s, sql), want, "{sql}");
    }
}

#[test]
fn a_report_window_with_now() {
    let mut s = session("b");
    // The clock is fixed by the memory's manual clock only for episodes; now() is the wall
    // clock, so the window is compared with itself: a row one day old is inside a one-month
    // window and outside a one-hour one.
    assert_eq!(one(&mut s, "SELECT now() - interval '1 day' >= now() - interval '1 month'"), "t");
    assert_eq!(one(&mut s, "SELECT now() - interval '1 day' >= now() - interval '1 hour'"), "f");
    assert_eq!(one(&mut s, "SELECT count(*) FROM episodes WHERE at >= now() - interval '1 month'"), "0");
}

#[test]
fn the_result_column_is_an_interval() {
    let mut s = session("c");
    let rs = memsql::run(&mut s, "SELECT timestamp '2026-03-01' - timestamp '2026-01-01' AS d", 10).unwrap().0;
    assert_eq!(rs.cols[0].1.oid(), 1186);
    assert_eq!(rs.cols[0].1.display(), "interval");
}

#[test]
fn errors_are_those_of_postgresql() {
    let mut s = session("d");
    for (sql, code) in [("SELECT interval 'x'", "22007"), ("SELECT interval '1 fortnight'", "22007"), ("SELECT interval '1 day' / 0", "22012")] {
        let e = memsql::run(&mut s, sql, 10).unwrap_err();
        assert!(e.starts_with(code), "{sql}: {e}");
    }
}

fn rows(s: &mut oliviadb_sql::exec::Session, sql: &str) -> Vec<Vec<String>> {
    let rs = memsql::run(s, sql, 100).unwrap_or_else(|e| panic!("{sql}: {e}")).0;
    rs.rows.iter().map(|r| r.iter().map(|v| v.as_text().unwrap_or_else(|| "NULL".into())).collect()).collect()
}

/// OliviaDB/oliviadb#614: ORDER BY, min/max, DISTINCT and GROUP BY order and group intervals as
/// `<` and `=` do (a month is 30 days, a day 24 hours), not by their text. The expected rows are
/// the answers of PostgreSQL 16 given in the issue.
#[test]
fn intervals_order_group_and_aggregate_as_they_compare() {
    let mut s = session("order");
    assert_eq!(
        rows(&mut s, "SELECT max(x), min(x) FROM (VALUES (interval '99 days'), (interval '598 days'), (interval '1 mon')) v(x)"),
        [["598 days", "1 mon"]]
    );
    let o = rows(&mut s, "SELECT x FROM (VALUES (interval '1 mon'), (interval '29 days'), (interval '31 days'), (interval '2 days')) v(x) ORDER BY x");
    assert_eq!(o.concat(), ["2 days", "29 days", "1 mon", "31 days"]);
    let o = rows(&mut s, "SELECT x FROM (VALUES (interval '1 mon'), (interval '29 days'), (interval '31 days'), (interval '2 days')) v(x) ORDER BY x DESC");
    assert_eq!(o.concat(), ["31 days", "1 mon", "29 days", "2 days"]);
    assert_eq!(rows(&mut s, "SELECT x, count(*) FROM (VALUES (interval '1 day'), (interval '24 hours')) v(x) GROUP BY x"), [["1 day", "2"]]);
    assert_eq!(rows(&mut s, "SELECT DISTINCT x FROM (VALUES (interval '1 day'), (interval '24 hours')) v(x)"), [["1 day"]]);
    assert_eq!(rows(&mut s, "SELECT count(DISTINCT x) FROM (VALUES (interval '1 day'), (interval '24 hours'), (interval '2 days')) v(x)"), [["2"]]);
}

/// Issue #615: pgJDBC looks the OID of a RowDescription column up in `pg_type`; a type the
/// projection sends must have its row. Expected: PostgreSQL 16 documentation, 53.65 "pg_type"
/// and Table 8.1 / `pg_type.dat` for the oids (interval 1186, _interval 1187, name 19).
#[test]
fn pg_type_has_a_row_for_every_type_sent() {
    use oliviadb_sql::value::SqlType;
    let mut s = session("pgtype");
    for (oid, name) in [(1186, "interval"), (1187, "_interval"), (19, "name"), (1114, "timestamp"), (22, "int2vector")] {
        assert_eq!(one(&mut s, &format!("SELECT typname FROM pg_catalog.pg_type WHERE oid = {oid}")), name);
    }
    assert_eq!(one(&mut s, "SELECT typelem FROM pg_catalog.pg_type WHERE typname = '_interval'"), "1186");
    assert_eq!(one(&mut s, "SELECT typarray FROM pg_catalog.pg_type WHERE typname = 'interval'"), "1187");
    for ty in [
        SqlType::Bool,
        SqlType::Int2,
        SqlType::Int4,
        SqlType::Int8,
        SqlType::Numeric(0, 0),
        SqlType::Varchar(0),
        SqlType::Bpchar(0),
        SqlType::Text,
        SqlType::Bytea,
        SqlType::Date,
        SqlType::Timestamptz,
        SqlType::Timestamp,
        SqlType::Float8,
        SqlType::Interval,
        SqlType::Int2Vector,
    ] {
        assert_eq!(one(&mut s, &format!("SELECT typname FROM pg_catalog.pg_type WHERE oid = {}", ty.oid())), ty.typname(), "{ty:?}");
    }
}

/// Runs a statement the way the wire does: Parse (type inference, the types the client gave),
/// then Bind with the values (binary ones decoded by the type).
fn run_typed(s: &mut oliviadb_sql::exec::Session, q: &str, given: &[u32], vals: &[(&[u8], bool)]) -> Result<String, String> {
    use oliviadb_sql::value::{Val, param_binary};
    let mut types = given.to_vec();
    types.resize(vals.len(), 0);
    let st = s.parse(q)?;
    s.infer_param_types(&st, &mut types);
    let st = s.bind_param_types(st, &types);
    let params: Vec<Val> = vals
        .iter()
        .enumerate()
        .map(|(i, (raw, bin))| if *bin { param_binary(types[i], raw).unwrap() } else { Val::Text(String::from_utf8(raw.to_vec()).unwrap()) })
        .collect();
    match s.run(&st, &params)? {
        oliviadb_sql::exec::Outcome::Rows(rs) => Ok(rs.rows[0][0].as_text().unwrap_or_else(|| "NULL".into())),
        _ => Err("no rows".into()),
    }
}

/// Issue #617: a parameter of type interval (oid 1186) in binary format is the `interval_recv`
/// layout (time int64 microseconds, days int32, months int32; PostgreSQL 16 `timestamp.c`),
/// and an untyped parameter that is subtracted from or added to a timestamp is an interval
/// (documentation 10.2 "Operators", `now() - '30 days'`).
#[test]
fn interval_parameters_in_binary_and_untyped() {
    let mut s = session("param");
    let mut b = 7_200_000_000i64.to_be_bytes().to_vec(); // 2 hours
    b.extend(1i32.to_be_bytes()); // 1 day
    b.extend(0i32.to_be_bytes());
    let q = "SELECT timestamptz '2026-01-31 10:00:00+00' - $1";
    assert_eq!(run_typed(&mut s, q, &[1186], &[(&b, true)]).unwrap(), "2026-01-30 08:00:00+00");
    // The comparison the issue runs: psycopg sends the timedelta in binary with the oid.
    let q = "SELECT now() - $1 > timestamptz '2000-01-01 00:00:00+00'";
    assert_eq!(run_typed(&mut s, q, &[1186], &[(&b, true)]).unwrap(), "t");
    // Untyped text, no cast.
    let q = "SELECT timestamptz '2026-01-31 10:00:00+00' - $1";
    assert_eq!(run_typed(&mut s, q, &[], &[(b"30 days", false)]).unwrap(), "2026-01-01 10:00:00+00");
    let q = "SELECT now() - $1 > timestamptz '2000-01-01 00:00:00+00'";
    assert_eq!(run_typed(&mut s, q, &[], &[(b"30 days", false)]).unwrap(), "t");
    // A wrong length is refused, naming the type.
    assert!(oliviadb_sql::value::param_binary(1186, &b[..8]).is_err());
}
