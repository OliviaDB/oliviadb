// SPDX-License-Identifier: Apache-2.0
//! Agent memory: remember, recall, feedback, consolidate, forget, classes, time.

use oliviadb_core::clock::{Clock, ManualClock};
use oliviadb_memory::*;
use std::sync::Arc;

const DAY: u64 = 86_400_000;

fn dir(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("oliviadb-mem-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn open_at(d: &std::path::Path, clock: Arc<ManualClock>) -> Memory {
    let mut c = Config::new(d, oliviadb_testkit::key("master-7"));
    c.clock = clock;
    Memory::open(c).unwrap()
}

fn rem(step: &str, thread: &str, text: &str, ents: &[&str], claims: &[(&str, &str, &str)]) -> Remember {
    Remember {
        tenant: "acme".into(),
        principal: "agent-a".into(),
        thread: thread.into(),
        step_id: step.into(),
        text: text.into(),
        at_ms: None,
        entities: ents.iter().map(|s| s.to_string()).collect(),
        claims: claims
            .iter()
            .map(|(e, a, v)| ClaimIn { entity: e.to_string(), attr: a.to_string(), value: v.to_string(), valid_from: None, inferred: false })
            .collect(),
        durability: Durability::Durable,
        visibility: Visibility::Tenant,
    }
}

fn q(text: &str, budget: usize) -> Recall {
    Recall {
        tenant: "acme".into(),
        principal: "agent-a".into(),
        teams: vec![],
        thread: None,
        query: text.into(),
        budget,
        min_ts: None,
        known_at: None,
        valid_at: None,
        already: vec![],
        alternatives: false,
    }
}

#[test]
fn remember_dedup_idempotency_and_read_your_writes() {
    let d = dir("rem");
    let clock = Arc::new(ManualClock::new(1_700_000_000_000));
    let m = open_at(&d, clock.clone());
    let r = m.remember(&rem("s1", "t1", "Caroline said she works at Acme as a counselor.", &["Caroline"], &[("Caroline", "works at", "Acme")])).unwrap();
    assert!(matches!(r.decisions[0], Decision::New(_)));
    // Same step again: the first result, nothing written.
    let again = m.remember(&rem("s1", "t1", "Caroline said she works at Acme as a counselor.", &["Caroline"], &[("Caroline", "works at", "Acme")])).unwrap();
    assert!(again.replayed && again.episode == r.episode);
    // Same fact from another episode: reinforced, not duplicated.
    clock.advance(DAY);
    let r2 = m.remember(&rem("s2", "t1", "Caroline mentioned Acme again, her employer.", &["Caroline"], &[("Caroline", "employer", "Acme")])).unwrap();
    assert!(matches!(r2.decisions[0], Decision::Reinforce(_)));
    // A value the episode does not support is rejected.
    let r3 = m.remember(&rem("s3", "t1", "Caroline went hiking.", &["Caroline"], &[("Caroline", "employer", "Globex")])).unwrap();
    assert!(matches!(r3.decisions[0], Decision::Rejected(_)));
    // Read your writes: min_ts = wts works, a future min_ts is refused.
    let p = m.recall(&Recall { min_ts: Some(r2.wts), ..q("where does Caroline work", 200) }).unwrap();
    assert!(p.text.contains("employer: Acme"), "{}", p.text);
    assert!(matches!(m.recall(&Recall { min_ts: Some(r2.wts << 4), ..q("x", 200) }), Err(MemError::NotYetVisible { .. })));
    // A change of value supersedes; a system-of-record value is not overridden by an agent.
    clock.advance(DAY);
    let r4 = m.remember(&rem("s4", "t1", "Caroline now works at Globex.", &["Caroline"], &[("Caroline", "employer", "Globex")])).unwrap();
    assert!(matches!(r4.decisions[0], Decision::Supersede { .. }));
    m.assert_fact("acme", "crm", "Caroline", "employer", "Initech", "crm:42", SourceKind::System, None).unwrap();
    let r5 = m.remember(&rem("s5", "t1", "Caroline works at Hooli.", &["Caroline"], &[("Caroline", "employer", "Hooli")])).unwrap();
    assert!(matches!(r5.decisions[0], Decision::Dispute { .. }));
    let p = m.recall(&q("Caroline employer", 300)).unwrap();
    assert!(p.text.contains("employer: Initech") && p.text.contains("Hooli (disputed)") && !p.text.contains("Globex ["), "{}", p.text);
    // Expected-version compare-and-set.
    let v = m.version("acme", "Caroline", "employer").unwrap();
    assert!(matches!(m.assert_fact("acme", "x", "Caroline", "employer", "Z", "e", SourceKind::System, Some(v - 1)), Err(MemError::Conflict { .. })));
    m.assert_fact("acme", "x", "Caroline", "employer", "Initech", "e", SourceKind::System, Some(v)).unwrap();
    // Everything survives a restart (durable and session classes alike).
    let mut sess = rem("s6", "t2", "Scratchpad thought about Bob.", &["Bob"], &[]);
    sess.durability = Durability::Session;
    m.remember(&sess).unwrap();
    let n = m.len();
    drop(m);
    let m = open_at(&d, clock);
    assert_eq!(m.len(), n);
    assert!(m.recall(&q("Bob scratchpad", 200)).unwrap().text.contains("Scratchpad thought"));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn no_races_on_one_attribute() {
    let d = dir("race");
    let clock = Arc::new(ManualClock::new(1_700_000_000_000));
    let m = Arc::new(open_at(&d, clock));
    let hs: Vec<_> = (0..8)
        .map(|t| {
            let m = m.clone();
            std::thread::spawn(move || {
                for i in 0..10 {
                    let v = format!("City{}", (t * 10 + i) % 5);
                    m.remember(&rem(&format!("s{t}-{i}"), "t", &format!("Dana moved to {v}."), &["Dana"], &[("Dana", "lives in", &v)])).unwrap();
                }
            })
        })
        .collect();
    for h in hs {
        h.join().unwrap();
    }
    // 80 decisions, each one compare-and-set on the attribute's version.
    assert_eq!(m.version("acme", "Dana", "location").unwrap(), 80);
    let export = m.export_subject("acme", "Dana").unwrap();
    let active = export["claims"].as_array().unwrap().iter().filter(|c| c["status"] == "Active").count();
    assert_eq!(active, 1, "{export:#}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn recall_budget_levels_of_detail_and_time() {
    let d = dir("recall");
    let clock = Arc::new(ManualClock::new(1_700_000_000_000));
    let m = open_at(&d, clock.clone());
    m.set_policy("acme", "pii", "Never reveal account numbers.").unwrap();
    m.set_core("acme", "agent-a", "I am the onboarding assistant.").unwrap();
    let t0 = clock.now_millis();
    m.remember(&rem(
        "a",
        "t",
        "Eve lives in Paris, works at Acme and has a dog named Rex.",
        &["Eve"],
        &[("Eve", "location", "Paris"), ("Eve", "employer", "Acme"), ("Eve", "pet", "dog named Rex")],
    ))
    .unwrap();
    for i in 0..30 {
        clock.advance(3_600_000);
        m.remember(&rem(
            &format!("n{i}"),
            "t",
            &format!("Unrelated note number {i} about the weather and lunch options in the office cafeteria today."),
            &[],
            &[],
        ))
        .unwrap();
    }
    let known_before = m.recall(&q("x", 100)).unwrap().ts;
    clock.advance(10 * DAY);
    let moved = clock.now_millis();
    m.remember(&rem("b", "t", "Eve moved to Lyon.", &["Eve"], &[("Eve", "location", "Lyon")])).unwrap();
    // The budget is respected and policies come first; the entity enters as a digest.
    let p = m.recall(&q("Tell me about Eve", 80)).unwrap();
    assert!(p.tokens <= 80, "{} tokens", p.tokens);
    assert!(p.text.starts_with("## Policies\nNever reveal"), "{}", p.text);
    assert!(p.items.iter().any(|i| i.kind == "digest" && i.text.contains("Lyon") && i.text.contains("Rex")), "{:#?}", p.items);
    let p2 = m.recall(&q("Eve's dog", 80)).unwrap();
    assert_eq!(p.prefix_hash, p2.prefix_hash);
    assert!(matches!(m.recall(&q("x", 3)), Err(MemError::BudgetTooSmall { .. })));
    // Valid time: where did Eve live before she moved? Transaction time: what did we know?
    let then = m.recall(&Recall { valid_at: Some(t0 + DAY), ..q("Eve location", 200) }).unwrap();
    assert!(then.text.contains("location: Paris") && !then.text.contains("Lyon"), "{}", then.text);
    let known = m.recall(&Recall { known_at: Some(known_before), principal: "other".into(), ..q("Eve location", 200) }).unwrap();
    assert!(known.text.contains("Paris") && !known.text.contains("Lyon"), "{}", known.text);
    let now = m.recall(&Recall { valid_at: Some(moved + 1), ..q("Eve location", 200) }).unwrap();
    assert!(now.text.contains("Lyon") && !now.text.contains("location: Paris"), "{}", now.text);
    // Delta mode: refs the agent already has are left out.
    let refs: Vec<String> = now.items.iter().map(|i| i.r#ref.clone()).collect();
    let delta = m.recall(&Recall { already: refs, valid_at: Some(moved + 1), ..q("Eve location", 200) }).unwrap();
    assert!(delta.items.iter().all(|i| !now.items.iter().any(|j| j.r#ref == i.r#ref)));
    // Feedback: the cited item gains utility, the channels that found it gain weight.
    let w0 = m.weights("acme", "agent-a").version;
    let cited = format!("She lives in Lyon [{}].", now.items[0].r#ref);
    assert_eq!(m.feedback("acme", now.id, &[], Some(&cited), Outcome::Success).unwrap(), 1);
    assert!(m.weights("acme", "agent-a").version > w0);
    // Consolidation never replaces the log: no episode is cooled and every text stays.
    let before = m.episodes(&Viewer { tenant: "acme".into(), principal: "agent-a".into(), teams: vec![] }, "agent-a", None);
    let rep = m.consolidate("acme", 5 * DAY).unwrap();
    assert_eq!(rep.cooled_episodes, 0, "{rep:?}");
    let after = m.episodes(&Viewer { tenant: "acme".into(), principal: "agent-a".into(), teams: vec![] }, "agent-a", None);
    assert!(!before.is_empty() && before.len() == after.len());
    assert!(before.iter().zip(&after).all(|(a, b)| a.id == b.id && a.text == b.text));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn visibility_and_row_predicates() {
    let d = dir("vis");
    let clock = Arc::new(ManualClock::new(1_700_000_000_000));
    let m = open_at(&d, clock);
    let mut r = rem("p", "t", "Private note: Frank prefers email.", &["Frank"], &[]);
    r.visibility = Visibility::Private;
    m.remember(&r).unwrap();
    let mut r = rem("tm", "t", "Team note: Grace is a VIP client.", &["Grace"], &[]);
    r.visibility = Visibility::Team("kyc".into());
    m.remember(&r).unwrap();
    let other = |teams: Vec<String>| Recall { principal: "agent-b".into(), teams, ..q("Frank Grace note", 300) };
    assert!(m.recall(&q("Frank Grace note", 300)).unwrap().text.contains("Frank prefers"));
    let t = m.recall(&other(vec![])).unwrap().text;
    assert!(!t.contains("Frank") && !t.contains("Grace"), "{t}");
    assert!(m.recall(&other(vec!["kyc".into()])).unwrap().text.contains("Grace is a VIP"));
    // A row predicate (entity attributes) is applied before ranking.
    m.set_entity_attrs("acme", "Grace", &[("branch", "B")]).unwrap();
    let t = m
        .recall_with(&other(vec!["kyc".into()]), &|tenant, eid| m.entity_attrs(tenant, eid).unwrap().iter().all(|(k, v)| k != "branch" || v == "A"))
        .unwrap()
        .text;
    assert!(!t.contains("Grace"), "{t}");
    let _ = std::fs::remove_dir_all(&d);
}

/// Every file under `d` (logs, tables, manifests) searched for `needle`.
fn on_disk(d: &std::path::Path, needle: &[u8]) -> bool {
    let mut stack = vec![d.to_path_buf()];
    while let Some(p) = stack.pop() {
        for e in std::fs::read_dir(&p).unwrap().flatten() {
            let path = e.path();
            if path.is_dir() {
                stack.push(path);
            } else if std::fs::read(&path).unwrap().windows(needle.len()).any(|w| w == needle) {
                return true;
            }
        }
    }
    false
}

#[test]
fn forget_retract_erase_export_and_hold() {
    let d = dir("forget");
    let clock = Arc::new(ManualClock::new(1_700_000_000_000));
    let m = open_at(&d, clock.clone());
    let r = m.remember(&rem("h1", "t", "Heidi's passport number is X1234567 and she lives in Oslo.", &["Heidi"], &[("Heidi", "location", "Oslo")])).unwrap();
    m.remember(&rem("h2", "t", "Ivan met Heidi at the conference in Bergen.", &["Ivan", "Heidi"], &[("Ivan", "met at", "conference in Bergen")])).unwrap();
    m.remember(&rem("i1", "t", "Ivan likes chess.", &["Ivan"], &[("Ivan", "hobby", "chess")])).unwrap();
    // Text is sealed before the log: no plaintext in any file of the trees.
    assert!(!on_disk(&d.join("durable"), b"X1234567") && !on_disk(&d.join("durable"), b"Heidi"));
    // Export (art. 15/20) finds both episodes and the claim.
    let ex = m.export_subject("acme", "Heidi").unwrap();
    assert_eq!(ex["episodes"].as_array().unwrap().len(), 2, "{ex:#}");
    // Retraction hides a claim, keeps it for audit.
    let Decision::New(cid) = r.decisions[0].clone() else { panic!() };
    m.retract(&Viewer { tenant: "acme".into(), principal: "agent-a".into(), teams: vec![] }, cid, "wrong city", false).unwrap();
    assert!(!m.recall(&q("Heidi location Oslo", 200)).unwrap().text.contains("location: Oslo"));
    // Erasure: key destroyed, episodes about her (also the shared one) unreadable, her
    // claims and aliases deleted; Ivan's own facts stay; the claim whose only evidence
    // was the shared episode is reported for review.
    let rep = m.erase_subject("acme", "Heidi").unwrap();
    assert!(rep.key_destroyed && rep.episodes_shredded == 2 && rep.claims_deleted == 1 && rep.aliases_deleted == 1, "{rep:?}");
    assert_eq!(rep.needs_review.len(), 1, "{rep:?}");
    let t = m.recall(&q("Heidi passport Bergen chess", 400)).unwrap().text;
    assert!(!t.contains("Heidi") && !t.contains("X1234567") && t.contains("chess"), "{t}");
    drop(m);
    let m = open_at(&d, clock);
    let t = m.recall(&q("Heidi passport Bergen", 400)).unwrap().text;
    assert!(!t.contains("X1234567") && !t.contains("Heidi"), "{t}");
    assert!(m.export_subject("acme", "Heidi").is_err());
    // Legal hold: erasure becomes restriction (hidden, not deleted).
    m.remember(&rem("j1", "t", "Judy opened an account.", &["Judy"], &[])).unwrap();
    m.legal_hold("acme", "Judy", "AML retention", u64::MAX).unwrap();
    let rep = m.erase_subject("acme", "Judy").unwrap();
    assert!(!rep.key_destroyed && rep.restricted_until.is_some());
    assert!(!m.recall(&q("Judy account", 200)).unwrap().text.contains("Judy"));
    assert!(m.export_subject("acme", "Judy").unwrap()["episodes"].as_array().unwrap().len() == 1);
    // Rectification (art. 16) supersedes with the subject as source.
    let (dcs, _) = m.rectify("acme", "Ivan", "hobby", "go", "req-9").unwrap();
    assert!(matches!(dcs, Decision::Supersede { .. }));
    // Scratch expires.
    m.scratch_put("acme", "k", b"v", 10);
    assert_eq!(m.scratch_get("acme", "k").as_deref(), Some(&b"v"[..]));
    let _ = std::fs::remove_dir_all(&d);
}

/// Export and erasure of a subject reach the agent state about them (issue 169): Mem0-facade
/// memories of their `user_id` with their history and add events, and documents with a
/// `subject` field, of every principal; others' documents stay; the answer says what it
/// cannot reach. A subject memory has never seen is still found through its state.
#[test]
fn subject_erasure_reaches_agent_state() {
    use oliviadb_memory::state::Put;
    use serde_json::json;
    let d = std::env::temp_dir().join(format!("oliviadb-subject-state-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let m = open_at(&d, Arc::new(ManualClock::new(1_000_000)));
    let ns = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let st = &m.state;
    let p = Put::default();
    // Two principals write memories of Zed Quill's user_id, one writes Ann's.
    st.put("acme", "planner", &ns(&["mem0", "memories"]), "m1", json!({"memory": "Zed likes tea", "user_id": "Zed Quill"}), &p).unwrap();
    st.put("acme", "other", &ns(&["mem0", "memories"]), "m2", json!({"memory": "Zed lives in Leeds", "user_id": "zed  quill"}), &p).unwrap();
    st.put("acme", "planner", &ns(&["mem0", "memories"]), "m3", json!({"memory": "Ann likes coffee", "user_id": "Ann"}), &p).unwrap();
    st.put(
        "acme",
        "planner",
        &ns(&["mem0", "memories", "~history", "m1"]),
        "h1",
        json!({"memory_id": "m1", "new_memory": "Zed likes tea", "user_id": "Zed Quill"}),
        &p,
    )
    .unwrap();
    st.put("acme", "planner", &ns(&["mem0", "memories", "~events"]), "ev1", json!({"results": [{"id": "m1", "data": {"memory": "Zed likes tea"}}]}), &p)
        .unwrap();
    st.put("acme", "planner", &ns(&["mem0", "memories", "~events"]), "ev3", json!({"results": [{"id": "m3", "data": {"memory": "Ann likes coffee"}}]}), &p)
        .unwrap();
    // Agent state marked with the subject, and one that only mentions the name.
    st.put("acme", "planner", &ns(&["notes"]), "n1", json!({"subject": "Zed Quill", "text": "asked for a refund"}), &p).unwrap();
    st.put("acme", "planner", &ns(&["notes"]), "n2", json!({"subject": ["Ann", "Zed Quill"], "text": "joint call"}), &p).unwrap();
    st.put("acme", "planner", &ns(&["notes"]), "n3", json!({"who": "Zed Quill", "text": "unmarked"}), &p).unwrap();
    st.put("globex", "planner", &ns(&["notes"]), "n1", json!({"subject": "Zed Quill"}), &p).unwrap();

    assert!(m.has_subject("acme", "Zed Quill").unwrap());
    assert!(!m.has_subject("acme", "Nobody").unwrap());
    let ex = m.export_subject("acme", "Zed Quill").unwrap();
    let keys: Vec<String> = ex["agent_state"].as_array().unwrap().iter().map(|i| i["key"].as_str().unwrap().to_string()).collect();
    for k in ["m1", "m2", "h1", "ev1", "n1", "n2"] {
        assert!(keys.contains(&k.to_string()), "{k} missing from {keys:?}");
    }
    assert_eq!(keys.len(), 6, "{keys:?}");
    assert!(ex["not_reached"].as_array().unwrap().iter().any(|x| x.as_str().unwrap().contains("only in their text")), "{ex:#}");

    let rep = m.erase_subject("acme", "Zed Quill").unwrap();
    assert_eq!(rep.state_items_deleted, 6, "{rep:?}");
    assert!(!rep.not_reached.is_empty());
    let get = |who: &str, ns_: &[&str], k: &str| m.state.get("acme", who, &ns(ns_), k).unwrap();
    assert!(get("planner", &["mem0", "memories"], "m1").is_none() && get("other", &["mem0", "memories"], "m2").is_none());
    assert!(get("planner", &["notes"], "n1").is_none() && get("planner", &["notes"], "n2").is_none());
    assert!(get("planner", &["mem0", "memories", "~events"], "ev1").is_none());
    // Others stay: Ann's memory and event, the unmarked note, another tenant's document.
    assert!(get("planner", &["mem0", "memories"], "m3").is_some() && get("planner", &["mem0", "memories", "~events"], "ev3").is_some());
    assert!(get("planner", &["notes"], "n3").is_some());
    assert!(m.state.get("globex", "planner", &ns(&["notes"]), "n1").unwrap().is_some());
    // Nothing left to find: the subject is gone.
    assert!(!m.has_subject("acme", "Zed Quill").unwrap());
    assert!(m.export_subject("acme", "Zed Quill").is_err());
    drop(m);
    let _ = std::fs::remove_dir_all(&d);
}

/// Issue 284: a repeated retraction answers the first one's timestamp and writes nothing, for
/// an episode (it used to answer the episode's write time) and for a fact (it wrote again).
#[test]
fn a_repeated_retract_answers_the_first_and_writes_nothing() {
    let d = dir("retract-twice");
    let m = open_at(&d, Arc::new(ManualClock::new(1_700_000_000_000)));
    let r = m.remember(&rem("r1", "t", "Judy lives in Rome.", &["Judy"], &[("Judy", "location", "Rome")])).unwrap();
    let Decision::New(cid) = r.decisions[0].clone() else { panic!() };
    let v = Viewer { tenant: "acme".into(), principal: "agent-a".into(), teams: vec![] };
    let e1 = m.retract_episode(&v, r.episode, "wrong", false).unwrap();
    assert!(e1 > r.wts, "the retraction is a later write than the episode");
    let e2 = m.retract_episode(&v, r.episode, "wrong", false).unwrap();
    assert_eq!(e1, e2);
    let c1 = m.retract(&v, cid, "wrong", false).unwrap();
    let c2 = m.retract(&v, cid, "wrong", false).unwrap();
    assert_eq!(c1, c2);
    assert!(c1 > e1);
}
