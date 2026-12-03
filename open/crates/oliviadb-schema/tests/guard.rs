// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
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
    // One transaction, one customer record.
    assert!(g.txn(&[("Customer".into(), "C1".into()), ("Customer".into(), "C1".into())]).allowed);
    assert!(!g.txn(&[("Customer".into(), "C1".into()), ("Customer".into(), "C2".into())]).allowed);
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
    assert!(d.reason.contains("does not grant get Customer/Customer=C1/Account=A1"), "{d:?}");
    let d = g.check("Customer/Customer=C1", &Access::Get);
    assert!(d.allowed && !d.observed);
    assert!(ps.for_principal("nobody").is_none());
}
