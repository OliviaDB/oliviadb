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
}

impl Default for SqlEngine {
    fn default() -> Self {
        SqlEngine { limits: Limits { scan_rows: Some(memsql::DEFAULT_SCAN_ROWS), timeout_ms: Some(memsql::DEFAULT_TIMEOUT_MS) } }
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

impl MemorySql for SqlEngine {
    fn query(&self, mem: &Arc<Memory>, viewer: &Viewer, policy: &Policy, user: &HashMap<String, String>, q: &MemoryQuery) -> Result<Value, String> {
        let mut s = memsql::session(mem.clone(), viewer.clone(), policy.clone(), user.clone(), q.known_at, q.valid_at, self.limits.clone());
        let (rs, more) = memsql::run(&mut s, q.sql, q.max_rows).map_err(explain)?;
        let columns: Vec<Value> = rs.cols.iter().map(|(n, t)| json!({"name": n, "type": t.typname()})).collect();
        let rows: Vec<Value> = rs.rows.iter().map(|r| Value::Array(r.iter().map(json_of).collect())).collect();
        Ok(json!({"columns": columns, "row_count": rows.len(), "rows": rows, "truncated": more}))
    }
}
