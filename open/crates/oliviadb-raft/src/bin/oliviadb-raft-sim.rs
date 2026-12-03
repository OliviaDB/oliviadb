// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! `oliviadb-raft-sim [--seed N | --seeds N [--from S]] [--nodes K] [--ticks T] [--lease]
//! [--no-pre-vote] [--no-check-quorum] [--no-faults] [--no-membership] [--no-compaction]
//! [--mutation NAME] [--trace]`
//!
//! Runs the Raft simulator; a failing seed prints its property and replays with `--seed`.

use oliviadb_raft::sim::{self, SimConfig};
use oliviadb_raft::{Mutation, ReadMode};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let val = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    let num = |name: &str| val(name).and_then(|v| v.parse::<u64>().ok());
    let flag = |name: &str| args.iter().any(|a| a == name);
    let mut cfg = SimConfig::default();
    if let Some(n) = num("--nodes") {
        cfg.nodes = n as usize;
    }
    if let Some(t) = num("--ticks") {
        cfg.ticks = t;
    }
    if flag("--lease") {
        cfg.read_mode = ReadMode::Lease;
    }
    cfg.pre_vote = !flag("--no-pre-vote");
    cfg.check_quorum = !flag("--no-check-quorum");
    cfg.faults = !flag("--no-faults");
    cfg.trace = flag("--trace");
    cfg.membership = !flag("--no-membership");
    cfg.compaction = !flag("--no-compaction");
    if let Some(m) = val("--mutation") {
        cfg.mutation = match m.as_str() {
            "vote-twice" => Mutation::VoteTwice,
            "skip-log-check" => Mutation::SkipLogCheck,
            "vote-ignores-log" => Mutation::VoteIgnoresLog,
            "commit-beyond-match" => Mutation::CommitBeyondMatch,
            "commit-old-term" => Mutation::CommitOldTerm,
            "read-without-quorum" => Mutation::ReadWithoutQuorum,
            "lease-without-vote-guard" => Mutation::LeaseWithoutVoteGuard,
            "lease-too-long" => Mutation::LeaseTooLong,
            "concurrent-conf-changes" => Mutation::ConcurrentConfChanges,
            "conf-change-before-term-commit" => Mutation::ConfChangeBeforeTermCommit,
            "learner-counts-in-quorum" => Mutation::LearnerCountsInQuorum,
            "snapshot-keeps-conflicting-log" => Mutation::SnapshotKeepsConflictingLog,
            other => {
                eprintln!("unknown mutation {other}");
                std::process::exit(2);
            }
        };
    }
    let seeds: Vec<u64> = match num("--seed") {
        Some(s) => vec![s],
        None => {
            let from = num("--from").unwrap_or(1);
            (from..from + num("--seeds").unwrap_or(100)).collect()
        }
    };
    let mut total = sim::Report::default();
    for &s in &seeds {
        match sim::run(s, cfg) {
            Ok(r) => {
                total.elections += r.elections;
                total.max_term = total.max_term.max(r.max_term);
                total.applied += r.applied;
                total.writes_ok += r.writes_ok;
                total.writes_unknown += r.writes_unknown;
                total.reads_ok += r.reads_ok;
                total.crashes += r.crashes;
                total.disk_faults += r.disk_faults;
                total.partitions += r.partitions;
                total.messages += r.messages;
                total.dropped += r.dropped;
                total.conf_changes += r.conf_changes;
                total.compactions += r.compactions;
                total.snapshots_installed += r.snapshots_installed;
            }
            Err(f) => {
                eprintln!("FAILED: {f}");
                std::process::exit(1);
            }
        }
    }
    total.trace = 0;
    println!("{} seeds passed: {:?}", seeds.len(), total);
}
