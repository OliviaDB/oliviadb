// SPDX-License-Identifier: Apache-2.0
//! History release of the server (spec/server-limits.md 15), on the keeper's clocks moved
//! forward; the versions themselves are written now.

mod common;

use common::{SCHEMA, T};
use oliviadb_core::clock::{Clock, ManualClock, SystemClock};
use oliviadb_core::retention::{DAY_MS, Gate, HOUR_MS, History, Keeper, Reason, Window};
use serde_json::{Value, json};
use std::sync::Arc;

struct Server {
    t: T,
    wall: Arc<ManualClock>,
    mono: Arc<ManualClock>,
    /// The first version of the account, replaced once.
    old: String,
}

fn server(name: &str, history: History, had_data: bool) -> Server {
    let schema = SCHEMA.replace("profile teller for service \"svc\" {", "profile teller for service \"svc\" {\n  consistency strong, as_of allowed");
    let mut t = T::with_schema(name, &schema);
    t.account("A1");
    let old = t.ok("GET", "/v1/aggregates/Account/A1", Value::Null)["version"].as_str().unwrap().to_string();
    t.ok("PATCH", "/v1/aggregates/Account/A1", json!({"add": {"balance": "1.00"}}));
    let file = std::env::temp_dir().join(format!("oliviadb-history-{name}-{}.state", std::process::id()));
    let _ = std::fs::remove_file(&file);
    let wall = Arc::new(ManualClock::new(SystemClock.now_millis()));
    let mono = Arc::new(ManualClock::new(0));
    t.app.set_history(Arc::new(Keeper::open(file, history, had_data, wall.clone(), mono.clone())));
    Server { t, wall, mono, old }
}

impl Server {
    /// `days` pass, the server making a round every hour.
    fn pass(&self, days: u64) -> Gate {
        let mut gate = self.t.app.release_history().unwrap();
        for _ in 0..days * DAY_MS / HOUR_MS {
            self.wall.advance(HOUR_MS);
            self.mono.advance(HOUR_MS);
            gate = self.t.app.release_history().unwrap();
        }
        gate
    }

    fn read_old(&self) -> Result<(), (u16, &'static str)> {
        let path = format!("/v1/aggregates/Account/A1?as_of={}", self.old);
        self.t.run("GET", &path, Value::Null).map(|_| ()).map_err(|e| (e.status, e.kind))
    }
}

#[test]
fn a_replaced_version_is_released_after_the_window() {
    let s = server("month", History::default(), false);
    assert_eq!(s.pass(29), Gate::Open);
    assert_eq!(s.read_old(), Ok(()));
    s.pass(2);
    assert_eq!(s.read_old(), Err((410, "gone")));
}

#[test]
fn state_and_aggregates_keep_the_longer_window() {
    let s = server("shared", History { state: Window::Keep(DAY_MS), ..History::default() }, false);
    s.pass(3);
    assert_eq!(s.read_old(), Ok(()));
}

#[test]
fn all_releases_nothing() {
    let s = server("all", History::all_kinds(Window::All), false);
    s.pass(90);
    assert_eq!(s.read_old(), Ok(()));
}

#[test]
fn an_upgrade_releases_nothing_for_seven_days() {
    let s = server("upgrade", History::all_kinds(Window::Keep(DAY_MS)), true);
    assert!(matches!(s.pass(6), Gate::Waiting { why: Reason::Upgrade, .. }));
    assert_eq!(s.read_old(), Ok(()));
    assert_eq!(s.pass(2), Gate::Open);
    assert_eq!(s.read_old(), Err((410, "gone")));
}

/// A change-stream position is refused when a change after it is gone (native-protocol.md 4,
/// "A position that is too old": `from` is older than the changes the server keeps), not
/// because the versions of its own time are released: the position of a stream that had
/// nothing to give stays good while the changes after it are kept.
#[test]
fn a_position_stays_good_while_nothing_after_it_is_released() {
    let schema = SCHEMA.replace("  mask Account.owner partial(2)", "  mask Account.owner partial(2)\n  watch Account/**");
    let mut t = T::with_schema("quiet-stream", &schema);
    let file = std::env::temp_dir().join(format!("oliviadb-history-quiet-stream-{}.state", std::process::id()));
    let _ = std::fs::remove_file(&file);
    let wall = Arc::new(ManualClock::new(SystemClock.now_millis()));
    let mono = Arc::new(ManualClock::new(0));
    t.app.set_history(Arc::new(Keeper::open(file, History::default(), false, wall.clone(), mono.clone())));
    let read = |from: &str| oliviadb_server::cdc::batch(&t.app, &t.caller, &["Account/*".to_string()], from, 100);
    // Nothing is written yet: the position is the one before the first change.
    let (none, start) = read("start").unwrap();
    assert!(none.is_empty(), "{none:?}");
    t.account("A1");
    t.app.release_history().unwrap();
    let (changes, after) = read(&start).unwrap_or_else(|e| panic!("{}", e.detail));
    assert_eq!(changes.len(), 1);
    // A month on, the change after `start` is released: now it is too old.
    for _ in 0..31 * DAY_MS / HOUR_MS {
        wall.advance(HOUR_MS);
        mono.advance(HOUR_MS);
        t.app.release_history().unwrap();
    }
    let e = read(&start).expect_err("a change after the position is gone");
    assert_eq!((e.status, e.kind), (410, "gone"), "{}", e.detail);
    // The position after the last change stays good through the same month.
    assert!(read(&after).unwrap_or_else(|e| panic!("{}", e.detail)).0.is_empty());
    // The oldest position the refusal names is accepted, and so is `start`.
    let oldest = e.members.iter().find(|(k, _)| *k == "oldest_position").and_then(|(_, v)| v.as_str()).expect("oldest_position").to_string();
    for from in [oldest.as_str(), "start"] {
        let (kept, _) = read(from).unwrap_or_else(|e| panic!("{from}: {}", e.detail));
        assert!(kept.is_empty(), "{kept:?}");
    }
}

/// The memory stream answers an old position as the aggregate stream does.
#[test]
fn a_released_memory_position_is_410_position_expired() {
    let s = server("memory-stream", History::default(), false);
    let read = |from: &str| oliviadb_server::cdc::batch(&s.t.app, &s.t.caller, &["MEMORY".to_string()], from, 100);
    let (_, start) = read("start").unwrap_or_else(|e| panic!("{}", e.detail));
    let tenant = s.t.caller.identity.tenant.clone();
    s.t.app.core.memory().assert_fact(&tenant, "crm", "Ann", "location", "Paris", "crm:1", oliviadb_memory::SourceKind::System, None).unwrap();
    s.t.app.release_history().unwrap();
    assert_eq!(read(&start).unwrap_or_else(|e| panic!("{}", e.detail)).0.len(), 1);
    s.pass(31);
    let e = read(&start).expect_err("the change after the position is gone");
    assert_eq!((e.status, e.kind), (410, "gone"), "{}", e.detail);
    let oldest = e.members.iter().find(|(k, _)| *k == "oldest_position").and_then(|(_, v)| v.as_str()).expect("oldest_position").to_string();
    read(&oldest).unwrap_or_else(|e| panic!("{}", e.detail));
}

/// A start with other windows than the directory was run with says so before anything is
/// released (spec/server-limits.md 15): for a shorter one from when and what, for a longer
/// one that nothing comes back.
#[test]
fn a_start_says_what_a_changed_window_does() {
    let file = std::env::temp_dir().join(format!("oliviadb-history-changes-{}.state", std::process::id()));
    let _ = std::fs::remove_file(&file);
    let now = SystemClock.now_millis();
    let changes = |history: History| {
        let before = oliviadb_core::retention::recorded_history(&file);
        let keeper = Keeper::open(file.clone(), history, false, Arc::new(ManualClock::new(now)), Arc::new(ManualClock::new(0)));
        oliviadb_server::history::changes(&keeper, before, None, now)
    };
    let month = History::default();
    let day = History::all_kinds(Window::Keep(DAY_MS));
    assert!(changes(month).is_empty());
    let said = changes(day);
    assert_eq!(said.len(), 2, "{said:?}");
    let at = |ms: u64| oliviadb_schema::codec::timestamp_text(ms as i64 * 1000);
    let want = format!("history shortened: agent memory from 30d to 1d: from {} on, versions replaced before {} are released", at(now + DAY_MS), at(now));
    assert!(said[0].starts_with(&want), "{said:?}");
    assert!(said[1].starts_with("history shortened: agent state and aggregates from 30d to 1d: "), "{said:?}");
    let said = changes(month);
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(said.iter().all(|l| l.starts_with("history lengthened: ") && l.ends_with("what was released does not come back")), "{said:?}");
    let _ = std::fs::remove_file(&file);
}

/// What was released stays released under a longer window.
#[test]
fn a_longer_window_brings_nothing_back() {
    let mut s = server("longer", History::all_kinds(Window::Keep(DAY_MS)), false);
    s.pass(3);
    assert_eq!(s.read_old(), Err((410, "gone")));
    let file = std::env::temp_dir().join(format!("oliviadb-history-longer-{}.state", std::process::id()));
    s.t.app.set_history(Arc::new(Keeper::open(file, History::all_kinds(Window::All), false, s.wall.clone(), s.mono.clone())));
    s.pass(1);
    assert_eq!(s.read_old(), Err((410, "gone")));
}

/// `known_at` of agent memory asks what was known then: it is answered from the claims, which
/// a release of replaced versions does not remove, so it is answered after one too.
#[test]
fn known_at_of_agent_memory_is_answered_after_a_release() {
    let s = server("known-at", History::all_kinds(Window::Keep(DAY_MS)), false);
    let tenant = s.t.caller.identity.tenant.clone();
    let memory = s.t.app.core.memory();
    let say = |place: &str| {
        memory.assert_fact(&tenant, "crm", "Ann", "location", place, "crm:1", oliviadb_memory::SourceKind::System, None).unwrap();
    };
    say("Paris");
    std::thread::sleep(std::time::Duration::from_millis(5));
    let then = (SystemClock.now_millis() << 16) | 0xFFFF;
    std::thread::sleep(std::time::Duration::from_millis(5));
    say("Lyon");
    let recall = |known_at| {
        let q = oliviadb_memory::Recall {
            tenant: tenant.clone(),
            principal: "crm".into(),
            teams: vec![],
            thread: None,
            query: "Where is Ann?".into(),
            budget: 2000,
            min_ts: None,
            known_at,
            valid_at: None,
            already: vec![],
            alternatives: false,
        };
        memory.recall(&q).unwrap().text
    };
    s.pass(3);
    assert_eq!(s.read_old(), Err((410, "gone")), "a release ran");
    let (was, is) = (recall(Some(then)), recall(None));
    assert!(was.contains("Paris") && !was.contains("Lyon"), "{was}");
    assert!(is.contains("Lyon"), "{is}");
}

/// The `history` member of the statistics names the windows, and the time releasing waits for
/// while it waits.
#[test]
fn the_statistics_name_the_windows() {
    let s = server("report", History::default(), false);
    let r = s.t.app.history_report().unwrap();
    assert_eq!(r, json!({"memory": "30d", "state_and_aggregates": "30d", "dli": "all", "released_from": null}));
    let s = server("report-waits", History::default(), true);
    let r = s.t.app.history_report().unwrap();
    assert!(r["released_from"].is_string(), "{r}");
}
