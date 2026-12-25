// SPDX-License-Identifier: Apache-2.0
//! Feedback on a context pack (docs/agent-memory-internals.md, "FEEDBACK"): only refs that are
//! in the pack are credited, and the feedback of one pack counts once, however often it is
//! sent. Without these two rules any caller could push chosen items up the ranking of the
//! whole tenant (item utilities and channel weights are per tenant).

use oliviadb_mcp::{Core, Identity, Profile, Server};
use oliviadb_memory::*;
use serde_json::{Value, json};
use std::sync::Arc;

fn who(core: &Arc<Core>, p: &str) -> Server {
    Server::session(core.clone(), Identity { tenant: "acme".into(), principal: p.into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] })
}

fn ok(s: &Server, tool: &str, a: Value) -> Value {
    s.call_tool(tool, &a).unwrap_or_else(|e| panic!("{tool} {a}: {e:?}"))
}

fn setup(tag: &str) -> (Arc<Core>, std::path::PathBuf) {
    let d = std::env::temp_dir().join(format!("oliviadb-mcp-feedback-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-fb"))).unwrap());
    let core = Core::new(mem);
    let a = who(&core, "alice");
    for (e, p) in [("widget", "6060"), ("other", "9090")] {
        ok(&a, "memory_assert", json!({"entity": e, "attr": "port", "value": p, "evidence": "set", "visibility": "tenant"}));
    }
    (core, d)
}

fn recall(s: &Server) -> Value {
    ok(s, "memory_recall", json!({"query": "widget port", "budget": 200}))
}

/// The items of a pack in order, without their pack-local refs.
fn texts(r: &Value) -> Vec<String> {
    r["text"].as_str().unwrap().lines().filter(|l| l.starts_with('[')).map(|l| l.split_once("] ").unwrap().1.to_string()).collect()
}

fn ref_of(r: &Value, word: &str) -> String {
    // The pack's text has one `[mNN] ...` line per item.
    let line = r["text"].as_str().unwrap().lines().find(|l| l.contains(word)).unwrap_or_else(|| panic!("no item with {word}: {r}"));
    line.trim_start_matches('[').split(']').next().unwrap().to_string()
}

#[test]
fn a_ref_that_is_not_in_the_pack_is_not_credited() {
    let (core, d) = setup("bogus");
    let alice = who(&core, "alice");
    let p = recall(&alice);
    let r = ok(&alice, "memory_feedback", json!({"pack": p["pack"], "used_refs": ["m999999"], "outcome": "success"}));
    assert_eq!(r["credited"], 0, "{r}");
    // The answer says which refs were not items of the pack (#165).
    assert_eq!(r["ignored_refs"], json!(["m999999"]), "{r}");
    assert!(r["text"].as_str().unwrap().contains("m999999"), "{r}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn the_feedback_of_one_pack_counts_once() {
    let (core, d) = setup("repeat");
    let (alice, bob) = (who(&core, "alice"), who(&core, "bob"));
    let p = recall(&alice);
    let other = ref_of(&p, "other");
    let fb = || ok(&alice, "memory_feedback", json!({"pack": p["pack"], "used_refs": [other], "outcome": "success"}));
    let first = fb();
    assert_eq!(first["credited"], 1);
    assert_eq!(first["already_applied"], false, "{first}");
    let after_one = texts(&recall(&bob));
    for _ in 0..5 {
        let again = fb();
        assert_eq!(again["credited"], 1, "a repeat answers as the first call did");
        assert_eq!(again["already_applied"], true, "a repeat says that nothing changed: {again}");
    }
    assert_eq!(texts(&recall(&bob)), after_one, "repeated feedback must not move the ranking further");
    let _ = std::fs::remove_dir_all(&d);
}

/// #1093: a call whose refs are all from elsewhere is not the pack's one feedback, whatever its
/// outcome; the corrected call counts. Some refs of the pack among foreign ones count.
#[test]
fn a_call_with_only_foreign_refs_does_not_use_up_the_feedback() {
    let (core, d) = setup("foreign");
    let alice = who(&core, "alice");
    let p = recall(&alice);
    let w0 = core.memory().weights("acme", "alice").version;
    for outcome in ["success", "failure"] {
        let r = ok(&alice, "memory_feedback", json!({"pack": p["pack"], "used_refs": ["m999999"], "outcome": outcome}));
        assert_eq!((&r["credited"], &r["already_applied"]), (&json!(0), &json!(false)), "{r}");
        assert_eq!(r["ignored_refs"], json!(["m999999"]), "{r}");
    }
    assert_eq!(core.memory().weights("acme", "alice").version, w0, "nothing was applied");
    let fixed = ok(&alice, "memory_feedback", json!({"pack": p["pack"], "used_refs": [ref_of(&p, "other"), "m999999"], "outcome": "success"}));
    assert_eq!((&fixed["credited"], &fixed["already_applied"]), (&json!(1), &json!(false)), "{fixed}");
    assert_eq!(fixed["ignored_refs"], json!(["m999999"]), "{fixed}");
    let again = ok(&alice, "memory_feedback", json!({"pack": p["pack"], "used_refs": ["m999999"], "outcome": "success"}));
    assert_eq!(again["already_applied"], true, "{again}");

    // No refs, only an outcome: a report like any other, and it counts.
    let p = recall(&alice);
    let first = ok(&alice, "memory_feedback", json!({"pack": p["pack"], "used_refs": [], "outcome": "failure"}));
    assert_eq!(first["already_applied"], false, "{first}");
    let second = ok(&alice, "memory_feedback", json!({"pack": p["pack"], "used_refs": [], "outcome": "failure"}));
    assert_eq!(second["already_applied"], true, "{second}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn another_principal_cannot_give_feedback_on_a_pack() {
    let (core, d) = setup("owner");
    let (alice, bob) = (who(&core, "alice"), who(&core, "bob"));
    let p = recall(&alice);
    let r = bob.call_tool("memory_feedback", &json!({"pack": p["pack"], "used_refs": [ref_of(&p, "other")], "outcome": "success"}));
    assert!(r.is_err(), "{r:?}");
    let _ = std::fs::remove_dir_all(&d);
}

/// #98: the items' `tokens` are what their lines add to the prompt, so they add up to the pack's
/// `tokens` (to the rounding of each line), whatever the budget.
#[test]
fn item_tokens_add_up_to_the_pack_tokens() {
    let (core, d) = setup("tokens");
    let alice = who(&core, "alice");
    for budget in [40, 80, 200] {
        let r = ok(&alice, "memory_recall", json!({"query": "widget port other", "budget": budget}));
        let items = r["items"].as_array().unwrap();
        let sum: u64 = items.iter().map(|i| i["tokens"].as_u64().unwrap()).sum();
        // Less what no item carries: the heading and, with no guard, the notice.
        let pack = r["tokens"].as_u64().unwrap();
        assert!(pack <= budget, "{r}");
        let pack = pack - r["overhead_tokens"].as_u64().unwrap();
        assert!(sum >= pack.saturating_sub(items.len() as u64 * 2) && sum <= pack + items.len() as u64, "budget {budget}: items {sum}, pack {pack}: {r}");
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// What one principal's feedback teaches is its own: another principal of the tenant, reading
/// the same tenant-visible items, sees the ranking it saw before (utilities and channel weights
/// are kept per principal, docs/agent-memory-internals.md, "FEEDBACK"). The principal that
/// sent the feedback still gets what it taught.
#[test]
fn one_principals_feedback_does_not_move_another_principals_ranking() {
    let (core, d) = setup("scope");
    let (alice, bob) = (who(&core, "alice"), who(&core, "bob"));
    let before = recall(&bob);
    let w0 = core.memory().weights("acme", "bob").version;
    // Alice names, again and again, the item bob ranks last; each recall is a new pack.
    for _ in 0..6 {
        let p = recall(&alice);
        let last = texts(&p).last().cloned().unwrap();
        let word = if last.contains("other") { "other" } else { "widget" };
        ok(&alice, "memory_feedback", json!({"pack": p["pack"], "used_refs": [ref_of(&p, word)], "outcome": "success"}));
    }
    let after = recall(&bob);
    assert_eq!(texts(&after), texts(&before), "bob's ranking is unchanged");
    assert_eq!(
        after["items"].as_array().unwrap().iter().map(|i| i["score"].clone()).collect::<Vec<_>>(),
        before["items"].as_array().unwrap().iter().map(|i| i["score"].clone()).collect::<Vec<_>>(),
        "and so are its scores"
    );
    assert_eq!(core.memory().weights("acme", "bob").version, w0, "bob's channel weights did not move");
    assert!(core.memory().weights("acme", "alice").version > 1, "alice's own did");
    let _ = std::fs::remove_dir_all(&d);
}

/// A new pack is free, a credit is not: the same principal naming the same item in another pack
/// within the window (`FEEDBACK_WINDOW_MS`) is not credited again, and the answer says so
/// (`credited` 0), so the loop recall + feedback cannot raise an item without bound.
#[test]
fn an_item_is_credited_once_per_principal_in_the_window() {
    let (core, d) = setup("window");
    let alice = who(&core, "alice");
    let p1 = recall(&alice);
    let r1 = ok(&alice, "memory_feedback", json!({"pack": p1["pack"], "used_refs": [ref_of(&p1, "other")], "outcome": "success"}));
    assert_eq!(r1["credited"], 1, "{r1}");
    let w1 = core.memory().weights("acme", "alice").version;
    for _ in 0..5 {
        let p = recall(&alice);
        let r = ok(&alice, "memory_feedback", json!({"pack": p["pack"], "used_refs": [ref_of(&p, "other")], "outcome": "success"}));
        assert_eq!(r["credited"], 0, "{r}");
        assert_eq!(r["already_applied"], false, "{r}");
    }
    assert_eq!(core.memory().weights("acme", "alice").version, w1, "no credit, no weight change");
    let _ = std::fs::remove_dir_all(&d);
}
