// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! REMEMBER after a failover: a step whose writes reached the standby (the durable tree,
//! shipped semi-synchronously) but whose node failed before the asynchronous session tree
//! followed is sent again to the new primary. It replays the first call's result instead
//! of writing the episode twice (docs/network-api.md, "Errors": REMEMBER is idempotent per
//! step_id, which is why its 504 is retryable). The standby here is a node opened on a
//! copy of the primary's durable tree and key store, with an empty session tree: what the
//! standby holds of those classes when the primary fails.

use oliviadb_core::clock::ManualClock;
use oliviadb_memory::*;
use std::path::Path;
use std::sync::Arc;

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let t = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() { copy(&e.path(), &t) } else { std::fs::copy(e.path(), &t).map(|_| ()).unwrap() }
    }
}

fn rem(step: &str, text: &str, durability: Durability, claims: &[(&str, &str, &str)]) -> Remember {
    Remember {
        tenant: "acme".into(),
        principal: "agent-a".into(),
        thread: "t1".into(),
        step_id: step.into(),
        text: text.into(),
        at_ms: None,
        entities: vec!["Ann".into()],
        claims: claims
            .iter()
            .map(|(e, a, v)| ClaimIn { entity: e.to_string(), attr: a.to_string(), value: v.to_string(), valid_from: None, inferred: false })
            .collect(),
        durability,
        visibility: Visibility::Tenant,
    }
}

fn open(d: &Path, clock: &Arc<ManualClock>) -> Memory {
    let mut c = Config::new(d, oliviadb_testkit::key("master-7"));
    c.clock = clock.clone();
    Memory::open(c).unwrap()
}

fn viewer() -> Viewer {
    Viewer { tenant: "acme".into(), principal: "agent-a".into(), teams: vec![] }
}

#[test]
fn a_step_sent_again_to_the_new_primary_replays() {
    let base = std::env::temp_dir().join(format!("oliviadb-mem-stepfail-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (a, b) = (base.join("a"), base.join("b"));
    let clock = Arc::new(ManualClock::new(1_700_000_000_000));
    let first = {
        let m = open(&a, &clock);
        m.remember(&rem("s1", "Ann works at Acme.", Durability::Durable, &[("Ann", "employer", "Acme")])).unwrap()
    };
    assert!(!first.replayed);
    // The standby: the durable tree and the keys, no session tree.
    copy(&a.join("durable"), &b.join("durable"));
    copy(&a.join("keys"), &b.join("keys"));
    let m = open(&b, &clock);
    let again = m.remember(&rem("s1", "Ann works at Acme.", Durability::Durable, &[("Ann", "employer", "Acme")])).unwrap();
    assert!(again.replayed);
    assert_eq!((again.episode, again.wts, &again.decisions), (first.episode, first.wts, &first.decisions));
    assert_eq!(m.episodes(&viewer(), "agent-a", Some("t1")).len(), 1);
    // A new step is a new episode.
    let other = m.remember(&rem("s2", "Ann moved to Lima.", Durability::Durable, &[])).unwrap();
    assert!(!other.replayed && other.episode != first.episode);
    assert_eq!(m.episodes(&viewer(), "agent-a", Some("t1")).len(), 2);

    // After the subject is erased the step still replays (no second episode), without
    // the decisions, which named the subject.
    m.erase_subject("acme", "Ann").unwrap();
    let after = m.remember(&rem("s1", "Ann works at Acme.", Durability::Durable, &[("Ann", "employer", "Acme")])).unwrap();
    assert!(after.replayed && after.episode == first.episode && after.decisions.is_empty(), "{after:?}");

    // A session-class step keeps its record in the session tree, with its episode.
    let s = m.remember(&rem("s3", "Ann is in a meeting.", Durability::Session, &[])).unwrap();
    let s2 = m.remember(&rem("s3", "Ann is in a meeting.", Durability::Session, &[])).unwrap();
    assert!(s2.replayed && s2.episode == s.episode);
    let _ = std::fs::remove_dir_all(&base);
}
