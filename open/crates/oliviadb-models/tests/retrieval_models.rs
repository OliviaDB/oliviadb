// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! The retrieval models (embedders and rerankers) against reference values computed with
//! PyTorch / Hugging Face transformers on the same files (external oracle: the models' own
//! reference implementation, float32). Query "Where did Caroline adopt her dog?", three
//! passages. Skipped, with a message, for a model whose files are not downloaded.

use oliviadb_memory::text::{Embedder, Reranker, cosine};
use oliviadb_models::*;

const Q: &str = "Where did Caroline adopt her dog?";
const DOCS: [&str; 3] = [
    "Caroline: We adopted Max from the shelter downtown last spring.",
    "Melanie: I painted a sunset yesterday, it was relaxing.",
    "Caroline: The weather in Boston has been awful this week.",
];

fn have(sub: &str) -> bool {
    let ok = models_dir().join(sub).join("model.safetensors").exists();
    if !ok {
        eprintln!("model {sub} not found (run tools/fetch-models.sh): skipped");
    }
    ok
}

fn close(a: &[f32], b: &[f32], tol: f32) {
    assert_eq!(a.len(), b.len());
    for (x, y) in a.iter().zip(b) {
        assert!((x - y).abs() < tol, "{a:?} vs {b:?}");
    }
}

fn cos_scores(e: &dyn Embedder) -> Vec<f32> {
    let q = e.embed_query(Q);
    DOCS.iter().map(|d| cosine(&q, &e.embed(d))).collect()
}

#[test]
fn bge_small_matches_transformers() {
    if have("bge-small") {
        close(&cos_scores(&BgeEmbedder::load(&models_dir(), "bge-small").unwrap()), &[0.71367, 0.43649, 0.49987], 2e-4);
        // The default embedder is this model (same reference values).
        let d = default_embedder(&models_dir()).unwrap();
        assert_eq!(d.model_id(), "BAAI/bge-small-en-v1.5");
        close(&cos_scores(&d), &[0.71367, 0.43649, 0.49987], 2e-4);
    }
}

#[test]
fn granite_small_and_base_match_transformers() {
    if have("granite-small") {
        close(&cos_scores(&ModernEmbedder::load(&models_dir(), "granite-small").unwrap()), &[0.8512, 0.7546, 0.78318], 2e-4);
    }
    if have("granite-base") {
        close(&cos_scores(&ModernEmbedder::load(&models_dir(), "granite-base").unwrap()), &[0.85538, 0.73064, 0.80394], 2e-4);
    }
}

#[test]
fn harrier_matches_transformers() {
    if have("harrier-0.6b") {
        let e = DecoderEmbedder::load(&models_dir(), "harrier-0.6b", "Given a web search query, retrieve relevant passages that answer the query").unwrap();
        close(&cos_scores(&e), &[0.617253, 0.353471, 0.469814], 5e-4);
    }
}

#[test]
fn cross_encoders_match_transformers() {
    if have("ce-minilm-l6") {
        close(&CrossEncoder::load(&models_dir(), "ce-minilm-l6").unwrap().score(Q, &DOCS), &[5.1878, -11.3129, -7.8963], 2e-3);
        close(&default_reranker(&models_dir()).unwrap().score(Q, &DOCS), &[5.1878, -11.3129, -7.8963], 2e-3);
        // Batched scoring (padded, masked) equals scoring one pair at a time.
        let ce = default_reranker(&models_dir()).unwrap();
        let one: Vec<f32> = DOCS.iter().map(|d| ce.try_score(Q, d).unwrap()).collect();
        close(&ce.try_score_batch(Q, &DOCS).unwrap(), &one, 1e-4);
    }
    if have("ce-gte-modernbert") {
        close(&ModernReranker::load(&models_dir(), "ce-gte-modernbert").unwrap().score(Q, &DOCS), &[2.5298, -2.3408, 1.1868], 2e-3);
    }
}
