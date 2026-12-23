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
            row(id1, "insert", Some("Paris"), Some("superseded")),
            row(id1, "replace", Some("Paris"), Some("superseded")),
            row(id2, "insert", Some("Berlin"), Some("retracted")),
            row(id2, "replace", Some("Berlin"), Some("retracted")),
        ]
    );
    assert_eq!(c[0].attr.as_deref(), Some("location"));
    assert_eq!((c[1].version, c[2].version), (c[1].version, c[1].version), "supersede: one commit");
    assert!(c[0].version < c[1].version && c[2].version < c[3].version);
    assert_eq!(end, c[3].position);
    // The same key for the same change; resuming after a position gives what followed.
    let (again, _) = m.changes_as(&v, &all, &none, &c[0].position, 100).unwrap();
    assert_eq!(again.iter().map(|r| r.key.clone()).collect::<Vec<_>>(), c[1..].iter().map(|r| r.key.clone()).collect::<Vec<_>>());
    assert!(m.changes_as(&v, &all, &none, "now", 100).unwrap().0.is_empty());
    // Whole commits per call: a limit of one still gives both records of the supersede.
    let (part, p) = m.changes_as(&v, &all, &none, &c[0].position, 1).unwrap();
    assert_eq!((part.len(), p), (2, c[2].position.clone()));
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
