// SPDX-License-Identifier: Apache-2.0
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

/// Add the DL/I databases' check (`System::check`: the databases, their record locality and the
/// cross checks) to the storage report `v`, as `oliviadb check --store` prints it: the stores
/// are listed after the server's trees, `databases` are the DL/I databases, the findings are
/// merged and `result` / `exit_code` are the worse of the two (OliviaDB/oliviadb#436).
pub fn merge_dli_check(v: &mut Value, dli: &Value) {
    let rank = |r: &str| match r {
        "error" => 3,
        "warning" => 2,
        "info" => 1,
        _ => 0,
    };
    let Value::Object(o) = v else { return };
    let offset = o.get("stores").and_then(Value::as_array).map_or(0, Vec::len);
    if let Some(s) = dli["stores"].as_array()
        && let Some(a) = o.entry("stores").or_insert(json!([])).as_array_mut()
    {
        a.extend(s.iter().cloned());
    }
    o.insert("databases".into(), dli["databases"].clone());
    if let Some(f) = dli["findings"].as_array() {
        let fs = o.entry("findings").or_insert(json!([]));
        for x in f {
            let mut x = x.clone();
            if let Some(i) = x["store"].as_u64() {
                x["store"] = json!(i as usize + offset);
            }
            if let Some(a) = fs.as_array_mut() {
                a.push(x);
            }
        }
    }
    let (a, b) = (o["result"].as_str().unwrap_or("clean").to_string(), dli["result"].as_str().unwrap_or("clean").to_string());
    let worse = if rank(&b) > rank(&a) { b } else { a };
    o.insert("result".into(), json!(worse));
    let code = o["exit_code"].as_i64().unwrap_or(0).max(dli["exit_code"].as_i64().unwrap_or(0));
    o.insert("exit_code".into(), json!(code));
    let sup = o["suppressed"].as_u64().unwrap_or(0) + dli["suppressed"].as_u64().unwrap_or(0);
    o.insert("suppressed".into(), json!(sup));
}

/// Add the deployed schema's warnings ([`crate::AccessProfiles::warnings`]) to the check report `v`:
/// severity `warning`, code `schema`; `result` and `exit_code` become at least a warning's.
pub fn add_schema_warnings(v: &mut Value, warnings: &[String]) {
    let Value::Object(o) = v else { return };
    if warnings.is_empty() {
        return;
    }
    if let Some(a) = o.entry("findings").or_insert(json!([])).as_array_mut() {
        a.extend(warnings.iter().map(|m| json!({"severity": "warning", "code": "schema", "store": null, "database": null, "key": null, "message": m})));
    }
    if o.get("result").and_then(Value::as_str) != Some("error") {
        o.insert("result".into(), json!("warning"));
    }
    let code = o.get("exit_code").and_then(Value::as_i64).unwrap_or(0).max(1);
    o.insert("exit_code".into(), json!(code));
}

/// Add a finding that only informs to a check report (its result and exit code stay).
pub(crate) fn info(report: &mut serde_json::Map<String, Value>, code: &str, message: &str) {
    if let Some(findings) = report.entry("findings").or_insert(json!([])).as_array_mut() {
        findings.push(json!({"severity": "info", "code": code, "store": null, "database": null, "key": null, "message": message}));
    }
}

/// Add a warning finding to a check report (exit code at least 1).
pub(crate) fn warn(report: &mut serde_json::Map<String, Value>, code: &str, message: &str) {
    if let Some(findings) = report.entry("findings").or_insert(json!([])).as_array_mut() {
        findings.push(json!({"severity": "warning", "code": code, "store": null, "database": null, "key": null, "message": message}));
    }
    if report.get("result").and_then(Value::as_str) != Some("error") {
        report.insert("result".into(), json!("warning"));
    }
    let exit = report.get("exit_code").and_then(Value::as_i64).unwrap_or(0).max(1);
    report.insert("exit_code".into(), json!(exit));
}

/// Add what `dli.mapping` leaves out of segments to the check report `v`: severity `info`
/// (the result stays as it is), code `mapping`.
pub fn add_mapping_findings(v: &mut Value, findings: &[(&str, String)]) {
    if let Some(a) = v.get_mut("findings").and_then(Value::as_array_mut) {
        a.extend(findings.iter().map(|(db, m)| json!({"severity": "info", "code": "mapping", "store": null, "database": db, "key": null, "message": m})));
    }
}

/// The report `name` of the server's storage, `None` for an unknown name. The shapes are
/// those of the DL/I layer's reports (`oliviadb check --json`: `version`, `result`,
/// `exit_code`, `stores`, `findings` with the code `storage`, docs/operations.md), so one
/// console reads both.
pub fn storage_report(mem: &Memory, native: Option<&crate::native::Native>, name: &str) -> Option<Value> {
    fn key_problems(mem: &Memory, native: Option<&crate::native::Native>) -> Result<std::collections::BTreeSet<String>, String> {
        let text = |e: &dyn std::fmt::Display| e.to_string();
        let mut out: std::collections::BTreeSet<String> = mem.key_problems().map_err(|e| text(&e))?.into_iter().collect();
        let missing = |d: &mut oliviadb_core::Db, state| oliviadb_memory::keyrefs::missing(&mem.keys, d, state);
        for durable in [true, false] {
            out.extend(mem.with_tree(durable, |d| missing(d, false)).map_err(|e| text(&e))?);
        }
        out.extend(mem.state.with_tree(|d| missing(d, true)).map_err(|e| text(&e))?);
        if let Some(n) = native {
            out.extend(n.missing_keys()?);
        }
        Ok(out)
    }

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
            // Data key files that records need and that are gone or damaged (OliviaDB/oliviadb#1045):
            // what the start found, and what is missing now.
            match key_problems(mem, native) {
                Ok(problems) => findings.extend(
                    problems.into_iter().map(|m| json!({"severity": "error", "code": "storage", "store": null, "database": null, "key": null, "message": m})),
                ),
                Err(e) => findings.push(json!({"severity": "error", "code": "storage", "store": null, "database": null, "key": null, "message": e})),
            }
            // A write freeze is a warning, as in the DL/I layer's report (code `frozen`): the data
            // is intact but the node refuses writes until the cause is fixed and it is restarted.
            let mut frozen = false;
            if let Some(why) = mem.frozen() {
                frozen = true;
                findings.push(
                    json!({"severity": "warning", "code": "frozen", "store": null, "database": null, "key": null, "message": format!("writes frozen: {why}")}),
                );
            }
            // A key directory that does not take a file (a full disk): the writes that need a new
            // data key fail, the others go on; it ends when the directory takes a write again.
            if let Some(why) = mem.key_write_failing() {
                findings.push(
                    json!({"severity": "warning", "code": "key-write-failing", "store": null, "database": null, "key": null, "message": format!("writes that need a new data key fail: {why}")}),
                );
            }
            let mut unreadable = false;
            for message in mem.state.too_deep_items().unwrap_or_default() {
                unreadable = true;
                findings.push(json!({"severity": "warning", "code": "state-too-deep", "store": 2, "database": null, "key": null, "message": message}));
            }
            let clean = !findings.iter().any(|f| f["severity"] == "error");
            let frozen = frozen || unreadable;
            let result = if !clean {
                "error"
            } else if frozen {
                "warning"
            } else {
                "clean"
            };
            Some(json!({"version": checks[0].1.last_ts.to_string(), "result": result, "exit_code": if !clean { 2 } else if frozen { 1 } else { 0 },
                        "stores": stores, "databases": [], "findings": findings, "suppressed": 0}))
        }
        "stats" => {
            let trees = each(mem, |t, d| {
                let s = d.stats;
                let (hits, misses) = d.cache_stats();
                let frozen =
                    d.frozen().map(|f| json!({"kind": format!("{:?}", f.kind).to_lowercase(), "detail": f.detail, "at_millis": f.at_millis, "count": f.count}));
                json!({"tree": t, "last_version": big(d.last_ts()), "gc_watermark": big(d.gc_watermark()), "frozen": frozen,
                       "memtable_bytes": d.diagnostics().memtable_bytes,
                       "commits": s.commits, "flushes": s.flushes, "compactions": s.compactions,
                       "bytes_logged": s.bytes_logged, "bytes_flushed": s.bytes_flushed, "bytes_compacted": s.bytes_compacted,
                       "block_cache": {"hits": hits, "misses": misses}})
            });
            let (mem_used, mem_budget) = mem.memtable_node();
            let txs = mem.state.tx_stats();
            let sum = |k: &str| trees.iter().map(|t| t["block_cache"][k].as_u64().unwrap_or(0)).sum::<u64>();
            Some(json!({"version": trees[0]["last_version"].clone(), "frozen": trees.iter().any(|t| !t["frozen"].is_null()),
                        "block_cache": {"hits": sum("hits"), "misses": sum("misses")}, "trees": trees,
                        "memtable": {"used_bytes": mem_used, "budget_bytes": mem_budget},
                        "transactions": {"transactions": txs.transactions, "attempts": txs.attempts, "pessimistic_attempts": txs.pessimistic_attempts, "failed": txs.failed},
                        "models": mem.model_health().into_iter().map(|(role, h)| (role.to_string(), json!({
                            "id": h.model, "calls": h.calls, "failures": h.failures, "consecutive_failures": h.consecutive_failures,
                            "last_error": h.last_error, "last_error_at_ms": h.last_error_at_ms, "last_ok_at_ms": h.last_ok_at_ms}))).collect::<serde_json::Map<_, _>>(),
                        "memory": {"index": {"budget_bytes": mem.index_budget_bytes(), "resident_bytes": mem.index_resident_bytes()}}}))
        }
        _ => None,
    }
}
