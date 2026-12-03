// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Simulator seeds: every seed checks Election Safety, Log Matching, Leader Completeness,
//! State Machine Safety (\[R\] Figure 3), liveness after the faults end, and the
//! linearizability of the clients' history. Then the mutation tests: for each property a
//! deliberately broken variant of the state machine that the simulator must catch, which
//! shows the checks can fail. Every seed also changes the membership (\[T\] 4.1) and
//! compacts logs, sending snapshots to followers behind (\[R\] 7), unless the
//! configuration turns those off. A failing seed replays with `oliviadb-raft-sim --seed N`
//! and the same options.

use oliviadb_raft::sim::{Property, SimConfig, run};
use oliviadb_raft::{Mutation, ReadMode};

fn sweep(cfg: SimConfig, seeds: std::ops::Range<u64>) {
    let mut elections = 0;
    let mut crashes = 0;
    let mut partitions = 0;
    let mut reads = 0;
    let (mut confs, mut compactions, mut installs) = (0, 0, 0);
    for s in seeds.clone() {
        match run(s, cfg) {
            Ok(r) => {
                confs += r.conf_changes;
                compactions += r.compactions;
                installs += r.snapshots_installed;
                elections += r.elections;
                crashes += r.crashes;
                partitions += r.partitions;
                reads += r.reads_ok;
            }
            Err(f) => panic!("{f}\n{cfg:?}"),
        }
    }
    // The faults did happen: a sweep that elected once and never crashed proves little.
    let n = seeds.end - seeds.start;
    assert!(elections > n && crashes > n && partitions > n && reads > 100 * n, "{elections} {crashes} {partitions} {reads}");
    if cfg.membership {
        assert!(confs > n, "{confs} membership changes");
    }
    if cfg.compaction {
        assert!(compactions > 10 * n && installs > n, "{compactions} compactions, {installs} snapshots installed");
    }
}

#[test]
fn three_nodes_read_index() {
    sweep(SimConfig::default(), 1..401);
}

#[test]
fn three_nodes_lease() {
    sweep(SimConfig { read_mode: ReadMode::Lease, ..SimConfig::default() }, 1..401);
}

#[test]
fn five_nodes_read_index() {
    sweep(SimConfig { nodes: 5, ..SimConfig::default() }, 1..201);
}

#[test]
fn five_nodes_lease() {
    sweep(SimConfig { nodes: 5, read_mode: ReadMode::Lease, ..SimConfig::default() }, 1..201);
}

#[test]
fn lease_without_check_quorum() {
    sweep(SimConfig { read_mode: ReadMode::Lease, check_quorum: false, ..SimConfig::default() }, 1..201);
}

#[test]
fn without_pre_vote_and_check_quorum() {
    sweep(SimConfig { pre_vote: false, check_quorum: false, ..SimConfig::default() }, 1..201);
    sweep(SimConfig { pre_vote: false, ..SimConfig::default() }, 1001..1201);
}

#[test]
fn fixed_membership_without_snapshots() {
    sweep(SimConfig { membership: false, compaction: false, ..SimConfig::default() }, 1..201);
    sweep(SimConfig { membership: false, compaction: false, read_mode: ReadMode::Lease, ..SimConfig::default() }, 1..201);
}

#[test]
fn one_node_grows_by_membership_changes() {
    sweep(SimConfig { nodes: 1, ..SimConfig::default() }, 1..201);
}

#[test]
fn no_faults_one_election() {
    for s in 1..21 {
        let r = run(s, SimConfig { faults: false, ..SimConfig::default() }).unwrap();
        assert_eq!((r.elections, r.max_term, r.crashes, r.dropped), (1, 1, 0, 0), "seed {s}");
        assert!(r.writes_ok + r.reads_ok > 100, "seed {s}: {r:?}");
    }
}

#[test]
fn a_seed_replays_exactly() {
    let cfg = SimConfig::default();
    let a = run(42, cfg).unwrap();
    let b = run(42, cfg).unwrap();
    assert_eq!(format!("{a:?}"), format!("{b:?}"));
    let c = run(43, cfg).unwrap();
    assert_ne!(a.trace, c.trace);
}

/// The first failing seed below `limit` must fail on `property`.
fn caught(mutation: Mutation, cfg: SimConfig, property: Property, limit: u64) {
    let cfg = SimConfig { mutation, ..cfg };
    for s in 1..=limit {
        if let Err(f) = run(s, cfg) {
            assert_eq!(f.property, property, "{mutation:?} was caught, but as {f}");
            return;
        }
    }
    panic!("{mutation:?} passed {limit} seeds: the checker misses it");
}

#[test]
fn mutation_vote_twice_breaks_election_safety() {
    caught(Mutation::VoteTwice, SimConfig::default(), Property::ElectionSafety, 200);
}

#[test]
fn mutation_skip_log_check_breaks_log_matching() {
    caught(Mutation::SkipLogCheck, SimConfig::default(), Property::LogMatching, 200);
}

#[test]
fn mutation_vote_ignores_log_breaks_leader_completeness() {
    caught(Mutation::VoteIgnoresLog, SimConfig::default(), Property::LeaderCompleteness, 200);
}

#[test]
fn mutation_commit_beyond_match_breaks_state_machine_safety() {
    caught(Mutation::CommitBeyondMatch, SimConfig::default(), Property::StateMachineSafety, 200);
}

#[test]
fn mutation_read_without_quorum_breaks_linearizability() {
    caught(Mutation::ReadWithoutQuorum, SimConfig::default(), Property::Linearizability, 200);
}

#[test]
fn mutation_lease_too_long_breaks_linearizability() {
    // Without check-quorum a cut-off leader keeps leading, so its overlong lease shows.
    let cfg = SimConfig { read_mode: ReadMode::Lease, check_quorum: false, ..SimConfig::default() };
    caught(Mutation::LeaseTooLong, cfg, Property::Linearizability, 1000);
}

#[test]
fn mutation_learner_counts_in_quorum_breaks_leader_completeness() {
    caught(Mutation::LearnerCountsInQuorum, SimConfig::default(), Property::LeaderCompleteness, 200);
}

#[test]
fn mutation_snapshot_keeps_conflicting_log_breaks_log_matching() {
    caught(Mutation::SnapshotKeepsConflictingLog, SimConfig::default(), Property::LogMatching, 200);
}
