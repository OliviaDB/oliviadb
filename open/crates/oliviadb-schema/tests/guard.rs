// SPDX-License-Identifier: Apache-2.0
//! Enforcement of the example's profiles (spec/schema/examples/bank.olv) on data paths:
//! the expected outcomes follow from the grants as written.

use oliviadb_schema::guard::{Access, Freshness, Profiles};
use oliviadb_schema::load;

fn profiles(src: &str) -> Profiles {
    Profiles::new(load(src).unwrap())
}

fn bank() -> String {
    std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../spec/schema/examples/bank.olv")).unwrap()
}

#[test]
fn teller_paths() {
    let ps = profiles(&bank());
    let g = ps.for_principal("teller-ui").unwrap();
    let d = g.check("Customer/Customer=C1", &Access::Get);
    assert!(d.allowed, "{d:?}");
    assert_eq!(d.fields, Some(vec!["name".to_string(), "branch".into(), "kind".into()]));
    assert!(!g.check("Customer/Customer=C1/Account=A1", &Access::Get).allowed, "no get of an account");
    assert!(g.check("Customer/Customer=C1/Account", &Access::List { limit: Some(10) }).allowed);
    let txns = "Customer/Customer=C1/Account=A1/Txn";
    assert!(g.check(txns, &Access::List { limit: Some(100) }).allowed);
    let over = g.check(txns, &Access::List { limit: Some(500) });
    assert!(!over.allowed && over.reason.contains("at most 100"), "{over:?}");
    assert!(!g.check(txns, &Access::List { limit: None }).allowed);
    assert!(!g.check("Customer/Customer", &Access::List { limit: Some(1) }).allowed, "no listing of customers");
    assert!(!g.check("Customer/Customer=C1", &Access::Watch).allowed);
    assert!(g.check("Customer", &Access::Get).allowed, "the catalog of a granted aggregate");
    assert!(!g.check("Merchant", &Access::Get).allowed);
    let d = g.check("Customer/Customer=C1/Card=P1", &Access::Get);
    assert_eq!((d.allowed, d.status), (false, 403));
    // Consistency strong: a follower refuses (retryable), the leader serves; no as_of.
    assert_eq!(g.consistency(Freshness { leader: false, lag_ms: Some(0) }, false).status, 503);
    assert!(g.consistency(Freshness::LEADER, false).allowed);
    assert!(!g.consistency(Freshness::LEADER, true).allowed);
    // One transaction, one customer record (txn scope aggregate, spec/schema.md 6.2).
    assert!(g.txn(&[("Customer".into(), "C1".into()), ("Customer".into(), "C1".into())], 16).allowed);
    let d = g.txn(&[("Customer".into(), "C1".into()), ("Customer".into(), "C2".into())], 16);
    assert_eq!((d.allowed, d.status), (false, 403));
    assert_eq!(d.reason, "profile teller: one transaction writes Customer/C1 and Customer/C2; its scope is one aggregate record");
}

fn recs(v: &[(&str, &str)]) -> Vec<(String, String)> {
    v.iter().map(|(a, k)| (a.to_string(), k.to_string())).collect()
}

/// `txn scope cross max 4 records on (Customer)` of the example's payments profile
/// (spec/schema.md 6.2): several customers in one transaction, at most 4, Customer only.
#[test]
fn cross_record_transactions() {
    let ps = profiles(&bank());
    let g = ps.for_principal("payments").unwrap();
    assert_eq!((g.profile.cross_aggregate, g.profile.txn_max_records, g.profile.txn_on.clone()), (true, Some(4), vec!["Customer".to_string()]));
    // A transfer between two customers.
    let d = g.txn(&recs(&[("Customer", "C1"), ("Customer", "C2")]), 16);
    assert!(d.allowed, "{d:?}");
    // Four records: the bound; the same record twice counts once.
    assert!(g.txn(&recs(&[("Customer", "C1"), ("Customer", "C2"), ("Customer", "C3"), ("Customer", "C4"), ("Customer", "C1")]), 16).allowed);
    // Five: 413, whatever the server's default (max wins over it).
    let d = g.txn(&recs(&[("Customer", "C1"), ("Customer", "C2"), ("Customer", "C3"), ("Customer", "C4"), ("Customer", "C5")]), 16);
    assert_eq!((d.allowed, d.status), (false, 413));
    assert_eq!(
        d.reason,
        "profile payments: one transaction writes more than 4 records; its bound is txn scope cross max 4 records; a larger `max` in the profile raises it, up to the server's txn_limits.max_records"
    );
    // A record of another aggregate with a customer: outside `on`, 403.
    let d = g.txn(&recs(&[("Customer", "C1"), ("Merchant", "M1")]), 16);
    assert_eq!((d.allowed, d.status), (false, 403));
    assert_eq!(d.reason, "profile payments: one transaction writes Merchant/M1, outside txn scope cross on (Customer)");
    // One record of another aggregate is not bounded by `on` (its grants decide).
    assert!(g.txn(&recs(&[("Merchant", "M1")]), 16).allowed);
    assert!(g.txn(&[], 16).allowed);
}

/// `txn scope cross` without `max` or `on`: any aggregates, the server's default bound.
#[test]
fn cross_default_bound() {
    let src = format!(
        "{}\nprofile ledger for service \"ledger\" {{\n  txn scope cross\n  update Customer/{{id}}/Account/{{n}} fields(balance)\n  insert Merchant\n}}\n",
        bank()
    );
    let ps = profiles(&src);
    let g = ps.for_principal("ledger").unwrap();
    assert!(g.txn(&recs(&[("Customer", "C1"), ("Merchant", "M1"), ("Customer", "C2")]), 3).allowed);
    let d = g.txn(&recs(&[("Customer", "C1"), ("Merchant", "M1"), ("Customer", "C2")]), 2);
    assert_eq!((d.allowed, d.status), (false, 413));
    assert_eq!(
        d.reason,
        "profile ledger: one transaction writes more than 2 records; its bound is the server's default of 2 records (txn scope cross without max); raise it with `txn scope cross max N records` in the profile, or with txn_limits.default_records in the server's configuration"
    );
}

/// Observe mode lets a transaction through that the scope would refuse, and says why.
#[test]
fn cross_observed() {
    let src = bank().replace("profile teller for service \"teller-ui\" {", "profile teller for service \"teller-ui\" {\n  mode observe");
    let ps = profiles(&src);
    let g = ps.for_principal("teller-ui").unwrap();
    let d = g.txn(&recs(&[("Customer", "C1"), ("Customer", "C2")]), 16);
    assert!(d.allowed && d.observed, "{d:?}");
    assert!(d.reason.contains("its scope is one aggregate record"), "{d:?}");
}

#[test]
fn agent_paths() {
    let ps = profiles(&bank());
    let g = ps.for_principal("kyc-agent").unwrap();
    assert_eq!(g.profile.name, "kyc_agent");
    let d = g.check("Customer/Customer=C1/Account=A1/Txn=T1[2]", &Access::Get);
    assert!(d.allowed, "{d:?}");
    assert_eq!(d.except, ["note"]);
    assert!(g.check("Customer/Customer=C1/Account=A1/Txn", &Access::List { limit: Some(1000) }).allowed, "** covers listings");
    assert!(!g.check("Customer/Customer", &Access::List { limit: Some(10) }).allowed);
    assert!(g.check("Customer/Customer=C9/Account", &Access::Watch).allowed);
    assert!(g.check("Customer/Customer=C9/Account=A1", &Access::Watch).allowed, "under the watched path");
    assert!(!g.check("Customer/Customer=C9", &Access::Watch).allowed);
    assert!(g.check("Customer", &Access::Search { budget: Some(1000) }).allowed);
    assert!(!g.check("Customer", &Access::Search { budget: Some(5000) }).allowed);
    assert!(!g.check("Merchant", &Access::Search { budget: None }).allowed);
    // follower max_lag 1s, as_of allowed.
    assert!(g.consistency(Freshness { leader: false, lag_ms: Some(500) }, false).allowed);
    assert_eq!(g.consistency(Freshness { leader: false, lag_ms: Some(1500) }, false).status, 503);
    assert_eq!(g.consistency(Freshness { leader: false, lag_ms: None }, false).status, 503);
    assert!(g.consistency(Freshness { leader: false, lag_ms: None }, true).allowed);
    // quota 60 calls/min: the 61st call in a minute is refused, the next minute serves.
    let t0 = 120_000;
    for i in 0..60 {
        assert!(g.quota(t0 + i).allowed);
    }
    assert_eq!(g.quota(t0 + 61).status, 429);
    assert!(g.quota(t0 + 60_000).allowed);
}

#[test]
fn observe_mode_lets_calls_through_and_says_so() {
    let src = bank().replace("profile teller for service \"teller-ui\" {\n", "profile teller for service \"teller-ui\" {\n  mode observe\n");
    let ps = profiles(&src);
    assert_eq!(ps.observing(), ["teller"]);
    let g = ps.for_principal("teller-ui").unwrap();
    let d = g.check("Customer/Customer=C1/Account=A1", &Access::Get);
    assert!(d.allowed && d.observed, "{d:?}");
    assert!(d.reason.contains("does not grant get Customer/C1/Account/A1"), "{d:?}");
    let d = g.check("Customer/Customer=C1", &Access::Get);
    assert!(d.allowed && !d.observed);
    assert!(ps.for_principal("nobody").is_none());
}

/// A refusal names a node in the syntax of a request (issue 130), not as `Customer/Customer=C9`,
/// and a wildcard is not percent-encoded twice.
#[test]
fn refusals_write_paths_as_requests_do() {
    let sc = oliviadb_schema::load(
        "schema s version 1\naggregate Customer { key id: string(4)  1 n: string(4)\n child Account [number: string(4)] unique { 1 b: int32 } }\nprofile p for service \"p\" {\n  get Customer/{id}\n}\n",
    )
    .unwrap();
    let g = oliviadb_schema::guard::Guard::new(&sc, sc.profile("p").unwrap().clone());
    let d = g.check("Customer/Customer=C9/Account=A", &oliviadb_schema::guard::Access::Update { fields: vec![] });
    assert!(!d.allowed);
    assert!(d.reason.contains("Customer/C9/Account/A"), "{}", d.reason);
    assert!(!d.reason.contains("Customer=") && !d.reason.contains("%25"), "{}", d.reason);
    let d = g.check("Customer/Customer=%2A%2A", &oliviadb_schema::guard::Access::Watch);
    assert!(!d.allowed);
    assert!(d.reason.contains("Customer/**") && !d.reason.contains("%25"), "{}", d.reason);
}

/// A proposal applied after its `propose` grant was revoked is refused naming `propose`
/// (issue 130; spec/schema.md 6.3, docs/proposals.md: "the message names `propose`").
#[test]
fn applying_a_proposal_without_its_grant_names_propose() {
    let sc = oliviadb_schema::load(
        "schema s version 1\naggregate Customer { key id: string(4)  1 n: string(4) }\nprofile p for agent \"p\" {\n  get Customer/{id}\n}\n",
    )
    .unwrap();
    let g = oliviadb_schema::guard::Guard::new(&sc, sc.profile("p").unwrap().clone());
    let d = g.applying().check("Customer/Customer=C9", &oliviadb_schema::guard::Access::Update { fields: vec!["n".into()] });
    assert!(!d.allowed);
    assert!(d.reason.contains("does not grant propose update Customer/C9"), "{}", d.reason);
}

/// Issue 265: the refusal for a caller no profile names says whose it is and what to declare.
#[test]
fn a_caller_without_a_profile_is_told_what_to_declare() {
    use oliviadb_schema::guard::Guard;
    use oliviadb_schema::ir::{PrincipalKind, Profile};
    let sc = load(&bank()).unwrap();
    let g = Guard::new(&sc, Profile::new("(no profile)", PrincipalKind::Service, "ghost"));
    let d = g.check("Customer/Customer=C1", &Access::Get);
    assert!(!d.allowed, "{d:?}");
    assert!(d.reason.contains("principal \"ghost\" has no access profile") && d.reason.contains("profile NAME for service"), "{}", d.reason);
    assert!(!d.reason.contains("(no profile)"), "{}", d.reason);
}

/// Issue 275: a `get X/{id}/**` grant does not undo the `limit` of a `list` grant that covers
/// the same listing: the list grant is the one that governs a listing, the subtree get serves
/// a listing only where no list or range grant covers it.
#[test]
fn a_subtree_get_does_not_override_a_list_limit() {
    let src = bank().replace("  list   Customer/{id}/Account\n", "  get    Customer/{id}/**\n  list   Customer/{id}/Account limit 7\n");
    let ps = profiles(&src);
    let g = ps.for_principal("teller-ui").unwrap();
    let acc = "Customer/Customer=C1/Account";
    assert!(g.check(acc, &Access::List { limit: Some(7) }).allowed);
    let over = g.check(acc, &Access::List { limit: Some(1000) });
    assert!(!over.allowed && over.reason.contains("at most 7"), "{over:?}");
    // Not a listing request: a tree read of the customer includes the accounts through the subtree get.
    assert!(g.check(acc, &Access::List { limit: None }).allowed);
    // Under a path no list grant covers, the subtree get still serves a listing.
    assert!(g.check("Customer/Customer=C1/Note", &Access::List { limit: Some(1000) }).allowed);
}
