// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! CPU latency of the retrieval models on LoCoMo turns (embedders: one turn; rerankers: one
//! query-turn pair). `cargo run --release -p oliviadb-models --example retrieval_latency`.

use oliviadb_memory::text::{Embedder, Reranker};
use oliviadb_models::*;
use std::time::Instant;

fn pct(mut v: Vec<f64>, p: f64) -> f64 {
    v.sort_by(|a, b| a.total_cmp(b));
    v[((v.len() as f64 - 1.0) * p) as usize]
}

fn main() {
    let eval = std::path::PathBuf::from(std::env::var("HOME").unwrap()).join(".cache/oliviadb-eval");
    let data: Vec<serde_json::Value> = serde_json::from_str(&std::fs::read_to_string(eval.join("locomo10.json")).unwrap()).unwrap();
    let mut turns: Vec<String> = vec![];
    for k in 1..20 {
        if let Some(t) = data[0]["conversation"].get(format!("session_{k}")).and_then(|x| x.as_array()) {
            turns.extend(t.iter().map(|x| format!("{}: {}", x["speaker"].as_str().unwrap_or(""), x["text"].as_str().unwrap_or(""))));
        }
    }
    turns.truncate(100);
    let q = "When did Caroline go to the LGBTQ support group?";
    let d = models_dir();
    let embs: Vec<(&str, Box<dyn Embedder>)> = vec![
        ("all-MiniLM-L6-v2", Box::new(MiniLm::load(&d).unwrap())),
        ("bge-small-en-v1.5", Box::new(BgeEmbedder::load(&d, "bge-small").unwrap())),
        ("bge-base-en-v1.5", Box::new(BgeEmbedder::load(&d, "bge-base").unwrap())),
        ("granite-embedding-small-r2", Box::new(ModernEmbedder::load(&d, "granite-small").unwrap())),
        ("granite-embedding-english-r2", Box::new(ModernEmbedder::load(&d, "granite-base").unwrap())),
        (
            "harrier-oss-v1-0.6b",
            Box::new(DecoderEmbedder::load(&d, "harrier-0.6b", "Given a question, retrieve the conversation messages that answer the question").unwrap()),
        ),
    ];
    for (n, e) in &embs {
        e.embed("warm up");
        let v: Vec<f64> = turns
            .iter()
            .map(|t| {
                let s = Instant::now();
                e.embed(t);
                s.elapsed().as_secs_f64() * 1e3
            })
            .collect();
        println!("embedder {n}: p50 {:.1} ms, p99 {:.1} ms per turn", pct(v.clone(), 0.5), pct(v, 0.99));
    }
    let rrs: Vec<(&str, Box<dyn Reranker>)> = vec![
        ("ms-marco-MiniLM-L6-v2", Box::new(CrossEncoder::load(&d, "ce-minilm-l6").unwrap())),
        ("ms-marco-MiniLM-L12-v2", Box::new(CrossEncoder::load(&d, "ce-minilm-l12").unwrap())),
        ("gte-reranker-modernbert-base", Box::new(ModernReranker::load(&d, "ce-gte-modernbert").unwrap())),
    ];
    for (n, r) in &rrs {
        r.score(q, &["warm up"]);
        let v: Vec<f64> = turns
            .iter()
            .map(|t| {
                let s = Instant::now();
                r.score(q, &[t.as_str()]);
                s.elapsed().as_secs_f64() * 1e3
            })
            .collect();
        println!("reranker {n}: p50 {:.1} ms, p99 {:.1} ms per pair", pct(v.clone(), 0.5), pct(v, 0.99));
    }
}
