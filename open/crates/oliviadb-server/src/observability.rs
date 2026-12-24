// SPDX-License-Identifier: Apache-2.0

use crate::{App, Metrics, Problem, auth::Caller, native::Reply};
use oliviadb_core::sync::MutexExt;
use oliviadb_observe::otlp::{KeyValue, MeterProvider as _, SdkMeterProvider};
use oliviadb_observe::{Protocol, Request};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;

pub(crate) fn http_request(app: &App, req: &hyper::Request<hyper::body::Incoming>) -> Request {
    if !app.observe.enabled() {
        return Request::default();
    }
    let path = req.uri().path();
    let protocol = if path == "/mcp" {
        Protocol::Mcp
    } else if path.starts_with("/v1/dli/") {
        Protocol::Dli
    } else {
        Protocol::Http
    };
    let parent = req.headers().get("traceparent").and_then(|v| v.to_str().ok());
    let request = app.observe.request(protocol, operation(req.method().as_str(), path), parent, false);
    // `POST /v1/memory/recall`, not `POST`: the route template, as the metrics have it (no key, no
    // statement, nothing a caller chose). An MCP call is named once its message is read.
    if protocol != Protocol::Mcp {
        request.name(format!("{} {}", req.method().as_str(), crate::route_label(path)));
    }
    request
}

/// The span name of an MCP message: `mcp tools/call memory_recall`. The method is one of a fixed
/// list and the tool one the session may call (`known`), so that nothing a client invents becomes a name.
pub(crate) fn mcp_span_name(msg: Option<&serde_json::Value>, known: impl Fn(&str) -> bool) -> String {
    const METHODS: [&str; 12] = [
        "initialize",
        "ping",
        "tools/list",
        "tools/call",
        "resources/list",
        "resources/read",
        "resources/templates/list",
        "prompts/list",
        "prompts/get",
        "completion/complete",
        "logging/setLevel",
        "notifications/initialized",
    ];
    let Some(m) = msg.and_then(|m| m.get("method")).and_then(|m| m.as_str()) else { return "mcp".to_string() };
    if !METHODS.contains(&m) {
        return "mcp".to_string();
    }
    if m == "tools/call"
        && let Some(tool) = msg.and_then(|m| m.pointer("/params/name")).and_then(|n| n.as_str())
        && known(tool)
    {
        return format!("mcp tools/call {tool}");
    }
    format!("mcp {m}")
}

pub(crate) fn native_request(app: &App, method: &str, path: &str, query: &BTreeMap<String, String>) -> Request {
    if !app.observe.enabled() {
        return Request::default();
    }
    let protocol = if path.starts_with("/v1/dli/") { Protocol::Dli } else { Protocol::Native };
    let request = app.observe.request(protocol, operation(method, path), query.get("traceparent").map(String::as_str), false);
    request.name(format!("{method} {}", crate::route_label(path)));
    request
}

pub(crate) fn operation(method: &str, path: &str) -> &'static str {
    if path == "/mcp" {
        return "mcp.request";
    }
    if path == "/v1/changes" {
        return "changes";
    }
    if path == "/v1/txn" {
        return "transaction";
    }
    if path == "/v1/aggregates:batchGet" {
        return "batch.get";
    }
    if path.starts_with("/v1/lookup/") {
        return "lookup";
    }
    if path.starts_with("/v1/find/") {
        return "lookup";
    }
    if path.starts_with("/v1/search/") {
        return "search";
    }
    if path.starts_with("/v1/vector-search/") {
        return "vector.search";
    }
    if path.starts_with("/v1/dli/") {
        return "dli.read";
    }
    match method {
        "GET" => "GET",
        "POST" => "POST",
        "PATCH" => "PATCH",
        "DELETE" => "DELETE",
        "PUT" => "PUT",
        _ => "other",
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProfileMode {
    Stats,
    Explain,
}

pub(crate) fn profile_mode(caller: &Caller, query: &BTreeMap<String, String>) -> Result<Option<ProfileMode>, Problem> {
    let Some(value) = query.get("profile") else { return Ok(None) };
    crate::native::need(caller, oliviadb_mcp::Profile::Admin, "query plans need the admin key scope (oliviadb.admin)")?;
    match value.as_str() {
        "stats" => Ok(Some(ProfileMode::Stats)),
        "explain" => Ok(Some(ProfileMode::Explain)),
        _ => Err(Problem::new(400, "invalid-request", "explain: plan or stats")),
    }
}

pub(crate) fn stats_json(stats: &oliviadb_observe::Stats) -> serde_json::Value {
    let phases: serde_json::Map<_, _> = oliviadb_observe::PHASES.into_iter().map(|p| (p.name().into(), serde_json::json!(stats.nanos(p)))).collect();
    let counts: serde_json::Map<_, _> = oliviadb_observe::PHASES.into_iter().map(|p| (p.name().into(), serde_json::json!(stats.count(p)))).collect();
    let b = &stats.blocks;
    serde_json::json!({
        "reads": stats.reads,
        "bytes": stats.bytes,
        "phase_ns": phases,
        "phase_count": counts,
        "blocks": {
            "data_blocks": b.data_blocks,
            "cache_hits": b.cache_hits,
            "cache_misses": b.cache_misses,
            "disk_reads": b.disk_reads,
            "tables": b.tables,
            "index_partitions": b.index_partitions,
            "filter_partitions": b.filter_partitions,
            "block_span": b.block_span,
        },
    })
}

pub(crate) fn profiled_reply(mode: ProfileMode, plan: serde_json::Value, stats: &oliviadb_observe::Stats, reply: Reply) -> Reply {
    let stats = stats_json(stats);
    match mode {
        ProfileMode::Stats => Reply::Json(serde_json::json!({"result": reply.into_value(), "stats": stats})),
        ProfileMode::Explain => Reply::Json(serde_json::json!({"plan": plan, "stats": stats})),
    }
}

const HOT_CAPACITY: usize = 1024;
type HotKey = (String, String);

/// Misra–Gries lower bounds with fixed memory; one counter decrement per retained
/// entry when a new entry arrives at capacity. Never retains plaintext record keys.
pub(crate) struct Hot {
    key: [u8; 32],
    aggregates: std::sync::Mutex<BTreeMap<HotKey, u64>>,
    keys: std::sync::Mutex<BTreeMap<HotKey, u64>>,
}

impl Hot {
    pub(crate) fn new() -> Self {
        Self { key: oliviadb_memory::crypto::random(), aggregates: Default::default(), keys: Default::default() }
    }

    pub(crate) fn note(&self, tenant: &str, aggregate: &str, canonical_key: Option<&[u8]>) {
        Self::increment(&mut self.aggregates.lock_ok(), (tenant.into(), aggregate.into()));
        if let Some(key) = canonical_key {
            let hash = oliviadb_memory::crypto::hmac(&self.key, key);
            let id: String = hash[..16].iter().map(|b| format!("{b:02x}")).collect();
            Self::increment(&mut self.keys.lock_ok(), (tenant.into(), id));
        }
    }

    fn increment(counts: &mut BTreeMap<HotKey, u64>, key: HotKey) {
        if let Some(n) = counts.get_mut(&key) {
            *n = n.saturating_add(1);
        } else if counts.len() < HOT_CAPACITY {
            counts.insert(key, 1);
        } else {
            counts.retain(|_, n| {
                *n -= 1;
                *n != 0
            });
        }
    }

    fn top(counts: &BTreeMap<HotKey, u64>, tenant: &str, limit: usize) -> Vec<serde_json::Value> {
        let mut entries: Vec<_> = counts.iter().filter(|((t, _), _)| t == tenant).collect();
        entries.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
        entries.into_iter().take(limit).map(|((_, id), count)| serde_json::json!({"id": id, "count_lower_bound": count})).collect()
    }
}

pub(crate) fn hot(app: &App, caller: &Caller, query: &BTreeMap<String, String>) -> Result<serde_json::Value, Problem> {
    crate::native::need(caller, oliviadb_mcp::Profile::Admin, "hot counts need the admin profile")?;
    crate::native::refuse_unknown_params(query, "GET /v1/admin/hot", &["limit", "traceparent"])?;
    let limit = match query.get("limit") {
        None => 10,
        Some(s) => s
            .parse::<usize>()
            .ok()
            .filter(|n| (1..=100).contains(n))
            .ok_or_else(|| Problem::new(422, "invalid-request", "limit: 1 to 100").with("limit", 100u64))?,
    };
    let hot = app.hot.as_ref().ok_or_else(|| Problem::new(404, "not-found", "hot profiling is disabled"))?;
    let tenant = &caller.identity.tenant;
    Ok(serde_json::json!({
        "aggregates": Hot::top(&hot.aggregates.lock_ok(), tenant, limit),
        "keys": Hot::top(&hot.keys.lock_ok(), tenant, limit)
    }))
}

#[derive(Clone, Copy)]
pub(crate) enum Metric {
    HttpRequests,
    HttpInFlight,
    HttpChanges,
    NativeRequests,
    NativeInFlight,
    NativeConnections,
    NativeStreams,
    NativeChanges,
    NativeRefusals,
    UnauthenticatedRefusals,
    StreamPolls,
    Commits,
    Attempts,
    Pessimistic,
    Records,
    Refused,
    TypeRecords,
    TypeBytes,
    IndexEntries,
    IndexBytes,
    SystemBytes,
    TypeStatsAge,
}

impl Metric {
    pub(crate) const ALL: [Self; 22] = [
        Self::HttpRequests,
        Self::HttpInFlight,
        Self::HttpChanges,
        Self::NativeRequests,
        Self::NativeInFlight,
        Self::NativeConnections,
        Self::NativeStreams,
        Self::NativeChanges,
        Self::NativeRefusals,
        Self::UnauthenticatedRefusals,
        Self::StreamPolls,
        Self::Commits,
        Self::Attempts,
        Self::Pessimistic,
        Self::Records,
        Self::Refused,
        Self::TypeRecords,
        Self::TypeBytes,
        Self::IndexEntries,
        Self::IndexBytes,
        Self::SystemBytes,
        Self::TypeStatsAge,
    ];

    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::HttpRequests => "oliviadb_http_requests_total",
            Self::HttpInFlight => "oliviadb_http_in_flight",
            Self::HttpChanges => "oliviadb_http_change_streams",
            Self::NativeRequests => "oliviadb_native_requests_total",
            Self::NativeInFlight => "oliviadb_native_in_flight",
            Self::NativeConnections => "oliviadb_native_connections",
            Self::NativeStreams => "oliviadb_native_streams",
            Self::NativeChanges => "oliviadb_native_change_streams",
            Self::NativeRefusals => "oliviadb_native_refusals_total",
            Self::UnauthenticatedRefusals => "oliviadb_unauthenticated_refusals_total",
            Self::StreamPolls => "oliviadb_stream_polls_total",
            Self::Commits => "oliviadb_txn_commits_total",
            Self::Attempts => "oliviadb_txn_attempts_total",
            Self::Pessimistic => "oliviadb_txn_pessimistic_total",
            Self::Records => "oliviadb_txn_records_total",
            Self::Refused => "oliviadb_txn_refused_total",
            Self::TypeRecords => "oliviadb_type_records",
            Self::TypeBytes => "oliviadb_type_bytes",
            Self::IndexEntries => "oliviadb_index_entries",
            Self::IndexBytes => "oliviadb_index_bytes",
            Self::SystemBytes => "oliviadb_system_bytes",
            Self::TypeStatsAge => "oliviadb_type_stats_age_seconds",
        }
    }

    pub(crate) const fn gauge(self) -> bool {
        matches!(
            self,
            Self::HttpInFlight
                | Self::HttpChanges
                | Self::NativeInFlight
                | Self::NativeConnections
                | Self::NativeStreams
                | Self::NativeChanges
                | Self::TypeRecords
                | Self::TypeBytes
                | Self::IndexEntries
                | Self::IndexBytes
                | Self::SystemBytes
                | Self::TypeStatsAge
        )
    }

    pub(crate) fn visit(self, m: &Metrics, mut sample: impl FnMut(u64, &[(&'static str, &str)])) {
        match self {
            Self::HttpRequests => {
                for ((route, status), n) in m.by_route.lock_ok().iter() {
                    sample(*n, &[("route", route), ("status", &status.to_string())]);
                }
            }
            Self::HttpInFlight => sample(m.in_flight.load(Ordering::Relaxed), &[]),
            Self::HttpChanges => sample(m.http_changes.load(Ordering::Relaxed), &[]),
            Self::NativeRequests => m.native.visit_requests(sample),
            Self::NativeInFlight => sample(m.native.in_flight.load(Ordering::Relaxed), &[]),
            Self::NativeConnections => sample(m.native.connections.load(Ordering::Relaxed), &[]),
            Self::NativeChanges => sample(m.native.changes.load(Ordering::Relaxed), &[]),
            Self::NativeStreams => {
                sample(m.native.in_flight.load(Ordering::Relaxed) + m.native.changes.load(Ordering::Relaxed) + m.native.controls.load(Ordering::Relaxed), &[])
            }
            Self::NativeRefusals => {
                sample(m.native.refused_connections.load(Ordering::Relaxed), &[("reason", "connections")]);
                sample(m.native.refused_streams.load(Ordering::Relaxed), &[("reason", "streams")]);
            }
            Self::UnauthenticatedRefusals => {
                for (listener, n) in oliviadb_core::waiting::refused() {
                    sample(n, &[("listener", listener)]);
                }
            }
            Self::TypeRecords => crate::typestats::metric_rows(&m.type_stats, "type_records", sample),
            Self::TypeBytes => crate::typestats::metric_rows(&m.type_stats, "type_bytes", sample),
            Self::IndexEntries => crate::typestats::metric_rows(&m.type_stats, "index_entries", sample),
            Self::IndexBytes => crate::typestats::metric_rows(&m.type_stats, "index_bytes", sample),
            Self::SystemBytes => crate::typestats::metric_rows(&m.type_stats, "system_bytes", sample),
            Self::TypeStatsAge => crate::typestats::metric_rows(&m.type_stats, "age", sample),
            Self::StreamPolls => sample(m.stream_polls.load(Ordering::Relaxed), &[]),
            Self::Records => sample(m.txn.lock_ok().records, &[]),
            Self::Refused => {
                let m = m.txn.lock_ok();
                for (st, label) in [(403, "403"), (413, "413")] {
                    sample(m.refused.get(&st).copied().unwrap_or_default(), &[("status", label)]);
                }
            }
            Self::Commits | Self::Attempts | Self::Pessimistic => {
                let m = m.txn.lock_ok();
                let values = match self {
                    Self::Commits => m.commits,
                    Self::Attempts => m.attempts,
                    _ => m.pessimistic,
                };
                for (label, n) in ["one", "several"].into_iter().zip(values) {
                    sample(n, &[("records", label)]);
                }
            }
        }
    }
}

pub(crate) fn register_metrics(m: &Arc<Metrics>, provider: &SdkMeterProvider) {
    let meter = provider.meter("oliviadb");
    for id in Metric::ALL {
        let weak = Arc::downgrade(m);
        let collect = move |o: &dyn oliviadb_observe::otlp::AsyncInstrument<u64>| {
            if let Some(m) = weak.upgrade() {
                id.visit(&m, |value, labels| {
                    let attrs: Vec<_> = labels.iter().map(|(k, v)| KeyValue::new(*k, (*v).to_owned())).collect();
                    o.observe(value, &attrs);
                });
            }
        };
        if id.gauge() {
            meter.u64_observable_gauge(id.name()).with_callback(collect).build();
        } else {
            meter.u64_observable_counter(id.name()).with_callback(collect).build();
        }
    }
}
