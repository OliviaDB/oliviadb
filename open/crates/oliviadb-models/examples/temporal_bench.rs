// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Evidence-in-context on the synthetic temporal development set (`temporal_gen`; synthetic,
//! for choosing between candidate changes only, not a benchmark): for each question, whether
//! every session holding its evidence is in the context OliviaDB RECALL assembles (with the
//! question date as `valid_at`) within 1000 / 2000 / 4000 tokens, against BM25, vector and
//! hybrid baselines over the same rounds; per question type. No answers are generated.
//!
//!   temporal_bench [--dump set.json]     (OLIVIADB_VARIANT as for memory_bench)

use oliviadb_memory::text::ApproxTokens;
use oliviadb_memory::*;
use std::collections::{BTreeMap, HashMap, HashSet};

#[path = "bench_common/mod.rs"]
mod common;
use common::*;

#[path = "temporal_gen/mod.rs"]
mod tgen;

const SYSTEMS: [&str; 4] = ["OliviaDB recall", "BM25", "vector", "hybrid RRF"];

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let users = tgen::generate(tgen::SEED, tgen::USERS);
    if let Some(i) = args.iter().position(|a| a == "--dump") {
        let v: Vec<serde_json::Value> = users
            .iter()
            .map(|u| {
                serde_json::json!({
                    "user": u.id,
                    "sessions": u.sessions.iter().map(|s| serde_json::json!({"id": s.id, "date": tgen::lme_date(s.day), "rounds": s.rounds.iter().map(|(a, b)| serde_json::json!({"user": a, "assistant": b})).collect::<Vec<_>>()})).collect::<Vec<_>>(),
                    "events": u.events.iter().map(|e| serde_json::json!({"detail": e.detail, "date": tgen::lme_date(e.day), "session": u.sessions[e.session].id})).collect::<Vec<_>>(),
                    "questions": u.questions.iter().map(|q| serde_json::json!({"id": q.id, "type": q.qtype, "question": q.question, "answer": q.answer, "date": tgen::lme_date(q.day), "evidence": q.evidence})).collect::<Vec<_>>(),
                })
            })
            .collect();
        std::fs::write(&args[i + 1], serde_json::to_string_pretty(&v).unwrap()).unwrap();
    }
    let eval = std::path::PathBuf::from(std::env::var("HOME").unwrap()).join(".cache/oliviadb-eval");
    let cache_dir = std::env::var("OLIVIADB_EMB_CACHE").map_or(eval, std::path::PathBuf::from);
    let variant = Variant::parse(&std::env::var("OLIVIADB_VARIANT").unwrap_or_else(|_| "oliviadb".into()));
    let emb = open_embedder(&variant.embedder, &cache_dir);
    let rr = variant.reranker.as_ref().map(|r| open_reranker(r, &cache_dir));
    let dir = std::env::temp_dir().join(format!("oliviadb-tempbench-{}", std::process::id()));
    let m = memory_variant(&dir, emb.clone(), rr.clone(), &variant);
    let tk = ApproxTokens;
    // (type, budget, system) -> (all evidence, any evidence, n).
    let mut acc: BTreeMap<(&str, usize, usize), (f64, f64, f64)> = BTreeMap::new();
    let mut nq = 0;
    for u in &users {
        let mut texts = vec![];
        let mut sess = vec![];
        let mut ep_sess: HashMap<u64, String> = HashMap::new();
        for s in &u.sessions {
            for (j, (a, b)) in s.rounds.iter().enumerate() {
                let text = format!("user: {a}\nassistant: {b}");
                let r = m
                    .remember(&Remember {
                        tenant: u.id.clone(),
                        principal: "user".into(),
                        thread: s.id.clone(),
                        step_id: format!("{}:{j}", s.id),
                        text: text.clone(),
                        at_ms: Some(s.day as u64 * 86_400_000 + 36_000_000 + j as u64 * 1000),
                        entities: vec![],
                        claims: vec![],
                        durability: Durability::Session,
                        visibility: Visibility::Tenant,
                    })
                    .unwrap();
                ep_sess.insert(r.episode, s.id.clone());
                texts.push(text);
                sess.push(s.id.clone());
            }
        }
        for q in &u.questions {
            let ev: HashSet<&String> = q.evidence.iter().collect();
            let bl = baselines(&q.question, &texts, &emb);
            for (bi, &b) in BUDGETS.iter().enumerate() {
                let p = recall(&m, &u.id, &q.question, b, Some(q.day as u64 * 86_400_000 + 72_000_000));
                let mut got: Vec<HashSet<&String>> = vec![p.items.iter().filter_map(|i| ep_sess.get(&i.node)).collect()];
                for order in &bl {
                    got.push(fill(order, &texts, b, &tk).into_iter().map(|i| &sess[i]).collect());
                }
                for (si, g) in got.iter().enumerate() {
                    let all = ev.iter().all(|e| g.contains(e)) as u8 as f64;
                    let any = ev.iter().any(|e| g.contains(e)) as u8 as f64;
                    for t in [q.qtype, "all"] {
                        let a = acc.entry((t, bi, si)).or_default();
                        a.0 += all;
                        a.1 += any;
                        a.2 += 1.0;
                    }
                }
            }
            nq += 1;
        }
        eprintln!("{} done ({nq} questions)", u.id);
    }
    println!(
        "Synthetic temporal development set (seed {}, {} users, {nq} questions; variant {}): all evidence sessions in the context / any",
        tgen::SEED,
        users.len(),
        variant.name
    );
    let types: Vec<&str> = {
        let mut t: Vec<&str> = acc.keys().map(|k| k.0).collect();
        t.dedup();
        t
    };
    for t in types {
        let n = acc[&(t, 0, 0)].2;
        println!("\n{t} ({n} questions)");
        println!("| system | {} |", BUDGETS.iter().map(|b| format!("{b} tok")).collect::<Vec<_>>().join(" | "));
        println!("|---|{}", "---|".repeat(BUDGETS.len()));
        for (si, name) in SYSTEMS.iter().enumerate() {
            let cells: Vec<String> = (0..BUDGETS.len())
                .map(|bi| {
                    let a = acc[&(t, bi, si)];
                    format!("{:.3} / {:.3}", a.0 / a.2, a.1 / a.2)
                })
                .collect();
            println!("| {name} | {} |", cells.join(" | "));
        }
    }
    save_embedder(&emb, &cache_dir);
    if let Some(r) = &rr {
        save_reranker(r, &cache_dir);
    }
    let _ = std::fs::remove_dir_all(&dir);
}
