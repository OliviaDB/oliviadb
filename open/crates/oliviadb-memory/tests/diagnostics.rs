// SPDX-License-Identifier: Apache-2.0
//! Stage costs of a request and the state of the trees (OliviaDB/oliviadb#474): for a known
//! workload (one durable REMEMBER, then 200 more) the lock hold, the log sync and the lock wait
//! are counted on the request, and the trees' sizes and counters move.

use oliviadb_memory::*;
use oliviadb_observe::Phase;

fn remember(m: &Memory, i: usize) -> RememberResult {
    m.remember(&Remember {
        tenant: "acme".into(),
        principal: "agent-a".into(),
        thread: "t1".into(),
        step_id: format!("s{i}"),
        text: format!("Ann{i} works at Acme{i}."),
        at_ms: None,
        entities: vec![format!("Ann{i}")],
        claims: vec![ClaimIn { entity: format!("Ann{i}"), attr: "employer".into(), value: format!("Acme{i}"), valid_from: None, inferred: false }],
        durability: Durability::Durable,
        visibility: Visibility::Tenant,
    })
    .unwrap()
}

#[test]
fn a_write_shows_its_stage_costs_and_moves_the_tree_state() {
    let d = std::env::temp_dir().join(format!("oliviadb-mem-diag-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let m = Memory::open(Config::new(&d, oliviadb_testkit::key("master-9"))).unwrap();
    let before = m.tree_diagnostics();
    assert_eq!(before.iter().map(|(n, _)| *n).collect::<Vec<_>>(), ["durable", "session", "state"]);

    let (_, stats) = oliviadb_observe::profile(|| remember(&m, 0));
    // The write took the storage lock at least once and held it for a measurable time, and the
    // durable commit waited for a log sync that this request ran or joined.
    assert!(stats.count(Phase::LockHold) > 0, "lock hold sections: {}", stats.count(Phase::LockHold));
    assert!(stats.nanos(Phase::LockHold) > 0);
    assert!(stats.count(Phase::LockWait) > 0);
    assert!(
        stats.count(Phase::Sync) + stats.count(Phase::GroupCommitWait) >= 1,
        "sync {} wait {}",
        stats.count(Phase::Sync),
        stats.count(Phase::GroupCommitWait)
    );
    // A request that reads only holds, never syncs.
    let (_, read) = oliviadb_observe::profile(|| m.tree_diagnostics());
    assert_eq!(read.count(Phase::Sync), 0);

    for i in 1..200 {
        remember(&m, i);
    }
    let after = m.tree_diagnostics();
    let (b, a) = (&before[0].1, &after[0].1);
    assert!(a.stats.commits > b.stats.commits);
    assert!(m.durable_syncs() > 0, "group-commit log syncs of the durable tree");
    assert!(a.stats.bytes_logged > b.stats.bytes_logged);
    assert!(a.memtable_bytes > b.memtable_bytes || a.level_bytes.iter().sum::<u64>() > b.level_bytes.iter().sum::<u64>());
    assert!(a.wal_bytes >= b.wal_bytes);
    assert_eq!(a.level_tables.len(), a.level_bytes.len());
    drop(m);
    let _ = std::fs::remove_dir_all(&d);
}
