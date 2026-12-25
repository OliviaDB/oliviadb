// SPDX-License-Identifier: Apache-2.0
//! What a normal reader gets of a subject held under legal hold (nothing, in any output of
//! memory; the subject export of the administrator shows it) and what the text-matching
//! fallback of the outdated marks may be built from (records the reader may read).

use oliviadb_core::clock::ManualClock;
use oliviadb_memory::*;
use std::collections::HashMap;
use std::sync::Arc;

fn open(name: &str, mark_by_text: bool) -> Memory {
    let d = std::env::temp_dir().join(format!("oliviadb-mem-held-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mut c = Config::new(&d, oliviadb_testkit::key("master-7"));
    c.clock = Arc::new(ManualClock::new(1_700_000_000_000));
    c.mark_by_text = mark_by_text;
    Memory::open(c).unwrap()
}

fn viewer(principal: &str) -> Viewer {
    Viewer { tenant: "acme".into(), principal: principal.into(), teams: vec![] }
}

fn fact(m: &Memory, who: &str, entity: &str, value: &str, vis: Visibility) -> u64 {
    match m.assert_fact_as("acme", who, entity, "city", value, "crm:1", SourceKind::System, None, vis).unwrap().0 {
        Decision::New(id) | Decision::Supersede { new: id, .. } => id,
        d => panic!("{d:?}"),
    }
}

fn note(m: &Memory, who: &str, step: &str, entity: &str, text: &str) -> u64 {
    m.remember(&Remember {
        tenant: "acme".into(),
        principal: who.into(),
        thread: "t".into(),
        step_id: step.into(),
        text: text.into(),
        at_ms: None,
        entities: vec![entity.into()],
        claims: vec![],
        durability: Durability::Durable,
        visibility: Visibility::Tenant,
    })
    .unwrap()
    .episode
}

#[test]
fn a_held_subject_gives_a_normal_reader_nothing() {
    let m = open("held", false);
    let old = fact(&m, "bob", "Judy", "zqoldcity", Visibility::Tenant);
    let new = fact(&m, "bob", "Judy", "zqnewcity", Visibility::Tenant);
    let ep = note(&m, "bob", "s1", "Judy", "Judy said zqepisode about her account.");
    m.legal_hold("acme", "Judy", "retention", u64::MAX).unwrap();
    let rep = m.erase_subject("acme", "Judy").unwrap();
    assert!(!rep.key_destroyed);

    let all = Policy::allow_all();
    let none = HashMap::new();
    let v = viewer("bob");
    let held = |what: &str, text: String| assert!(!text.contains("zq") && !text.contains("Judy"), "{what}: {text}");
    held("history", format!("{:?}", m.entity_facts_as_with(&v, "Judy", None, true, true, &all, &none).unwrap().iter().map(|f| &f.value).collect::<Vec<_>>()));
    held("current facts", format!("{:?}", m.entity_facts_as(&v, "Judy", None, false, &all, &none).unwrap().iter().map(|f| &f.value).collect::<Vec<_>>()));
    held("entity names", format!("{:?}", m.entity_names_as(&v, &all, &none).unwrap()));
    held("episodes", format!("{:?}", m.episodes_as(&v, "bob", None, &all, &none).unwrap().iter().map(|e| &e.text).collect::<Vec<_>>()));
    for id in [old, new, ep] {
        held("expand", m.expand_as(&v, id, &all, &none).unwrap_or_default());
        held("watch description", m.node_desc_as(&v, &all, &none, id).map_or(String::new(), |d| d.to_string()));
    }
    let (changes, _) = m.changes_as(&v, &all, &none, "start", 100).unwrap();
    held("changes", changes.iter().filter_map(|c| c.text.clone()).collect());
    let (own, _) = m.own_records(&v, &all, &none, &OwnFilter { status: Some("any".into()), ..Default::default() }, None, 100).unwrap();
    held("own records", serde_json::Value::Array(own).to_string());
    let hits = m.search_as(&v, &Search { query: "Judy account".into(), ..Default::default() }, &all, &none).unwrap();
    held("search", hits.iter().map(|h| h.snippet.clone()).collect());
    let since = m.changes_since(&v, &["Judy".into()], 0).unwrap();
    assert!(since.is_empty(), "watch changes: {since:?}");
    // Matching does not name her either.
    let joined = m.assert_fact_joined("acme", "carol", "Judy.", "city", "zqx", "crm:2", SourceKind::System, None, Visibility::Private).unwrap().2;
    assert!(joined.is_empty(), "{joined:?}");

    // The administrator's export of the subject shows what is kept.
    let x = m.export_subject("acme", "Judy").unwrap().to_string();
    assert!(x.contains("zqoldcity") && x.contains("zqnewcity") && x.contains("zqepisode"), "{x}");
}
#[test]
fn the_text_fallback_does_not_confirm_a_value_the_reader_cannot_see() {
    let m = open("marks", true);
    fact(&m, "bob", "Ann Lee", "Oslo", Visibility::Private);
    fact(&m, "bob", "Ann Lee", "Bergen", Visibility::Private);
    fact(&m, "carol", "Ann Lee", "Rome", Visibility::Tenant);
    // Carol guesses at what she cannot see.
    let guess = note(&m, "carol", "g", "Ann Lee", "Note: Ann Lee lived in Oslo.");
    let all = Policy::allow_all();
    let none = HashMap::new();
    let marks = m.episode_outdated(&viewer("carol"), guess, &all, &none);
    assert!(marks.is_empty(), "{marks:?}");
    // What she can see is marked as before.
    let old = note(&m, "carol", "o", "Ann Lee", "Note: Ann Lee lives in Rome.");
    fact(&m, "carol", "Ann Lee", "Paris", Visibility::Tenant);
    assert_eq!(m.episode_outdated(&viewer("carol"), old, &all, &none).superseded_by.len(), 1);
}
