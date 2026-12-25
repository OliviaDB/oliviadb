// SPDX-License-Identifier: Apache-2.0
//! The forms of a time argument of the memory tools (spec/memory-retrieval.md 2, "Times",
//! OliviaDB/oliviadb#926): `valid_at` and `known_at` are taken or refused, never dropped, and a
//! `known_at` given as ms or as a date is turned into a transaction time. A transaction time is
//! milliseconds since 1970 times 65 536 plus a counter (docs/agent-memory.md, "Transaction
//! time"). The clock is manual: 1 800 000 000 000 ms is 2027-01-15T08:00:00Z, computed with
//! `date -u -r 1800000000`.

use oliviadb_mcp::{Profile, Server};
use oliviadb_memory::{Config, Memory};
use serde_json::{Value, json};
use std::sync::Arc;

const T0: u64 = 1_800_000_000_000;

struct Env {
    srv: Server,
    clock: Arc<oliviadb_core::clock::ManualClock>,
    dir: std::path::PathBuf,
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn env(name: &str) -> Env {
    let dir = std::env::temp_dir().join(format!("oliviadb-mcp-times-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let clock = Arc::new(oliviadb_core::clock::ManualClock::new(T0));
    let mut cfg = Config::new(&dir, oliviadb_testkit::key("master-times"));
    cfg.clock = clock.clone();
    let mem = Arc::new(Memory::open(cfg).unwrap());
    let srv = Server::new(mem, "acme", "claude", vec![], vec![Profile::Read, Profile::Memory]);
    Env { srv, clock, dir }
}

fn call(e: &Env, name: &str, args: Value) -> Value {
    let meta = json!({"io.modelcontextprotocol/protocolVersion": "2026-07-28", "io.modelcontextprotocol/clientInfo": {"name": "t", "version": "1"}, "io.modelcontextprotocol/clientCapabilities": {}});
    let r = e.srv.handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args, "_meta": meta}}));
    let r = r.into_iter().last().expect("a response");
    r.get("result").cloned().unwrap_or_else(|| panic!("{name}: {r}"))
}

fn text(r: &Value) -> String {
    r["content"][0]["text"].as_str().unwrap_or_default().to_string()
}

fn ok(e: &Env, name: &str, args: Value) -> Value {
    let r = call(e, name, args.clone());
    assert_ne!(r["isError"], json!(true), "{name} {args}: {r}");
    r
}

fn refused(e: &Env, name: &str, args: Value, member: &str) {
    let r = call(e, name, args.clone());
    assert_eq!(r["isError"], json!(true), "{name} {args} must be refused: {r}");
    assert!(text(&r).contains(&format!("{member}:")), "{name} {args}: {r}");
}

/// Remember a fact; the answer is its transaction time.
fn remember(e: &Env, step: &str, sentence: &str, entity: &str, attr: &str, value: &str, valid_from: Value) -> u64 {
    let mut fact = json!({"entity": entity, "attr": attr, "value": value});
    if !valid_from.is_null() {
        fact["valid_from"] = valid_from;
    }
    let r = ok(e, "memory_remember", json!({"thread": "t", "step_id": step, "text": sentence, "entities": [entity], "facts": [fact]}));
    let wts = &r["structuredContent"]["wts"];
    wts.as_u64().or_else(|| wts.as_str().and_then(|s| s.parse().ok())).unwrap()
}

fn recall(e: &Env, query: &str, extra: Value) -> String {
    let mut a = json!({"query": query, "budget": 400});
    a.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    text(&ok(e, "memory_recall", a))
}

fn hits(e: &Env, query: &str, extra: Value) -> Vec<String> {
    let mut a = json!({"query": query, "kind": "facts"});
    a.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    ok(e, "memory_search", a)["structuredContent"]["hits"].as_array().unwrap().iter().map(|h| h["snippet"].as_str().unwrap().to_string()).collect()
}

#[test]
fn valid_at_takes_a_date_on_recall_and_search() {
    let e = env("valid");
    remember(&e, "a1", "Ann Lee lives in Rome.", "Ann Lee", "city", "Rome", json!("2023-11-14"));
    remember(&e, "a2", "Ann Lee moved to Oslo.", "Ann Lee", "city", "Oslo", json!("2025-06-15T00:00:00Z"));
    for at in [json!(1_720_000_000_000u64), json!("1720000000000"), json!("2024-07-03"), json!("2024-07-03T00:00:00Z"), json!("2024-07-03t00:00:00z")] {
        let t = recall(&e, "Where does Ann Lee live?", json!({"valid_at": at}));
        assert!(t.contains("location: Rome") && !t.contains("location: Oslo"), "valid_at {at}: {t}");
        assert_eq!(hits(&e, "Ann Lee", json!({"valid_at": at})), ["Ann Lee location: Rome"], "valid_at {at}");
    }
    for bad in [json!("last July"), json!("2024-07-03T00:00:00"), json!("2026-02-31"), json!(true), json!(-1), json!(1.5), json!([1])] {
        refused(&e, "memory_recall", json!({"query": "Ann Lee", "valid_at": bad}), "valid_at");
        refused(&e, "memory_search", json!({"query": "Ann Lee", "valid_at": bad}), "valid_at");
    }
}

/// A `valid_from` that is not a time was dropped and the fact was written as holding from now.
#[test]
fn valid_from_of_a_fact_is_a_time_or_refused() {
    let e = env("from");
    for bad in [json!("yesterday"), json!("2026-02-31"), json!(true), json!(-5)] {
        let fact = json!({"entity": "Ann Lee", "attr": "city", "value": "Rome", "valid_from": bad});
        refused(
            &e,
            "memory_remember",
            json!({"thread": "t", "step_id": "s", "text": "Ann Lee lives in Rome.", "entities": ["Ann Lee"], "facts": [fact]}),
            "valid_from",
        );
    }
}

#[test]
fn known_at_in_ms_or_as_a_date_is_a_transaction_time() {
    let e = env("known");
    let first = remember(&e, "b1", "Bo Diaz works at Zentrix.", "Bo Diaz", "employer", "Zentrix", Value::Null);
    e.clock.advance(10_000);
    remember(&e, "b2", "Bo Diaz now works at Hooli.", "Bo Diaz", "employer", "Hooli", Value::Null);
    // Between the writes: the wts of the first, a time 5 s after it, and that time as a date.
    let between = [json!(first), json!(first.to_string()), json!(T0 + 5_000), json!("2027-01-15T08:00:05Z")];
    for at in &between {
        let t = recall(&e, "Where does Bo Diaz work?", json!({"known_at": at}));
        assert!(t.contains("Zentrix") && !t.contains("Hooli"), "recall known_at {at}: {t}");
        assert_eq!(hits(&e, "Bo Diaz", json!({"known_at": at})), ["Bo Diaz employer: Zentrix"], "search known_at {at}");
        let read = ok(&e, "memory_read", json!({"thread": "t", "known_at": at}));
        assert_eq!(read["structuredContent"]["episodes"].as_array().unwrap().len(), 1, "read known_at {at}: {read}");
    }
    // After both writes, in any form, memory knows the second.
    for at in [json!(T0 + 20_000), json!("2027-01-15T08:00:20Z"), json!("2030-01-01")] {
        assert_eq!(hits(&e, "Bo Diaz", json!({"known_at": at})), ["Bo Diaz employer: Hooli"], "search known_at {at}");
        let t = recall(&e, "Where does Bo Diaz work?", json!({"known_at": at}));
        assert!(t.contains("Hooli"), "recall known_at {at}: {t}");
    }
    for bad in [json!("abc"), json!(true), json!(-1)] {
        for tool in ["memory_recall", "memory_search"] {
            refused(&e, tool, json!({"query": "Bo Diaz", "known_at": bad}), "known_at");
        }
        refused(&e, "memory_read", json!({"thread": "t", "known_at": bad}), "known_at");
    }
}

/// `min_ts` is the wts of an earlier write. Anything else was dropped by recall, and a date
/// was compared with transaction times as ms by search: both answered as if the write were in.
#[test]
fn min_ts_is_a_wts_or_refused() {
    let e = env("min");
    let w = remember(&e, "c1", "Cy lives in Riga.", "Cy", "city", "Riga", Value::Null);
    ok(&e, "memory_recall", json!({"query": "Cy", "min_ts": w.to_string()}));
    for bad in [json!("2027-01-15"), json!("abc"), json!(true), json!(-1)] {
        refused(&e, "memory_recall", json!({"query": "Cy", "min_ts": bad}), "min_ts");
        refused(&e, "memory_search", json!({"query": "Cy", "min_ts": bad}), "min_ts");
    }
}
