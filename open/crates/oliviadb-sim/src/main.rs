// SPDX-License-Identifier: Apache-2.0
//! `oliviadb-sim [--seed N | --seeds N [--from S]] [--steps M] [--no-faults]`

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let get = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).and_then(|v| v.parse::<u64>().ok());
    let mut cfg = oliviadb_sim::Config::default();
    if let Some(s) = get("--steps") {
        cfg.steps = s as usize;
    }
    cfg.faults = !args.iter().any(|a| a == "--no-faults");
    let seeds: Vec<u64> = match get("--seed") {
        Some(s) => vec![s],
        None => {
            let from = get("--from").unwrap_or(1);
            (from..from + get("--seeds").unwrap_or(100)).collect()
        }
    };
    let mut total = oliviadb_sim::Report::default();
    for s in &seeds {
        match oliviadb_sim::run(*s, cfg) {
            Ok(r) => {
                total.commits += r.commits;
                total.failed_commits += r.failed_commits;
                total.crashes += r.crashes;
                total.reopens += r.reopens;
                total.flushes += r.flushes;
                total.compactions += r.compactions;
                total.snapshot_reads += r.snapshot_reads;
                total.scans += r.scans;
                total.corruption_detected += r.corruption_detected;
            }
            Err(e) => {
                eprintln!("FAILED: {e}");
                std::process::exit(1);
            }
        }
    }
    println!("{} seeds passed: {:?}", seeds.len(), total);
}
