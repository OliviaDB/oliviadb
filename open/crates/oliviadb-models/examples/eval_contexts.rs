// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Context export for the end-to-end answer-accuracy harness (`tools/e2e_eval.py`).
//!
//! For every selected question it builds the contexts of the systems under test at the
//! fixed token budgets (OliviaDB RECALL, BM25, vector, hybrid RRF, over the same turns/rounds)
//! and writes one JSON line per question: the chosen item indices per system and budget,
//! and the items' dates and texts. Prompts are built, answered and judged by the Python
//! side; nothing here calls a language model.
//!
//!   eval_contexts <locomo|lme|lmdev> <out.jsonl> [--split dev|test|all] [--every N]
//!       [--offset K] [--limit N] [--budgets 1000,2000,4000] [--variants a,b]
//!
//! * `locomo`: LoCoMo categories 1-4 (1540 questions). Split fixed in docs/benchmarks.md:
//!   dev = conversations 0, 1, 2 (file order), test = the other seven.
//! * `lme`: LongMemEval-S without abstention questions. `--split test` leaves out the 30
//!   development ids (longmemeval_m_dev30.json), 440 questions.
//! * `lmdev`: the 30 LongMemEval-M development questions (about 500 sessions each).
//! * `--every N --offset K`: every N-th question of the selection (pilot samples).
//! * `--variants`: OliviaDB configurations, see `variant()`; default `oliviadb`.

use oliviadb_memory::text::ApproxTokens;
use oliviadb_memory::*;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Write;
use std::sync::Arc;
use std::time::Instant;

#[path = "bench_common/mod.rs"]
mod common;
use common::*;

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

fn remember(m: &Memory, tenant: &str, thread: &str, step: &str, text: &str, at: u64) -> u64 {
    m.remember(&Remember {
        tenant: tenant.into(),
        principal: "user".into(),
        thread: thread.into(),
        step_id: step.into(),
        text: text.into(),
        at_ms: Some(at),
        entities: vec![],
        claims: vec![],
        durability: Durability::Session,
        visibility: Visibility::Tenant,
    })
    .unwrap()
    .episode
}

/// Common per-question work: contexts of every system at every budget.
struct Ctx {
    budgets: Vec<usize>,
    variants: Vec<(String, Memory)>,
    /// Embedders of the baselines: `minilm` gives bm25/vector/hybrid, others vector-X/hybrid-X.
    embs: Vec<Arc<Cached>>,
}

impl Ctx {
    fn sel(&self, query: &str, texts: &[String], tenant: &str, ep_idx: &[HashMap<u64, usize>], valid_at: Option<u64>) -> Value {
        let tk = ApproxTokens;
        let mut sel: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for &b in &self.budgets {
            for (vi, (name, m)) in self.variants.iter().enumerate() {
                let p = recall(m, tenant, query, b, valid_at);
                let mut v: Vec<usize> = p.items.iter().filter_map(|i| ep_idx[vi].get(&i.node).copied()).collect();
                v.sort_unstable();
                sel.insert(format!("{name}@{b}"), v);
            }
        }
        // OliviaDB's item cost includes its "YYYY-MM-DD author: " head; the baselines are charged
        // the same head so every system spends the budget on the same rendering.
        let costed: Vec<String> = texts.iter().map(|t| format!("0000-00-00 user: {t}")).collect();
        for emb in &self.embs {
            let bl = baselines(query, texts, emb);
            let sfx = if emb.name == "minilm" { String::new() } else { format!("-{}", emb.name) };
            for (k, name) in ["bm25", "vector", "hybrid"].iter().enumerate() {
                if k == 0 && !sfx.is_empty() {
                    continue;
                }
                for &b in &self.budgets {
                    let mut v = fill(&bl[k], &costed, b, &tk);
                    v.sort_unstable();
                    sel.insert(format!("{name}{sfx}@{b}"), v);
                }
            }
        }
        json!(sel)
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let which = args.get(1).cloned().expect("locomo|lme|lmdev");
    let out_path = args.get(2).cloned().expect("out.jsonl");
    let split = arg(&args, "--split").unwrap_or_else(|| "all".into());
    let every: usize = arg(&args, "--every").and_then(|x| x.parse().ok()).unwrap_or(1);
    let offset: usize = arg(&args, "--offset").and_then(|x| x.parse().ok()).unwrap_or(0);
    let limit: usize = arg(&args, "--limit").and_then(|x| x.parse().ok()).unwrap_or(usize::MAX);
    let budgets: Vec<usize> = arg(&args, "--budgets").map_or(BUDGETS.to_vec(), |s| s.split(',').filter_map(|x| x.parse().ok()).collect());
    let variants: Vec<String> = arg(&args, "--variants").map_or(vec!["oliviadb".into()], |s| s.split(',').map(String::from).collect());
    let eval = std::path::PathBuf::from(std::env::var("HOME").unwrap()).join(".cache/oliviadb-eval");
    let cache_dir = std::env::var("OLIVIADB_EMB_CACHE").map_or(eval.clone(), std::path::PathBuf::from);
    let mut embs: Vec<Arc<Cached>> = vec![open_embedder("minilm", &cache_dir)];
    let mut rrs: Vec<Arc<CachedReranker>> = vec![];
    let base = std::env::temp_dir().join(format!("oliviadb-evalctx-{which}-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&base);
    let mut vs = vec![];
    for name in &variants {
        let v = Variant::parse(name);
        let emb = match embs.iter().find(|e| e.name == v.embedder) {
            Some(e) => e.clone(),
            None => {
                let e = open_embedder(&v.embedder, &cache_dir);
                embs.push(e.clone());
                e
            }
        };
        let rr = v.reranker.as_ref().map(|r| match rrs.iter().find(|x| &x.name == r) {
            Some(x) => x.clone(),
            None => {
                let x = open_reranker(r, &cache_dir);
                rrs.push(x.clone());
                x
            }
        });
        vs.push((name.clone(), memory_variant(&base.join(name), emb, rr, &v)));
    }
    let ctx = Ctx { budgets, variants: vs, embs };
    let mut out = std::io::BufWriter::new(std::fs::File::create(&out_path).unwrap());
    let t0 = Instant::now();
    let mut seq = 0usize; // position in the selection before --every
    let mut written = 0usize;
    let mut take = |written: usize| -> bool {
        let ok = seq % every == offset % every && written < limit;
        seq += 1;
        ok
    };
    if which == "locomo" {
        let data: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(eval.join("locomo10.json")).unwrap()).unwrap();
        for (ci, conv) in data.iter().enumerate() {
            let dev = ci < 3;
            if (split == "dev" && !dev) || (split == "test" && dev) {
                continue;
            }
            let c = &conv["conversation"];
            let tenant = format!("c{ci}");
            let mut texts = vec![];
            let mut dates = vec![];
            let mut ep_idx: Vec<HashMap<u64, usize>> = vec![HashMap::new(); ctx.variants.len()];
            let mut speakers: Vec<String> = vec![];
            for k in 1..100 {
                let Some(turns) = c.get(format!("session_{k}")).and_then(|x| x.as_array()) else { continue };
                let ds = c[format!("session_{k}_date_time")].as_str().unwrap_or("").to_string();
                let at = locomo_time(&ds);
                for (j, t) in turns.iter().enumerate() {
                    let sp = t["speaker"].as_str().unwrap_or("").to_string();
                    if !speakers.contains(&sp) {
                        speakers.push(sp.clone());
                    }
                    let mut text = format!("{}: {}", sp, t["text"].as_str().unwrap_or(""));
                    if let Some(cap) = t.get("blip_caption").and_then(|x| x.as_str()) {
                        text += &format!(" [shares a photo: {cap}]");
                    }
                    let id = t["dia_id"].as_str().unwrap_or("").to_string();
                    let ep = remember_all(&ctx, &tenant, &format!("session_{k}"), &id, &text, at + j as u64 * 1000);
                    for (vi, e) in ep.into_iter().enumerate() {
                        ep_idx[vi].insert(e, texts.len());
                    }
                    texts.push(text);
                    dates.push(ds.clone());
                }
            }
            for (qi, qa) in conv["qa"].as_array().unwrap().iter().enumerate() {
                let cat = qa["category"].as_i64().unwrap_or(0);
                if cat == 5 || !take(written) {
                    continue;
                }
                let query = qa["question"].as_str().unwrap();
                let sel = ctx.sel(query, &texts, &tenant, &ep_idx, None);
                write_line(
                    &mut out,
                    json!({"bench":"locomo","key":format!("{ci}:{qi}"),"conv":ci,"category":cat,"question":query,"answer":qa["answer"],
                           "speakers":speakers,"sel":sel,"n_items":texts.len()}),
                    &sel_items(&sel, &texts, &dates),
                );
                written += 1;
            }
            eprintln!("conversation {ci} done, {written} questions, {:.0} s", t0.elapsed().as_secs_f64());
        }
    } else {
        let file = if which == "lme" { "longmemeval_s.json" } else { "longmemeval_m_dev30.json" };
        let data: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(eval.join(file)).unwrap()).unwrap();
        let dev: HashSet<String> = serde_json::from_str::<Vec<Value>>(&std::fs::read_to_string(eval.join("longmemeval_m_dev30.json")).unwrap())
            .unwrap()
            .iter()
            .filter_map(|q| q["question_id"].as_str().map(String::from))
            .collect();
        for q in data.iter().filter(|q| !q["question_id"].as_str().unwrap().ends_with("_abs")) {
            let tenant = q["question_id"].as_str().unwrap();
            if (split == "test" && dev.contains(tenant)) || (split == "dev" && !dev.contains(tenant)) || !take(written) {
                continue;
            }
            let mut texts = vec![];
            let mut dates = vec![];
            let mut ep_idx: Vec<HashMap<u64, usize>> = vec![HashMap::new(); ctx.variants.len()];
            for ((sid, date), s) in q["haystack_session_ids"]
                .as_array()
                .unwrap()
                .iter()
                .zip(q["haystack_dates"].as_array().unwrap())
                .zip(q["haystack_sessions"].as_array().unwrap())
            {
                let sid = sid.as_str().unwrap();
                let ds = date.as_str().unwrap().to_string();
                let at = lme_time(&ds);
                for (j, pair) in s.as_array().unwrap().chunks(2).enumerate() {
                    let text: String = pair
                        .iter()
                        .map(|t| format!("{}: {}", t["role"].as_str().unwrap_or(""), t["content"].as_str().unwrap_or("")))
                        .collect::<Vec<_>>()
                        .join("\n");
                    let ep = remember_all(&ctx, tenant, sid, &format!("{sid}:{j}"), &text, at + j as u64 * 1000);
                    for (vi, e) in ep.into_iter().enumerate() {
                        ep_idx[vi].insert(e, texts.len());
                    }
                    texts.push(text);
                    dates.push(ds.clone());
                }
            }
            let query = q["question"].as_str().unwrap();
            let qtime = lme_time(q["question_date"].as_str().unwrap());
            let sel = ctx.sel(query, &texts, tenant, &ep_idx, Some(qtime));
            write_line(
                &mut out,
                json!({"bench":which,"key":tenant,"category":q["question_type"],"question":query,"answer":q["answer"],"qdate":q["question_date"],
                       "sel":sel,"n_items":texts.len()}),
                &sel_items(&sel, &texts, &dates),
            );
            written += 1;
            if written.is_multiple_of(10) {
                eprintln!("{written} questions, {:.0} s", t0.elapsed().as_secs_f64());
            }
        }
    }
    out.flush().unwrap();
    eprintln!("{written} questions written to {out_path} in {:.0} s", t0.elapsed().as_secs_f64());
    for e in &ctx.embs {
        save_embedder(e, &cache_dir);
    }
    for r in &rrs {
        save_reranker(r, &cache_dir);
    }
    let _ = std::fs::remove_dir_all(&base);
}

/// Writes one episode into every OliviaDB variant; the episode ids agree across variants.
fn remember_all(ctx: &Ctx, tenant: &str, thread: &str, step: &str, text: &str, at: u64) -> Vec<u64> {
    ctx.variants.iter().map(|(_, m)| remember(m, tenant, thread, step, text, at)).collect()
}

fn sel_items(sel: &Value, texts: &[String], dates: &[String]) -> Value {
    let mut ids: Vec<usize> = sel.as_object().unwrap().values().flat_map(|v| v.as_array().unwrap().iter().map(|x| x.as_u64().unwrap() as usize)).collect();
    ids.sort_unstable();
    ids.dedup();
    let mut m = serde_json::Map::new();
    for i in ids {
        m.insert(i.to_string(), json!({"date": dates[i], "text": texts[i]}));
    }
    Value::Object(m)
}

fn write_line(out: &mut impl Write, mut v: Value, items: &Value) {
    v["items"] = items.clone();
    writeln!(out, "{}", v).unwrap();
}
