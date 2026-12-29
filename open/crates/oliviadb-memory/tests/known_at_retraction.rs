// SPDX-License-Identifier: Apache-2.0
//! A retracted record is in no recall at any `known_at` (OliviaDB/oliviadb#1020), and with
//! `known_at` one value holds per reader as without it (OliviaDB/oliviadb#1006).

use oliviadb_core::clock::ManualClock;
use oliviadb_memory::*;
use std::sync::Arc;

const DAY: u64 = 86_400_000;

fn open(name: &str) -> (Memory, Arc<ManualClock>, std::path::PathBuf) {
    let d = std::env::temp_dir().join(format!("oliviadb-knownat-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let clock = Arc::new(ManualClock::new(1_700_000_000_000));
    let mut c = Config::new(&d, oliviadb_testkit::key("master-7"));
    c.clock = clock.clone();
    (Memory::open(c).unwrap(), clock, d)
}

/// `who` remembers that Ann lives in `city`; the transaction time of the write and the claim.
fn says(m: &Memory, clock: &ManualClock, who: &str, city: &str, visibility: Visibility) -> (u64, u64) {
    clock.advance(DAY);
    let r = m
        .remember(&Remember {
            tenant: "acme".into(),
            principal: who.into(),
            thread: "t".into(),
            step_id: format!("{who}-{city}"),
            text: format!("Ann lives in {city}."),
            at_ms: None,
            entities: vec!["Ann".into()],
            claims: vec![ClaimIn { entity: "Ann".into(), attr: "location".into(), value: city.into(), valid_from: None, inferred: false }],
            durability: Durability::Durable,
            visibility,
        })
        .unwrap();
    let claim = match &r.decisions[0] {
        Decision::New(id) => *id,
        Decision::Supersede { new, .. } => *new,
        other => panic!("{other:?}"),
    };
    (r.wts, claim)
}

fn viewer(who: &str) -> Viewer {
    Viewer { tenant: "acme".into(), principal: who.into(), teams: vec!["eng".into()] }
}

/// The cities the facts of the pack name, sorted: what memory answers for Ann's location.
fn answers(m: &Memory, who: &str, known_at: Option<u64>) -> Vec<String> {
    let pack = m
        .recall(&Recall {
            tenant: "acme".into(),
            principal: who.into(),
            teams: vec!["eng".into()],
            thread: None,
            query: "Ann location".into(),
            budget: 2000,
            min_ts: None,
            known_at,
            valid_at: None,
            already: vec![],
            alternatives: false,
        })
        .unwrap();
    let mut out: Vec<String> = pack.text.split("location: ").skip(1).map(|s| s.split(|c: char| !c.is_alphabetic()).next().unwrap().to_string()).collect();
    out.sort();
    out.dedup();
    out
}

fn retract(m: &Memory, clock: &ManualClock, who: &str, claim: u64, curator: bool) -> u64 {
    clock.advance(DAY);
    m.retract(&viewer(who), claim, "wrong", curator).unwrap()
}

#[test]
fn a_retracted_fact_is_in_no_recall_at_any_known_at() {
    for (name, by, curator) in [("own", "alice", false), ("admin", "root", true)] {
        let (m, clock, d) = open(name);
        let (lyon, _) = says(&m, &clock, "alice", "Lyon", Visibility::Tenant);
        let (paris, p) = says(&m, &clock, "alice", "Paris", Visibility::Tenant);
        let (rome, r) = says(&m, &clock, "alice", "Rome", Visibility::Tenant);
        let first = retract(&m, &clock, by, p, curator);
        let second = retract(&m, &clock, by, r, curator);
        for known in [None, Some(lyon), Some(paris), Some(rome), Some(first), Some(second - 1), Some(second), Some(u64::MAX)] {
            assert_eq!(answers(&m, "alice", known), ["Lyon"], "{name}: known_at {known:?}");
        }
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[test]
fn an_erased_fact_is_gone_at_every_known_at() {
    let (m, clock, d) = open("erased");
    let (lyon, _) = says(&m, &clock, "alice", "Lyon", Visibility::Tenant);
    let (paris, id) = says(&m, &clock, "alice", "Paris", Visibility::Tenant);
    let gone = retract(&m, &clock, "alice", id, false);
    m.erase_subject("acme", "Ann").unwrap();
    for known in [None, Some(lyon), Some(paris), Some(gone - 1), Some(gone), Some(u64::MAX)] {
        assert_eq!(answers(&m, "alice", known), Vec::<String>::new(), "known_at {known:?}");
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// A claim has no expiry: a predecessor recorded long before is held again.
#[test]
fn an_old_predecessor_is_held_again() {
    let (m, clock, d) = open("old");
    says(&m, &clock, "alice", "Lyon", Visibility::Tenant);
    clock.advance(3650 * DAY);
    let (_, id) = says(&m, &clock, "alice", "Paris", Visibility::Tenant);
    retract(&m, &clock, "alice", id, false);
    assert_eq!(answers(&m, "alice", None), ["Lyon"]);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn with_known_at_one_scope_holds_as_without_it() {
    let (m, clock, d) = open("scopes");
    says(&m, &clock, "root", "Lyon", Visibility::Tenant);
    says(&m, &clock, "lead", "Paris", Visibility::Team("eng".into()));
    let (mine, id) = says(&m, &clock, "alice", "Rome", Visibility::Private);
    assert_eq!(answers(&m, "alice", None), ["Rome"]);
    assert_eq!(answers(&m, "alice", Some(mine)), ["Rome"]);
    assert_eq!(answers(&m, "alice", Some(mine - 1)), ["Paris"]);
    assert_eq!(answers(&m, "other", Some(mine)), ["Paris"]);
    let gone = retract(&m, &clock, "alice", id, false);
    for known in [mine, gone - 1, gone] {
        assert_eq!(answers(&m, "alice", Some(known)), ["Paris"], "known_at {known}");
    }
    let _ = std::fs::remove_dir_all(&d);
}
