// SPDX-License-Identifier: Apache-2.0
//! An erasure that a stop interrupts is finished by the next open (OliviaDB/oliviadb#1052): at
//! every point between its record and its end, and when the recovery itself is stopped.

use oliviadb_core::clock::ManualClock;
use oliviadb_memory::*;
use std::path::Path;
use std::sync::Arc;

fn config(d: &Path, stop: Option<u8>) -> Config {
    let mut c = Config::new(d, oliviadb_testkit::key("master-5"));
    c.clock = Arc::new(ManualClock::new(1_700_000_000_000));
    c.erase_stop = stop;
    c
}

fn remember(m: &Memory, step: &str, who: &str, durable: bool) {
    m.remember(&Remember {
        tenant: "acme".into(),
        principal: "agent".into(),
        thread: "th".into(),
        step_id: step.into(),
        text: format!("{who} bought a kiwi, order {step}."),
        at_ms: None,
        entities: vec![who.into()],
        claims: vec![ClaimIn { entity: who.into(), attr: "city".into(), value: "Lisbon".into(), valid_from: None, inferred: false }],
        durability: if durable { Durability::Durable } else { Durability::Session },
        visibility: Visibility::Tenant,
    })
    .unwrap();
}

fn episodes(m: &Memory, who: &str) -> Option<usize> {
    match m.export_subject("acme", who) {
        Ok(v) => Some(v["episodes"].as_array().unwrap().len()),
        Err(MemError::NotFound(_)) => None,
        Err(e) => panic!("{e}"),
    }
}

fn filled(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("oliviadb-erstop-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let m = Memory::open(config(&d, None)).unwrap();
    for i in 0..6 {
        remember(&m, &format!("a{i}"), "Ann Lee", i % 2 == 0);
        remember(&m, &format!("b{i}"), "Bob Stone", i % 2 == 0);
    }
    m.state.put("acme", "agent", &["prefs".into()], "ann", serde_json::json!({"subject": "Ann Lee", "diet": "none"}), &Default::default()).unwrap();
    d
}

/// Open and finish what was interrupted, as a server does; the lines of the log.
fn open(d: &Path, stop: Option<u8>) -> (Memory, Vec<String>) {
    let m = Memory::open(config(d, stop)).unwrap();
    let lines = std::sync::Mutex::new(vec![]);
    m.finish_interrupted_erasures(&|l| lines.lock().unwrap().push(l.to_string())).unwrap();
    let lines = lines.into_inner().unwrap();
    assert!(lines.iter().all(|l| !l.contains("Ann")), "{lines:?}");
    (m, lines)
}

fn documents(m: &Memory) -> usize {
    m.state.subject_items("acme", "Ann Lee").unwrap().len()
}

/// Nothing of Ann is left, Bob is whole, and the log says once what was finished.
fn gone(d: &Path) {
    let (m, lines) = open(d, None);
    assert!(lines.len() == 2 && lines[0].starts_with("finishing an erasure") && lines[1].starts_with("finished the erasure"), "{lines:?}");
    assert_eq!(documents(&m), 0);
    assert_eq!(episodes(&m, "Ann Lee"), None);
    assert_eq!(episodes(&m, "Bob Stone"), Some(6));
    let v = Viewer { tenant: "acme".into(), principal: "agent".into(), teams: vec![] };
    assert_eq!(m.entity_names(&v).unwrap(), ["Bob Stone"]);
    assert!(m.entity_facts(&v, "Ann Lee", None, true).unwrap().is_empty());
    drop(m);
    // A second open finds nothing left to do.
    assert!(open(d, None).1.is_empty());
}

#[test]
fn a_stop_at_any_point_of_an_erasure_is_finished_by_the_next_open() {
    for point in 1..=9 {
        let d = filled(&format!("p{point}"));
        let m = Memory::open(config(&d, Some(point))).unwrap();
        let e = m.erase_subject("acme", "Ann Lee").unwrap_err().to_string();
        assert!(e.contains(&format!("erasure point {point}")), "{e}");
        drop(m);
        gone(&d);
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[test]
fn a_recovery_that_is_stopped_is_finished_by_the_one_after() {
    for point in [3, 4, 6, 7, 8, 9] {
        let d = filled(&format!("r{point}"));
        let m = Memory::open(config(&d, Some(1))).unwrap();
        m.erase_subject("acme", "Ann Lee").unwrap_err();
        drop(m);
        // The recovery stops too: the open goes on and names the erasure.
        let (m, lines) = open(&d, Some(point));
        assert!(lines.len() == 2 && lines[1].contains("is not finished") && lines[1].contains("repeat the erasure"), "{lines:?}");
        drop(m);
        gone(&d);
        let _ = std::fs::remove_dir_all(&d);
    }
}

/// Repeating an erasure that did not end completes it, and the answer says so.
#[test]
fn a_repeated_erasure_says_that_it_finished_an_earlier_one() {
    let d = filled("again");
    let (m, _) = open(&d, Some(2));
    m.erase_subject("acme", "Ann Lee").unwrap_err();
    drop(m);
    // Not restarted through the finishing call: the operator repeats the erasure.
    let m = Memory::open(config(&d, None)).unwrap();
    assert!(m.erase_subject("acme", "Ann Lee").unwrap().finished_interrupted);
    assert_eq!(episodes(&m, "Ann Lee"), None);
    drop(m);
    assert!(open(&d, None).1.is_empty());
    let _ = std::fs::remove_dir_all(&d);
}
