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

/// #606: the docs promise that the pack never exceeds the budget and that the overhead (the
/// `## Memory` heading and the notice that no guard checked the text) counts against it
/// (docs/agent-memory.md, recall `budget`). An episode that fits the budget alone but not with
/// the overhead is shown by its parts, never whole in a pack over the budget.
#[test]
fn the_pack_never_exceeds_the_budget_when_only_the_overhead_does_not_fit() {
    let d = std::env::temp_dir().join(format!("oliviadb-split-overhead-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let m = Memory::open(Config::new(&d, oliviadb_testkit::key("split-overhead"))).unwrap();
    let text: String = (0..12)
        .map(|i| {
            format!(
                "2026-12-01 10:{i:02}:00 INFO payment-service batch {i} processed 250 records for ledger EU-WEST in {} ms, queue depth {}\n",
                100 + i * 7,
                40 - i
            )
        })
        .collect();
    m.remember(&Remember {
        tenant: "t".into(),
        principal: "p".into(),
        thread: "bud".into(),
        step_id: "bud1".into(),
        text,
        at_ms: Some(1_700_000_000_000),
        entities: vec![],
        claims: vec![],
        durability: Durability::Durable,
        visibility: Visibility::Tenant,
    })
    .unwrap();
    let mut shown_whole = 0;
    for budget in (200..=420).step_by(5) {
        let mut r = q(budget);
        r.query = "payment-service batch ledger".into();
        let p = m.recall(&r).unwrap();
        assert!(p.tokens <= budget, "budget {budget}: pack of {} tokens\n{}", p.tokens, p.text);
        if p.items.len() == 1 && !p.items[0].text.contains("parts;") {
            shown_whole += 1;
        }
    }
    assert!(shown_whole > 0, "a budget with room shows the episode whole");
    let _ = std::fs::remove_dir_all(&d);
}

/// #609: at small budgets a part that is shown holds the line that answers the question (it was cut from the start of the best
/// piece, at budget 125 `...batch 38...`, with no query word), and an empty pack says the smallest budget at which a part
/// is shown (`needs_budget` was the cost of the whole episode, thousands of tokens). The expectation is the page's
/// promise (docs/guide-agent-memory.md "Large episodes": the parts that best match the query; "How token budgets work":
/// `needs_budget` reports what is needed for a pack that shows something), not what the code printed.
#[test]
fn at_small_budgets_a_part_holds_the_matching_line_and_needs_budget_is_the_least_that_shows_one() {
    let (m, d) = mem("small", true);
    let mut empty_at = vec![];
    for b in (60..=400).step_by(5) {
        let p = m.recall(&q(b)).unwrap();
        assert!(p.tokens <= b, "budget {b}: {} tokens", p.tokens);
        if p.items.is_empty() {
            let need = p.needs_budget.unwrap_or_else(|| panic!("budget {b}: an empty pack without needs_budget"));
            assert!(need > b && need < 400, "budget {b}: needs_budget {need} is not the least that shows a part");
            let again = m.recall(&q(need)).unwrap();
            assert!(!again.items.is_empty(), "budget {b}: at the needs_budget {need} the pack is still empty");
            assert!(again.items[0].text.contains("audit export retention is 45 days"), "budget {need}: {}", again.items[0].text);
            empty_at.push(b);
        } else {
            assert!(p.items[0].text.contains("retention"), "budget {b}: a part without the matching line: {}", p.items[0].text);
        }
    }
    assert!(!empty_at.is_empty(), "the page's small budgets are refused with an empty pack");
    let _ = std::fs::remove_dir_all(d);
}
