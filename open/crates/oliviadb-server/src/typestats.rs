// SPDX-License-Identifier: Apache-2.0
//! Per-type statistics of the data the server holds: records and bytes of every native node
//! type, entries and bytes of every index, and what agent state and the system keys use,
//! with the growth between samples. The numbers come from a pass over the state tree
//! ([`crate::native::Native::type_scan`]); the latest sample feeds `/metrics` and the
//! OpenTelemetry meter, so a scrape never scans.

use crate::native::stats::{Counts, Name, Scan};
use crate::{App, Caller, Problem};
use oliviadb_core::sync::MutexExt;
use oliviadb_mcp::Profile;
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};

pub(crate) const PATH: &str = "/v1/admin/stats/types";
const KEEP: usize = 288;

pub(crate) struct Sample {
    at_ms: u64,
    scan_ms: u64,
    scan: Scan,
}

#[derive(Default)]
pub(crate) struct History(Mutex<VecDeque<Arc<Sample>>>);

impl History {
    pub(crate) fn latest(&self) -> Option<Arc<Sample>> {
        self.0.lock_ok().back().cloned()
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// Take one sample and keep it.
pub(crate) fn refresh(app: &App) -> Result<Arc<Sample>, Problem> {
    let n = app.native.as_ref().ok_or_else(|| Problem::new(404, "not-found", "this server serves no native aggregates"))?;
    let t = std::time::Instant::now();
    let scan = n.type_scan()?;
    let sample = Arc::new(Sample { at_ms: now_ms(), scan_ms: t.elapsed().as_millis() as u64, scan });
    let mut h = app.metrics.type_stats.0.lock_ok();
    if h.len() == KEEP {
        h.pop_front();
    }
    h.push_back(sample.clone());
    Ok(sample)
}

/// Sample every `every` until the app is gone.
pub fn spawn_sampler(app: &Arc<App>, every: std::time::Duration) {
    let weak = Arc::downgrade(app);
    let _ = std::thread::Builder::new().name("oliviadb-type-stats".into()).spawn(move || {
        loop {
            std::thread::sleep(every);
            let Some(app) = weak.upgrade() else { return };
            if let Err(p) = refresh(&app) {
                crate::elog!("type statistics: {}", p.detail);
            }
        }
    });
}

fn total(m: &BTreeMap<Name, Counts>) -> Counts {
    m.values().fold(Counts::default(), |a, c| Counts {
        records: a.records + c.records,
        key_bytes: a.key_bytes + c.key_bytes,
        value_bytes: a.value_bytes + c.value_bytes,
    })
}

fn row(name: &Name, c: &Counts, first: Option<&Counts>, hours: f64, labels: [&str; 3]) -> Value {
    let bytes = c.key_bytes + c.value_bytes;
    let mut v = json!({labels[0]: name.0, labels[1]: name.1, labels[2]: name.2, "records": c.records, "key_bytes": c.key_bytes, "value_bytes": c.value_bytes, "bytes": bytes});
    if let (Some(f), true) = (first, hours > 0.0) {
        let before = (f.key_bytes + f.value_bytes) as f64;
        v["growth_bytes_per_hour"] = json!(((bytes as f64 - before) / hours).round() as i64);
        v["growth_records_per_hour"] = json!(((c.records as f64 - f.records as f64) / hours).round() as i64);
    }
    v
}

fn report(h: &History) -> Option<Value> {
    let q = h.0.lock_ok();
    let (last, first) = (q.back()?, q.front()?);
    let hours = (last.at_ms - first.at_ms) as f64 / 3_600_000.0;
    let cmp = !Arc::ptr_eq(last, first);
    let find = |m: &BTreeMap<Name, Counts>, k: &Name| if cmp { m.get(k).copied() } else { None };
    let types: Vec<Value> =
        last.scan.types.iter().map(|(k, c)| row(k, c, find(&first.scan.types, k).as_ref(), hours, ["tenant", "aggregate", "type"])).collect();
    let indexes: Vec<Value> =
        last.scan.indexes.iter().map(|(k, c)| row(k, c, find(&first.scan.indexes, k).as_ref(), hours, ["tenant", "kind", "name"])).collect();
    let system: Vec<Value> = last.scan.system.iter().map(|(k, c)| json!({"class": k, "records": c.records, "bytes": c.key_bytes + c.value_bytes})).collect();
    let (t, i) = (total(&last.scan.types), total(&last.scan.indexes));
    Some(json!({"sampled_at_ms": last.at_ms, "version": last.scan.version.to_string(), "scan_ms": last.scan_ms, "samples": q.len(),
                "window_hours": hours, "types": types, "indexes": indexes, "system": system,
                "totals": {"type_records": t.records, "type_bytes": t.key_bytes + t.value_bytes, "index_entries": i.records, "index_bytes": i.key_bytes + i.value_bytes}}))
}

pub(crate) fn handle(app: &App, caller: &Caller, method: &str, q: &BTreeMap<String, String>) -> Result<(u16, Value), Problem> {
    if !caller.identity.profiles.contains(&Profile::Admin) {
        return Err(Problem::new(403, "forbidden", "statistics need the admin profile"));
    }
    if method != "GET" {
        return Err(Problem::new(405, "method-not-allowed", "type statistics use GET"));
    }
    if let Some(k) = q.keys().find(|k| *k != "refresh") {
        return Err(Problem::new(400, "invalid-request", format!("unknown parameter {k}")));
    }
    let refresh_now = match q.get("refresh").map(String::as_str) {
        None | Some("0" | "false") => app.metrics.type_stats.latest().is_none(),
        Some("1" | "true") => true,
        Some(_) => return Err(Problem::new(400, "invalid-request", "refresh: 0 or 1")),
    };
    if refresh_now {
        refresh(app)?;
    }
    report(&app.metrics.type_stats).map(|v| (200, v)).ok_or_else(|| Problem::new(500, "internal", "no sample"))
}

/// The samples' values for `/metrics` and the OpenTelemetry meter: `(name, labels, value)`.
pub(crate) fn metric_rows(h: &History, which: &str, mut sample: impl FnMut(u64, &[(&'static str, &str)])) {
    let Some(last) = h.latest() else { return };
    match which {
        "type_records" | "type_bytes" => {
            for ((tenant, agg, ty), c) in &last.scan.types {
                let v = if which == "type_records" { c.records } else { c.key_bytes + c.value_bytes };
                sample(v, &[("tenant", tenant), ("aggregate", agg), ("type", ty)]);
            }
        }
        "index_entries" | "index_bytes" => {
            for ((tenant, kind, name), c) in &last.scan.indexes {
                let v = if which == "index_entries" { c.records } else { c.key_bytes + c.value_bytes };
                sample(v, &[("tenant", tenant), ("kind", kind), ("name", name)]);
            }
        }
        "system_bytes" => {
            for (class, c) in &last.scan.system {
                sample(c.key_bytes + c.value_bytes, &[("class", class)]);
            }
        }
        _ => sample(now_ms().saturating_sub(last.at_ms) / 1000, &[]),
    }
}
