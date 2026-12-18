// SPDX-License-Identifier: Apache-2.0
//! An episode larger than the recall budget is shown by its best-matching parts instead of being
//! left out (OliviaDB/oliviadb#425, docs/guide-agent-memory.md "Large episodes"). The state below
//! is a 60 KB accessibility-tree-like page with one sentence that answers the question: the
//! budget of 400 tokens cannot hold the page, so before this a pack for it was empty.

use oliviadb_memory::*;

fn page() -> String {
    let mut s = String::new();
    for i in 0..1200 {
        s.push_str(&format!("[{i}] link 'item number {i}' url=/catalog/{i}\n"));
    }
    s.insert_str(s.len() / 2, "The settings panel says the audit export retention is 45 days.\n");
    s
}

fn q(budget: usize) -> Recall {
    Recall {
        tenant: "t".into(),
        principal: "p".into(),
        teams: vec![],
        thread: None,
        query: "what is the audit export retention".into(),
        budget,
        min_ts: None,
        known_at: None,
        valid_at: None,
        already: vec![],
        alternatives: false,
    }
}

fn mem(tag: &str, split: bool) -> (Memory, std::path::PathBuf) {
    let d = std::env::temp_dir().join(format!("oliviadb-split-large-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mut c = Config::new(&d, oliviadb_testkit::key("split-large"));
    c.split_large = split;
    let m = Memory::open(c).unwrap();
    m.remember(&Remember {
        tenant: "t".into(),
        principal: "p".into(),
        thread: "main".into(),
        step_id: "s1".into(),
        text: page(),
        at_ms: Some(1_700_000_000_000),
        entities: vec![],
        claims: vec![],
        durability: Durability::Durable,
        visibility: Visibility::Tenant,
    })
    .unwrap();
    (m, d)
}

#[test]
fn an_oversize_state_is_returned_by_its_relevant_part() {
    let (m, d) = mem("on", true);
    let p = m.recall(&q(400)).unwrap();
    assert_eq!(p.items.len(), 1, "{}", p.text);
    assert!(p.items[0].text.contains("audit export retention is 45 days"), "{}", p.items[0].text);
    assert!(p.items[0].text.contains(" parts; memory_expand reads all]"), "{}", p.items[0].text);
    assert!(p.tokens <= 400 && p.needs_budget.is_none(), "{} tokens, item {}, needs {:?}\n{}", p.tokens, p.items[0].tokens, p.needs_budget, p.text);
    // The whole state is still there to read.
    let e = m.expand(&Viewer { tenant: "t".into(), principal: "p".into(), teams: vec![] }, p.items[0].node).expect("the episode");
    assert!(e.contains("item number 1199"));
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn the_switch_gives_the_empty_pack_of_0_5() {
    let (m, d) = mem("off", false);
    let p = m.recall(&q(400)).unwrap();
    assert!(p.items.is_empty() && p.needs_budget.is_some(), "{}", p.text);
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn a_state_that_fits_is_shown_whole_as_before() {
    let (m, d) = mem("fits", true);
    let p = m.recall(&q(40_000)).unwrap();
    assert!(p.items[0].text.contains("item number 1199") && !p.items[0].text.contains(" parts;"), "{}", &p.items[0].text[..200]);
    let _ = std::fs::remove_dir_all(d);
}

/// One very long line of multi-byte text (no line end, no space) is cut on a character boundary.
#[test]
fn a_long_line_of_multibyte_text_is_cut_on_a_character_boundary() {
    let d = std::env::temp_dir().join(format!("oliviadb-split-large-mb-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let m = Memory::open(Config::new(&d, oliviadb_testkit::key("split-large"))).unwrap();
    let text = "“audit” export retention – ".repeat(2000).replace(' ', "");
    m.remember(&Remember {
        tenant: "t".into(),
        principal: "p".into(),
        thread: "main".into(),
        step_id: "s1".into(),
        text,
        at_ms: Some(1_700_000_000_000),
        entities: vec![],
        claims: vec![],
        durability: Durability::Durable,
        visibility: Visibility::Tenant,
    })
    .unwrap();
    let p = m.recall(&q(400)).unwrap();
    assert_eq!(p.items.len(), 1, "{}", p.text);
    assert!(p.items[0].text.contains(" parts; memory_expand reads all]") && p.items[0].text.contains('“'));
    let _ = std::fs::remove_dir_all(d);
}
