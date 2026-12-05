// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! What one caller can make the server hold (security review 2026-12-04, SEC-06; spec
//! server-limits.md 9): context packs kept for `memory_expand` are bounded per principal and
//! in all; pages of agent state and search vectors have upper bounds, refused with an error
//! that names them.

use oliviadb_mcp::{Core, Identity, MAX_PACKS_PER_PRINCIPAL, Profile, Server};
use oliviadb_memory::*;
use serde_json::{Value, json};
use std::sync::Arc;

fn core(tag: &str) -> (Arc<Core>, std::path::PathBuf) {
    let d = std::env::temp_dir().join(format!("oliviadb-mcp-bounds-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let mem = Arc::new(Memory::open(Config::new(&d, oliviadb_testkit::key("master-bounds"))).unwrap());
    (Core::new(mem), d)
}

fn who(core: &Arc<Core>, p: &str) -> Server {
    Server::session(core.clone(), Identity { tenant: "acme".into(), principal: p.into(), teams: vec![], profiles: vec![Profile::Read, Profile::Memory] })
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

/// A pack and the first ref in it.
fn pack(s: &Server) -> (String, String) {
    let r = ok(s, "memory_recall", json!({"query": "Ann code", "budget": 200}));
    (r["pack"].as_str().unwrap().to_string(), r["items"][0]["ref"].as_str().expect("a ref").to_string())
}

#[test]
fn packs_are_kept_per_principal_up_to_a_bound() {
    let (c, d) = core("packs");
    let (alice, bob) = (who(&c, "alice"), who(&c, "bob"));
    for s in [&alice, &bob] {
        ok(s, "memory_remember", json!({"step_id": "s1", "thread": "t", "text": "Ann's code is ALPHA-7419.", "entities": ["Ann"]}));
    }
    let bobs = pack(&bob);
    let first = pack(&alice);
    for _ in 0..MAX_PACKS_PER_PRINCIPAL {
        pack(&alice);
    }
    let last = pack(&alice);
    assert!(c.packs_held() <= MAX_PACKS_PER_PRINCIPAL + 1, "{} packs held", c.packs_held());
    // Alice's oldest pack was dropped for her newer ones; her newest and Bob's are kept.
    let e = err(&alice, "memory_expand", json!({"pack": first.0, "ref": first.1}));
    assert!(e.contains("no longer kept"), "{e}");
    ok(&alice, "memory_expand", json!({"pack": last.0, "ref": last.1}));
    ok(&bob, "memory_expand", json!({"pack": bobs.0, "ref": bobs.1}));
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn state_pages_and_vectors_have_upper_bounds() {
    let (c, d) = core("pages");
    let alice = who(&c, "alice");
    ok(&alice, "state_put", json!({"namespace": ["n"], "key": "k", "value": {"a": 1}}));
    let e = err(&alice, "state_list", json!({"namespace": ["n"], "limit": 1001}));
    assert!(e.contains("limit must be 1 to 1000"), "{e}");
    ok(&alice, "state_list", json!({"namespace": ["n"], "limit": 1000}));
    let e = err(&alice, "state_namespaces", json!({"offset": 10_001}));
    assert!(e.contains("offset must be at most 10000"), "{e}");
    let e = err(&alice, "state_search", json!({"namespace_prefix": ["n"], "vector": vec![0.5; 4097]}));
    assert!(e.contains("at most 4096 components"), "{e}");
    let e = err(&alice, "state_search", json!({"namespace_prefix": ["n"], "limit": 5000}));
    assert!(e.contains("limit must be 1 to 1000"), "{e}");
    let _ = std::fs::remove_dir_all(d);
}
