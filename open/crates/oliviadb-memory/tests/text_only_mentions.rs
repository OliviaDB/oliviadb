// SPDX-License-Identifier: Apache-2.0
//! An export and an erasure say when episodes name the subject only in their text, with and
//! without a personal-data detector (OliviaDB/oliviadb#1182).

use oliviadb_memory::text::MentionFinder;
use oliviadb_memory::*;
use std::sync::Arc;

/// A detector that finds `Ann Lee`, except in meeting notes.
struct Finds;

impl MentionFinder for Finds {
    fn persons(&self, text: &str) -> Vec<String> {
        if text.contains("Ann Lee") && !text.starts_with("Meeting notes") { vec!["Ann Lee".into()] } else { vec![] }
    }
}

fn open(name: &str, detector: bool) -> (Memory, std::path::PathBuf) {
    let d = std::env::temp_dir().join(format!("oliviadb-textonly-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mut c = Config::new(&d, oliviadb_testkit::key("master-7"));
    if detector {
        c.mentions = Some(Arc::new(Finds));
    }
    (Memory::open(c).unwrap(), d)
}

fn put(m: &Memory, step: &str, text: &str, entities: &[&str]) {
    m.remember(&Remember {
        tenant: "acme".into(),
        principal: "agent-a".into(),
        thread: "t".into(),
        step_id: step.into(),
        text: text.into(),
        at_ms: None,
        entities: entities.iter().map(|s| s.to_string()).collect(),
        claims: vec![],
        durability: Durability::Durable,
        visibility: Visibility::Tenant,
    })
    .unwrap();
}

fn said(v: &[String]) -> Option<&String> {
    v.iter().find(|s| s.starts_with("episodes that name the person only in their text"))
}

fn exported(m: &Memory) -> (usize, Vec<String>) {
    let e = m.export_subject("acme", "Ann Lee").unwrap();
    let not_reached = e["not_reached"].as_array().unwrap().iter().map(|s| s.as_str().unwrap().to_string()).collect();
    (e["episodes"].as_array().unwrap().len(), not_reached)
}

#[test]
fn without_a_detector_export_and_erase_say_what_stays() {
    let (m, d) = open("off", false);
    put(&m, "e1", "Ann Lee lives in Lyon.", &["Ann Lee"]);
    put(&m, "e2", "Meeting notes: Ann Lee asked for a refund.", &[]);
    put(&m, "e3", "Lee and Ann went home.", &[]);
    let (n, not_reached) = exported(&m);
    let line = said(&not_reached).unwrap();
    assert!(n == 1 && line.contains("no personal-data detector is running") && line.contains("(1 episode "), "{not_reached:?}");
    let rep = m.erase_subject("acme", "Ann Lee").unwrap();
    assert_eq!(rep.episodes_shredded, 1);
    assert!(said(&rep.not_reached).unwrap().contains("(1 episode "), "{:?}", rep.not_reached);
    // Nothing of the subject is left but the text: the answer for it says so.
    let e = m.export_subject("acme", "Ann Lee").unwrap_err().to_string();
    assert!(e.contains("1 episode has the name in its text"), "{e}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn without_a_detector_the_line_is_there_when_nothing_is_left() {
    let (m, d) = open("off-none", false);
    put(&m, "e1", "Ann Lee lives in Lyon.", &["Ann Lee"]);
    let (_, not_reached) = exported(&m);
    assert!(said(&not_reached).unwrap().contains("none has the name in its text now"), "{not_reached:?}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn with_a_detector_only_what_it_missed_is_said() {
    let (m, d) = open("on", true);
    put(&m, "e1", "Ann Lee lives in Lyon.", &["Ann Lee"]);
    put(&m, "e2", "Ann Lee asked for a refund.", &[]);
    let (n, not_reached) = exported(&m);
    assert!(n == 2 && said(&not_reached).is_none(), "{n} {not_reached:?}");
    put(&m, "e3", "Meeting notes: Ann Lee called again.", &[]);
    let rep = m.erase_subject("acme", "Ann Lee").unwrap();
    assert_eq!(rep.episodes_shredded, 2);
    let line = said(&rep.not_reached).unwrap();
    assert!(line.contains("did not record: 1 episode "), "{line}");
    let _ = std::fs::remove_dir_all(&d);
}

/// OliviaDB/oliviadb#1183: the replay of a step whose episode was erased says so.
#[test]
fn the_replay_of_an_erased_step_says_erased() {
    let (m, d) = open("replay", false);
    let r = Remember {
        tenant: "acme".into(),
        principal: "agent-a".into(),
        thread: "t".into(),
        step_id: "e1".into(),
        text: "Ann Lee lives in Lyon.".into(),
        at_ms: None,
        entities: vec!["Ann Lee".into()],
        claims: vec![],
        durability: Durability::Durable,
        visibility: Visibility::Tenant,
    };
    assert!(!m.remember(&r).unwrap().erased);
    let again = m.remember(&r).unwrap();
    assert!(again.replayed && !again.erased, "{again:?}");
    let session = Remember { step_id: "s1".into(), durability: Durability::Session, ..r.clone() };
    m.remember(&session).unwrap();
    assert!(!m.remember(&session).unwrap().erased);
    m.erase_subject("acme", "Ann Lee").unwrap();
    for step in [&r, &session] {
        let again = m.remember(step).unwrap();
        assert!(again.replayed && again.erased, "{again:?}");
    }
    let _ = std::fs::remove_dir_all(&d);
}
