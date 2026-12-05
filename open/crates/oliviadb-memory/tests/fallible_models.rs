// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! An embedder and a reranker that can fail (a model behind a network service, the server's
//! `models` block with a `provider`): the memory calls only their `try_` forms, a failure
//! refuses the request as unavailable (retryable) with nothing written, the vectors of one
//! write are asked for in one batch, and agent state keeps an item's vector so that opening
//! the store asks the service for none.

use oliviadb_memory::state::{Put, Search};
use oliviadb_memory::text::{Embedder, HashEmbedder, Reranker};
use oliviadb_memory::*;
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

fn dir(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("oliviadb-fallible-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

/// The hashing embedder behind a switch that makes it fail, counting texts and batches.
#[derive(Default)]
struct Service {
    down: AtomicBool,
    texts: AtomicUsize,
    batches: AtomicUsize,
}

struct Remote(Arc<Service>);

impl Embedder for Remote {
    fn embed(&self, _: &str) -> Vec<f32> {
        panic!("the memory called the infallible embed of an embedder that can fail")
    }
    fn embed_query(&self, _: &str) -> Vec<f32> {
        panic!("the memory called the infallible embed_query of an embedder that can fail")
    }
    fn model_id(&self) -> &str {
        "test-remote:hash-64"
    }
    fn dims(&self) -> usize {
        64
    }
    fn try_embed(&self, s: &str) -> Result<Vec<f32>, String> {
        self.try_embed_batch(&[s]).map(|mut v| v.remove(0))
    }
    fn try_embed_query(&self, s: &str) -> Result<Vec<f32>, String> {
        self.try_embed(s)
    }
    fn try_embed_batch(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>, String> {
        if self.0.down.load(Ordering::SeqCst) {
            return Err("connection refused".into());
        }
        self.0.batches.fetch_add(1, Ordering::SeqCst);
        self.0.texts.fetch_add(texts.len(), Ordering::SeqCst);
        let h = HashEmbedder { dims: 64 };
        Ok(texts.iter().map(|t| h.embed(t)).collect())
    }
}

struct RemoteRanker(Arc<Service>);

impl Reranker for RemoteRanker {
    fn score(&self, _: &str, _: &[&str]) -> Vec<f32> {
        panic!("the memory called the infallible score of a reranker that can fail")
    }
    fn model_id(&self) -> &str {
        "test-remote:ranker"
    }
    fn try_score(&self, query: &str, passages: &[&str]) -> Result<Vec<f32>, String> {
        if self.0.down.load(Ordering::SeqCst) {
            return Err("answered 503".into());
        }
        let q = oliviadb_memory::text::terms(query);
        Ok(passages.iter().map(|p| oliviadb_memory::text::terms(p).iter().filter(|t| q.contains(t)).count() as f32).collect())
    }
}

fn open(d: &std::path::Path, emb: &Arc<Service>, rr: Option<&Arc<Service>>) -> Memory {
    let mut c = Config::new(d, oliviadb_testkit::key("master-fallible"));
    c.embedder = Arc::new(Remote(emb.clone()));
    c.reranker = rr.map(|s| Arc::new(RemoteRanker(s.clone())) as Arc<dyn Reranker>);
    Memory::open(c).unwrap()
}

fn rem(step: &str, text: &str, claims: &[(&str, &str, &str)]) -> Remember {
    Remember {
        tenant: "acme".into(),
        principal: "agent-a".into(),
        thread: "t1".into(),
        step_id: step.into(),
        text: text.into(),
        at_ms: None,
        entities: vec!["Ann".into()],
        claims: claims
            .iter()
            .map(|(e, a, v)| ClaimIn { entity: e.to_string(), attr: a.to_string(), value: v.to_string(), valid_from: None, inferred: false })
            .collect(),
        durability: Durability::Durable,
        visibility: Visibility::Tenant,
    }
}

fn q(text: &str) -> Recall {
    Recall {
        tenant: "acme".into(),
        principal: "agent-a".into(),
        teams: vec![],
        thread: None,
        query: text.into(),
        budget: 2000,
        min_ts: None,
        known_at: None,
        valid_at: None,
        already: vec![],
    }
}

#[test]
fn a_failing_embedder_refuses_remember_and_recall_as_unavailable_with_nothing_written() {
    let d = dir("memory");
    let svc = Arc::new(Service::default());
    let m = open(&d, &svc, None);
    // One write: its episode and its claim in one batch.
    m.remember(&rem("s1", "Ann moved to Lisbon and works as a nurse", &[("Ann", "city", "Lisbon")])).unwrap();
    assert_eq!(svc.batches.load(Ordering::SeqCst), 1, "one batch for the episode and its claim");
    assert_eq!(svc.texts.load(Ordering::SeqCst), 2);
    let found = m.recall(&q("where does Ann live")).unwrap();
    assert!(found.text.contains("Lisbon"), "{}", found.text);

    svc.down.store(true, Ordering::SeqCst);
    let e = m.remember(&rem("s2", "Ann adopted a cat called Miso", &[])).unwrap_err().to_string();
    assert!(e.contains("unavailable") && e.contains("test-remote:hash-64") && e.contains("connection refused"), "{e}");
    let e = m.recall(&q("Ann's cat")).unwrap_err().to_string();
    assert!(e.contains("unavailable"), "{e}");

    // Back up: the refused write left nothing (its step is not taken either: sent again, it
    // is written now).
    svc.down.store(false, Ordering::SeqCst);
    assert!(!m.recall(&q("Miso the cat")).unwrap().text.contains("Miso"));
    m.remember(&rem("s2", "Ann adopted a cat called Miso", &[])).unwrap();
    assert!(m.recall(&q("Miso the cat")).unwrap().text.contains("Miso"));
    drop(m);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_failing_reranker_refuses_recall_as_unavailable() {
    let d = dir("rerank");
    let (emb, rr) = (Arc::new(Service::default()), Arc::new(Service::default()));
    let m = open(&d, &emb, Some(&rr));
    m.remember(&rem("s1", "Ann moved to Lisbon", &[])).unwrap();
    assert!(m.recall(&q("Lisbon")).unwrap().text.contains("Lisbon"));
    rr.down.store(true, Ordering::SeqCst);
    let e = m.recall(&q("Lisbon")).unwrap_err().to_string();
    assert!(e.contains("unavailable") && e.contains("test-remote:ranker") && e.contains("answered 503"), "{e}");
    drop(m);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn agent_state_keeps_vectors_and_refuses_when_the_embedder_fails() {
    let d = dir("state");
    let ns = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let svc = Arc::new(Service::default());
    {
        let m = open(&d, &svc, None);
        m.state.put("acme", "a", &ns(&["mem"]), "m1", json!({"text": "likes hiking in the Alps"}), &Put::default()).unwrap();
        m.state.put("acme", "a", &ns(&["mem"]), "m2", json!({"text": "allergic to peanuts"}), &Put::default()).unwrap();
        // An item kept out of the index, and one with its own vector: no request for either.
        m.state.put("acme", "a", &ns(&["mem"]), "m3", json!({"text": "x"}), &Put { index: Some(vec![]), ..Put::default() }).unwrap();
        m.state.put("acme", "a", &ns(&["mem"]), "m4", json!({"text": "y"}), &Put { vector: Some(vec![1.0; 64]), ..Put::default() }).unwrap();
        assert_eq!(svc.texts.load(Ordering::SeqCst), 2);
        svc.down.store(true, Ordering::SeqCst);
        let e = m.state.put("acme", "a", &ns(&["mem"]), "m5", json!({"text": "new"}), &Put::default()).unwrap_err().to_string();
        assert!(e.contains("unavailable") && e.contains("connection refused"), "{e}");
        let search = Search { prefix: ns(&["mem"]), query: Some("peanuts".into()), limit: 5, ..Search::default() };
        let e = m.state.search("acme", "a", &search).unwrap_err().to_string();
        assert!(e.contains("unavailable"), "{e}");
        // A listing needs no embedder; the refused put wrote nothing.
        let all = m.state.search("acme", "a", &Search { prefix: ns(&["mem"]), limit: 10, ..Search::default() }).unwrap();
        assert_eq!(all.len(), 4);
    }
    // Opened again with the service down: the kept vectors are used, nothing is asked for,
    // and a semantic search ranks with them once it answers again.
    let m = open(&d, &svc, None);
    svc.down.store(false, Ordering::SeqCst);
    let before = svc.texts.load(Ordering::SeqCst);
    let r = m
        .state
        .search("acme", "a", &Search { prefix: ns(&["mem"]), query: Some("peanuts allergy".into()), semantic: true, limit: 1, ..Search::default() })
        .unwrap();
    assert_eq!(r[0].key, "m2");
    assert_eq!(svc.texts.load(Ordering::SeqCst), before + 1, "only the query was embedded");
    drop(m);
    let _ = std::fs::remove_dir_all(&d);
}

/// Items written under another embedder (the built-in one keeps no vectors) get theirs at
/// the next open, in batches; with the service down the open is refused, naming it.
#[test]
fn agent_state_written_with_another_embedder_is_embedded_at_open() {
    let d = dir("state-switch");
    let ns = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    {
        let m = Memory::open(Config::new(&d, oliviadb_testkit::key("master-fallible"))).unwrap();
        for i in 0..300 {
            m.state.put("acme", "a", &ns(&["mem"]), &format!("k{i}"), json!({"text": format!("note number {i}")}), &Put::default()).unwrap();
        }
    }
    let svc = Arc::new(Service { down: AtomicBool::new(true), ..Service::default() });
    let mut c = Config::new(&d, oliviadb_testkit::key("master-fallible"));
    c.embedder = Arc::new(Remote(svc.clone()));
    let e = Memory::open(c).err().expect("refused").to_string();
    assert!(e.contains("agent state index") && e.contains("test-remote:hash-64"), "{e}");
    svc.down.store(false, Ordering::SeqCst);
    // The recall index moves to the new embedder as the server's `memory-index reindex` does.
    let cfg = || {
        let mut c = Config::new(&d, oliviadb_testkit::key("master-fallible"));
        c.embedder = Arc::new(Remote(svc.clone()));
        c
    };
    Memory::drop_index(cfg()).unwrap();
    Memory::build_index(cfg(), |_, _| {}).unwrap();
    svc.texts.store(0, Ordering::SeqCst);
    svc.batches.store(0, Ordering::SeqCst);
    let m = open(&d, &svc, None);
    assert_eq!(svc.texts.load(Ordering::SeqCst), 300);
    assert_eq!(svc.batches.load(Ordering::SeqCst), 2, "256 texts to a batch");
    drop(m);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn vectors_round_trip_as_text() {
    // Through a state item's stored vector: written, reopened, the same ranking.
    let d = dir("roundtrip");
    let ns = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let svc = Arc::new(Service::default());
    let first = {
        let m = open(&d, &svc, None);
        for (k, t) in [("a", "red apples"), ("b", "green pears"), ("c", "blue skies over Lisbon")] {
            m.state.put("acme", "p", &ns(&["n"]), k, json!({"t": t}), &Put::default()).unwrap();
        }
        let r = m
            .state
            .search("acme", "p", &Search { prefix: ns(&["n"]), query: Some("Lisbon sky".into()), semantic: true, limit: 3, ..Search::default() })
            .unwrap();
        r.iter().map(|i| (i.key.clone(), i.score)).collect::<Vec<_>>()
    };
    let m = open(&d, &svc, None);
    let r =
        m.state.search("acme", "p", &Search { prefix: ns(&["n"]), query: Some("Lisbon sky".into()), semantic: true, limit: 3, ..Search::default() }).unwrap();
    assert_eq!(r.iter().map(|i| (i.key.clone(), i.score)).collect::<Vec<_>>(), first);
    drop(m);
    let _ = std::fs::remove_dir_all(&d);
}
