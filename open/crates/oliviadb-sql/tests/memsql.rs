// SPDX-License-Identifier: Apache-2.0
//! SQL over agent memory (`oliviadb_sql::memsql`): views per principal, isolation, policies,
//! read-only, limits, erasure. Expected rows are written from the records the test makes,
//! never from what the engine printed.

use oliviadb_core::clock::ManualClock;
use oliviadb_memory::*;
use oliviadb_sql::exec::Limits;
use oliviadb_sql::memsql;
use oliviadb_sql::value::Val;
use std::collections::HashMap;
use std::sync::Arc;

const T0: u64 = 1_700_000_000_000;
const MIN: u64 = 60_000;

fn open(name: &str) -> (Arc<Memory>, std::path::PathBuf) {
    let d = std::env::temp_dir().join(format!("oliviadb-memsql-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mut c = Config::new(&d, oliviadb_testkit::key("master-memsql"));
    c.clock = Arc::new(ManualClock::new(T0));
    (Arc::new(Memory::open(c).unwrap()), d)
}

#[allow(clippy::too_many_arguments)]
fn put(m: &Memory, p: &str, step: &str, thread: &str, text: &str, at: u64, vis: Visibility, claims: &[(&str, &str, &str)]) -> u64 {
    let mut ents: Vec<String> = claims.iter().map(|c| c.0.to_string()).collect();
    ents.dedup();
    m.remember(&Remember {
        tenant: "acme".into(),
        principal: p.into(),
        thread: thread.into(),
        step_id: step.into(),
        text: text.into(),
        at_ms: Some(at),
        entities: ents,
        claims: claims
            .iter()
            .map(|(e, a, v)| ClaimIn { entity: e.to_string(), attr: a.to_string(), value: v.to_string(), valid_from: Some(T0), inferred: false })
            .collect(),
        durability: Durability::Durable,
        visibility: vis,
    })
    .unwrap()
    .episode
}

fn sess(m: &Arc<Memory>, who: &str, policy: Policy, limits: Limits) -> oliviadb_sql::exec::Session {
    let v = Viewer { tenant: "acme".into(), principal: who.into(), teams: vec![] };
    memsql::session(m.clone(), v, policy, HashMap::new(), None, None, limits)
}

fn q(s: &mut oliviadb_sql::exec::Session, sql: &str) -> Vec<Vec<Val>> {
    memsql::run(s, sql, 1000).unwrap_or_else(|e| panic!("{sql}: {e}")).0.rows
}

fn text(v: &Val) -> String {
    v.as_text().unwrap_or_default()
}

fn column(rows: Vec<Vec<Val>>, i: usize) -> Vec<String> {
    rows.iter().map(|r| text(&r[i])).collect()
}

#[test]
fn views_are_per_principal_and_read_only() {
    let (m, d) = open("views");
    put(&m, "agent-a", "s1", "t1", "Ann lives in Oslo", T0, Visibility::Private, &[("Ann", "city", "Oslo")]);
    put(&m, "agent-a", "s2", "t1", "shared note on budget", T0 + MIN, Visibility::Tenant, &[]);
    put(&m, "agent-b", "s1", "t9", "b private diary in Rome", T0 + 2 * MIN, Visibility::Private, &[("Ben", "city", "Rome")]);
    let mut a = sess(&m, "agent-a", Policy::allow_all(), Limits::default());
    let mut b = sess(&m, "agent-b", Policy::allow_all(), Limits::default());
    assert_eq!(column(q(&mut a, "SELECT body FROM memory.episodes ORDER BY at_ms"), 0), vec!["Ann lives in Oslo", "shared note on budget"]);
    assert_eq!(column(q(&mut b, "SELECT body FROM memory.episodes ORDER BY at_ms"), 0), vec!["shared note on budget", "b private diary in Rome"]);
    assert_eq!(column(q(&mut a, "SELECT entity, attr, value FROM memory.facts"), 2), vec!["Oslo"]);
    assert_eq!(column(q(&mut b, "SELECT entity, value FROM memory.facts"), 1), vec!["Rome"]);
    // Unqualified names, aggregates, time comparison.
    assert_eq!(text(&q(&mut a, "SELECT count(*) FROM episodes WHERE at >= '2023-11-14 22:14:00'")[0][0]), "1");
    assert_eq!(column(q(&mut a, "SELECT principal FROM episodes WHERE thread = 't1' AND visibility = 'tenant'"), 0), vec!["agent-a"]);
    // Writes and everything but SELECT are refused, with the code of a read-only transaction.
    for w in ["INSERT INTO memory.episodes (id) VALUES (1)", "UPDATE memory.facts SET value = 'x'", "DELETE FROM memory.episodes"] {
        let e = memsql::run(&mut a, w, 10).unwrap_err();
        assert!(e.starts_with("25006:"), "{w}: {e}");
    }
    assert!(memsql::run(&mut a, "DROP TABLE memory.episodes", 10).is_err());
    assert!(memsql::run(&mut a, "BEGIN", 10).is_err());
    // Nothing changed.
    assert_eq!(q(&mut a, "SELECT id FROM memory.episodes").len(), 2);
    drop((a, b));
    drop(m);
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn policies_mask_hide_and_filter_rows() {
    let (m, d) = open("policy");
    put(
        &m,
        "agent-a",
        "s1",
        "t1",
        "Bruno holds passport R987654 and risk R987654",
        T0,
        Visibility::Private,
        &[("Bruno", "passport", "R987654"), ("Bruno", "risk", "R987654")],
    );
    put(&m, "agent-a", "s2", "t1", "Alice holds passport P123456", T0 + MIN, Visibility::Private, &[("Alice", "passport", "P123456")]);
    m.set_entity_attrs("acme", "Alice", &[("branch", "A")]).unwrap();
    m.set_entity_attrs("acme", "Bruno", &[("branch", "B")]).unwrap();
    let u: HashMap<String, String> = [("branch".to_string(), "A".to_string())].into();
    let branch = Policy {
        name: "branch".into(),
        predicates: vec![Predicate { attr: "branch".into(), op: Op::Eq, values: vec!["$user.branch".into()] }],
        all_entities: false,
        attributes: None,
        masks: vec![("passport".into(), MaskHow::Partial(2))],
        mask_personal_data: false,
    };
    let v = Viewer { tenant: "acme".into(), principal: "agent-a".into(), teams: vec![] };
    let mut s = memsql::session(m.clone(), v.clone(), branch.clone(), u.clone(), None, None, Limits::default());
    // Only branch A rows; the passport value is masked to its last two characters.
    assert_eq!(column(q(&mut s, "SELECT value FROM memory.facts"), 0), vec!["*****56"]);
    assert_eq!(column(q(&mut s, "SELECT body FROM memory.episodes"), 0), vec!["Alice holds passport P123456"]);
    assert!(q(&mut s, "SELECT * FROM memory.facts WHERE value = 'R987654'").is_empty());
    // A hidden attribute is not a row at all.
    let hide = Policy { attributes: Some(vec!["risk".into()]), ..Policy::allow_all() };
    let mut h = memsql::session(m.clone(), v, hide, HashMap::new(), None, None, Limits::default());
    assert_eq!(column(q(&mut h, "SELECT attr FROM memory.facts"), 0), vec!["risk"]);
    // Personal-data masking without a masker is refused, never silently off.
    let pii = Policy { mask_personal_data: true, ..Policy::allow_all() };
    let mut p = sess(&m, "agent-a", pii, Limits::default());
    assert!(memsql::run(&mut p, "SELECT body FROM memory.episodes", 10).is_err());
    drop((s, h, p));
    drop(m);
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn scans_are_bounded_and_a_thread_condition_reads_only_the_thread() {
    let (m, d) = open("limits");
    for i in 0..200u64 {
        put(&m, "agent-a", &format!("s{i}"), &format!("t{}", i % 20), &format!("note {i}"), T0 + i * 1000, Visibility::Private, &[]);
    }
    // A scan limit of 50 stops a statement that has to read the tenant ...
    let mut s = sess(&m, "agent-a", Policy::allow_all(), Limits { scan_rows: Some(50), timeout_ms: None });
    let e = memsql::run(&mut s, "SELECT count(*) FROM memory.episodes", 10).unwrap_err();
    assert!(e.starts_with("54000:"), "{e}");
    // ... but not one that names a thread (10 episodes, read through the thread's index).
    assert_eq!(text(&q(&mut s, "SELECT count(*) FROM memory.episodes WHERE thread = 't3'")[0][0]), "10");
    // The answer is cut at the row cap and says so.
    let mut free = sess(&m, "agent-a", Policy::allow_all(), Limits::default());
    let (rs, more) = memsql::run(&mut free, "SELECT id FROM memory.episodes", 25).unwrap();
    assert_eq!((rs.rows.len(), more), (25, true));
    drop((s, free));
    drop(m);
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn erasure_removes_rows_and_known_at_reads_the_past() {
    let (m, d) = open("erase");
    put(&m, "agent-a", "s1", "t1", "Ann Lee collects narwhal figures", T0, Visibility::Private, &[("Ann Lee", "hobby", "narwhal")]);
    let known = m.last_ts();
    put(&m, "agent-a", "s2", "t1", "an unrelated note", T0 + MIN, Visibility::Private, &[]);
    let v = Viewer { tenant: "acme".into(), principal: "agent-a".into(), teams: vec![] };
    let mut now = sess(&m, "agent-a", Policy::allow_all(), Limits::default());
    assert_eq!(q(&mut now, "SELECT id FROM memory.episodes").len(), 2);
    let mut then = memsql::session(m.clone(), v, Policy::allow_all(), HashMap::new(), Some(known), None, Limits::default());
    assert_eq!(column(q(&mut then, "SELECT body FROM memory.episodes"), 0), vec!["Ann Lee collects narwhal figures"]);
    m.erase_subject("acme", "Ann Lee").unwrap();
    let mut after = sess(&m, "agent-a", Policy::allow_all(), Limits::default());
    assert_eq!(column(q(&mut after, "SELECT body FROM memory.episodes"), 0), vec!["an unrelated note"]);
    assert!(q(&mut after, "SELECT id FROM memory.facts").is_empty());
    drop((now, then, after));
    drop(m);
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn a_statement_may_scan_a_table_twice() {
    // A self-join, a join with the other table and a subquery each scan memory again while
    // the first scan is open; none of them may fail (the rows below are the ones made here).
    let (m, d) = open("twice");
    put(&m, "agent-a", "s1", "t1", "Ann lives in Oslo", T0, Visibility::Tenant, &[("Ann", "city", "Oslo")]);
    put(&m, "agent-a", "s2", "t1", "Ben lives in Rome", T0 + MIN, Visibility::Tenant, &[("Ben", "city", "Rome")]);
    put(&m, "agent-a", "s3", "t2", "a third note", T0 + 2 * MIN, Visibility::Tenant, &[]);
    let mut a = sess(&m, "agent-a", Policy::allow_all(), Limits::default());
    assert_eq!(text(&q(&mut a, "SELECT count(*) FROM memory.episodes a, memory.episodes b")[0][0]), "9");
    assert_eq!(text(&q(&mut a, "SELECT count(*) FROM memory.episodes e JOIN memory.facts f ON f.entity = 'Ann'")[0][0]), "3");
    assert_eq!(text(&q(&mut a, "SELECT count(*) FROM memory.episodes WHERE id IN (SELECT id FROM memory.episodes WHERE thread = 't1')")[0][0]), "2");
    drop(a);
    drop(m);
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn text_matching_runs_in_linear_time() {
    // Patterns that make a backtracking matcher take exponential time (the text and the
    // patterns are made here); each statement must end at once, with the right answer or a
    // plain error, in the projection and over memory rows.
    let (m, d) = open("matching");
    let bad = format!("{}!", "a".repeat(40));
    put(&m, "agent-a", "s1", "t1", &bad, T0, Visibility::Tenant, &[]);
    let mut a = sess(&m, "agent-a", Policy::allow_all(), Limits { scan_rows: None, timeout_ms: Some(10_000) });
    let start = std::time::Instant::now();
    assert_eq!(text(&q(&mut a, &format!("SELECT '{bad}' ~ '(a+)+$'"))[0][0]), "f");
    let like = format!("{}b", "%a".repeat(20));
    assert_eq!(text(&q(&mut a, &format!("SELECT '{}' LIKE '{like}'", "a".repeat(60)))[0][0]), "f");
    assert_eq!(text(&q(&mut a, "SELECT count(*) FROM memory.episodes WHERE body ~ '(a+)+$'")[0][0]), "0");
    assert_eq!(text(&q(&mut a, &format!("SELECT count(*) FROM memory.episodes WHERE body LIKE '{like}'"))[0][0]), "0");
    assert_eq!(text(&q(&mut a, "SELECT count(*) FROM memory.episodes WHERE body ~ '^a+!$'")[0][0]), "1");
    assert!(start.elapsed().as_secs() < 5, "took {:?}", start.elapsed());
    // A pattern longer than the cap is refused by name.
    let long = "a".repeat(5000);
    let e = memsql::run(&mut a, &format!("SELECT 'x' ~ '{long}'"), 10).unwrap_err();
    assert!(e.contains("too long"), "{e}");
    let e = memsql::run(&mut a, &format!("SELECT 'x' LIKE '{long}'"), 10).unwrap_err();
    assert!(e.contains("too long"), "{e}");
    drop(a);
    drop(m);
    let _ = std::fs::remove_dir_all(d);
}

/// A statement at the parser's limits runs on a thread with a stack of 2 MiB; one beyond them
/// is an error and the session goes on (SQLSTATE 54001, `statement_too_complex`: PostgreSQL 16
/// documentation, Appendix A).
#[test]
fn statements_at_the_nesting_limits_run_on_a_small_stack() {
    use oliviadb_sql::sql::{MAX_CHAINED, MAX_NESTING};
    let (m, d) = open("depth");
    put(&m, "ann", "s1", "t", "one", T0, Visibility::Tenant, &[("Ann", "city", "Rome")]);
    let work = move || {
        let mut s = sess(&m, "ann", Policy::allow_all(), Limits::default());
        let nest = |open: &str, x: &str, close: &str, n: usize| format!("SELECT {}{x}{} FROM memory.episodes", open.repeat(n), close.repeat(n));
        let subs = MAX_NESTING / 4 - 3;
        let row = |s: &mut _, sql: String| q(s, &sql)[0][0].clone();
        assert_eq!(row(&mut s, nest("(", "1", ")", MAX_NESTING - 5)), Val::Int(1));
        assert_eq!(row(&mut s, nest("- ", "1", "", 100)), Val::Int(1));
        assert_eq!(row(&mut s, nest("coalesce(", "1", ")", 100)), Val::Int(1));
        assert_eq!(row(&mut s, nest("CASE WHEN true THEN ", "1", " END", 100)), Val::Int(1));
        assert_eq!(row(&mut s, nest("abs(", "1", ")", 100)), Val::Int(1));
        assert_eq!(row(&mut s, format!("SELECT {}1{}", "(SELECT ".repeat(subs / 2), ")".repeat(subs / 2))), Val::Int(1));
        assert_eq!(row(&mut s, format!("SELECT a FROM {}(SELECT 1 AS a) x{}", "(SELECT a FROM ".repeat(subs), ") x".repeat(subs))), Val::Int(1));
        assert_eq!(row(&mut s, format!("SELECT 1{} FROM memory.episodes", " + 1".repeat(MAX_CHAINED))), Val::Int(1 + MAX_CHAINED as i64));
        assert_eq!(row(&mut s, format!("SELECT 1{} FROM memory.episodes", "::bigint".repeat(MAX_CHAINED))), Val::Int(1));
        // Work in line with the length: every operand is evaluated, and its type found, once.
        assert_eq!(row(&mut s, format!("SELECT 1{} FROM memory.episodes WHERE 1{} > 0", " * 1".repeat(400), " + 1".repeat(400))), Val::Int(1));
        let both = format!("SELECT {}1{}{} FROM memory.episodes", "abs(".repeat(110), "::bigint".repeat(MAX_CHAINED), ")".repeat(110));
        assert_eq!(row(&mut s, both), Val::Int(1));
        let long = (0..20_000).map(|i| format!("thread <> 'x{i}'")).collect::<Vec<_>>().join(" AND ");
        assert_eq!(row(&mut s, format!("SELECT count(*) FROM memory.episodes WHERE {long}")), Val::Int(1));
        let e = memsql::run(&mut s, &nest("(", "1", ")", 100_000), 10).expect_err("refused");
        assert!(format!("{e:?}").contains("54001"), "{e:?}");
        assert_eq!(row(&mut s, "SELECT 1".into()), Val::Int(1));
    };
    // A debug build's frames are about eight times those of a release build.
    let stack = if cfg!(debug_assertions) { 16 << 20 } else { 2 << 20 };
    std::thread::Builder::new().stack_size(stack).spawn(work).unwrap().join().unwrap();
    let _ = std::fs::remove_dir_all(d);
}

/// `replace` on a character(n) value works on its text without the trailing blanks (PostgreSQL
/// 16 documentation, 8.3 "Character Types": they are removed on conversion to another string
/// type); it answered NULL.
#[test]
fn replace_takes_a_character_value() {
    let (m, d) = open("replace-char");
    let mut s = sess(&m, "agent-a", Policy::allow_all(), Limits { scan_rows: None, timeout_ms: Some(60_000) });
    let st = s.parse("SELECT replace($1, 'C', 'X'), replace('aCa', $2, 'X')").unwrap();
    let oliviadb_sql::exec::Outcome::Rows(rs) = s.run(&st, &[Val::Char("C1  ".into(), false), Val::Char("C ".into(), false)]).unwrap() else { panic!("rows") };
    assert_eq!(rs.rows[0], [Val::Text("X1".into()), Val::Text("aXa".into())]);
    let _ = std::fs::remove_dir_all(d);
}
