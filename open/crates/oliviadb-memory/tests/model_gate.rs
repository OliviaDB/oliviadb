// SPDX-License-Identifier: Apache-2.0
//! No model is asked under a lock (`gate.rs`): every read that masks, and the removal of a
//! name, with every model configured. A test build panics at a call under a lock.

use oliviadb_memory::policy::Policy;
use oliviadb_memory::text::{Embedder, HashEmbedder, MentionFinder, Reranker, TextGuard, TextMasker};
use oliviadb_memory::*;
use std::collections::HashMap;
use std::sync::Arc;

/// Every model: a vector stored as a service's would be, and a masker that masks `secret7`.
struct Model(HashEmbedder);

impl Embedder for Model {
    fn embed(&self, s: &str) -> Vec<f32> {
        self.0.embed(s)
    }
    fn model_id(&self) -> &str {
        "gate-test"
    }
    fn dims(&self) -> usize {
        self.0.dims()
    }
}

impl Reranker for Model {
    fn score(&self, _: &str, passages: &[&str]) -> Vec<f32> {
        vec![0.5; passages.len()]
    }
    fn model_id(&self) -> &str {
        "gate-test"
    }
}

impl TextGuard for Model {
    fn risk(&self, _: &str) -> f32 {
        0.0
    }
    fn model_id(&self) -> &str {
        "gate-test"
    }
}

impl TextMasker for Model {
    fn spans(&self, text: &str) -> Vec<(usize, usize, String)> {
        text.match_indices("secret7").map(|(i, m)| (i, i + m.len(), "PIN".into())).collect()
    }
}

impl MentionFinder for Model {
    fn persons(&self, _: &str) -> Vec<String> {
        vec![]
    }
}

#[test]
fn masked_reads_and_a_removed_name_ask_nothing_under_locks() {
    let d = std::env::temp_dir().join(format!("oliviadb-gate-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let model = || Arc::new(Model(HashEmbedder { dims: 256 }));
    let mut c = Config::new(&d, oliviadb_testkit::key("master-gate"));
    c.embedder = model();
    c.reranker = Some(model());
    c.guard = Some(model());
    c.masker = Some(model());
    c.mentions = Some(model());
    let m = Memory::open(c).unwrap();
    let claim =
        |entity: &str, attr: &str, value: &str| ClaimIn { entity: entity.into(), attr: attr.into(), value: value.into(), valid_from: None, inferred: false };
    let write = |step: &str, entity: &str, value: &str| {
        m.remember(&Remember {
            tenant: "acme".into(),
            principal: "agent".into(),
            thread: "t".into(),
            step_id: step.into(),
            text: format!("{entity} has the code {value}."),
            at_ms: None,
            entities: vec![entity.into()],
            claims: vec![claim(entity, "code", value)],
            durability: Durability::Durable,
            visibility: Visibility::Private,
        })
        .unwrap()
    };
    let episode = write("s1", "Plum Berg", "secret7").episode;
    let v = Viewer { tenant: "acme".into(), principal: "agent".into(), teams: vec![] };
    let pii = Policy { mask_personal_data: true, ..Policy::allow_all() };
    let user = HashMap::new();
    let masked = |what: &str, out: String| {
        assert!(!out.contains("secret7") && !out.contains("[MASKED]"), "{what}: {out}");
        assert!(out.contains("[PIN]"), "{what}: {out}");
    };
    let q = Recall {
        tenant: "acme".into(),
        principal: "agent".into(),
        teams: vec![],
        thread: Some("t".into()),
        query: "Plum Berg code".into(),
        budget: 500,
        min_ts: None,
        known_at: None,
        valid_at: None,
        already: vec![],
        alternatives: false,
    };
    masked("recall", m.recall_as(&q, &pii, &user).unwrap().text);
    let facts = m.entity_facts_as(&v, "Plum Berg", None, true, &pii, &user).unwrap();
    masked("facts", serde_json::to_string(&facts).unwrap());
    masked("episodes", serde_json::to_string(&m.episodes_as(&v, "agent", None, &pii, &user).unwrap()).unwrap());
    masked("expand", m.expand_as(&v, episode, &pii, &user).unwrap());

    // A name joined to the entity, a claim under it, and the name removed: the claim moves and
    // its line is embedded anew.
    write("s2", "Berg, Plum", "other8");
    assert_eq!(m.remove_alias("acme", "Plum Berg", "Berg, Plum").unwrap(), 1);
    let _ = std::fs::remove_dir_all(&d);
}
