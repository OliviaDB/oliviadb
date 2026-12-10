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
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn the_feedback_of_one_pack_counts_once() {
    let (core, d) = setup("repeat");
    let (alice, bob) = (who(&core, "alice"), who(&core, "bob"));
    let p = recall(&alice);
    let other = ref_of(&p, "other");
    let fb = || ok(&alice, "memory_feedback", json!({"pack": p["pack"], "used_refs": [other], "outcome": "success"}));
    assert_eq!(fb()["credited"], 1);
    let after_one = texts(&recall(&bob));
    for _ in 0..5 {
        assert_eq!(fb()["credited"], 1, "a repeat answers as the first call did");
    }
    assert_eq!(texts(&recall(&bob)), after_one, "repeated feedback must not move the ranking further");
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
