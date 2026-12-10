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
