// SPDX-License-Identifier: Apache-2.0
//! `memory_query`: read-only SQL over the caller's memory (`oliviadb_sql::memsql`), the
//! engine the MCP session calls for the tool and the `POST /v1/memory/query` route.

use oliviadb_mcp::{MemoryQuery, MemorySql};
use oliviadb_memory::{Memory, Policy, Viewer};
use oliviadb_sql::exec::Limits;
use oliviadb_sql::memsql;
use oliviadb_sql::value::Val;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;

/// The engine, with the limits every `memory_query` runs under.
pub struct SqlEngine {
    pub limits: Limits,
    pub(crate) metrics: Option<Arc<crate::Metrics>>,
}

impl Default for SqlEngine {
    fn default() -> Self {
        SqlEngine { limits: Limits { scan_rows: Some(memsql::DEFAULT_SCAN_ROWS), timeout_ms: Some(memsql::DEFAULT_TIMEOUT_MS) }, metrics: None }
    }
}

fn json_of(v: &Val) -> Value {
    match v {
        Val::Null => Value::Null,
        Val::Bool(b) => json!(b),
        Val::Int(i) => json!(i),
        Val::Float(f) if f.is_finite() => json!(f),
        other => json!(other.as_text().unwrap_or_default()),
    }
}

/// `SQLSTATE:message` as an agent reads it.
fn explain(e: String) -> String {
    match e.split_once(':') {
        Some((code, msg)) if code.len() == 5 && code.bytes().all(|b| b.is_ascii_alphanumeric()) => format!("{msg} (SQLSTATE {code})"),
        _ => e,
    }
}

/// The stack a statement is read and run on. The parser and the executor recurse with the statement's nesting and its
/// FROM items; the limits on both keep them far below this (a request's own thread has 2 MiB).
const STATEMENT_STACK: usize = 16 << 20;

impl MemorySql for SqlEngine {
    fn query(&self, mem: &Arc<Memory>, viewer: &Viewer, policy: &Policy, user: &HashMap<String, String>, q: &MemoryQuery) -> Result<Value, String> {
        std::thread::scope(|sc| {
            let t = std::thread::Builder::new().name("oliviadb-memory-query".into()).stack_size(STATEMENT_STACK);
            let run = || {
                let r = self.on_this_thread(mem, viewer, policy, user, q);
                oliviadb_sql::meter::release();
                r
            };
            let h = t.spawn_scoped(sc, run).map_err(|e| format!("cannot start the statement: {e}"))?;
            h.join().unwrap_or_else(|p| std::panic::resume_unwind(p))
        })
    }
}

impl SqlEngine {
    fn on_this_thread(&self, mem: &Arc<Memory>, viewer: &Viewer, policy: &Policy, user: &HashMap<String, String>, q: &MemoryQuery) -> Result<Value, String> {
        let started = std::time::Instant::now();
        let mut s = memsql::session(mem.clone(), viewer.clone(), policy.clone(), user.clone(), q.known_at, q.valid_at, self.limits.clone());
        s.can_profile = q.can_profile;
        let run = memsql::run(&mut s, q.sql, q.max_rows).map_err(explain);
        if let Some(m) = &self.metrics {
            m.record_sql(run.is_ok(), started.elapsed());
        }
        let (rs, more) = run?;
        let columns: Vec<Value> = rs.cols.iter().map(|(n, t)| json!({"name": n, "type": t.typname()})).collect();
        let rows: Vec<Value> = rs.rows.iter().map(|r| Value::Array(r.iter().map(json_of).collect())).collect();
        Ok(json!({"columns": columns, "row_count": rows.len(), "rows": rows, "truncated": more}))
    }
}
