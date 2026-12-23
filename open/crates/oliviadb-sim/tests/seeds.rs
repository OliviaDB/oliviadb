// SPDX-License-Identifier: Apache-2.0
//! A fixed set of simulator seeds, with and without faults. Longer runs: `oliviadb-sim --seeds N`.

#[test]
fn seeds_without_faults() {
    for seed in 1..=40 {
        let r = oliviadb_sim::run(seed, oliviadb_sim::Config { faults: false, ..Default::default() }).unwrap_or_else(|e| panic!("{e}"));
        assert!(r.commits > 0);
    }
}

#[test]
fn seeds_with_faults() {
    let mut total = oliviadb_sim::Report::default();
    for seed in 1000..1060 {
        let r = oliviadb_sim::run(seed, oliviadb_sim::Config::default()).unwrap_or_else(|e| panic!("{e}"));
        total.crashes += r.crashes;
        total.reopens += r.reopens;
        total.failed_commits += r.failed_commits;
        total.corruption_detected += r.corruption_detected;
        total.compactions += r.compactions;
    }
    // The run must actually exercise the fault paths.
    assert!(total.reopens > 10, "{total:?}");
    assert!(total.crashes > 100, "{total:?}");
    assert!(total.failed_commits > 10, "{total:?}");
    assert!(total.corruption_detected > 10, "{total:?}");
    assert!(total.compactions > 10, "{total:?}");
}

/// Recovery that syncs what it read instead of writing it anew loses acknowledged commits after a
/// failed sync, a reopen and a crash: the run must notice.
#[test]
fn a_mutant_that_trusts_the_bytes_it_read_is_caught() {
    let cfg = oliviadb_sim::Config { mutant_trust_recovered: true, ..Default::default() };
    let caught = (1000..1400).find_map(|seed| oliviadb_sim::run(seed, cfg).err().map(|e| (seed, e)));
    let (seed, why) = caught.expect("no seed caught the mutant");
    println!("seed {seed}: {why}");
}
