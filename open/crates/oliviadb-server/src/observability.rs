// SPDX-License-Identifier: Apache-2.0

use crate::{App, Metrics, Problem, auth::Caller, native::Reply};
use oliviadb_core::sync::{MutexExt, RwLockExt};
use oliviadb_observe::otlp::{KeyValue, MeterProvider as _, SdkMeterProvider};
use oliviadb_observe::{Protocol, Request};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;

fn http_method_attr(m: &str) -> &'static str {
    match m {
        "GET" => "GET",
        "HEAD" => "HEAD",
        "POST" => "POST",
        "PUT" => "PUT",
        "DELETE" => "DELETE",
        "CONNECT" => "CONNECT",
        "OPTIONS" => "OPTIONS",
        "TRACE" => "TRACE",
        "PATCH" => "PATCH",
        _ => "_OTHER",
    }
}

fn server_address_attr(req: &hyper::Request<hyper::body::Incoming>) -> Option<&str> {
    let raw = req.headers().get(hyper::header::HOST).and_then(|v| v.to_str().ok()).or_else(|| req.uri().host())?.trim();
    if raw.is_empty() || raw.len() > 255 || !raw.bytes().all(|b| b.is_ascii_graphic()) {
        return None;
    }
    let host = if let Some(rest) = raw.strip_prefix('[') { rest.split_once(']')?.0 } else { raw.split_once(':').map_or(raw, |(h, _)| h) };
    (!host.is_empty()).then_some(host)
}

pub(crate) fn http_request(app: &App, req: &hyper::Request<hyper::body::Incoming>) -> Request {
    if !app.observe.enabled() {
        return Request::default();
    }
    let path = req.uri().path();
    // Health checks and Prometheus scrapes run continuously and drown application traces unless
    // explicitly enabled with `OLIVIADB_TRACE_HEALTH=1`.
    if !app.observe.trace_health() && matches!(path, "/healthz" | "/livez" | "/readyz" | "/metrics") {
        return Request::default();
    }
    let protocol = if path == "/mcp" {
        Protocol::Mcp
    } else if path.starts_with("/v1/dli/") {
        Protocol::Dli
    } else {
        Protocol::Http
    };
    let parent = req.headers().get("traceparent").and_then(|v| v.to_str().ok());
    let route = crate::route_label(path);
    let mut request = app.observe.request(protocol, operation(req.method().as_str(), path), parent, false);
    let scheme = if app.metrics.tls.read_ok().is_some() { "https" } else { "http" };
    request.set_http(http_method_attr(req.method().as_str()), route.starts_with('/').then_some(route), scheme, server_address_attr(req));
    // `POST /v1/memory/recall`, not `POST`: the route template, as the metrics have it (no key, no
    // statement, nothing a caller chose). An MCP call is named once its message is read.
    if protocol != Protocol::Mcp {
        request.name(format!("{} {route}", req.method().as_str()));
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
    crate::native::need(caller, oliviadb_mcp::Profile::Admin, "hot counts need the admin scope")?;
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
    ExpiryNodes,
    ExpiryBlocked,
    ExpiryScanned,
    // Key lifecycle, storage health, audit, JWKS, PITR archive
    ApiKeys,
    StorageFrozen,
    LockOrderBreaches,
    ApiKeyReloads,
    AuditWriteErrors,
    JwksReloads,
    JwksFetches,
    JwksKeys,
    JwksExpired,
    PitrArchiveLastSuccessTs,
    PitrArchiveVersionTs,
    PitrArchiveInfo,
    PitrArchiveRuns,
    PitrArchiveShippedBytes,
    PitrArchiveUploadedBytes,
    // Storage trees
    TreeL0Tables,
    TreeCompactionDebtBytes,
    TreeMemtableBytes,
    TreeImmutableMemtables,
    TreeWalBytes,
    TreeManifestBytes,
    TreeSstBytes,
    TreeMemoryBytes,
    TreeBlockSizeBytes,
    TreeCacheBytes,
    TreeMemtableLimitBytes,
    TreeLogPreallocBytes,
    TreeSync,
    TreeLz4,
    MemtableUsedBytes,
    MemtableBudgetBytes,
    TreeStalls,
    TreeStallMicros,
    TreeFlushes,
    TreeCompactions,
    TreeBytesLogged,
    TreeCacheHits,
    TreeCacheMisses,
    // Host filesystem & process
    DiskFreeBytes,
    DiskTotalBytes,
    ProcessResidentMemoryBytes,
    ProcessOpenFds,
    ProcessMaxFds,
    // Recall index, server-known backup, SQL, DL/I, MCP
    RecallIndexResidentBytes,
    RecallIndexBudgetBytes,
    BackupLastTimestamp,
    BackupLastResult,
    SqlQueries,
    SqlErrors,
    DliCalls,
    DliErrors,
    McpToolCalls,
    McpToolErrors,
    IndexLagCommits,
    IndexBuilding,
    TreeBytesFlushed,
    TreeStallReasonMicros,
    TreeCompactionReadBytes,
    TreeCompactionWrittenBytes,
    TreeLockWaits,
    TreeLockWaitMicros,
    TreeLockLongHolds,
}

impl Metric {
    pub(crate) const ALL: [Self; 87] = [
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
        Self::ExpiryNodes,
        Self::ExpiryBlocked,
        Self::ExpiryScanned,
        Self::ApiKeys,
        Self::StorageFrozen,
        Self::LockOrderBreaches,
        Self::ApiKeyReloads,
        Self::AuditWriteErrors,
        Self::JwksReloads,
        Self::JwksFetches,
        Self::JwksKeys,
        Self::JwksExpired,
        Self::PitrArchiveLastSuccessTs,
        Self::PitrArchiveVersionTs,
        Self::PitrArchiveInfo,
        Self::PitrArchiveRuns,
        Self::PitrArchiveShippedBytes,
        Self::PitrArchiveUploadedBytes,
        Self::TreeL0Tables,
        Self::TreeCompactionDebtBytes,
        Self::TreeMemtableBytes,
        Self::TreeImmutableMemtables,
        Self::TreeWalBytes,
        Self::TreeManifestBytes,
        Self::TreeSstBytes,
        Self::TreeMemoryBytes,
        Self::TreeBlockSizeBytes,
        Self::TreeCacheBytes,
        Self::TreeMemtableLimitBytes,
        Self::TreeLogPreallocBytes,
        Self::TreeSync,
        Self::TreeLz4,
        Self::MemtableUsedBytes,
        Self::MemtableBudgetBytes,
        Self::TreeStalls,
        Self::TreeStallMicros,
        Self::TreeFlushes,
        Self::TreeCompactions,
        Self::TreeBytesLogged,
        Self::TreeCacheHits,
        Self::TreeCacheMisses,
        Self::DiskFreeBytes,
        Self::DiskTotalBytes,
        Self::ProcessResidentMemoryBytes,
        Self::ProcessOpenFds,
        Self::ProcessMaxFds,
        Self::RecallIndexResidentBytes,
        Self::RecallIndexBudgetBytes,
        Self::BackupLastTimestamp,
        Self::BackupLastResult,
        Self::SqlQueries,
        Self::SqlErrors,
        Self::DliCalls,
        Self::DliErrors,
        Self::McpToolCalls,
        Self::McpToolErrors,
        Self::IndexLagCommits,
        Self::IndexBuilding,
        Self::TreeBytesFlushed,
        Self::TreeStallReasonMicros,
        Self::TreeCompactionReadBytes,
        Self::TreeCompactionWrittenBytes,
        Self::TreeLockWaits,
        Self::TreeLockWaitMicros,
        Self::TreeLockLongHolds,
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
            Self::ExpiryNodes => "oliviadb_expiry_nodes_total",
            Self::ExpiryBlocked => "oliviadb_expiry_blocked_nodes",
            Self::ExpiryScanned => "oliviadb_expiry_scanned_nodes_total",
            Self::ApiKeys => "oliviadb_api_keys",
            Self::StorageFrozen => "oliviadb_storage_frozen",
            Self::LockOrderBreaches => "oliviadb_lock_order_breaches_total",
            Self::ApiKeyReloads => "oliviadb_api_key_reloads_total",
            Self::AuditWriteErrors => "oliviadb_audit_write_errors_total",
            Self::JwksReloads => "oliviadb_jwks_reloads_total",
            Self::JwksFetches => "oliviadb_jwks_fetches_total",
            Self::JwksKeys => "oliviadb_jwks_keys",
            Self::JwksExpired => "oliviadb_jwks_expired",
            Self::PitrArchiveLastSuccessTs => "oliviadb_pitr_archive_last_success_timestamp_seconds",
            Self::PitrArchiveVersionTs => "oliviadb_pitr_archive_version_timestamp_seconds",
            Self::PitrArchiveInfo => "oliviadb_pitr_archive_info",
            Self::PitrArchiveRuns => "oliviadb_pitr_archive_runs_total",
            Self::PitrArchiveShippedBytes => "oliviadb_pitr_archive_shipped_bytes_total",
            Self::PitrArchiveUploadedBytes => "oliviadb_pitr_archive_uploaded_bytes_total",
            Self::TreeL0Tables => "oliviadb_tree_l0_tables",
            Self::TreeCompactionDebtBytes => "oliviadb_tree_compaction_debt_bytes",
            Self::TreeMemtableBytes => "oliviadb_tree_memtable_bytes",
            Self::TreeImmutableMemtables => "oliviadb_tree_immutable_memtables",
            Self::TreeWalBytes => "oliviadb_tree_wal_bytes",
            Self::TreeManifestBytes => "oliviadb_tree_manifest_bytes",
            Self::TreeSstBytes => "oliviadb_tree_sst_bytes",
            Self::TreeMemoryBytes => "oliviadb_tree_memory_bytes",
            Self::TreeBlockSizeBytes => "oliviadb_tree_block_size_bytes",
            Self::TreeCacheBytes => "oliviadb_tree_cache_bytes",
            Self::TreeMemtableLimitBytes => "oliviadb_tree_memtable_limit_bytes",
            Self::TreeLogPreallocBytes => "oliviadb_tree_log_prealloc_bytes",
            Self::TreeSync => "oliviadb_tree_sync",
            Self::TreeLz4 => "oliviadb_tree_lz4",
            Self::MemtableUsedBytes => "oliviadb_memtable_used_bytes",
            Self::MemtableBudgetBytes => "oliviadb_memtable_budget_bytes",
            Self::TreeStalls => "oliviadb_tree_stalls_total",
            Self::TreeStallMicros => "oliviadb_tree_stall_microseconds_total",
            Self::TreeFlushes => "oliviadb_tree_flushes_total",
            Self::TreeCompactions => "oliviadb_tree_compactions_total",
            Self::TreeBytesLogged => "oliviadb_tree_bytes_logged_total",
            Self::TreeCacheHits => "oliviadb_tree_cache_hits_total",
            Self::TreeCacheMisses => "oliviadb_tree_cache_misses_total",
            Self::DiskFreeBytes => "oliviadb_disk_free_bytes",
            Self::DiskTotalBytes => "oliviadb_disk_total_bytes",
            Self::ProcessResidentMemoryBytes => "process_resident_memory_bytes",
            Self::ProcessOpenFds => "process_open_fds",
            Self::ProcessMaxFds => "process_max_fds",
            Self::RecallIndexResidentBytes => "oliviadb_recall_index_resident_bytes",
            Self::RecallIndexBudgetBytes => "oliviadb_recall_index_budget_bytes",
            Self::BackupLastTimestamp => "oliviadb_backup_last_timestamp_seconds",
            Self::BackupLastResult => "oliviadb_backup_last_result",
            Self::SqlQueries => "oliviadb_sql_queries_total",
            Self::SqlErrors => "oliviadb_sql_errors_total",
            Self::DliCalls => "oliviadb_dli_calls_total",
            Self::DliErrors => "oliviadb_dli_errors_total",
            Self::McpToolCalls => "oliviadb_mcp_tool_calls_total",
            Self::McpToolErrors => "oliviadb_mcp_tool_errors_total",
            Self::IndexLagCommits => "oliviadb_index_lag_commits",
            Self::IndexBuilding => "oliviadb_index_building",
            Self::TreeBytesFlushed => "oliviadb_tree_bytes_flushed_total",
            Self::TreeStallReasonMicros => "oliviadb_tree_stall_reason_microseconds_total",
            Self::TreeCompactionReadBytes => "oliviadb_tree_compaction_read_bytes_total",
            Self::TreeCompactionWrittenBytes => "oliviadb_tree_compaction_written_bytes_total",
            Self::TreeLockWaits => "oliviadb_tree_lock_waits_total",
            Self::TreeLockWaitMicros => "oliviadb_tree_lock_wait_microseconds_total",
            Self::TreeLockLongHolds => "oliviadb_tree_lock_long_holds_total",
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
                | Self::ExpiryBlocked
                | Self::ApiKeys
                | Self::StorageFrozen
                | Self::JwksKeys
                | Self::JwksExpired
                | Self::PitrArchiveLastSuccessTs
                | Self::PitrArchiveVersionTs
                | Self::PitrArchiveInfo
                | Self::TreeL0Tables
                | Self::TreeCompactionDebtBytes
                | Self::TreeMemtableBytes
                | Self::TreeImmutableMemtables
                | Self::TreeWalBytes
                | Self::TreeManifestBytes
                | Self::TreeSstBytes
                | Self::TreeMemoryBytes
                | Self::TreeBlockSizeBytes
                | Self::TreeCacheBytes
                | Self::TreeMemtableLimitBytes
                | Self::TreeLogPreallocBytes
                | Self::TreeSync
                | Self::TreeLz4
                | Self::MemtableUsedBytes
                | Self::MemtableBudgetBytes
                | Self::DiskFreeBytes
                | Self::DiskTotalBytes
                | Self::ProcessResidentMemoryBytes
                | Self::ProcessOpenFds
                | Self::ProcessMaxFds
                | Self::RecallIndexResidentBytes
                | Self::RecallIndexBudgetBytes
                | Self::BackupLastTimestamp
                | Self::BackupLastResult
                | Self::IndexLagCommits
                | Self::IndexBuilding
        )
    }

    pub(crate) const fn always_emit_type(self) -> bool {
        matches!(
            self,
            Self::HttpRequests
                | Self::HttpInFlight
                | Self::HttpChanges
                | Self::NativeRequests
                | Self::NativeInFlight
                | Self::NativeConnections
                | Self::NativeStreams
                | Self::NativeChanges
                | Self::NativeRefusals
                | Self::StreamPolls
                | Self::Commits
                | Self::Attempts
                | Self::Pessimistic
                | Self::Records
                | Self::Refused
                | Self::TypeRecords
                | Self::TypeBytes
                | Self::IndexEntries
                | Self::IndexBytes
                | Self::SystemBytes
                | Self::TypeStatsAge
                | Self::ExpiryNodes
                | Self::ExpiryBlocked
                | Self::ExpiryScanned
                | Self::JwksReloads
                | Self::McpToolCalls
                | Self::McpToolErrors
                | Self::IndexLagCommits
                | Self::IndexBuilding
        )
    }

    fn tree_options_for(m: &Metrics) -> Vec<(String, oliviadb_memory::tuning::EffectiveOptions)> {
        let mut opts: Vec<(String, _)> = m.core.memory().tree_options().into_iter().map(|(t, o)| (t.to_string(), o)).collect();
        if let Some(dli) = m.dli.read_ok().as_ref() {
            let shared = opts.first().and_then(|(_, o)| o.shared_node.then_some(o.cache_bytes));
            opts.extend(dli.tree_options(shared));
        }
        opts
    }

    pub(crate) fn visit(self, m: &Metrics, mut sample: impl FnMut(u64, &[(&'static str, &str)])) {
        match self {
            Self::HttpRequests => {
                for ((route, status), n) in &m.http.lock_ok().by_route {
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
            Self::ExpiryNodes => {
                for (agg, hidden, removed) in m.expiry.rows() {
                    sample(hidden, &[("aggregate", &agg), ("state", "hidden")]);
                    sample(removed, &[("aggregate", &agg), ("state", "removed")]);
                }
            }
            Self::ExpiryBlocked => sample(m.expiry.blocked.load(Ordering::Relaxed), &[]),
            Self::ExpiryScanned => sample(m.expiry.scanned.load(Ordering::Relaxed), &[]),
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
            Self::ApiKeys => sample(m.api_keys_snapshot().len() as u64, &[]),
            Self::StorageFrozen => sample(u64::from(m.core.memory().frozen().is_some() || m.core.memory().key_write_failing().is_some()), &[]),
            Self::LockOrderBreaches => sample(oliviadb_memory::lock_order_breaches(), &[]),
            Self::ApiKeyReloads => {
                sample(m.key_reloads.load(Ordering::Relaxed), &[("result", "ok")]);
                sample(m.key_reload_failures.load(Ordering::Relaxed), &[("result", "refused")]);
            }
            Self::AuditWriteErrors => {
                if m.audit_enabled.load(Ordering::Relaxed) {
                    sample(m.audit_health.errors(), &[]);
                }
            }
            Self::JwksReloads => {
                if let Some(c) = &m.jwks_file_cache {
                    let (ok, refused) = c.reload_counts();
                    sample(ok, &[("result", "ok")]);
                    sample(refused, &[("result", "refused")]);
                }
            }
            Self::JwksFetches => {
                if let Some(r) = &m.jwks_remote {
                    let s = r.status();
                    sample(s.fetches, &[("result", "ok")]);
                    sample(s.failures, &[("result", "failed")]);
                }
            }
            Self::JwksKeys => {
                if let Some(r) = &m.jwks_remote {
                    sample(r.status().keys as u64, &[]);
                }
            }
            Self::JwksExpired => {
                if let Some(r) = &m.jwks_remote {
                    sample(u64::from(r.status().expired), &[]);
                }
            }
            Self::PitrArchiveLastSuccessTs => {
                if let Some(s) = m.pitr_archive.snapshot() {
                    sample(s.last_success_ts, &[]);
                }
            }
            Self::PitrArchiveVersionTs => {
                if let Some(s) = m.pitr_archive.snapshot() {
                    sample(s.version_ts, &[]);
                }
            }
            Self::PitrArchiveInfo => {
                if let Some(s) = m.pitr_archive.snapshot() {
                    sample(1, &[("version", &s.version.to_string())]);
                }
            }
            Self::PitrArchiveRuns => {
                if let Some(s) = m.pitr_archive.snapshot() {
                    sample(s.ok, &[("result", "ok")]);
                    sample(s.failed, &[("result", "failed")]);
                    sample(s.skipped, &[("result", "skipped")]);
                }
            }
            Self::PitrArchiveShippedBytes => {
                if let Some(s) = m.pitr_archive.snapshot() {
                    sample(s.shipped_bytes, &[]);
                }
            }
            Self::PitrArchiveUploadedBytes => {
                if let Some(s) = m.pitr_archive.snapshot() {
                    sample(s.uploaded_bytes, &[]);
                }
            }
            Self::TreeL0Tables
            | Self::TreeCompactionDebtBytes
            | Self::TreeMemtableBytes
            | Self::TreeImmutableMemtables
            | Self::TreeWalBytes
            | Self::TreeManifestBytes
            | Self::TreeSstBytes
            | Self::TreeMemoryBytes
            | Self::TreeStalls
            | Self::TreeStallMicros
            | Self::TreeFlushes
            | Self::TreeCompactions
            | Self::TreeBytesLogged
            | Self::TreeBytesFlushed
            | Self::TreeCacheHits
            | Self::TreeCacheMisses => {
                for (tree, d) in m.core.memory().tree_diagnostics() {
                    let v = match self {
                        Self::TreeL0Tables => d.level_tables.first().copied().unwrap_or(0) as u64,
                        Self::TreeCompactionDebtBytes => d.compaction_debt_bytes,
                        Self::TreeMemtableBytes => d.memtable_bytes,
                        Self::TreeImmutableMemtables => d.immutable_memtables as u64,
                        Self::TreeWalBytes => d.wal_bytes,
                        Self::TreeManifestBytes => d.manifest_bytes,
                        Self::TreeSstBytes => d.level_bytes.iter().sum(),
                        Self::TreeMemoryBytes => d.memory_bytes,
                        Self::TreeStalls => d.stats.stalls,
                        Self::TreeStallMicros => d.stats.stall_micros,
                        Self::TreeFlushes => d.stats.flushes,
                        Self::TreeCompactions => d.stats.compactions,
                        Self::TreeBytesLogged => d.stats.bytes_logged,
                        Self::TreeBytesFlushed => d.stats.bytes_flushed,
                        Self::TreeCacheHits => d.cache_hits,
                        Self::TreeCacheMisses => d.cache_misses,
                        _ => unreachable!(),
                    };
                    sample(v, &[("tree", tree)]);
                }
            }
            Self::TreeStallReasonMicros => {
                for (tree, d) in m.core.memory().tree_diagnostics() {
                    sample(d.stats.stall_memtable_micros, &[("tree", tree), ("reason", "memtables")]);
                    sample(d.stats.stall_level0_micros, &[("tree", tree), ("reason", "level0")]);
                }
            }
            Self::TreeCompactionReadBytes | Self::TreeCompactionWrittenBytes => {
                const LEVELS: [&str; oliviadb_core::db::STAT_LEVELS] = ["0", "1", "2", "3", "4", "5", "6", "7"];
                for (tree, d) in m.core.memory().tree_diagnostics() {
                    let by_level = if matches!(self, Self::TreeCompactionReadBytes) { d.stats.compaction_read_bytes } else { d.stats.compaction_written_bytes };
                    // Level 0 is written by flushes, not by compaction.
                    for (level, n) in LEVELS.into_iter().zip(by_level).take(d.level_tables.len()).skip(1) {
                        sample(n, &[("tree", tree), ("level", level)]);
                    }
                }
            }
            Self::TreeLockWaits | Self::TreeLockWaitMicros | Self::TreeLockLongHolds => {
                for (tree, l) in m.core.memory().tree_lock_stats() {
                    let v = match self {
                        Self::TreeLockWaits => l.waits,
                        Self::TreeLockWaitMicros => l.wait_micros,
                        _ => l.long_holds,
                    };
                    sample(v, &[("tree", tree)]);
                }
            }
            Self::TreeBlockSizeBytes | Self::TreeCacheBytes | Self::TreeMemtableLimitBytes | Self::TreeLogPreallocBytes | Self::TreeSync | Self::TreeLz4 => {
                for (tree, o) in Self::tree_options_for(m) {
                    let v = match self {
                        Self::TreeBlockSizeBytes => o.block_size as u64,
                        Self::TreeCacheBytes => o.cache_bytes as u64,
                        Self::TreeMemtableLimitBytes => o.memtable_bytes as u64,
                        Self::TreeLogPreallocBytes => o.log_prealloc,
                        Self::TreeSync => u64::from(o.sync),
                        Self::TreeLz4 => u64::from(o.compression == "lz4"),
                        _ => unreachable!(),
                    };
                    sample(v, &[("tree", &tree)]);
                }
            }
            Self::MemtableUsedBytes => sample(m.core.memory().memtable_node().0, &[]),
            Self::MemtableBudgetBytes => {
                if let Some(b) = m.core.memory().memtable_node().1 {
                    sample(b, &[]);
                }
            }
            Self::DiskFreeBytes => {
                if let Some(d) = crate::sys_metrics::disk_stats(&m.data_dir) {
                    sample(d.free_bytes, &[]);
                }
            }
            Self::DiskTotalBytes => {
                if let Some(d) = crate::sys_metrics::disk_stats(&m.data_dir) {
                    sample(d.total_bytes, &[]);
                }
            }
            Self::ProcessResidentMemoryBytes => {
                if let Some(v) = crate::sys_metrics::process_stats().resident_memory_bytes {
                    sample(v, &[]);
                }
            }
            Self::ProcessOpenFds => {
                if let Some(v) = crate::sys_metrics::process_stats().open_fds {
                    sample(v, &[]);
                }
            }
            Self::ProcessMaxFds => {
                if let Some(v) = crate::sys_metrics::process_stats().max_fds {
                    sample(v, &[]);
                }
            }
            Self::RecallIndexResidentBytes => sample(m.core.memory().index_resident_bytes() as u64, &[]),
            Self::RecallIndexBudgetBytes => sample(m.core.memory().index_budget_bytes() as u64, &[]),
            Self::BackupLastTimestamp => {
                if let Some(b) = *m.backup.lock_ok() {
                    sample(b.timestamp_secs, &[]);
                }
            }
            Self::BackupLastResult => {
                if let Some(b) = *m.backup.lock_ok() {
                    sample(u64::from(b.ok), &[("result", "ok")]);
                    sample(u64::from(!b.ok), &[("result", "failed")]);
                }
            }
            Self::SqlQueries => sample(m.sql_queries.load(Ordering::Relaxed), &[]),
            Self::SqlErrors => sample(m.sql_errors.load(Ordering::Relaxed), &[]),
            Self::DliCalls => sample(m.dli_calls.load(Ordering::Relaxed), &[]),
            Self::DliErrors => sample(m.dli_errors.load(Ordering::Relaxed), &[]),
            Self::McpToolCalls => {
                for (tool, (calls, _)) in &*m.mcp_tools.lock_ok() {
                    sample(*calls, &[("tool", tool)]);
                }
            }
            Self::McpToolErrors => {
                for (tool, (_, errs)) in &*m.mcp_tools.lock_ok() {
                    sample(*errs, &[("tool", tool)]);
                }
            }
            Self::IndexLagCommits => {
                for l in m.index_lag(true) {
                    sample(l.commits, &[("index", &l.index), ("kind", l.kind)]);
                }
            }
            Self::IndexBuilding => {
                for l in m.index_lag(false) {
                    sample(u64::from(l.building), &[("index", &l.index), ("kind", l.kind)]);
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum I64Metric {
    ApiKeyExpiresIn,
    TlsCertExpiry,
    TlsChainNextExpiry,
    TlsCertExpiresIn,
    BackupLastSuccessAge,
}

impl I64Metric {
    pub(crate) const ALL: [Self; 5] =
        [Self::ApiKeyExpiresIn, Self::TlsCertExpiry, Self::TlsChainNextExpiry, Self::TlsCertExpiresIn, Self::BackupLastSuccessAge];

    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::ApiKeyExpiresIn => "oliviadb_api_key_expires_in_seconds",
            Self::TlsCertExpiry => "oliviadb_tls_cert_expiry_timestamp_seconds",
            Self::TlsChainNextExpiry => "oliviadb_tls_chain_next_expiry_timestamp_seconds",
            Self::TlsCertExpiresIn => "oliviadb_tls_cert_expires_in_seconds",
            Self::BackupLastSuccessAge => "oliviadb_backup_last_success_age_seconds",
        }
    }

    pub(crate) const fn always_emit_type(self) -> bool {
        matches!(self, Self::ApiKeyExpiresIn)
    }

    pub(crate) fn visit(self, m: &Metrics, mut sample: impl FnMut(i64, &[(&'static str, &str)])) {
        match self {
            Self::ApiKeyExpiresIn => {
                let now = unix_now();
                for k in m.api_keys_snapshot().iter() {
                    if let Some(e) = k.expires_ms {
                        let label = crate::auth::key_label(k).replace(['\\', '"', '\n'], "_");
                        sample(e / 1000 - now, &[("key", &label)]);
                    }
                }
            }
            Self::TlsCertExpiry => {
                if let Some(tls) = m.tls.read_ok().as_ref() {
                    sample(tls.expiry().leaf_secs, &[]);
                }
            }
            Self::TlsChainNextExpiry => {
                if let Some(tls) = m.tls.read_ok().as_ref()
                    && let Some(next) = tls.expiry().chain_next_secs
                {
                    sample(next, &[]);
                }
            }
            // The relative forms, for products whose queries cannot subtract from "now".
            Self::TlsCertExpiresIn => {
                if let Some(tls) = m.tls.read_ok().as_ref() {
                    let e = tls.expiry();
                    sample(e.chain_next_secs.map_or(e.leaf_secs, |c| c.min(e.leaf_secs)) - unix_now(), &[]);
                }
            }
            Self::BackupLastSuccessAge => {
                if let Some(t) = m.backup.lock_ok().and_then(|b| b.last_success_secs) {
                    sample((unix_now() - t as i64).max(0), &[]);
                }
            }
        }
    }
}

fn unix_now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Prometheus lines for the TLS certificate gauges of `tls` (reused by `HaListener` on a
/// standby whose `/metrics` has no active `App`; OliviaDB/oliviadb-enterprise#34).
pub(crate) fn render_tls_metrics(tls: &crate::CertReloader) -> String {
    use std::fmt::Write;
    let e = tls.expiry();
    let mut out = String::new();
    let _ = writeln!(out, "# TYPE {} gauge\n{} {}", I64Metric::TlsCertExpiry.name(), I64Metric::TlsCertExpiry.name(), e.leaf_secs);
    if let Some(next) = e.chain_next_secs {
        let _ = writeln!(out, "# TYPE {} gauge\n{} {next}", I64Metric::TlsChainNextExpiry.name(), I64Metric::TlsChainNextExpiry.name());
    }
    let left = e.chain_next_secs.map_or(e.leaf_secs, |c| c.min(e.leaf_secs)) - unix_now();
    let _ = writeln!(out, "# TYPE {} gauge\n{} {left}", I64Metric::TlsCertExpiresIn.name(), I64Metric::TlsCertExpiresIn.name());
    out
}

#[derive(Clone, Copy)]
pub(crate) enum F64Metric {
    TreeWriteAmplification,
    IndexLagSeconds,
    ProcessCpu,
    PitrArchiveLag,
    JwksAge,
    BackupLastDuration,
}

impl F64Metric {
    pub(crate) const ALL: [Self; 6] =
        [Self::TreeWriteAmplification, Self::IndexLagSeconds, Self::ProcessCpu, Self::PitrArchiveLag, Self::JwksAge, Self::BackupLastDuration];

    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::TreeWriteAmplification => "oliviadb_tree_write_amplification",
            Self::IndexLagSeconds => "oliviadb_index_lag_seconds",
            Self::ProcessCpu => "process_cpu_seconds_total",
            Self::PitrArchiveLag => "oliviadb_pitr_archive_lag_seconds",
            Self::JwksAge => "oliviadb_jwks_age_seconds",
            Self::BackupLastDuration => "oliviadb_backup_last_duration_seconds",
        }
    }

    pub(crate) const fn gauge(self) -> bool {
        !matches!(self, Self::ProcessCpu)
    }

    pub(crate) fn visit(self, m: &Metrics, mut sample: impl FnMut(f64, &[(&'static str, &str)])) {
        match self {
            Self::TreeWriteAmplification => {
                for (tree, d) in m.core.memory().tree_diagnostics() {
                    let flushed = d.stats.bytes_flushed;
                    let written = flushed + d.stats.bytes_compacted;
                    sample(if flushed == 0 { 0.0 } else { written as f64 / flushed as f64 }, &[("tree", tree)]);
                }
            }
            Self::IndexLagSeconds => {
                for l in m.index_lag(false) {
                    sample(l.seconds, &[("index", &l.index), ("kind", l.kind)]);
                }
            }
            Self::ProcessCpu => {
                if let Some(v) = crate::sys_metrics::process_stats().cpu_seconds_total {
                    sample(v, &[]);
                }
            }
            Self::PitrArchiveLag => {
                if let Some(s) = m.pitr_archive.snapshot() {
                    sample(s.lag_seconds, &[]);
                }
            }
            Self::JwksAge => {
                if let Some(r) = &m.jwks_remote {
                    sample(r.status().age_s.map_or(-1.0, |a| a.floor()), &[]);
                }
            }
            Self::BackupLastDuration => {
                if let Some(b) = *m.backup.lock_ok() {
                    sample(b.duration_secs, &[]);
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
    for id in I64Metric::ALL {
        let weak = Arc::downgrade(m);
        let collect = move |o: &dyn oliviadb_observe::otlp::AsyncInstrument<i64>| {
            if let Some(m) = weak.upgrade() {
                id.visit(&m, |value, labels| {
                    let attrs: Vec<_> = labels.iter().map(|(k, v)| KeyValue::new(*k, (*v).to_owned())).collect();
                    o.observe(value, &attrs);
                });
            }
        };
        meter.i64_observable_gauge(id.name()).with_callback(collect).build();
    }
    for id in F64Metric::ALL {
        let weak = Arc::downgrade(m);
        let collect = move |o: &dyn oliviadb_observe::otlp::AsyncInstrument<f64>| {
            if let Some(m) = weak.upgrade() {
                id.visit(&m, |value, labels| {
                    let attrs: Vec<_> = labels.iter().map(|(k, v)| KeyValue::new(*k, (*v).to_owned())).collect();
                    o.observe(value, &attrs);
                });
            }
        };
        if id.gauge() {
            meter.f64_observable_gauge(id.name()).with_callback(collect).build();
        } else {
            meter.f64_observable_counter(id.name()).with_callback(collect).build();
        }
    }
    let bounds = crate::native_metrics::BOUNDS_F64.to_vec();
    let _ = m.otel_http_duration.set(meter.f64_histogram("oliviadb_http_request_duration_seconds").with_boundaries(bounds.clone()).build());
    m.native.set_otel_duration(meter.f64_histogram("oliviadb_native_request_duration_seconds").with_boundaries(bounds.clone()).build());
    let _ = m.otel_sql_duration.set(meter.f64_histogram("oliviadb_sql_query_duration_seconds").with_boundaries(bounds.clone()).build());
    let _ = m.otel_dli_duration.set(meter.f64_histogram("oliviadb_dli_call_duration_seconds").with_boundaries(bounds).build());
}
