// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! The operator reports of the open server (`GET /v1/admin/stats`, `GET /v1/admin/check`,
//! admin profile) over the storage it serves: the trees of agent memory (durable, session)
//! and of agent state and native aggregates (state). A provider with reports of its own
//! (the enterprise agent server: the DL/I replica's) answers instead.
//!
//! * `check`: every tree's storage check (`Db::check`, what `oliviadb check` runs on a
//!   store's tree: every table scrubbed from its file, checksums, entry order, counts and
//!   key ranges against the manifest, level order); `ok` is false when any tree has a
//!   problem. It reads every table: on a large store it takes a while and holds the tree.
//! * `stats`: per tree its last version, garbage-collection watermark, write freeze, the
//!   counters since the start (commits, flushes, compactions, bytes logged, flushed and
//!   compacted) and the block cache's hits and misses.

use crate::native::big;
use oliviadb_core::db::Db;
use oliviadb_memory::Memory;
use serde_json::{Value, json};

fn each(mem: &Memory, f: impl Fn(&str, &Db) -> Value) -> Vec<Value> {
    vec![mem.with_tree(true, |d| f("durable", d)), mem.with_tree(false, |d| f("session", d)), mem.state.with_tree(|d| f("state", d))]
}

/// The report `name` of the server's storage, `None` for an unknown name. The shapes are
/// those of the DL/I layer's reports (`oliviadb check --json`: `version`, `result`,
/// `exit_code`, `stores`, `findings` with the code `storage`, docs/operations.md), so one
/// console reads both.
pub fn storage_report(mem: &Memory, name: &str) -> Option<Value> {
    match name {
        "check" => {
            let checks: Vec<(String, oliviadb_core::db::TreeCheck)> = {
                let names = ["durable", "session", "state"];
                let mut v = vec![];
                mem.with_tree(true, |d| v.push((names[0].to_string(), d.check())));
                mem.with_tree(false, |d| v.push((names[1].to_string(), d.check())));
                mem.state.with_tree(|d| v.push((names[2].to_string(), d.check())));
                v
            };
            let mut findings = vec![];
            let mut stores = vec![];
            for (i, (t, c)) in checks.iter().enumerate() {
                for p in &c.problems {
                    findings.push(json!({"severity": "error", "code": "storage", "store": i, "database": null, "key": null, "message": format!("{t}: {p}")}));
                }
                stores.push(json!({"path": t, "tables": c.tables, "blocks": c.blocks, "entries": c.entries + c.memtable_entries,
                                   "memtable_entries": c.memtable_entries, "last_version": c.last_ts.to_string()}));
            }
            let clean = findings.is_empty();
            Some(json!({"version": checks[0].1.last_ts.to_string(), "result": if clean { "clean" } else { "error" }, "exit_code": if clean { 0 } else { 2 },
                        "stores": stores, "databases": [], "findings": findings, "suppressed": 0}))
        }
        "stats" => {
            let trees = each(mem, |t, d| {
                let s = d.stats;
                let (hits, misses) = d.cache_stats();
                let frozen =
                    d.frozen().map(|f| json!({"kind": format!("{:?}", f.kind).to_lowercase(), "detail": f.detail, "at_millis": f.at_millis, "count": f.count}));
                json!({"tree": t, "last_version": big(d.last_ts()), "gc_watermark": big(d.gc_watermark()), "frozen": frozen,
                       "commits": s.commits, "flushes": s.flushes, "compactions": s.compactions,
                       "bytes_logged": s.bytes_logged, "bytes_flushed": s.bytes_flushed, "bytes_compacted": s.bytes_compacted,
                       "block_cache": {"hits": hits, "misses": misses}})
            });
            let sum = |k: &str| trees.iter().map(|t| t["block_cache"][k].as_u64().unwrap_or(0)).sum::<u64>();
            Some(json!({"version": trees[0]["last_version"].clone(), "frozen": trees.iter().any(|t| !t["frozen"].is_null()),
                        "block_cache": {"hits": sum("hits"), "misses": sum("misses")}, "trees": trees,
                        "memory": {"index": {"budget_bytes": mem.index_budget_bytes(), "resident_bytes": mem.index_resident_bytes()}}}))
        }
        _ => None,
    }
}
