// SPDX-License-Identifier: Apache-2.0
//! LongMemEval-V2, the part that needs no language model (docs/benchmarks-longmemeval-v2.md).
//!
//! Ingests the small tier's two haystacks (100 trajectories each, every state one episode) into
//! OliviaDB memory and queries each question's text with a 4,000-token budget. No reader answers
//! and no judge scores: the benchmark's accuracy is NOT measured. Reported instead, per domain:
//! ingest time, query latency (median, p95, maximum), and for the questions whose reference
//! answer is a set of phrases (`norm_phrase_set_match`), the share whose phrases are all present
//! in the recalled context, next to the share whose phrases are present anywhere in the
//! haystack (the ceiling of any memory system for those questions). Presence is necessary for
//! a reader to answer, not sufficient.
//!
//!   cargo run --release -p oliviadb-memory --example lme2_probe -- DATA_DIR
//! DATA_DIR holds questions.jsonl, trajectories.jsonl and haystacks/lme_v2_small.json
//! (huggingface.co/datasets/xiaowu0162/longmemeval-v2).

use oliviadb_memory::*;
use std::collections::{HashMap, HashSet};
use std::io::BufRead;
use std::time::Instant;

fn norm(s: &str) -> String {
    let s: String = s.to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect();
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn pct(v: &mut [f64], p: f64) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[((v.len() as f64 - 1.0) * p).round() as usize]
}

fn main() {
    let dir = std::path::PathBuf::from(std::env::args().nth(1).expect("usage: lme2_probe DATA_DIR"));
    let rd = |f: &str| std::fs::read_to_string(dir.join(f)).unwrap();
    let questions: Vec<serde_json::Value> = rd("questions.jsonl").lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let hay: HashMap<String, Vec<String>> = serde_json::from_str(&rd("haystacks/lme_v2_small.json")).unwrap();
    let mut by_domain: HashMap<String, Vec<&serde_json::Value>> = HashMap::new();
    for q in &questions {
        by_domain.entry(q["domain"].as_str().unwrap().to_string()).or_default().push(q);
    }
    let mut ids_of: HashMap<String, Vec<String>> = HashMap::new();
    for (d, qs) in &by_domain {
        ids_of.insert(d.clone(), hay[qs[0]["id"].as_str().unwrap()].clone());
    }
    let need: HashSet<&String> = ids_of.values().flatten().collect();
    let mut trajs: HashMap<String, serde_json::Value> = HashMap::new();
    for l in std::io::BufReader::new(std::fs::File::open(dir.join("trajectories.jsonl")).unwrap()).lines() {
        let l = l.unwrap();
        // The id is the first member; parse only the wanted lines.
        let id = l.split("\"id\":\"").nth(1).and_then(|r| r.split('"').next()).unwrap_or("").to_string();
        if need.contains(&id) {
            trajs.insert(id, serde_json::from_str(&l).unwrap());
        }
    }
    let mut report = vec![];
    for (domain, qs) in &by_domain {
        let work = std::env::temp_dir().join(format!("oliviadb-lme2-{domain}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&work);
        let m = Memory::open(Config::new(&work, oliviadb_testkit::key("lme2-1"))).unwrap();
        let t0 = Instant::now();
        let (mut eps, mut chars) = (0usize, 0usize);
        let mut hay_norm = String::new();
        for (ti, tid) in ids_of[domain].iter().enumerate() {
            let t = &trajs[tid];
            for (si, s) in t["states"].as_array().unwrap().iter().enumerate() {
                let text = format!(
                    "trajectory {tid} step {si}\ngoal: {}\nurl: {}\naction: {}\nthought: {}\n{}",
                    t["goal"].as_str().unwrap_or(""),
                    s["url"].as_str().unwrap_or(""),
                    s["action"].as_str().unwrap_or(""),
                    s["thought"].as_str().unwrap_or(""),
                    s["accessibility_tree"].as_str().unwrap_or("")
                );
                chars += text.len();
                hay_norm.push_str(&norm(&text));
                hay_norm.push('\n');
                m.remember(&Remember {
                    tenant: domain.clone(),
                    principal: "agent".into(),
                    thread: tid.clone(),
                    step_id: format!("{tid}:{si}"),
                    text,
                    at_ms: Some(1_700_000_000_000 + (ti * 10_000 + si) as u64 * 1000),
                    entities: vec![],
                    claims: vec![],
                    durability: Durability::Session,
                    visibility: Visibility::Tenant,
                })
                .unwrap();
                eps += 1;
            }
        }
        let ingest = t0.elapsed().as_secs_f64();
        let (mut lat, mut phrase_q, mut in_ctx, mut in_hay) = (vec![], 0, 0, 0);
        let mut ctx_tokens = vec![];
        for q in qs {
            let t = Instant::now();
            let pack = m
                .recall(&Recall {
                    tenant: domain.clone(),
                    principal: "agent".into(),
                    teams: vec![],
                    thread: None,
                    query: q["question"].as_str().unwrap().into(),
                    budget: 4000,
                    min_ts: None,
                    known_at: None,
                    valid_at: None,
                    already: vec![],
                    alternatives: false,
                })
                .unwrap();
            lat.push(t.elapsed().as_secs_f64() * 1000.0);
            ctx_tokens.push(pack.items.iter().map(|i| i.tokens).sum::<usize>() as f64);
            if q["eval_function"].as_str().unwrap().starts_with("norm_phrase_set_match") {
                let ctx = norm(&pack.items.iter().map(|i| i.text.as_str()).collect::<Vec<_>>().join("\n"));
                let phrases: Vec<String> = q["answer"].as_str().unwrap().split([',', ';']).map(norm).filter(|p| !p.is_empty()).collect();
                phrase_q += 1;
                in_ctx += phrases.iter().all(|p| ctx.contains(p.as_str())) as usize;
                in_hay += phrases.iter().all(|p| hay_norm.contains(p.as_str())) as usize;
            }
        }
        report.push(serde_json::json!({
            "domain": domain, "trajectories": ids_of[domain].len(), "episodes": eps, "text_chars": chars, "ingest_seconds": ingest,
            "questions": qs.len(), "phrase_questions": phrase_q, "answer_phrases_in_recalled_context": in_ctx,
            "answer_phrases_anywhere_in_haystack": in_hay,
            "query_ms": {"median": pct(&mut lat.clone(), 0.5), "p95": pct(&mut lat.clone(), 0.95), "max": pct(&mut lat, 1.0)},
            "context_tokens_median": pct(&mut ctx_tokens, 0.5),
        }));
        let _ = std::fs::remove_dir_all(&work);
    }
    println!("{}", serde_json::to_string_pretty(&report).unwrap());
}
