// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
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
        total.failed_commits += r.failed_commits;
        total.corruption_detected += r.corruption_detected;
        total.compactions += r.compactions;
    }
    // The run must actually exercise the fault paths.
    assert!(total.crashes > 100, "{total:?}");
    assert!(total.failed_commits > 10, "{total:?}");
    assert!(total.corruption_detected > 10, "{total:?}");
    assert!(total.compactions > 10, "{total:?}");
}
