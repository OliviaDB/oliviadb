// SPDX-License-Identifier: Apache-2.0
//! A corrected fact and the summaries written before it (OliviaDB/oliviadb#439, #438).
//!
//! The scenario is the one of the paper "Beyond Source Records" (arXiv 2612.06827): an agent
//! holds a summary, a plan and a state document that still say the old value after the source
//! fact was corrected. The pass criteria P1 to P7 are those of issue #439, written there before
//! this code: the agent acts on the new value, nothing that shows the old one lacks an outdated
//! mark (the paper's context-violation metric C is 0), the history still explains the change,
//! and the old text is returned verbatim everywhere. The marks are never a rewrite.

use oliviadb_core::clock::ManualClock;
use oliviadb_memory::state::Put;
use oliviadb_memory::*;
use serde_json::json;
use std::sync::Arc;

const T0: u64 = 1_700_000_000_000;

struct World {
    m: Memory,
    clock: Arc<ManualClock>,
    v: Viewer,
    /// The facts of E1 and the summaries, by name.
    old_deadline: u64,
    unaffected: u64,
    ep_e1: u64,
    ep_a: u64,
    ep_b: u64,
    /// Before the correction: the commit timestamp (`known_at`) and the valid time (ms).
    known_before: u64,
    valid_before: u64,
}

fn open(name: &str, mark_outdated: bool) -> (Memory, Arc<ManualClock>) {
    let d = std::env::temp_dir().join(format!("oliviadb-stale-derived-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let clock = Arc::new(ManualClock::new(T0));
    let mut c = Config::new(&d, oliviadb_testkit::key("master-stale-derived"));
    c.clock = clock.clone();
    c.mark_outdated = mark_outdated;
    (Memory::open(c).unwrap(), clock)
}

fn rem(thread: &str, step: &str, text: &str, claims: &[(&str, &str)]) -> Remember {
    Remember {
        tenant: "acme".into(),
        principal: "agent".into(),
        thread: thread.into(),
        step_id: step.into(),
        text: text.into(),
        at_ms: None,
        entities: vec!["Ann Lee".into()],
        claims: claims
            .iter()
            .map(|(a, v)| ClaimIn { entity: "Ann Lee".into(), attr: (*a).into(), value: (*v).into(), valid_from: None, inferred: false })
            .collect(),
        durability: Durability::Durable,
        visibility: Visibility::Tenant,
    }
}

fn new_id(d: &Decision) -> u64 {
    match d {
        Decision::New(id) | Decision::Reinforce(id) => *id,
        other => panic!("{other:?}"),
    }
}

/// Steps 1 to 3 of the scenario: E1 with two facts; three summaries; the correction to 22:00.
fn world(name: &str, mark_outdated: bool) -> World {
    let (m, clock) = open(name, mark_outdated);
    let v = Viewer { tenant: "acme".into(), principal: "agent".into(), teams: vec![] };
    let e1 = m
        .remember(&rem(
            "t",
            "e1",
            "Ann Lee winds down by 21:30 and exercises 30 minutes every evening.",
            &[("winddown_deadline", "21:30"), ("exercise_minutes", "30")],
        ))
        .unwrap();
    let old_deadline = new_id(&e1.decisions[0]);
    let unaffected = new_id(&e1.decisions[1]);
    clock.advance(1000);
    // (a) an episode that restates both facts: they are its evidence.
    let a = m
        .remember(&rem(
            "t",
            "sum-a",
            "Summary for Ann Lee: her winddown deadline is 21:30 and she exercises 30 minutes.",
            &[("winddown_deadline", "21:30"), ("exercise_minutes", "30")],
        ))
        .unwrap();
    clock.advance(1000);
    // (b) a plan with no facts, derived from the deadline fact and E1.
    let b = m
        .remember_derived(
            &rem("t", "plan-b", "Plan for Ann Lee: start the evening routine at 20:45 so she is done by the winddown deadline.", &[]),
            &[old_deadline, e1.episode],
        )
        .unwrap();
    clock.advance(1000);
    // (c) an agent-state document derived from the same fact.
    m.state
        .put(
            "acme",
            "agent",
            &["notes".to_string()],
            "ann-routine",
            json!({"summary": "Ann Lee winds down by 21:30; routine starts 20:45."}),
            &Put { tenant_visible: true, derived_from: vec![old_deadline], ..Put::default() },
        )
        .unwrap();
    clock.advance(1000);
    let valid_before = clock.now_millis_for_test();
    let known_before = m.last_ts();
    clock.advance(1000);
    // 3. The correction.
    let (d, _) =
        m.assert_fact_as("acme", "agent", "Ann Lee", "winddown_deadline", "22:00", "Ann corrected it", SourceKind::Agent, None, Visibility::Tenant).unwrap();
    assert!(matches!(d, Decision::Supersede { .. }), "{d:?}");
    clock.advance(1000);
    World { m, clock, v, old_deadline, unaffected, ep_e1: e1.episode, ep_a: a.episode, ep_b: b.episode, known_before, valid_before }
}

trait Now {
    fn now_millis_for_test(&self) -> u64;
}
impl Now for ManualClock {
    fn now_millis_for_test(&self) -> u64 {
        use oliviadb_core::clock::Clock;
        self.now_millis()
    }
}

fn recall(w: &World, known_at: Option<u64>, valid_at: Option<u64>) -> ContextPack {
    w.m.recall(&Recall {
        tenant: "acme".into(),
        principal: "agent".into(),
        teams: vec![],
        thread: None,
        query: "plan Ann Lee evening winddown deadline exercise".into(),
        budget: 1500,
        min_ts: None,
        known_at,
        valid_at,
        already: vec![],
        alternatives: false,
    })
    .unwrap()
}

/// The paper's context violation: an item that shows the old value and does not say it is outdated.
fn violations(items: &[PackItem], old: &str) -> Vec<String> {
    items.iter().filter(|i| i.text.contains(old) && !i.text.contains("[outdated")).map(|i| i.text.clone()).collect()
}

/// P1, P2, P6: the current value and the unaffected fact are there; nothing that shows 21:30 lacks a
/// mark; the old text is verbatim.
#[test]
fn recall_acts_on_the_new_value_and_marks_every_item_that_shows_the_old_one() {
    let w = world("recall", true);
    let pack = recall(&w, None, None);
    let all = pack.items.iter().map(|i| i.text.as_str()).collect::<Vec<_>>().join("\n");
    assert!(all.contains("22:00"), "P1: the current deadline: {all}");
    assert!(all.contains("30"), "P1: the unaffected fact (30 minutes) is still there: {all}");
    assert_eq!(violations(&pack.items, "21:30"), Vec::<String>::new(), "P2: the context-violation count");
    // P6: the marked items still carry the old text, word for word.
    let b = pack.items.iter().find(|i| i.node == w.ep_b).unwrap_or_else(|| panic!("the plan (b) is in the pack: {all}"));
    assert!(b.text.contains("start the evening routine at 20:45 so she is done by the winddown deadline."), "P6: {}", b.text);
    assert!(b.text.contains("[outdated: superseded by"), "{}", b.text);
    assert_eq!(b.superseded_by.len(), 1, "{b:?}");
    assert_eq!((b.superseded_by[0].attr.as_str(), b.superseded_by[0].value.as_str()), ("winddown_deadline", "22:00"));
    let a = pack.items.iter().find(|i| i.node == w.ep_a).unwrap_or_else(|| panic!("the summary (a) is in the pack: {all}"));
    assert!(a.text.contains("her winddown deadline is 21:30") && a.text.contains("[outdated"), "{}", a.text);
}

/// P7: the same run without the marks has the violations P2 counts (the ablation of the paper).
#[test]
fn without_marks_the_same_run_has_context_violations() {
    let w = world("ablation", false);
    let pack = recall(&w, None, None);
    let v = violations(&pack.items, "21:30");
    assert!(!v.is_empty(), "P7: with mark_outdated off, the old value shows unmarked: {:?}", pack.items.iter().map(|i| &i.text).collect::<Vec<_>>());
}

/// P3 and P4: the history shows both versions with their validity; read at a moment before the
/// change, the value is 21:30 and no mark refers to 22:00.
#[test]
fn the_history_explains_the_change_and_an_earlier_view_has_no_mark() {
    let w = world("history", true);
    let facts = w.m.entity_facts(&w.v, "Ann Lee", Some("winddown_deadline"), true).unwrap();
    let mut seen: Vec<(String, String, Option<u64>)> = facts.iter().map(|f| (f.value.clone(), f.status.clone(), f.valid_to)).collect();
    seen.sort();
    assert_eq!(seen.len(), 2, "P3: both versions: {facts:?}");
    assert_eq!((seen[0].0.as_str(), seen[0].1.as_str()), ("21:30", "Superseded"));
    assert!(seen[0].2.is_some(), "the old version has a validity end: {seen:?}");
    assert_eq!((seen[1].0.as_str(), seen[1].1.as_str(), seen[1].2), ("22:00", "Active", None));
    // P4: before the change, with known_at and valid_at.
    let pack = recall(&w, Some(w.known_before), Some(w.valid_before));
    let all = pack.items.iter().map(|i| i.text.as_str()).collect::<Vec<_>>().join("\n");
    assert!(all.contains("21:30"), "P4: the value then: {all}");
    assert!(!all.contains("22:00") && !all.contains("[outdated"), "P4: no mark refers to the later value: {all}");
    assert!(w.clock.now_millis_for_test() > w.valid_before);
}

/// P5: search, read, expand and state reads carry the same mark as recall.
#[test]
fn search_read_expand_and_state_carry_the_same_mark() {
    let w = world("reads", true);
    let policy = Policy::allow_all();
    let user = std::collections::HashMap::new();
    let marked = |o: &Outdated| o.superseded_by.iter().any(|f| f.attr == "winddown_deadline" && f.value == "22:00");
    // Search: the plan (b) has no facts, its hit is marked; the original text is the snippet.
    let hits =
        w.m.search_as(
            &w.v,
            &Search {
                query: "evening routine winddown deadline".into(),
                kind: SearchKind::Episodes,
                thread: None,
                since: None,
                until: None,
                entity: None,
                limit: Some(10),
                known_at: None,
                min_ts: None,
                valid_at: None,
                alternatives: false,
            },
            &policy,
            &user,
        )
        .unwrap();
    let hb = hits.iter().find(|h| h.id == w.ep_b).unwrap_or_else(|| panic!("{hits:?}"));
    assert!(marked(&hb.outdated), "P5 search: {hb:?}");
    assert!(hb.snippet.contains("20:45"), "P6: {}", hb.snippet);
    // E1 itself stated the old fact: marked too, as in recall.
    let he = hits.iter().find(|h| h.id == w.ep_e1);
    if let Some(he) = he {
        assert!(marked(&he.outdated), "{he:?}");
    }
    // Read: the window of the thread.
    let win =
        w.m.read_as(&w.v, &ReadWindow { thread: "t".into(), around: Some(w.ep_b), before: Some(5), after: Some(5), ..ReadWindow::default() }, &policy, &user)
            .unwrap();
    for ep in [w.ep_a, w.ep_b] {
        let e = win.episodes.iter().find(|e| e.id == ep).unwrap_or_else(|| panic!("{win:?}"));
        assert!(marked(&e.outdated), "P5 read of {ep}: {e:?}");
        assert!(e.text.contains("21:30") || e.text.contains("20:45"), "P6: {}", e.text);
        assert!(!e.text.contains("[outdated"), "the text itself is not rewritten: {}", e.text);
    }
    // Expand: the text, then the mark.
    let x = w.m.expand_as(&w.v, w.ep_b, &policy, &user).unwrap();
    assert!(x.contains("start the evening routine at 20:45") && x.contains("[outdated: superseded by"), "P5 expand: {x}");
    // State: the document says what it was derived from and carries the mark; its value is the original.
    let item = w.m.state.get("acme", "agent", &["notes".to_string()], "ann-routine").unwrap().unwrap();
    assert_eq!(item.derived_from, vec![w.old_deadline]);
    assert!(item.value["summary"].as_str().unwrap().contains("21:30"), "P6: {}", item.value);
    let o = w.m.derived_outdated(&w.v, &item.derived_from, &policy, &user);
    assert!(marked(&o), "P5 state: {o:?}");
    // What did not change is not marked: a document derived from the unaffected fact.
    assert!(w.m.derived_outdated(&w.v, &[w.unaffected], &policy, &user).is_empty());
}

/// A source that is retracted or erased marks what was derived from it (OliviaDB/oliviadb#438).
#[test]
fn a_retracted_or_erased_source_marks_what_was_derived() {
    let w = world("gone", true);
    let policy = Policy::allow_all();
    let user = std::collections::HashMap::new();
    let c = w.m.remember_derived(&rem("t", "plan-c", "Plan: exercise 30 minutes before the evening meal.", &[]), &[w.unaffected]).unwrap();
    assert!(w.m.episode_outdated(&w.v, c.episode, &policy, &user).is_empty(), "nothing changed yet");
    w.m.retract(&w.v, w.unaffected, "wrong", false).unwrap();
    let o = w.m.episode_outdated(&w.v, c.episode, &policy, &user);
    assert!(o.retracted_source && o.superseded_by.is_empty(), "{o:?}");
    assert!(o.note().contains("was retracted"), "{}", o.note());
}

/// Refs OliviaDB/oliviadb#1020: when a superseding claim is retracted and reopens its
/// predecessor, an episode derived from the reopened predecessor loses `[outdated: superseded by ...]`
/// while an episode derived from the retracted superseder keeps `retracted_source`.
#[test]
fn retracting_a_superseder_clears_outdated_on_predecessor_derived_and_marks_retracted_derived() {
    let (m, clock) = open("reopen-derived", true);
    let v = Viewer { tenant: "acme".into(), principal: "agent".into(), teams: vec![] };
    let policy = Policy::allow_all();
    let user = std::collections::HashMap::new();

    let e1 = m.remember(&rem("t", "e1", "Ann Lee lives in Lyon.", &[("location", "Lyon")])).unwrap();
    let lyon = new_id(&e1.decisions[0]);
    clock.advance(1000);
    let from_lyon = m.remember_derived(&rem("t", "plan-lyon", "Plan for Ann Lee: book the meeting room in Lyon.", &[]), &[lyon]).unwrap().episode;
    assert!(m.episode_outdated(&v, from_lyon, &policy, &user).is_empty());

    clock.advance(1000);
    let (d, _) = m.assert_fact_as("acme", "agent", "Ann Lee", "location", "Paris", "moved", SourceKind::Agent, None, Visibility::Tenant).unwrap();
    let paris = match d {
        Decision::Supersede { new, .. } => new,
        other => panic!("expected supersede: {other:?}"),
    };
    clock.advance(1000);
    let from_paris = m.remember_derived(&rem("t", "plan-paris", "Plan for Ann Lee: book the train to Paris.", &[]), &[paris]).unwrap().episode;

    // While Paris holds, `from_lyon` is outdated (superseded by Paris) and `from_paris` is current.
    let before = m.episode_outdated(&v, from_lyon, &policy, &user);
    assert!(before.superseded_by.iter().any(|f| f.attr == "location" && f.value == "Paris"), "{before:?}");
    assert!(before.note().contains("[outdated: superseded by"), "{}", before.note());
    assert!(m.episode_outdated(&v, from_paris, &policy, &user).is_empty());

    // Retracting Paris reopens Lyon: `from_lyon` loses `[outdated]` and `from_paris` is marked retracted.
    clock.advance(1000);
    m.retract(&v, paris, "wrong city", false).unwrap();

    let after_lyon = m.episode_outdated(&v, from_lyon, &policy, &user);
    assert!(after_lyon.is_empty(), "reopened predecessor must not stay outdated: {after_lyon:?}");
    let expanded_lyon = m.expand_as(&v, from_lyon, &policy, &user).unwrap();
    assert!(!expanded_lyon.contains("[outdated"), "expand must not mark reopened predecessor: {expanded_lyon}");

    let after_paris = m.episode_outdated(&v, from_paris, &policy, &user);
    assert!(after_paris.retracted_source && after_paris.superseded_by.is_empty(), "{after_paris:?}");
    assert!(after_paris.note().contains("was retracted"), "{}", after_paris.note());
}

/// A source the writer cannot see is refused (it would reveal its existence), and so is an unknown one.
#[test]
fn derived_from_must_name_records_the_writer_can_see() {
    let w = world("refuse", true);
    let e = w.m.remember_derived(&rem("t", "plan-x", "Plan.", &[]), &[999_999_999]).unwrap_err();
    assert!(e.to_string().contains("derived_from"), "{e}");
    // Another principal's private episode is not visible to this one.
    let mut other = rem("t2", "private-1", "A private note of someone else.", &[]);
    other.principal = "other".into();
    other.visibility = Visibility::Private;
    let p = w.m.remember(&other).unwrap();
    let e = w.m.remember_derived(&rem("t", "plan-y", "Plan.", &[]), &[p.episode]).unwrap_err();
    assert!(e.to_string().contains("not a fact or an episode you can see"), "{e}");
    // The same step again with other sources is another request: refused, not replayed.
    w.m.remember_derived(&rem("t", "plan-z", "Plan z.", &[]), &[w.old_deadline]).unwrap();
    assert!(w.m.remember_derived(&rem("t", "plan-z", "Plan z.", &[]), &[w.unaffected]).is_err());
    assert!(w.m.remember_derived(&rem("t", "plan-z", "Plan z.", &[]), &[w.old_deadline]).unwrap().replayed);
}

/// A source erased (right to erasure) marks what was derived from it, and the mark says so.
#[test]
fn an_erased_source_marks_what_was_derived() {
    let w = world("erased", true);
    let policy = Policy::allow_all();
    let user = std::collections::HashMap::new();
    let mut r = rem("t3", "plan-bob", "Plan: Bob schedules the review around Ann's exercise slot.", &[]);
    r.entities = vec!["Bob".into()];
    let p = w.m.remember_derived(&r, &[w.unaffected]).unwrap();
    assert!(w.m.episode_outdated(&w.v, p.episode, &policy, &user).is_empty());
    w.m.erase_subject("acme", "Ann Lee").unwrap();
    let o = w.m.episode_outdated(&w.v, p.episode, &policy, &user);
    assert!(o.erased_source, "{o:?}");
    assert!(o.note().contains("a source it was derived from was erased"), "{}", o.note());
}

/// The fallback for objects without links (`Config::mark_by_text`, OliviaDB/oliviadb#438): an
/// episode that declared nothing and is not the fact's evidence is marked when its text holds the
/// old value word for word together with the entity's name; a text that only contains the
/// digits inside another number, or the value of another attribute, is not; it is off by default.
#[test]
fn text_match_fallback_marks_only_a_whole_old_value_with_the_entity() {
    let run = |on: bool, name: &str| {
        let d = std::env::temp_dir().join(format!("oliviadb-stale-text-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let mut c = Config::new(&d, oliviadb_testkit::key("master-stale-text"));
        c.clock = Arc::new(ManualClock::new(T0));
        c.mark_by_text = on;
        let m = Memory::open(c).unwrap();
        let v = Viewer { tenant: "acme".into(), principal: "agent".into(), teams: vec![] };
        m.remember(&rem("t", "e1", "Ann Lee winds down by 21:30.", &[("winddown_deadline", "21:30")])).unwrap();
        // No claims, no derived_from: only its text links it.
        let a = m.remember(&rem("t", "n1", "Note: Ann Lee should be in bed after 21:30 each night.", &[])).unwrap().episode;
        let b = m.remember(&rem("t", "n2", "Note: Ann Lee reads 121:300 pages.", &[])).unwrap().episode;
        let mut other = rem("t", "n3", "Note: Bob goes to bed at 21:30.", &[]);
        other.entities = vec!["Bob".into()];
        let c3 = m.remember(&other).unwrap().episode;
        m.assert_fact_as("acme", "agent", "Ann Lee", "winddown_deadline", "22:00", "corrected", SourceKind::Agent, None, Visibility::Tenant).unwrap();
        let p = Policy::allow_all();
        let u = std::collections::HashMap::new();
        (m.episode_outdated(&v, a, &p, &u), m.episode_outdated(&v, b, &p, &u), m.episode_outdated(&v, c3, &p, &u))
    };
    let (a, b, c) = run(true, "on");
    assert_eq!(a.superseded_by.len(), 1, "{a:?}");
    assert_eq!(a.superseded_by[0].value, "22:00");
    assert!(b.is_empty() && c.is_empty(), "whole values of the entity only: {b:?} {c:?}");
    let (a, _, _) = run(false, "off");
    assert!(a.is_empty(), "off by default: {a:?}");
}

/// Notes that name each other: each source record is looked at once, however often it is named
/// and however many of them name it.
#[test]
fn sources_named_many_times_are_looked_at_once() {
    let (m, _) = open("many-times", true);
    let v = Viewer { tenant: "acme".into(), principal: "agent".into(), teams: vec![] };
    let note = |step: &str, from: &[u64]| m.remember_derived(&rem("t", step, "a note", &[]), from).unwrap().episode;
    let base = note("base", &[]);
    // five notes, each naming the one before as often as a list may
    let mut last = base;
    for i in 0..5 {
        last = note(&format!("chain{i}"), &vec![last; MAX_DERIVED]);
    }
    // four layers of twenty notes, each naming all of the layer before
    let mut layer = vec![base];
    for l in 0..4 {
        layer = (0..20).map(|i| note(&format!("layer{l}-{i}"), &layer)).collect();
    }
    let top = note("top", &layer);
    for (sources, most) in [(last, 5), (top, 81)] {
        let before = m.derived_examined();
        let o = m.derived_outdated(&v, &[sources], &Policy::allow_all(), &Default::default());
        assert!(!o.erased_source && !o.retracted_source);
        let seen = m.derived_examined() - before;
        assert!(seen <= most, "{seen} records looked at, {most} are there");
    }
}

/// One search over many notes that rest on the same sources reads each source once.
#[test]
fn one_answer_reads_a_source_once() {
    let (m, _) = open("one-answer", true);
    let v = Viewer { tenant: "acme".into(), principal: "agent".into(), teams: vec![] };
    let note = |step: &str, text: &str, from: &[u64]| m.remember_derived(&rem("t", step, text, &[]), from).unwrap().episode;
    let base = note("base", "start", &[]);
    let mut layer = vec![base];
    for l in 0..4 {
        layer = (0..10).map(|i| note(&format!("layer{l}-{i}"), "step", &layer)).collect();
    }
    for i in 0..8 {
        note(&format!("top{i}"), "quarterly summary", &layer);
    }
    let before = m.derived_examined();
    let q = oliviadb_memory::Search { query: "quarterly summary".into(), limit: Some(20), ..Default::default() };
    let hits = m.search_as(&v, &q, &Policy::allow_all(), &Default::default()).unwrap();
    assert!(hits.iter().filter(|h| h.snippet.contains("quarterly")).count() >= 8);
    // 1 + 4 layers of 10: 41 records, whatever the number of hits.
    let seen = m.derived_examined() - before;
    assert!(seen <= 41, "{seen} records read for one answer");
}

/// Sources beyond the bounds are not looked at, and the mark says so: never a silent "current".
#[test]
fn a_mark_that_did_not_check_everything_says_so() {
    let (m, _) = open("unchecked", true);
    let v = Viewer { tenant: "acme".into(), principal: "agent".into(), teams: vec![] };
    let note = |step: String, from: &[u64]| m.remember_derived(&rem("t", &step, "a note", &[]), from).unwrap().episode;
    let mark = |src: u64| m.derived_outdated(&v, &[src], &Policy::allow_all(), &Default::default());
    // Four levels are all looked at, a fifth is not.
    let mut chain = vec![note("c0".into(), &[])];
    for i in 1..5 {
        chain.push(note(format!("c{i}"), &[chain[i - 1]]));
    }
    assert!(!mark(chain[3]).unchecked_sources);
    let o = mark(chain[4]);
    assert!(o.unchecked_sources && !o.is_empty() && o.note().contains("not all of its sources"), "{o:?}");
    // 11 notes of 100 sources each are 1,111 records under one object.
    let wide: Vec<u64> = (0..11)
        .map(|i| {
            let below: Vec<u64> = (0..MAX_DERIVED).map(|j| note(format!("b{i}-{j}"), &[])).collect();
            note(format!("m{i}"), &below)
        })
        .collect();
    let top = note("top".into(), &wide);
    assert!(!mark(wide[0]).unchecked_sources);
    assert!(mark(top).unchecked_sources);
}
