// SPDX-License-Identifier: Apache-2.0
//! Visibility of a record holds in every status and in every output of agent memory
//! (spec memory-retrieval.md, "Visibility"): `private` is the author's alone, `team:<name>`
//! the author's and the team's, `tenant` everyone's in the tenant. Expected texts follow
//! from who wrote what with which visibility, not from what any read returns.

use oliviadb_core::clock::ManualClock;
use oliviadb_memory::*;
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

const SCOPES: [&str; 3] = ["private", "team", "tenant"];
const STATUSES: [&str; 7] = ["superseded", "current", "held", "disputed", "retracted", "episode", "withdrawn"];

fn open(name: &str) -> Memory {
    let d = std::env::temp_dir().join(format!("oliviadb-mem-scope-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mut c = Config::new(&d, oliviadb_testkit::key("master-7"));
    c.clock = Arc::new(ManualClock::new(1_700_000_000_000));
    Memory::open(c).unwrap()
}

fn viewer(tenant: &str, principal: &str, teams: &[&str]) -> Viewer {
    Viewer { tenant: tenant.into(), principal: principal.into(), teams: teams.iter().map(|t| t.to_string()).collect() }
}

/// The text only the record of this scope and status holds.
fn mark(scope: &str, status: &str) -> String {
    format!("zq{scope}{status}")
}

/// Bob (team blue) writes a record of every status in every scope; returns their ids.
fn write(m: &Memory) -> Vec<u64> {
    let bob = viewer("acme", "bob", &["blue"]);
    let mut ids = vec![];
    for (scope, vis) in SCOPES.into_iter().zip([Visibility::Private, Visibility::Team("blue".into()), Visibility::Tenant]) {
        let entity = format!("Ent{scope}");
        let fact = |attr: &str, status: &str, source| {
            let (d, _) = m.assert_fact_as("acme", "bob", &entity, attr, &mark(scope, status), "crm:1", source, None, vis.clone()).unwrap();
            match d {
                Decision::New(id) | Decision::Supersede { new: id, .. } | Decision::Dispute { new: id, .. } => id,
                d => panic!("{d:?}"),
            }
        };
        ids.push(fact("budget", "superseded", SourceKind::System));
        ids.push(fact("budget", "current", SourceKind::System));
        ids.push(fact("office", "held", SourceKind::System));
        ids.push(fact("office", "disputed", SourceKind::Agent));
        let gone = fact("plan", "retracted", SourceKind::System);
        m.retract(&bob, gone, "wrong", false).unwrap();
        ids.push(gone);
        for status in ["episode", "withdrawn"] {
            let r = m
                .remember(&Remember {
                    tenant: "acme".into(),
                    principal: "bob".into(),
                    thread: "t".into(),
                    step_id: format!("{scope}-{status}"),
                    text: format!("Note about {entity}: {}", mark(scope, status)),
                    at_ms: None,
                    entities: vec![entity.clone()],
                    claims: vec![],
                    durability: Durability::Durable,
                    visibility: vis.clone(),
                })
                .unwrap();
            if status == "withdrawn" {
                m.retract_episode(&bob, r.episode, "test", false).unwrap();
            }
            ids.push(r.episode);
        }
    }
    ids
}

/// Every mark found in `text`.
fn marks(text: &str) -> BTreeSet<String> {
    SCOPES.iter().flat_map(|s| STATUSES.iter().map(move |t| mark(s, t))).filter(|m| text.contains(m.as_str())).collect()
}

#[test]
fn every_status_in_every_scope_is_shown_to_its_readers_only() {
    let m = open("all");
    let ids = write(&m);
    let all = Policy::allow_all();
    let none = HashMap::new();
    let readers: [(Viewer, &[&str]); 4] = [
        (viewer("acme", "bob", &["blue"]), &["private", "team", "tenant"]),
        (viewer("acme", "dana", &["blue"]), &["team", "tenant"]),
        (viewer("acme", "carol", &["red"]), &["tenant"]),
        (viewer("other", "bob", &["blue"]), &[]),
    ];
    for (v, scopes) in readers {
        let who = format!("{}/{}", v.tenant, v.principal);
        let may = |statuses: &[&str]| -> BTreeSet<String> { scopes.iter().flat_map(|s| statuses.iter().map(move |t| mark(s, t))).collect() };

        // The change stream: every record of a scope the reader sees.
        let (changes, _) = m.changes_as(&v, &all, &none, "start", 1000).unwrap();
        let stream = marks(&changes.iter().filter_map(|c| c.text.clone()).collect::<Vec<_>>().join("\n"));
        // Retracted text stays with its author (bob wrote every record).
        let read_again: &[&str] = if v.principal == "bob" { &STATUSES } else { &["superseded", "current", "held", "disputed", "episode"] };
        assert_eq!(stream, may(read_again), "{who}: changes");

        // Browsing: facts (current, and with history) and episodes leave retracted ones out.
        let mut browse = String::new();
        let mut current = String::new();
        for scope in SCOPES {
            let entity = format!("Ent{scope}");
            for f in m.entity_facts_as_with(&v, &entity, None, true, true, &all, &none).unwrap() {
                browse += &format!("{} ", f.value);
            }
            for f in m.entity_facts_as_with(&v, &entity, None, false, true, &all, &none).unwrap() {
                current += &format!("{} ", f.value);
            }
        }
        for e in m.episodes_as(&v, "bob", None, &all, &none).unwrap() {
            browse += &format!("{} ", e.text);
        }
        assert_eq!(marks(&browse), may(&["superseded", "current", "held", "disputed", "episode"]), "{who}: history and episodes");
        assert!(marks(&current).is_subset(&may(&["current", "held", "disputed"])), "{who}: current facts: {current}");
        let names: BTreeSet<String> = m.entity_names_as(&v, &all, &none).unwrap().into_iter().collect();
        assert_eq!(names, scopes.iter().map(|s| format!("Ent{s}")).collect(), "{who}: entity names");

        // Reading one record by its id: the text, and the description watches send.
        let mut one = String::new();
        for id in &ids {
            one += &m.expand_as(&v, *id, &all, &none).unwrap_or_default();
            one += &m.node_desc_as(&v, &all, &none, *id).map_or(String::new(), |d| d.to_string());
        }
        assert!(marks(&one).is_subset(&may(&STATUSES)), "{who}: by id: {:?}", marks(&one));

        // The records a reader wrote itself.
        let (own, _) = m.own_records(&v, &all, &none, &OwnFilter { status: Some("any".into()), ..Default::default() }, None, 1000).unwrap();
        let own = marks(&serde_json::Value::Array(own).to_string());
        assert!(if v.principal == "bob" { own.is_subset(&may(&STATUSES)) } else { own.is_empty() }, "{who}: own records: {own:?}");
    }
}

/// Matching joins a new form of a name only to an entity the writer sees something of: else
/// its answer would tell the name of an entity known from another's record, and the new form
/// would become a name of that entity (spec memory-retrieval.md, "Visibility").
#[test]
fn a_name_is_not_joined_to_an_entity_the_writer_cannot_see() {
    for (vis, sees) in [(Visibility::Private, false), (Visibility::Team("blue".into()), false), (Visibility::Tenant, true)] {
        let m = open(&format!("name-{vis:?}").replace([':', '(', ')', '"'], "-"));
        let assert = |who: &str, name: &str, value: &str, vis: Visibility| {
            m.assert_fact_joined("acme", who, name, "city", value, "crm:1", SourceKind::System, None, vis).unwrap().2
        };
        assert("bob", "Maria Kowalczyk", "Oslo", vis.clone());
        let matched = assert("carol", "M. Kowalczyk", "Turin", Visibility::Private);
        let names: Vec<&str> = matched.iter().map(|j| j.entity.as_str()).collect();
        assert_eq!(names, if sees { vec!["Maria Kowalczyk"] } else { vec![] }, "{vis:?}");
        // The same when the name comes with an episode, on an entity of its own.
        assert("bob", "Piotr Zielinski", "Oslo", vis.clone());
        let r = m
            .remember(&Remember {
                tenant: "acme".into(),
                principal: "carol".into(),
                thread: "t".into(),
                step_id: "s1".into(),
                text: "P. Zielinski moved.".into(),
                at_ms: None,
                entities: vec!["P. Zielinski".into()],
                claims: vec![],
                durability: Durability::Session,
                visibility: Visibility::Private,
            })
            .unwrap();
        assert_eq!(r.matched.len(), usize::from(sees), "{vis:?}: {:?}", r.matched);
        // Bob's later use of carol's form does not land in his entity unless it was joined.
        let carol = m.entity_names(&viewer("acme", "carol", &["red"])).unwrap();
        assert_eq!(
            carol,
            if sees {
                vec!["Maria Kowalczyk".to_string(), "Piotr Zielinski".to_string()]
            } else {
                vec!["M. Kowalczyk".to_string(), "P. Zielinski".to_string()]
            },
            "{vis:?}"
        );
    }
}

/// A joined name is a name of the entity only for who sees something of it: who writes that
/// exact name and sees nothing of the entity gets an entity of his own, under what he wrote,
/// in every read by that name. Who sees the entity reaches it.
#[test]
fn an_exact_joined_name_does_not_lead_into_an_entity_the_writer_cannot_see() {
    for (vis, sees) in [(Visibility::Private, false), (Visibility::Team("blue".into()), false), (Visibility::Tenant, true)] {
        let m = open(&format!("alias-{vis:?}").replace([':', '(', ')', '"'], "-"));
        let assert = |who: &str, name: &str, attr: &str, value: &str, vis: Visibility| {
            m.assert_fact_joined("acme", who, name, attr, value, "crm:1", SourceKind::System, None, vis).unwrap().2
        };
        assert("bob", "Maria Kowalczyk", "city", "Oslo", vis.clone());
        assert_eq!(assert("bob", "M. Kowalczyk", "job", "pilot", vis.clone()).len(), 1);
        let carol = viewer("acme", "carol", &["red"]);
        let shown = if sees { "Maria Kowalczyk" } else { "M. Kowalczyk" };
        for (attr, value) in [("pet", "cat"), ("car", "van")] {
            assert("carol", "M. Kowalczyk", attr, value, Visibility::Private);
            assert_eq!(m.entity_names(&carol).unwrap(), vec![shown.to_string()], "{vis:?} {attr}");
        }
        let facts = m.entity_facts(&carol, "M. Kowalczyk", None, false).unwrap();
        let attrs: Vec<&str> = facts.iter().map(|f| f.attr.as_str()).collect();
        assert_eq!(attrs, if sees { vec!["car", "job", "location", "pet"] } else { vec!["car", "pet"] }, "{vis:?}");
        assert!(m.version_in("acme", "M. Kowalczyk", "pet", &Visibility::Private, "carol").unwrap() > 0, "{vis:?}");
        assert!(!m.changes_since(&carol, &["M. Kowalczyk".to_string()], 0).unwrap().is_empty(), "{vis:?}");
        // Bob still reaches his own by either name.
        let bob = viewer("acme", "bob", &["blue"]);
        assert_eq!(m.entity_facts(&bob, "M. Kowalczyk", None, false).unwrap().len(), 2, "{vis:?}");
    }
}

/// A writer's team, given by the server from its credential, counts when it writes privately.
#[test]
fn a_team_member_joins_the_teams_entities() {
    let m = open("teamjoin");
    let assert = |who: &str, name: &str, vis: Visibility, teams: &[&str]| {
        let teams: Vec<String> = teams.iter().map(|t| t.to_string()).collect();
        m.assert_fact_joined_in(&teams, "acme", who, name, "city", "Oslo", "crm:1", SourceKind::System, None, vis).unwrap().2
    };
    assert("bob", "Maria Kowalczyk", Visibility::Team("blue".into()), &["blue"]);
    assert_eq!(assert("dana", "M. Kowalczyk", Visibility::Private, &["blue"]).len(), 1);
}
