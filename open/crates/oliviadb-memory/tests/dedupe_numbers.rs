// SPDX-License-Identifier: Apache-2.0
//! #608: recall's near-duplicate suppression (`dedupe_cos`) must not drop episodes that differ
//! in a number, a date or an identifier: their embeddings are nearly equal and their facts are
//! not ("Order 1001 ..." and "Order 1002 ...", two birth dates). Texts that say the same thing,
//! numbers included, are still one item, and a pack says how many items it left out.

use oliviadb_memory::text::{Embedder, HashEmbedder};
use oliviadb_memory::*;
use std::sync::Arc;

/// An embedder that does not see digits, as a small model hardly does: texts that differ only in
/// a number have the same vector.
struct Blind(HashEmbedder);

impl Embedder for Blind {
    fn embed(&self, s: &str) -> Vec<f32> {
        self.0.embed(&s.chars().filter(|c| !c.is_ascii_digit()).collect::<String>())
    }
    fn model_id(&self) -> &str {
        "test-blind"
    }
    fn dims(&self) -> usize {
        self.0.dims
    }
}

fn mem(tag: &str) -> (Memory, std::path::PathBuf) {
    let d = std::env::temp_dir().join(format!("oliviadb-dedupe-numbers-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mut c = Config::new(&d, oliviadb_testkit::key("dedupe-numbers"));
    c.embedder = Arc::new(Blind(HashEmbedder { dims: 256 }));
    (Memory::open(c).unwrap(), d)
}

fn say(m: &Memory, step: usize, text: &str) {
    m.remember(&Remember {
        tenant: "t".into(),
        principal: "p".into(),
        thread: "dd".into(),
        step_id: format!("dd{step}"),
        text: text.into(),
        at_ms: Some(1_700_000_000_000 + step as u64 * 1000),
        entities: vec![],
        claims: vec![],
        durability: Durability::Durable,
        visibility: Visibility::Tenant,
    })
    .unwrap();
}

fn ask(m: &Memory, query: &str) -> ContextPack {
    m.recall(&Recall {
        tenant: "t".into(),
        principal: "p".into(),
        teams: vec![],
        thread: None,
        query: query.into(),
        budget: 1000,
        min_ts: None,
        known_at: None,
        valid_at: None,
        already: vec![],
        alternatives: false,
    })
    .unwrap()
}

#[test]
fn episodes_that_differ_in_a_number_are_all_shown() {
    let (m, d) = mem("numbers");
    for (i, n) in [1001, 1002, 1003].iter().enumerate() {
        say(&m, i, &format!("Order {n} for Ann Lee shipped to Lyon on Monday."));
    }
    say(&m, 3, "Ada Fox was born on 1980-01-01.");
    say(&m, 4, "Ada Fox was born on 1990-02-02.");
    let p = ask(&m, "Which orders of Ann Lee shipped to Lyon?");
    for n in [1001, 1002, 1003] {
        assert!(p.text.contains(&format!("Order {n}")), "Order {n} is missing:\n{}", p.text);
    }
    assert_eq!(p.deduped, 0);
    let p = ask(&m, "When was Ada Fox born?");
    assert!(p.text.contains("1980-01-01") && p.text.contains("1990-02-02"), "{}", p.text);
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn the_same_text_is_one_item_and_the_pack_counts_what_it_left_out() {
    let (m, d) = mem("same");
    say(&m, 0, "Order 1001 for Ann Lee shipped to Lyon on Monday.");
    say(&m, 1, "Order 1001 for Ann Lee shipped to Lyon on Monday.");
    say(&m, 2, "Order 1001 for Ann Lee shipped to Lyon on Monday!");
    let p = ask(&m, "Which orders of Ann Lee shipped to Lyon?");
    assert_eq!(p.text.matches("Order 1001").count(), 1, "{}", p.text);
    assert_eq!(p.deduped, 2, "{}", p.text);
    let _ = std::fs::remove_dir_all(d);
}
