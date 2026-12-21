// SPDX-License-Identifier: Apache-2.0
//! `SET TIME ZONE` and the session settings of OliviaDB/oliviadb#618. Expected results are those of
//! PostgreSQL 16 as the issue gives them and its documentation: SET ("SET TIME ZONE": a name, a number
//! of hours positive east of UTC, an INTERVAL; `SHOW` of an offset is the POSIX form), 8.5.3 "Time
//! Zones", B.2 "Handling of Invalid or Ambiguous Timestamps", 9.9.2 date_trunc, 20.11.2 (IntervalStyle),
//! 24.3.1 (client encodings), Appendix A (22023 invalid_parameter_value).

use oliviadb_core::clock::ManualClock;
use oliviadb_memory::*;
use oliviadb_sql::exec::Limits;
use oliviadb_sql::memsql;
use std::collections::HashMap;
use std::sync::Arc;

fn session(name: &str) -> oliviadb_sql::exec::Session {
    let d = std::env::temp_dir().join(format!("oliviadb-tz-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mut c = Config::new(&d, oliviadb_testkit::key("master-tz"));
    c.clock = Arc::new(ManualClock::new(1_700_000_000_000));
    let m = Arc::new(Memory::open(c).unwrap());
    let v = Viewer { tenant: "acme".into(), principal: "agent-a".into(), teams: vec![] };
    memsql::session(m, v, Policy::allow_all(), HashMap::new(), None, None, Limits::default())
}

/// The statements run one after the other (the last one's first value is the answer).
fn one(s: &mut oliviadb_sql::exec::Session, sql: &str) -> String {
    let mut last = String::new();
    for q in sql.split(';') {
        let rs = s.query(q).unwrap_or_else(|e| panic!("{q}: {e}"));
        last = oliviadb_sql::server::text_rows(&rs).first().and_then(|r| r[0].clone()).unwrap_or_else(|| "NULL".into());
    }
    last
}

fn code(s: &mut oliviadb_sql::exec::Session, sql: &str) -> String {
    match s.query(sql) {
        Ok(_) => panic!("{sql}: expected an error"),
        Err(e) => e.chars().take(5).collect(),
    }
}

#[test]
fn the_session_zone_applies() {
    let mut s = session("apply");
    assert_eq!(one(&mut s, "SET TIME ZONE 'Europe/Berlin'; SHOW TIME ZONE"), "Europe/Berlin");
    // The issue's statements; the answers are PostgreSQL 16's.
    assert_eq!(one(&mut s, "SELECT date_trunc('day', timestamptz '2026-03-01 23:30:00+00')"), "2026-03-02 00:00:00+01");
    assert_eq!(one(&mut s, "SELECT timestamptz '2026-03-01 10:00:00'"), "2026-03-01 10:00:00+01");
    assert_eq!(one(&mut s, "SELECT (timestamptz '2026-03-01 23:30:00+00')::date"), "2026-03-02");
    assert_eq!(one(&mut s, "SELECT extract(day FROM timestamptz '2026-03-01 23:30:00+00')"), "2");
    assert_eq!(one(&mut s, "SELECT extract(hour FROM timestamptz '2026-03-01 23:30:00+00')"), "0");
    // An epoch is the instant, whatever the zone.
    assert_eq!(one(&mut s, "SELECT extract(epoch FROM timestamptz '2000-01-01 00:00:00+00')"), "946684800.000000");
    // Summer time: +02 in July; a comparison of instants is unchanged.
    assert_eq!(one(&mut s, "SELECT timestamptz '2026-07-01 12:00:00+00'"), "2026-07-01 14:00:00+02");
    assert_eq!(one(&mut s, "SELECT timestamptz '2026-07-01 14:00:00' = timestamptz '2026-07-01 12:00:00+00'"), "t");
    // Time that does not exist, and ambiguous time (documentation B.2, with America/New_York).
    assert_eq!(one(&mut s, "SET TIME ZONE 'America/New_York'; SELECT timestamptz '2018-03-11 02:30'"), "2018-03-11 03:30:00-04");
    assert_eq!(one(&mut s, "SELECT timestamptz '2018-11-04 01:30'"), "2018-11-04 01:30:00-05");
    // Back to UTC.
    assert_eq!(one(&mut s, "RESET TIME ZONE; SELECT timestamptz '2026-03-01 10:00:00'"), "2026-03-01 10:00:00+00");
    assert_eq!(one(&mut s, "SHOW TIME ZONE"), "UTC");
}

#[test]
fn numbers_and_intervals_are_offsets() {
    let mut s = session("offsets");
    // SET: `SET TIME ZONE -7` is 7 hours west of UTC and SHOW says <-07>+07.
    assert_eq!(one(&mut s, "SET TIME ZONE -7; SHOW TIME ZONE"), "<-07>+07");
    assert_eq!(one(&mut s, "SELECT timestamptz '2026-03-01 10:00:00+00'"), "2026-03-01 03:00:00-07");
    assert_eq!(one(&mut s, "SET TIME ZONE INTERVAL '+02:00' HOUR TO MINUTE; SELECT timestamptz '2026-03-01 10:00:00+00'"), "2026-03-01 12:00:00+02");
    assert_eq!(one(&mut s, "SET TIME ZONE 'Asia/Kolkata'; SELECT timestamptz '2026-03-01 10:00:00+00'"), "2026-03-01 15:30:00+05:30");
    // Case of the name does not matter; SHOW has the name as the database writes it.
    assert_eq!(one(&mut s, "SET TIME ZONE 'europe/berlin'; SHOW TIME ZONE"), "Europe/Berlin");
    assert_eq!(one(&mut s, "SET TIME ZONE DEFAULT; SHOW TIME ZONE"), "UTC");
}

#[test]
fn invalid_values_are_22023() {
    let mut s = session("invalid");
    assert_eq!(code(&mut s, "SET TIME ZONE 'Mars/Olympus'"), "22023");
    assert_eq!(code(&mut s, "SET timezone TO 'Mars/Olympus'"), "22023");
    assert_eq!(code(&mut s, "SET NAMES 'KLINGON'"), "22023");
    assert_eq!(code(&mut s, "SET client_encoding TO 'KLINGON'"), "22023");
    // A refused value leaves the setting as it was.
    assert_eq!(one(&mut s, "SHOW TIME ZONE"), "UTC");
    // Valid encodings of the documentation's table.
    one(&mut s, "SET NAMES 'UTF8'");
    one(&mut s, "SET client_encoding TO 'SQL_ASCII'");
    one(&mut s, "SET client_encoding TO 'latin1'");
    // IntervalStyle: postgres is the only style written.
    one(&mut s, "SET intervalstyle = 'postgres'");
    for style in ["iso_8601", "sql_standard", "postgres_verbose"] {
        assert_eq!(code(&mut s, &format!("SET intervalstyle = '{style}'")), "0A000");
    }
    assert_eq!(code(&mut s, "SET intervalstyle = 'klingon'"), "22023");
    assert_eq!(one(&mut s, "SHOW intervalstyle"), "postgres");
    assert_eq!(one(&mut s, "SELECT interval '1 day 2 hours'"), "1 day 02:00:00");
}
