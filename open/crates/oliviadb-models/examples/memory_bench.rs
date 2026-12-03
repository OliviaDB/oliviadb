// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Retrieval quality of agent memory on public long-term memory benchmarks, against
//! labelled evidence (no answer generation, no model judging answers):
//!
//! * LongMemEval-S (xiaowu0162/longmemeval-cleaned, MIT; `longmemeval_s.json`): 470
//!   questions with evidence (the 30 abstention questions have none), ~53 sessions of
//!   history each. Each user–assistant round is one episode (thread = session).
//!   Metrics: recall_any / recall_all of the answer sessions among the sessions the
//!   context contains.
//! * LoCoMo (snap-research/locomo `locomo10.json`): 10 conversations; each turn is one
//!   episode ("speaker: text", with the shared image's caption). Questions of category 5
//!   (adversarial, unanswerable) are left out. Metrics: share of evidence turns in the
//!   context, and questions with all evidence present.
//!
//! The same token budgets (1000, 2000, 4000, approximate tokenizer) for OliviaDB RECALL and for
//! three plain retrieval baselines over the same rounds/turns, filling the budget in rank
//! order with full texts: BM25, vector (same MiniLM embedder), hybrid (reciprocal rank
//! fusion of the two, k = 60). OliviaDB items count "in any form" (an episode may enter as its
//! summary sentence) and "full text" separately. Settings were fixed before the first run
//! and not changed after seeing results. `cargo run --release -p oliviadb-models --example
//! memory_bench -- lme|locomo [limit]`.

use oliviadb_memory::text::ApproxTokens;
use oliviadb_memory::*;
use std::collections::{HashMap, HashSet};
use std::time::Instant;

#[path = "bench_common/mod.rs"]
mod common;
use common::*;

#[derive(Default, Clone, Copy)]
struct Acc {
    a: f64,
    b: f64,
    n: f64,
}

impl Acc {
    fn add(&mut self, a: f64, b: f64) {
        self.a += a;
        self.b += b;
        self.n += 1.0;
    }
}

const SYSTEMS: [&str; 6] = ["OliviaDB recall (any form)", "OliviaDB recall (evidence-bearing)", "OliviaDB recall (full text)", "BM25", "vector", "hybrid RRF"];

fn print_table(title: &str, ma: &str, mb: &str, acc: &[[Acc; 6]; 3]) {
    println!("\n{title}");
    println!("| system | {} |", BUDGETS.iter().map(|b| format!("{b} tok: {ma} / {mb}")).collect::<Vec<_>>().join(" | "));
    println!("|---|{}", "---|".repeat(BUDGETS.len()));
    for (s, name) in SYSTEMS.iter().enumerate() {
        let cells: Vec<String> =
            (0..BUDGETS.len()).map(|b| format!("{:.3} / {:.3}", acc[b][s].a / acc[b][s].n.max(1.0), acc[b][s].b / acc[b][s].n.max(1.0))).collect();
        println!("| {name} | {} |", cells.join(" | "));
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let which = args.get(1).cloned().unwrap_or_else(|| "lme".into());
    let limit: usize = args.get(2).and_then(|x| x.parse().ok()).unwrap_or(usize::MAX);
    let eval = std::path::PathBuf::from(std::env::var("HOME").unwrap()).join(".cache/oliviadb-eval");
    let cache_dir = std::env::var("OLIVIADB_EMB_CACHE").map_or(eval.clone(), std::path::PathBuf::from);
    let variant = Variant::parse(&std::env::var("OLIVIADB_VARIANT").unwrap_or_else(|_| "oliviadb".into()));
    let emb = open_embedder(&variant.embedder, &cache_dir);
    let rr = variant.reranker.as_ref().map(|r| open_reranker(r, &cache_dir));
    // OLIVIADB_REWRITES: JSON {question: search query}; OliviaDB's recall (not the baselines) gets
    // "question + search query" when the question has one.
    let rewrites: HashMap<String, String> = std::env::var("OLIVIADB_REWRITES")
        .ok()
        .and_then(|f| serde_json::from_str::<HashMap<String, String>>(&std::fs::read_to_string(f).unwrap()).ok())
        .map(|m| m.into_iter().map(|(q, r)| (q.clone(), format!("{q} {r}"))).collect())
        .unwrap_or_default();
    let tk = ApproxTokens;
    let dir = std::env::temp_dir().join(format!("oliviadb-membench-{which}-{}", std::process::id()));
    let m = memory_variant(&dir, emb.clone(), rr.clone(), &variant);
    let t0 = Instant::now();
    let mut acc = [[Acc::default(); 6]; 3];
    let mut acc2 = [[Acc::default(); 6]; 3];
    let mut recall_ms = vec![];
    let mut ingest = 0usize;
    if which == "lme" || which == "lmdev" {
        let file = if which == "lme" { "longmemeval_s.json" } else { "longmemeval_m_dev30.json" };
        let data: Vec<serde_json::Value> = serde_json::from_str(&std::fs::read_to_string(eval.join(file)).unwrap()).unwrap();
        // The development questions (taken from LongMemEval-M, fixed in advance) are also
        // reported separately: S numbers without them are free of any selection.
        let dev: HashSet<String> = std::fs::read_to_string(eval.join("longmemeval_m_dev30.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<Vec<serde_json::Value>>(&t).ok())
            .map(|v| v.iter().filter_map(|q| q["question_id"].as_str().map(String::from)).collect())
            .unwrap_or_default();
        let mut done = 0;
        for q in data.iter().filter(|q| !q["question_id"].as_str().unwrap().ends_with("_abs")).take(limit) {
            let tenant = q["question_id"].as_str().unwrap();
            let answer: HashSet<String> = q["answer_session_ids"].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect();
            let mut texts = vec![];
            let mut sess = vec![];
            let mut ep_sess: HashMap<u64, String> = HashMap::new();
            let mut ep_ans: HashMap<u64, Vec<String>> = HashMap::new();
            for ((sid, date), s) in q["haystack_session_ids"]
                .as_array()
                .unwrap()
                .iter()
                .zip(q["haystack_dates"].as_array().unwrap())
                .zip(q["haystack_sessions"].as_array().unwrap())
            {
                let sid = sid.as_str().unwrap().to_string();
                let at = lme_time(date.as_str().unwrap());
                let turns = s.as_array().unwrap();
                for (j, pair) in turns.chunks(2).enumerate() {
                    let text: String = pair
                        .iter()
                        .map(|t| format!("{}: {}", t["role"].as_str().unwrap_or(""), t["content"].as_str().unwrap_or("")))
                        .collect::<Vec<_>>()
                        .join("\n");
                    let r = m
                        .remember(&Remember {
                            tenant: tenant.into(),
                            principal: "user".into(),
                            thread: sid.clone(),
                            step_id: format!("{sid}:{j}"),
                            text: text.clone(),
                            at_ms: Some(at + j as u64 * 1000),
                            entities: vec![],
                            claims: vec![],
                            durability: Durability::Session,
                            visibility: Visibility::Tenant,
                        })
                        .unwrap();
                    ep_sess.insert(r.episode, sid.clone());
                    ep_ans.insert(
                        r.episode,
                        pair.iter().filter(|t| t["has_answer"].as_bool() == Some(true)).map(|t| t["content"].as_str().unwrap_or("").to_string()).collect(),
                    );
                    texts.push(text);
                    sess.push(sid.clone());
                    ingest += 1;
                }
            }
            let query = q["question"].as_str().unwrap();
            let qtime = lme_time(q["question_date"].as_str().unwrap());
            let bl = baselines(query, &texts, &emb);
            for (bi, &b) in BUDGETS.iter().enumerate() {
                let s0 = Instant::now();
                let p = recall(&m, tenant, rewrites.get(query).map_or(query, |s| s.as_str()), b, Some(qtime));
                recall_ms.push(s0.elapsed().as_secs_f64() * 1e3);
                let any: HashSet<&String> = p.items.iter().filter_map(|i| ep_sess.get(&i.node)).collect();
                let full: HashSet<&String> = p.items.iter().filter(|i| !i.text.ends_with('…')).filter_map(|i| ep_sess.get(&i.node)).collect();
                // Evidence-bearing: the whole round, or a sentence taken from a message
                // labelled has_answer.
                let bearing: HashSet<&String> = p
                    .items
                    .iter()
                    .filter(|i| {
                        !i.text.ends_with('…') || {
                            let body = i.text.trim_end_matches('…');
                            let body = body.split_once(": ").map_or(body, |x| x.1);
                            let body = body.split_once(": ").map_or(body, |x| x.1).trim();
                            !body.is_empty() && ep_ans.get(&i.node).is_some_and(|ms| ms.iter().any(|m| m.contains(body)))
                        }
                    })
                    .filter_map(|i| ep_sess.get(&i.node))
                    .collect();
                let score = |got: &HashSet<&String>| (answer.iter().any(|a| got.contains(a)) as u8 as f64, answer.iter().all(|a| got.contains(a)) as u8 as f64);
                let held_out = !dev.contains(tenant);
                let mut put = |k: usize, x: f64, y: f64| {
                    acc[bi][k].add(x, y);
                    if held_out {
                        acc2[bi][k].add(x, y);
                    }
                };
                let (x, y) = score(&any);
                put(0, x, y);
                let (x, y) = score(&bearing);
                put(1, x, y);
                let (x, y) = score(&full);
                put(2, x, y);
                for (k, order) in bl.iter().enumerate() {
                    let got: HashSet<&String> = fill(order, &texts, b, &tk).into_iter().map(|i| &sess[i]).collect();
                    let (x, y) = score(&got);
                    put(3 + k, x, y);
                }
            }
            done += 1;
            if done % 25 == 0 {
                eprintln!("{done} questions, {:.0} s", t0.elapsed().as_secs_f64());
            }
        }
        print_table(
            &format!(
                "{file}, {done} questions with evidence, answer sessions in the context (summaries: {:?})",
                std::env::var("OLIVIADB_SUMMARY").unwrap_or_else(|_| "default".into())
            ),
            "recall_any",
            "recall_all",
            &acc,
        );
        if which == "lme" {
            print_table(&format!("{file} without the 30 development question ids, {} questions", acc2[0][0].n), "recall_any", "recall_all", &acc2);
        }
    } else {
        let data: Vec<serde_json::Value> = serde_json::from_str(&std::fs::read_to_string(eval.join("locomo10.json")).unwrap()).unwrap();
        let mut nq = 0;
        // Per category (1 multi-hop, 2 temporal, 3 open-domain, 4 single-hop).
        let mut by_cat: std::collections::BTreeMap<i64, [[Acc; 6]; 3]> = Default::default();
        // OLIVIADB_CATEGORY=n: only questions of that category.
        let only_cat: Option<i64> = std::env::var("OLIVIADB_CATEGORY").ok().and_then(|x| x.parse().ok());
        for conv in data.iter().take(limit) {
            let tenant = conv["sample_id"].as_str().unwrap_or("c");
            let c = &conv["conversation"];
            let mut texts = vec![];
            let mut ids = vec![];
            let mut ep_id: HashMap<u64, String> = HashMap::new();
            for k in 1..100 {
                let Some(turns) = c.get(format!("session_{k}")).and_then(|x| x.as_array()) else { continue };
                let at = locomo_time(c[format!("session_{k}_date_time")].as_str().unwrap_or(""));
                for (j, t) in turns.iter().enumerate() {
                    let mut text = format!("{}: {}", t["speaker"].as_str().unwrap_or(""), t["text"].as_str().unwrap_or(""));
                    if let Some(cap) = t.get("blip_caption").and_then(|x| x.as_str()) {
                        text += &format!(" [shares a photo: {cap}]");
                    }
                    let id = t["dia_id"].as_str().unwrap_or("").to_string();
                    let r = m
                        .remember(&Remember {
                            tenant: tenant.into(),
                            principal: "user".into(),
                            thread: format!("session_{k}"),
                            step_id: id.clone(),
                            text: text.clone(),
                            at_ms: Some(at + j as u64 * 1000),
                            entities: vec![],
                            claims: vec![],
                            durability: Durability::Session,
                            visibility: Visibility::Tenant,
                        })
                        .unwrap();
                    ep_id.insert(r.episode, id.clone());
                    texts.push(text);
                    ids.push(id);
                    ingest += 1;
                }
            }
            for qa in conv["qa"].as_array().unwrap() {
                let cat = qa["category"].as_i64().unwrap_or(0);
                if cat == 5 || only_cat.is_some_and(|c| c != cat) {
                    continue;
                }
                let ev: HashSet<String> =
                    qa["evidence"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.trim().to_string())).collect()).unwrap_or_default();
                if ev.is_empty() {
                    continue;
                }
                let query = qa["question"].as_str().unwrap();
                let bl = baselines(query, &texts, &emb);
                for (bi, &b) in BUDGETS.iter().enumerate() {
                    let s0 = Instant::now();
                    let p = recall(&m, tenant, rewrites.get(query).map_or(query, |s| s.as_str()), b, None);
                    recall_ms.push(s0.elapsed().as_secs_f64() * 1e3);
                    let score = |got: &HashSet<&String>| {
                        let hit = ev.iter().filter(|e| got.contains(e)).count() as f64;
                        (hit / ev.len() as f64, (hit as usize == ev.len()) as u8 as f64)
                    };
                    let any: HashSet<&String> = p.items.iter().filter_map(|i| ep_id.get(&i.node)).collect();
                    let full: HashSet<&String> = p.items.iter().filter(|i| !i.text.ends_with('…')).filter_map(|i| ep_id.get(&i.node)).collect();
                    let ca = &mut by_cat.entry(cat).or_default()[bi];
                    let (x, y) = score(&any);
                    acc[bi][0].add(x, y);
                    ca[0].add(x, y);
                    // LoCoMo has no sentence-level labels: evidence-bearing = full text.
                    let (x, y) = score(&full);
                    acc[bi][1].add(x, y);
                    acc[bi][2].add(x, y);
                    ca[1].add(x, y);
                    ca[2].add(x, y);
                    for (k, order) in bl.iter().enumerate() {
                        let got: HashSet<&String> = fill(order, &texts, b, &tk).into_iter().map(|i| &ids[i]).collect();
                        let (x, y) = score(&got);
                        acc[bi][3 + k].add(x, y);
                        ca[3 + k].add(x, y);
                    }
                }
                nq += 1;
            }
            eprintln!("{} done, {nq} questions, {:.0} s", tenant, t0.elapsed().as_secs_f64());
        }
        print_table(&format!("LoCoMo, {nq} questions (categories 1-4) with evidence"), "evidence recall", "all evidence", &acc);
        for (c, a) in &by_cat {
            print_table(&format!("LoCoMo category {c}, {} questions", a[0][0].n), "evidence recall", "all evidence", a);
        }
    }
    recall_ms.sort_by(|a, b| a.total_cmp(b));
    println!(
        "\n{ingest} episodes ingested; total {:.0} s; OliviaDB RECALL latency p50 {:.1} ms p99 {:.1} ms (per call, all budgets)",
        t0.elapsed().as_secs_f64(),
        recall_ms[recall_ms.len() / 2],
        recall_ms[recall_ms.len() * 99 / 100]
    );
    save_embedder(&emb, &cache_dir);
    if let Some(r) = &rr {
        save_reranker(r, &cache_dir);
    }
    let _ = std::fs::remove_dir_all(&dir);
}
