// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Authorisation between principals of one tenant, in the memory and state domain (so the
//! same rules hold over HTTP, MCP and embedded use): Alice and Bob share tenant `acme`, both
//! with the read and memory profiles; Carol is in tenant `globex`; Dana is an admin of
//! `acme`. The cases are the security review's regression tests (2026-12-04, section 10):
//! a step id reused by another principal, a claim retracted by someone else, a tenant item
//! overwritten or deleted by someone else, memory written without a visibility.

use oliviadb_mcp::{Core, Identity, Profile, Server};
use oliviadb_memory::*;
use serde_json::{Value, json};
use std::sync::Arc;

fn core(tag: &str) -> (Arc<Core>, std::path::PathBuf) {
    let d = std::env::temp_dir().join(format!("oliviadb-mcp-auth-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-auth"))).unwrap());
    (Core::new(mem), d)
}

fn who(core: &Arc<Core>, tenant: &str, p: &str, admin: bool) -> Server {
    let mut profiles = vec![Profile::Read, Profile::Memory];
    if admin {
        profiles.push(Profile::Admin);
    }
    Server::session(core.clone(), Identity { tenant: tenant.into(), principal: p.into(), teams: vec![], profiles })
}

fn ok(s: &Server, tool: &str, a: Value) -> Value {
    s.call_tool(tool, &a).unwrap_or_else(|e| panic!("{tool} {a}: {e:?}"))
}

fn err(s: &Server, tool: &str, a: Value) -> String {
    match s.call_tool(tool, &a) {
        Err(Some(m)) => m,
        r => panic!("{tool} {a}: expected a refusal, got {r:?}"),
    }
}

/// The id of the claim a remember created (its first decision).
fn new_claim(r: &Value) -> String {
    let d = &r["decisions"][0]["New"];
    d.as_str().map(String::from).unwrap_or_else(|| d.as_u64().expect("a new claim").to_string())
}

fn recall(s: &Server, q: &str) -> String {
    ok(s, "memory_recall", json!({"query": q, "budget": 400}))["text"].as_str().unwrap().to_string()
}

#[test]
fn a_step_id_is_idempotent_per_principal() {
    let (c, d) = core("step");
    let (alice, bob, carol) = (who(&c, "acme", "alice", false), who(&c, "acme", "bob", false), who(&c, "globex", "carol", false));
    let a = ok(
        &alice,
        "memory_remember",
        json!({"step_id": "s1", "thread": "t", "text": "Ann's code is ALPHA-7419.", "entities": ["Ann"],
        "facts": [{"entity": "Ann", "attr": "code", "value": "ALPHA-7419"}]}),
    );
    // Bob, same step id, another payload: his own step, nothing of Alice's.
    let b = ok(
        &bob,
        "memory_remember",
        json!({"step_id": "s1", "thread": "t", "text": "Ben likes tea.", "entities": ["Ben"],
        "facts": [{"entity": "Ben", "attr": "drink", "value": "tea"}]}),
    );
    assert_eq!(b["replayed"], json!(false), "{b}");
    assert_ne!(b["episode"], a["episode"]);
    assert_ne!(new_claim(&b), new_claim(&a));
    assert!(recall(&bob, "Ben drink").contains("tea"));
    // Carol in another tenant: her own step too.
    let k = ok(&carol, "memory_remember", json!({"step_id": "s1", "thread": "t", "text": "Cid likes coffee."}));
    assert_eq!(k["replayed"], json!(false));
    // Alice repeating her step gets her own result back.
    let a2 = ok(
        &alice,
        "memory_remember",
        json!({"step_id": "s1", "thread": "t", "text": "Ann's code is ALPHA-7419.", "entities": ["Ann"],
        "facts": [{"entity": "Ann", "attr": "code", "value": "ALPHA-7419"}]}),
    );
    assert_eq!(a2["replayed"], json!(true));
    assert_eq!(a2["episode"], a["episode"]);
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn memory_without_a_visibility_is_private() {
    let (c, d) = core("vis");
    let (alice, bob) = (who(&c, "acme", "alice", false), who(&c, "acme", "bob", false));
    ok(
        &alice,
        "memory_remember",
        json!({"step_id": "s1", "thread": "t", "text": "Ann's code is ALPHA-7419.", "entities": ["Ann"],
        "facts": [{"entity": "Ann", "attr": "code", "value": "ALPHA-7419"}]}),
    );
    assert!(recall(&alice, "Ann code").contains("ALPHA-7419"));
    assert!(!recall(&bob, "Ann code").contains("ALPHA-7419"), "Bob read Alice's memory written without a visibility");
    // Shared on purpose: Bob sees it.
    ok(
        &alice,
        "memory_remember",
        json!({"step_id": "s2", "thread": "t", "text": "Ann's desk is 4B.", "entities": ["Ann"],
        "facts": [{"entity": "Ann", "attr": "desk", "value": "4B"}], "visibility": "tenant"}),
    );
    assert!(recall(&bob, "Ann desk").contains("4B"));
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn only_the_author_or_a_curator_retracts_a_claim() {
    let (c, d) = core("retract");
    let (alice, bob, carol, dana) =
        (who(&c, "acme", "alice", false), who(&c, "acme", "bob", false), who(&c, "globex", "carol", true), who(&c, "acme", "dana", true));
    let private = new_claim(&ok(
        &alice,
        "memory_remember",
        json!({"step_id": "p", "thread": "t", "text": "Ann's code is ALPHA-7419.", "entities": ["Ann"],
        "facts": [{"entity": "Ann", "attr": "code", "value": "ALPHA-7419"}]}),
    ));
    let shared = new_claim(&ok(
        &alice,
        "memory_remember",
        json!({"step_id": "s", "thread": "t", "text": "Ann's desk is 4B.", "entities": ["Ann"],
        "facts": [{"entity": "Ann", "attr": "desk", "value": "4B"}], "visibility": "tenant"}),
    ));
    // The claim lines ("Ann desk: 4B") show whether a claim stands; the episodes stay.
    assert!(recall(&alice, "Ann desk").contains("desk: 4B"), "{}", recall(&alice, "Ann desk"));
    // Bob knows both ids: neither retracts, and the answer is that of a missing claim.
    for id in [&private, &shared] {
        let e = err(&bob, "memory_retract", json!({"fact_id": id, "reason": "mine now"}));
        assert!(e.contains("not found"), "{e}");
    }
    // Carol, an admin of another tenant: not found either.
    assert!(err(&carol, "memory_retract", json!({"fact_id": &shared, "reason": "x"})).contains("not found"));
    // Dana, an admin of the tenant: not Alice's private claim, but the shared one.
    assert!(err(&dana, "memory_retract", json!({"fact_id": &private, "reason": "x"})).contains("not found"));
    assert!(recall(&alice, "Ann code").contains("code: ALPHA-7419"), "the private claim changed");
    assert!(recall(&alice, "Ann desk").contains("desk: 4B"), "the shared claim changed");
    ok(&dana, "memory_retract", json!({"fact_id": &shared, "reason": "moved"}));
    assert!(!recall(&alice, "Ann desk").contains("desk: 4B"));
    // Alice retracts her own.
    ok(&alice, "memory_retract", json!({"fact_id": &private, "reason": "wrong"}));
    assert!(!recall(&alice, "Ann code").contains("code: ALPHA-7419"));
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn a_tenant_item_is_changed_by_its_creator_or_shared_with_compare_and_set() {
    let (c, d) = core("state");
    let (alice, bob, carol) = (who(&c, "acme", "alice", false), who(&c, "acme", "bob", false), who(&c, "globex", "carol", false));
    let ns = json!(["agents", "config"]);
    ok(&alice, "state_put", json!({"namespace": ns, "key": "mode", "value": {"owner": "alice", "mode": "safe"}, "visibility": "tenant"}));
    // Bob reads it, but neither overwrites (with or without the version) nor deletes it.
    let it = ok(&bob, "state_get", json!({"namespace": ns, "key": "mode"}));
    assert_eq!(it["value"]["mode"], json!("safe"));
    let v = it["version"].clone();
    for a in [
        json!({"namespace": ns, "key": "mode", "value": {"owner": "bob", "mode": "poisoned"}, "visibility": "tenant"}),
        json!({"namespace": ns, "key": "mode", "value": {"owner": "bob", "mode": "poisoned"}, "visibility": "tenant", "expected_version": v}),
    ] {
        let e = err(&bob, "state_put", a);
        assert!(e.starts_with("forbidden: "), "{e}");
    }
    assert!(
        err(
            &bob,
            "state_update",
            json!({"namespace": ns, "key": "mode", "ops": [{"op": "set", "path": "/mode", "value": "poisoned"}], "visibility": "tenant"})
        )
        .starts_with("forbidden: ")
    );
    assert!(err(&bob, "state_delete", json!({"namespace": ns, "key": "mode"})).starts_with("forbidden: "));
    assert_eq!(ok(&bob, "state_delete", json!({"namespace": ["agents"], "prefix": true}))["deleted"], json!(0));
    assert_eq!(ok(&alice, "state_get", json!({"namespace": ns, "key": "mode"}))["value"]["mode"], json!("safe"));
    // Carol, another tenant, does not see it at all.
    assert!(err(&carol, "state_get", json!({"namespace": ns, "key": "mode"})).contains("not found"));
    // A shared item: Bob changes it with compare-and-set only, and does not delete it.
    ok(&alice, "state_put", json!({"namespace": ns, "key": "tally", "value": {"n": 1}, "visibility": "tenant", "shared": true}));
    let e = err(&bob, "state_put", json!({"namespace": ns, "key": "tally", "value": {"n": 9}, "visibility": "tenant"}));
    assert!(e.starts_with("forbidden: ") && e.contains("expected_version"), "{e}");
    let v = ok(&bob, "state_get", json!({"namespace": ns, "key": "tally"}))["version"].clone();
    ok(&bob, "state_put", json!({"namespace": ns, "key": "tally", "value": {"n": 2}, "visibility": "tenant", "expected_version": v}));
    let u = ok(&bob, "state_update", json!({"namespace": ns, "key": "tally", "ops": [{"op": "inc", "path": "/n", "by": 1}], "visibility": "tenant"}));
    assert_eq!(u["value"]["n"], json!(3));
    assert!(err(&bob, "state_delete", json!({"namespace": ns, "key": "tally"})).starts_with("forbidden: "));
    // Alice, its creator, deletes both.
    ok(&alice, "state_delete", json!({"namespace": ns, "key": "tally"}));
    ok(&alice, "state_delete", json!({"namespace": ns, "key": "mode"}));
    let _ = std::fs::remove_dir_all(d);
}

/// `memory_assert` follows `memory_remember`: a fact asserted without a visibility is the
/// caller's own; asserted with `"visibility": "tenant"` the tenant sees it, another tenant
/// never.
#[test]
fn an_asserted_fact_without_a_visibility_is_private() {
    let (c, d) = core("assert");
    let (alice, bob, carol) = (who(&c, "acme", "alice", false), who(&c, "acme", "bob", false), who(&c, "globex", "carol", false));
    ok(&alice, "memory_assert", json!({"entity": "Ann", "attr": "code", "value": "ALPHA-7419", "evidence": "badge"}));
    assert!(recall(&alice, "Ann code").contains("ALPHA-7419"));
    assert!(!recall(&bob, "Ann code").contains("ALPHA-7419"), "Bob read a fact Alice asserted without a visibility");
    ok(&alice, "memory_assert", json!({"entity": "Ann", "attr": "desk", "value": "4B", "evidence": "plan", "visibility": "tenant"}));
    assert!(recall(&bob, "Ann desk").contains("4B"), "shared on purpose");
    assert!(!recall(&carol, "Ann desk").contains("4B") && !recall(&carol, "Ann code").contains("ALPHA"));
    let _ = std::fs::remove_dir_all(d);
}

/// Handles (context packs, the erasure's request state) are sealed for a tenant and a
/// principal: a principal of the same name in another tenant cannot use them (security review
/// SEC-14).
#[test]
fn a_handle_is_bound_to_its_tenant() {
    let (c, d) = core("handle");
    let (bob_acme, bob_globex) = (who(&c, "acme", "bob", false), who(&c, "globex", "bob", false));
    ok(&bob_acme, "memory_remember", json!({"step_id": "s1", "thread": "t", "text": "Ann's code is ALPHA-7419.", "entities": ["Ann"]}));
    let r = ok(&bob_acme, "memory_recall", json!({"query": "Ann code", "budget": 200}));
    let (pack, rf) = (r["pack"].as_str().unwrap(), r["items"][0]["ref"].as_str().unwrap());
    ok(&bob_acme, "memory_expand", json!({"pack": pack, "ref": rf}));
    let e = err(&bob_globex, "memory_expand", json!({"pack": pack, "ref": rf}));
    assert!(e.contains("invalid or expired pack handle"), "{e}");
    let e = err(&bob_globex, "memory_feedback", json!({"pack": pack, "used_refs": [rf], "outcome": "success"}));
    assert!(e.contains("invalid or expired pack handle"), "{e}");
    let _ = std::fs::remove_dir_all(d);
}
