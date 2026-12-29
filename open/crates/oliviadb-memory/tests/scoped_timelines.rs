// SPDX-License-Identifier: Apache-2.0
//! A fact's timeline is kept per visibility scope (private of one principal, one team, the
//! tenant): a write supersedes only within its own scope; a reader sees the most specific
//! visible value (private, then team, then tenant) and no id or value of a scope it cannot
//! see. Expected behaviour is the design in docs/agent-memory.md, "Teams and scopes"
//! (internal design decision of this repository, not an external reference).

use oliviadb_core::clock::ManualClock;
use oliviadb_memory::*;
use std::sync::Arc;

fn open(name: &str) -> (Memory, std::path::PathBuf) {
    let d = std::env::temp_dir().join(format!("oliviadb-scoped-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mut c = Config::new(&d, oliviadb_testkit::key("master-scoped"));
    c.clock = Arc::new(ManualClock::new(1_700_000_000_000));
    (Memory::open(c).unwrap(), d)
}

fn viewer(p: &str, teams: &[&str]) -> Viewer {
    Viewer { tenant: "acme".into(), principal: p.into(), teams: teams.iter().map(|t| t.to_string()).collect() }
}

fn assert_as(m: &Memory, who: &str, value: &str, vis: Visibility) -> (Decision, u64) {
    m.assert_fact_as("acme", who, "widget", "port", value, "test", SourceKind::Agent, None, vis).unwrap()
}

fn recall(m: &Memory, v: &Viewer, alternatives: bool) -> String {
    let q = Recall {
        tenant: "acme".into(),
        principal: v.principal.clone(),
        teams: v.teams.clone(),
        thread: None,
        query: "widget port".into(),
        budget: 400,
        min_ts: None,
        known_at: None,
        valid_at: None,
        already: vec![],
        alternatives,
    };
    m.recall(&q).unwrap().text
}

fn values(f: &[FactView]) -> Vec<String> {
    let mut v: Vec<String> = f.iter().map(|x| x.value.clone()).collect();
    v.sort();
    v
}

#[test]
fn writes_supersede_within_their_scope_only() {
    let (m, d) = open("scopes");
    let (a, b, c) = (viewer("ann", &["T"]), viewer("bob", &["T"]), viewer("eve", &["U"]));
    let (d0, _) = assert_as(&m, "root", "1000", Visibility::Tenant);
    let Decision::New(tenant_id) = d0 else { panic!("{d0:?}") };
    // A team value does not supersede the tenant's.
    let (d1, _) = assert_as(&m, "bob", "2000", Visibility::Team("T".into()));
    let Decision::New(team_id) = d1 else { panic!("a team write must not supersede the tenant value: {d1:?}") };
    // A private value does not supersede the team's or the tenant's.
    let (d2, _) = assert_as(&m, "ann", "3000", Visibility::Private);
    let Decision::New(priv_id) = d2 else { panic!("a private write must not supersede: {d2:?}") };

    // The outsider still has the tenant value as current, and never sees the other ids or values.
    let fc = m.entity_facts(&c, "widget", None, false).unwrap();
    assert_eq!(values(&fc), vec!["1000"]);
    assert_eq!(fc[0].id, tenant_id);
    let all_c = m.entity_facts_with(&c, "widget", None, true, true).unwrap();
    assert_eq!(values(&all_c), vec!["1000"], "history shows no other scope");
    assert!(all_c.iter().all(|f| f.id != team_id && f.id != priv_id));
    // Bob (team) sees the team value, not Ann's private one; Ann sees her own.
    assert_eq!(values(&m.entity_facts(&b, "widget", None, false).unwrap()), vec!["2000"]);
    assert_eq!(values(&m.entity_facts(&a, "widget", None, false).unwrap()), vec!["3000"]);
    // Alternatives keep the other visible scopes, each naming its scope.
    let alt = m.entity_facts_with(&a, "widget", None, false, true).unwrap();
    assert_eq!(values(&alt), vec!["1000", "2000", "3000"]);
    let scopes: Vec<&str> = alt.iter().map(|f| f.scope.as_str()).collect();
    assert!(scopes.contains(&"private") && scopes.contains(&"team:T") && scopes.contains(&"tenant"));
    assert_eq!(values(&m.entity_facts_with(&b, "widget", None, false, true).unwrap()), vec!["1000", "2000"]);

    // Recall: the most specific value, the others only on request, nothing from a hidden scope.
    let (ta, tb, tc) = (recall(&m, &a, false), recall(&m, &b, false), recall(&m, &c, false));
    assert!(ta.contains("3000") && !ta.contains("2000") && !ta.contains("1000"), "{ta}");
    assert!(tb.contains("2000") && !tb.contains("3000") && !tb.contains("1000"), "{tb}");
    assert!(tc.contains("1000") && !tc.contains("2000") && !tc.contains("3000"), "{tc}");
    let ta_alt = recall(&m, &a, true);
    assert!(ta_alt.contains("3000") && ta_alt.contains("2000") && ta_alt.contains("1000"), "{ta_alt}");
    assert!(!recall(&m, &c, true).contains("3000"));

    // A later private write supersedes the writer's private value (its own id), not the others.
    let (d3, _) = assert_as(&m, "ann", "4000", Visibility::Private);
    assert!(matches!(d3, Decision::Supersede { old, .. } if old == priv_id), "{d3:?}");
    assert_eq!(values(&m.entity_facts(&c, "widget", None, false).unwrap()), vec!["1000"]);
    assert_eq!(values(&m.entity_facts(&b, "widget", None, false).unwrap()), vec!["2000"]);
    // Versions count per scope (compare-and-set is per scope).
    assert_eq!(m.version("acme", "widget", "port").unwrap(), 1);
    assert_eq!(m.version_in("acme", "widget", "port", &Visibility::Private, "ann").unwrap(), 2);
    assert_eq!(m.version_in("acme", "widget", "port", &Visibility::Team("T".into()), "bob").unwrap(), 1);
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn a_tenant_write_supersedes_the_tenant_value_and_leaves_private_ones() {
    let (m, d) = open("tenant");
    let a = viewer("ann", &["T"]);
    let (_, _) = assert_as(&m, "root", "1", Visibility::Tenant);
    let (_, _) = assert_as(&m, "ann", "9", Visibility::Private);
    let (d2, _) = assert_as(&m, "root", "2", Visibility::Tenant);
    assert!(matches!(d2, Decision::Supersede { .. }));
    assert_eq!(values(&m.entity_facts(&a, "widget", None, false).unwrap()), vec!["9"]);
    assert_eq!(values(&m.entity_facts(&viewer("eve", &[]), "widget", None, false).unwrap()), vec!["2"]);
    let _ = std::fs::remove_dir_all(d);
}

/// `(value, valid_to)` of the attribute's current claims, then of the whole history.
fn timeline(m: &Memory, v: &Viewer) -> (Vec<String>, Vec<(String, Option<u64>)>) {
    let now = values(&m.entity_facts(v, "widget", None, false).unwrap());
    let mut all: Vec<(String, Option<u64>)> = m.entity_facts(v, "widget", None, true).unwrap().into_iter().map(|f| (f.value, f.valid_to)).collect();
    all.sort();
    (now, all)
}

/// A tenant claim valid from `from` (remember, the call that takes a valid time).
fn assert_from(m: &Memory, value: &str, from: u64) -> u64 {
    let r = m
        .remember(&Remember {
            tenant: "acme".into(),
            principal: "ann".into(),
            thread: "t".into(),
            step_id: format!("{value}@{from}"),
            text: format!("widget port {value}"),
            at_ms: None,
            entities: vec!["widget".into()],
            claims: vec![ClaimIn { entity: "widget".into(), attr: "port".into(), value: value.into(), valid_from: Some(from), inferred: false }],
            durability: Durability::Durable,
            visibility: Visibility::Tenant,
        })
        .unwrap();
    match &r.decisions[0] {
        Decision::New(id) => *id,
        Decision::Supersede { new, .. } => *new,
        d => panic!("{d:?}"),
    }
}

/// spec memory-index.md, "Timeline": retracted claims take no part in the timeline, and each
/// claim holds until the next one in it. So what a retracted claim had ended holds again
/// (OliviaDB/oliviadb#1020).
#[test]
fn a_retraction_gives_back_the_value_it_had_replaced() {
    let (m, d) = open("retract-one");
    let ann = viewer("ann", &[]);
    assert_from(&m, "Lyon", 100);
    let paris = assert_from(&m, "Paris", 200);
    m.retract(&ann, paris, "a mistake", false).unwrap();
    assert_eq!(timeline(&m, &ann), (vec!["Lyon".to_string()], vec![("Lyon".to_string(), None)]));
    assert!(recall(&m, &ann, false).contains("Lyon"), "{}", recall(&m, &ann, false));
    // A write after it replaces the value that holds again.
    let (d2, _) = assert_as(&m, "ann", "Nice", Visibility::Tenant);
    assert!(matches!(d2, Decision::Supersede { .. }), "{d2:?}");
    assert_eq!(timeline(&m, &ann).0, vec!["Nice"]);
    let _ = std::fs::remove_dir_all(d);
}

/// The middle of a chain, then the last; the retraction of an administrator.
#[test]
fn a_retraction_inside_a_chain_extends_the_claim_before_it() {
    let (m, d) = open("retract-chain");
    let ann = viewer("ann", &[]);
    let _a = assert_from(&m, "A", 100);
    let b = assert_from(&m, "B", 200);
    let c = assert_from(&m, "C", 300);
    m.retract(&viewer("root", &[]), b, "wrong", true).unwrap();
    assert_eq!(timeline(&m, &ann), (vec!["C".to_string()], vec![("A".to_string(), Some(300)), ("C".to_string(), None)]));
    m.retract(&ann, c, "wrong", false).unwrap();
    assert_eq!(timeline(&m, &ann), (vec!["A".to_string()], vec![("A".to_string(), None)]));
    let _ = std::fs::remove_dir_all(d);
}

/// Claims valid from the same moment: the one recorded later holds, and without it the
/// earlier one does.
#[test]
fn a_retraction_among_claims_of_one_moment() {
    let (m, d) = open("retract-moment");
    let ann = viewer("ann", &[]);
    assert_from(&m, "A", 100);
    let b = assert_from(&m, "B", 100);
    m.retract(&ann, b, "wrong", false).unwrap();
    assert_eq!(timeline(&m, &ann), (vec!["A".to_string()], vec![("A".to_string(), None)]));
    let _ = std::fs::remove_dir_all(d);
}

/// A claim another claim of its scope never ended stays as it is, and so does another scope.
#[test]
fn a_retraction_touches_its_own_scope_only() {
    let (m, d) = open("retract-scope");
    let ann = viewer("ann", &[]);
    assert_from(&m, "tenant", 100);
    let (_, _) = assert_as(&m, "ann", "mine", Visibility::Private);
    let (d2, _) = assert_as(&m, "ann", "mine too", Visibility::Private);
    let Decision::Supersede { new, .. } = d2 else { panic!("{d2:?}") };
    m.retract(&ann, new, "wrong", false).unwrap();
    assert_eq!(values(&m.entity_facts_with(&ann, "widget", None, false, true).unwrap()), vec!["mine", "tenant"]);
    let _ = std::fs::remove_dir_all(d);
}

/// With `alternatives` several scopes answer a search; at an equal score the most specific
/// one comes first (OliviaDB/oliviadb#1005), so also within a limit of one.
#[test]
fn equal_scores_of_a_search_put_the_most_specific_scope_first() {
    let (m, d) = open("tie");
    let ann = viewer("ann", &["T"]);
    assert_as(&m, "root", "3000", Visibility::Tenant);
    assert_as(&m, "bob", "2000", Visibility::Team("T".into()));
    assert_as(&m, "ann", "1000", Visibility::Private);
    let search = |limit: usize| {
        let s = Search { query: "widget port".into(), alternatives: true, limit: Some(limit), ..Search::default() };
        m.search_as(&ann, &s, &Policy::allow_all(), &Default::default()).unwrap()
    };
    let hits = search(10);
    assert!(hits.windows(2).all(|w| w[0].score >= w[1].score), "{hits:?}");
    assert_eq!(hits.iter().map(|h| h.score.to_bits()).collect::<std::collections::HashSet<_>>().len(), 1, "{hits:?}");
    let scopes: Vec<_> = hits.iter().map(|h| h.scope.as_deref().unwrap()).collect();
    assert_eq!(scopes, ["private", "team:T", "tenant"]);
    assert_eq!(search(1)[0].scope.as_deref(), Some("private"));
    let _ = std::fs::remove_dir_all(d);
}

/// With `alternatives` the text and the items say whose each value is, where there is more
/// than one (OliviaDB/oliviadb#1006); every other recall reads as before.
#[test]
fn recall_with_alternatives_says_whose_value_is_whose() {
    let (m, d) = open("whose");
    let (a, c) = (viewer("ann", &["T"]), viewer("eve", &["U"]));
    let recall = |v: &Viewer, alternatives: bool| {
        m.recall(&Recall {
            tenant: "acme".into(),
            principal: v.principal.clone(),
            teams: v.teams.clone(),
            thread: None,
            query: "widget port".into(),
            budget: 400,
            min_ts: None,
            known_at: None,
            valid_at: None,
            already: vec![],
            alternatives,
        })
        .unwrap()
    };
    assert_as(&m, "root", "1000", Visibility::Tenant);
    // One scope only: the same text with and without.
    assert_eq!(recall(&a, true).text, recall(&a, false).text);
    assert_as(&m, "bob", "2000", Visibility::Team("T".into()));
    assert_as(&m, "ann", "3000", Visibility::Private);
    let p = recall(&a, true);
    for mark in ["3000 (private, holds for you) [since ", "2000 (team:T) [since ", "1000 (tenant) [since "] {
        assert!(p.text.contains(mark), "{mark}: {}", p.text);
    }
    let facts: Vec<&PackFact> = p.items.iter().flat_map(|i| &i.facts).collect();
    assert_eq!(facts.len(), 3, "{facts:?}");
    for f in facts {
        assert_eq!(f.holds_for_you, Some(f.scope == "private"), "{f:?}");
    }
    // Without `alternatives`, and for a reader who sees one scope, nothing is added.
    for p in [recall(&a, false), recall(&c, true)] {
        assert!(!p.text.contains("(private") && !p.text.contains("(team") && !p.text.contains("(tenant"), "{}", p.text);
        assert!(p.items.iter().flat_map(|i| &i.facts).all(|f| f.holds_for_you.is_none()));
    }
    let _ = std::fs::remove_dir_all(d);
}
