// SPDX-License-Identifier: Apache-2.0
//! Write-time decisions on the labelled pairs of `bench/dedup/pairs.json` (docs/benchmarks-dedup.md).
//!
//! Each pair is written in a tenant of its own: the first claim, then the second, as two
//! `remember` calls with the claim in `claims` and its sentence as the episode text. One JSON
//! line per pair goes to stdout with the decision of each call; `tools/bench/dedup/score.py`
//! turns them into rates. The set's labels are never read here.
//!
//!   cargo run --release -p oliviadb-memory --example dedup_bench -- bench/dedup/pairs.json

use oliviadb_memory::*;

fn decision(d: &Decision) -> String {
    match d {
        Decision::New(_) => "New".into(),
        Decision::Reinforce(_) => "Reinforce".into(),
        Decision::Supersede { .. } => "Supersede".into(),
        Decision::Dispute { .. } => "Dispute".into(),
        Decision::Rejected(why) => format!("Rejected: {why}"),
    }
}

fn main() {
    let path = std::env::args().nth(1).expect("usage: dedup_bench PAIRS.json");
    let set: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let dir = std::env::temp_dir().join(format!("oliviadb-dedup-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut cfg = Config::new(&dir, oliviadb_testkit::key("dedup-1"));
    // DEDUP_MATCH=1.0 gives the matching of 0.5 (exact after folding case and punctuation).
    if let Ok(t) = std::env::var("DEDUP_MATCH") {
        cfg.match_threshold = t.parse().expect("DEDUP_MATCH is a number");
    }
    let m = Memory::open(cfg).unwrap();
    for p in set["pairs"].as_array().unwrap() {
        let id = p["id"].as_u64().unwrap();
        let mut out = vec![];
        for (k, side) in ["a", "b"].iter().enumerate() {
            let c = &p[*side];
            let s = |f: &str| c[f].as_str().unwrap().to_string();
            let r = m
                .remember(&Remember {
                    tenant: format!("t{id}"),
                    principal: "bench".into(),
                    thread: "main".into(),
                    step_id: format!("s{k}"),
                    text: s("text"),
                    at_ms: Some(1_700_000_000_000 + k as u64 * 1000),
                    entities: vec![],
                    claims: vec![ClaimIn { entity: s("entity"), attr: s("attr"), value: s("value"), valid_from: None, inferred: false }],
                    durability: Durability::Session,
                    visibility: Visibility::Tenant,
                })
                .unwrap();
            out.push(decision(&r.decisions[0]));
        }
        println!("{}", serde_json::json!({"id": id, "a": out[0], "b": out[1]}));
    }
    let _ = std::fs::remove_dir_all(&dir);
}
