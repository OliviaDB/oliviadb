// SPDX-License-Identifier: Apache-2.0
//! The change stream of agent memory (`Memory::changes_as`). Expected records are
//! derived by hand from the documented operations: a fact asserted is a new claim; a
//! second value for the same attribute supersedes it (the old claim is rewritten, closed,
//! in the same commit as the new one is written); a retraction rewrites the claim; an
//! erasure deletes the subject's claims. Claim keys sort by id within an attribute, so
//! a commit's records come in id order.

use oliviadb_core::clock::ManualClock;
use oliviadb_memory::*;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

fn open(name: &str) -> Memory {
    let d = std::env::temp_dir().join(format!("oliviadb-mem-cdc-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mut c = Config::new(&d, oliviadb_testkit::key("master-7"));
    c.clock = Arc::new(ManualClock::new(1_700_000_000_000));
    Memory::open(c).unwrap()
}

fn viewer(tenant: &str) -> Viewer {
    Viewer { tenant: tenant.into(), principal: "p".into(), teams: vec![] }
}

type Row = (u64, String, String, Option<String>, Option<String>);

fn rows(c: &[MemoryChange]) -> Vec<Row> {
    c.iter().map(|r| (r.id, r.kind.clone(), r.op.clone(), r.text.clone(), r.status.clone())).collect()
}

fn row(id: u64, op: &str, text: Option<&str>, status: Option<&str>) -> Row {
    (id, "claim".into(), op.into(), text.map(String::from), status.map(String::from))
}

#[test]
fn claims_through_their_life() {
    let m = open("life");
    let all = Policy::allow_all();
    let none = HashMap::new();
    let v = viewer("acme");
    let (Decision::New(id1), _) = m.assert_fact("acme", "crm", "Ann", "location", "Paris", "crm:1", SourceKind::System, None).unwrap() else { panic!() };
    let (Decision::Supersede { old, new: id2 }, _) = m.assert_fact("acme", "crm", "Ann", "location", "Berlin", "crm:2", SourceKind::System, None).unwrap()
    else {
        panic!()
    };
    assert_eq!(old, id1);
    assert!(id2 > id1);
    m.retract(&Viewer { tenant: "acme".into(), principal: "crm".into(), teams: vec![] }, id2, "wrong", false).unwrap();
    // Each record shows the claim as it is now.
    let (c, end) = m.changes_as(&v, &all, &none, "start", 100).unwrap();
    assert_eq!(
        rows(&c),
        vec![
            row(id1, "insert", Some("Paris"), Some("active")),
            row(id1, "replace", Some("Paris"), Some("active")),
            // Retracted by crm: another reader gets no text.
            row(id2, "insert", None, Some("retracted")),
            row(id2, "replace", None, Some("retracted")),
            // The claim the retracted one had ended holds again (spec memory-index.md).
            row(id1, "replace", Some("Paris"), Some("active")),
        ]
    );
    assert_eq!(c[0].attr.as_deref(), Some("location"));
    assert_eq!((c[1].version, c[2].version), (c[1].version, c[1].version), "supersede: one commit");
    assert!(c[0].version < c[1].version && c[2].version < c[3].version);
    assert_eq!(end, c[4].position);
    assert_eq!(c[3].version, c[4].version, "the retraction and the claim that holds again: one commit");
    // The same key for the same change; resuming after a position gives what followed.
    let (again, _) = m.changes_as(&v, &all, &none, &c[0].position, 100).unwrap();
    assert_eq!(again.iter().map(|r| r.key.clone()).collect::<Vec<_>>(), c[1..].iter().map(|r| r.key.clone()).collect::<Vec<_>>());
    assert!(m.changes_as(&v, &all, &none, "now", 100).unwrap().0.is_empty());
    // A batch ends at the limit, also inside the commit of the supersede.
    let (part, p) = m.changes_as(&v, &all, &none, &c[0].position, 1).unwrap();
    assert_eq!((part.len(), p), (1, c[1].position.clone()));
    // Another tenant, and a policy that does not show the attribute, see nothing.
    assert!(m.changes_as(&viewer("other"), &all, &none, "start", 100).unwrap().0.is_empty());
    let mut only_employer = Policy::allow_all();
    only_employer.attributes = Some(vec!["employer".into()]);
    assert!(m.changes_as(&v, &only_employer, &none, "start", 100).unwrap().0.is_empty());
    // Erasure deletes both claims: delete records carry the id and nothing else.
    m.erase_subject("acme", "Ann").unwrap();
    let (gone, _) = m.changes_as(&v, &all, &none, &end, 100).unwrap();
    assert_eq!(rows(&gone), vec![row(id1, "delete", None, None), row(id2, "delete", None, None)]);
    // Records from before the erasure no longer show anything of the claims.
    let (now, _) = m.changes_as(&v, &all, &none, "start", 100).unwrap();
    assert!(now.iter().all(|r| r.text.is_none()), "{now:?}");
    assert!(m.changes_as(&v, &all, &none, "nonsense", 1).is_err());
}

/// A consumer that loses its connection after any record resumes from that record's position
/// and gets every record after it, also when the next one is of the same commit.
#[test]
fn every_record_position_resumes_after_that_record() {
    let m = open("resume");
    let all = Policy::allow_all();
    let none = HashMap::new();
    let v = viewer("acme");
    for (value, source) in [("Paris", "crm:1"), ("Berlin", "crm:2"), ("Madrid", "crm:3")] {
        m.assert_fact("acme", "crm", "Ann", "location", value, source, SourceKind::System, None).unwrap();
    }
    let (c, end) = m.changes_as(&v, &all, &none, "start", 100).unwrap();
    assert!(c.windows(2).any(|w| w[0].version == w[1].version), "a commit of two records");
    let keys = |c: &[MemoryChange]| c.iter().map(|r| r.key.clone()).collect::<Vec<_>>();
    for i in 0..c.len() {
        let (rest, p) = m.changes_as(&v, &all, &none, &c[i].position, 100).unwrap();
        assert_eq!(keys(&rest), keys(&c[i + 1..]), "after record {i} at {}", c[i].position);
        assert_eq!(p, end, "after record {i}");
    }
}

/// Confirms everything, but shows other readers only what is at or below `visible`.
struct Lagging {
    visible: AtomicU64,
}

impl ReplicationGate for Lagging {
    fn admit(&self) -> Result<(), String> {
        Ok(())
    }
    fn wait_replicated(&self, _: u64) -> Result<(), String> {
        Ok(())
    }
    fn visible_ts(&self) -> u64 {
        self.visible.load(Ordering::SeqCst)
    }
    fn wait_state_replicated(&self, _: u64) -> Result<(), String> {
        Ok(())
    }
}

/// The position does not pass a change the standby does not hold yet: it is delivered once
/// replication has caught up.
#[test]
fn position_waits_for_replication() {
    let d = std::env::temp_dir().join(format!("oliviadb-mem-cdc-lag-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let gate = Arc::new(Lagging { visible: AtomicU64::new(u64::MAX) });
    let mut c = Config::new(&d, oliviadb_testkit::key("master-7"));
    c.clock = Arc::new(ManualClock::new(1_700_000_000_000));
    c.gate = Some(gate.clone());
    let m = Memory::open(c).unwrap();
    let all = Policy::allow_all();
    let none = HashMap::new();
    let v = viewer("acme");
    m.assert_fact("acme", "crm", "Ann", "location", "Paris", "crm:1", SourceKind::System, None).unwrap();
    gate.visible.store(m.change_position(), Ordering::SeqCst);
    m.assert_fact("acme", "crm", "Bob", "location", "Oslo", "crm:2", SourceKind::System, None).unwrap();
    let (first, pos) = m.changes_as(&v, &all, &none, "start", 100).unwrap();
    assert_eq!(first.iter().map(|r| r.text.as_deref()).collect::<Vec<_>>(), [Some("Paris")]);
    gate.visible.store(u64::MAX, Ordering::SeqCst);
    let (second, _) = m.changes_as(&v, &all, &none, &pos, 100).unwrap();
    assert_eq!(second.iter().map(|r| r.text.as_deref()).collect::<Vec<_>>(), [Some("Oslo")]);
}

/// Released history and positions (native-protocol.md 4, "A position that is too old"): a
/// position is refused only when a change after it is gone, so a fresh or quiet stream never
/// expires, and nothing is skipped without a word.
#[test]
fn a_position_expires_only_when_a_change_after_it_is_released() {
    use oliviadb_core::retention::{DAY_MS, Gate, HOUR_MS, History, Keeper};
    let d = std::env::temp_dir().join(format!("oliviadb-mem-cdc-expiry-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let wall = Arc::new(ManualClock::new(1_700_000_000_000));
    let mono = Arc::new(ManualClock::new(0));
    let mut c = Config::new(&d, oliviadb_testkit::key("master-7"));
    c.clock = wall.clone();
    let m = Memory::open(c).unwrap();
    let keeper = Arc::new(Keeper::open(d.join("history.state"), History::default(), false, wall.clone(), mono.clone()));
    m.set_keeper(keeper.clone());
    // The keeper makes a round every hour.
    let pass = |days: u64| {
        for _ in 0..days * DAY_MS / HOUR_MS {
            wall.advance(HOUR_MS);
            mono.advance(HOUR_MS);
            assert_eq!(keeper.gate(), Gate::Open);
            m.release_history().unwrap();
        }
    };
    let (all, none, v) = (Policy::allow_all(), HashMap::new(), viewer("acme"));
    let read = |from: &str| m.changes_as(&v, &all, &none, from, 100).map(|(c, p)| (c.len(), p)).map_err(|e| e.to_string());
    let write = |who: &str| {
        m.assert_fact("acme", "crm", who, "location", "Paris", "crm:1", SourceKind::System, None).unwrap();
    };
    // A fresh stream, over many rounds with nothing written.
    let (n, fresh) = read("start").unwrap();
    assert_eq!(n, 0);
    pass(40);
    assert_eq!(read(&fresh).unwrap().0, 0);
    write("Ann");
    pass(1);
    let (n, after_ann) = read(&fresh).unwrap();
    assert_eq!(n, 1);
    // Quiet for longer than the window: the position after the last change stays good,
    // also once a later change has moved what is kept past it.
    pass(40);
    assert_eq!(read(&after_ann).unwrap().0, 0);
    write("Bea");
    pass(1);
    assert_eq!(read(&after_ann).unwrap().0, 1);
    // The position before Ann's change, which is released, is refused and names the oldest.
    let e = read(&fresh).expect_err("Ann's change is gone");
    assert!(e.contains("older than the changes kept"), "{e}");
    let oldest = e.rsplit(' ').next().unwrap().to_string();
    // Exactly the oldest kept position is accepted, and so is `start`: Bea's change only.
    assert_eq!(read(&oldest).unwrap().0, 1);
    assert_eq!(read("start").unwrap().0, 1);
    drop(m);
    std::fs::remove_dir_all(&d).unwrap();
}

/// An episode about `entity` and one fact of it, by bob (team blue), in one scope.
fn episode_and_fact(m: &Memory, entity: &str, step: &str, visibility: Visibility) -> [u64; 2] {
    let (d, _) = m.assert_fact_as("acme", "bob", entity, "budget", step, "crm:1", SourceKind::System, None, visibility.clone()).unwrap();
    let Decision::New(fact) = d else { panic!("{d:?}") };
    let r = m
        .remember(&Remember {
            tenant: "acme".into(),
            principal: "bob".into(),
            thread: "t".into(),
            step_id: step.into(),
            text: format!("Note {step} about {entity}"),
            at_ms: None,
            entities: vec![entity.into()],
            claims: vec![],
            durability: Durability::Durable,
            visibility,
        })
        .unwrap();
    [fact, r.episode]
}

fn viewer_of(principal: &str) -> Viewer {
    Viewer { tenant: "acme".into(), principal: principal.into(), teams: vec![] }
}

fn ids(c: &[MemoryChange]) -> std::collections::BTreeSet<u64> {
    c.iter().map(|r| r.id).collect()
}

/// The deletes of an erasure go to the callers that could read the record: the author all,
/// a member of the team what is the team's and the tenant's, anyone else of the tenant only
/// what is the tenant's. Ids follow from who wrote what, not from what a read returns.
#[test]
fn an_erasure_is_told_to_those_who_could_read_the_record() {
    let m = open("erased-scopes");
    let none = HashMap::new();
    let all = Policy::allow_all();
    let private = episode_and_fact(&m, "Ann", "p", Visibility::Private);
    // Each entity has one budget at a time, so every scope gets its own.
    let team = episode_and_fact(&m, "Abe", "g", Visibility::Team("blue".into()));
    let tenant = episode_and_fact(&m, "Ada", "t", Visibility::Tenant);
    let before = format!("mem_{}", m.change_position());
    for who in ["Ann", "Abe", "Ada"] {
        m.erase_subject("acme", who).unwrap();
    }
    let see = |principal: &str, teams: &[&str]| {
        let v = Viewer { tenant: "acme".into(), principal: principal.into(), teams: teams.iter().map(|t| t.to_string()).collect() };
        let (c, _) = m.changes_as(&v, &all, &none, &before, 100).unwrap();
        assert!(c.iter().all(|r| r.op == "delete" && r.text.is_none() && r.attr.is_none() && r.status.is_none()), "{c:?}");
        ids(&c)
    };
    let set = |of: &[[u64; 2]]| of.iter().flatten().copied().collect::<std::collections::BTreeSet<_>>();
    assert_eq!(see("bob", &["blue"]), set(&[private, team, tenant]));
    assert_eq!(see("dana", &["blue"]), set(&[team, tenant]));
    assert_eq!(see("carol", &["red"]), set(&[tenant]));
}

/// A row predicate keeps deciding after the erasure removed the subject's attributes: the
/// caller it admitted gets the deletes, the one it did not gets none.
#[test]
fn an_erasure_keeps_to_the_row_predicates() {
    let m = open("erased-rows");
    let none = HashMap::new();
    let v = viewer("acme");
    let ann = episode_and_fact(&m, "Ann", "a", Visibility::Tenant);
    m.set_entity_attrs("acme", "Ann", &[("branch", "north")]).unwrap();
    let branch = |b: &str| {
        let mut p = Policy::allow_all();
        p.all_entities = false;
        p.predicates = vec![Predicate { attr: "branch".into(), op: Op::Eq, values: vec![b.into()] }];
        p
    };
    let before = format!("mem_{}", m.change_position());
    m.erase_subject("acme", "Ann").unwrap();
    let (north, _) = m.changes_as(&v, &branch("north"), &none, &before, 100).unwrap();
    assert_eq!(ids(&north), ann.into_iter().collect());
    let (south, _) = m.changes_as(&v, &branch("south"), &none, &before, 100).unwrap();
    assert!(south.is_empty(), "{south:?}");
}

/// Pages of one record, of seven and of all are the same records in the same order: none
/// lost or repeated inside a commit, also when the store is reopened between two pages.
#[test]
fn a_large_erasure_is_paged_in_parts() {
    let d = std::env::temp_dir().join(format!("oliviadb-mem-cdc-pages-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let reopen = || {
        let mut c = Config::new(&d, oliviadb_testkit::key("master-7"));
        c.clock = Arc::new(ManualClock::new(1_700_000_000_000));
        Memory::open(c).unwrap()
    };
    let mut m = reopen();
    let none = HashMap::new();
    let all = Policy::allow_all();
    let v = Viewer { tenant: "acme".into(), principal: "bob".into(), teams: vec![] };
    let mut written = std::collections::BTreeSet::new();
    for i in 0..20 {
        let r = m
            .remember(&Remember {
                tenant: "acme".into(),
                principal: "bob".into(),
                thread: "t".into(),
                step_id: format!("s{i}"),
                text: format!("Note {i} about Ann"),
                at_ms: None,
                entities: vec!["Ann".into()],
                claims: vec![],
                durability: Durability::Durable,
                visibility: Visibility::Tenant,
            })
            .unwrap();
        written.insert(r.episode);
    }
    let before = format!("mem_{}", m.change_position());
    m.erase_subject("acme", "Ann").unwrap();
    let (whole, end) = m.changes_as(&v, &all, &none, &before, 1000).unwrap();
    assert_eq!(ids(&whole), written);
    let keys = |c: &[MemoryChange]| c.iter().map(|r| r.key.clone()).collect::<Vec<_>>();
    for limit in [1, 7] {
        let (mut from, mut got) = (before.clone(), vec![]);
        for call in 0.. {
            if call == 2 {
                drop(m);
                m = reopen();
            }
            let (part, next) = m.changes_as(&v, &all, &none, &from, limit).unwrap();
            assert!(part.len() <= limit, "{} records for a limit of {limit}", part.len());
            from = next;
            if part.is_empty() {
                break;
            }
            got.extend(keys(&part));
            assert!(call < 100, "the position does not move");
        }
        assert_eq!(got, keys(&whole), "limit {limit}");
        assert_eq!(from, end, "limit {limit}");
    }
}

/// A caller that reads after the history of an erasure was released is refused and reads
/// anew: the deletes are never left out without a word.
#[test]
fn an_erasure_whose_history_is_released_is_not_passed_over() {
    use oliviadb_core::retention::{DAY_MS, Gate, HOUR_MS, History, Keeper};
    let d = std::env::temp_dir().join(format!("oliviadb-mem-cdc-erased-late-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let wall = Arc::new(ManualClock::new(1_700_000_000_000));
    let mono = Arc::new(ManualClock::new(0));
    let mut c = Config::new(&d, oliviadb_testkit::key("master-7"));
    c.clock = wall.clone();
    let m = Memory::open(c).unwrap();
    let keeper = Arc::new(Keeper::open(d.join("history.state"), History::default(), false, wall.clone(), mono.clone()));
    m.set_keeper(keeper.clone());
    episode_and_fact(&m, "Ann", "a", Visibility::Tenant);
    let before = format!("mem_{}", m.change_position());
    m.erase_subject("acme", "Ann").unwrap();
    for _ in 0..40 * DAY_MS / HOUR_MS {
        wall.advance(HOUR_MS);
        mono.advance(HOUR_MS);
        assert_eq!(keeper.gate(), Gate::Open);
        m.release_history().unwrap();
    }
    let e = m.changes_as(&viewer("acme"), &Policy::allow_all(), &HashMap::new(), &before, 100).expect_err("released");
    assert!(e.to_string().contains("older than the changes kept"), "{e}");
}

/// A retracted record is never read again (agent-memory.md): its changes, also the one that
/// wrote it, carry no text except for the author and an administrator; id and status stay.
#[test]
fn a_retracted_record_has_no_text_for_others() {
    let m = open("retracted-text");
    let none = HashMap::new();
    let all = Policy::allow_all();
    let [fact, episode] = episode_and_fact(&m, "Ann", "zq1", Visibility::Tenant);
    let bob = viewer_of("bob");
    m.retract(&bob, fact, "wrong", false).unwrap();
    m.retract_episode(&bob, episode, "test", false).unwrap();
    let carol = viewer_of("carol");
    let read = |v: &Viewer, admin: bool| m.changes_for(v, &all, &none, "start", 100, admin).unwrap().0;
    let others = read(&carol, false);
    for id in [fact, episode] {
        let of: Vec<_> = others.iter().filter(|r| r.id == id).collect();
        assert_eq!(of.iter().map(|r| r.op.as_str()).collect::<Vec<_>>(), ["insert", "replace"]);
        assert!(of.iter().all(|r| r.text.is_none() && r.status.as_deref() == Some("retracted")), "{of:?}");
    }
    for (v, admin) in [(&bob, false), (&carol, true)] {
        let c = read(v, admin);
        assert!(c.iter().all(|r| r.text.as_deref().is_some_and(|t| t.contains("zq1"))), "{c:?}");
    }
}
