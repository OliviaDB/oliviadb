// SPDX-License-Identifier: Apache-2.0
//! Internal crate of OliviaDB; no stability guarantee. Use `oliviadb-embedded` (Rust) or a client library.
//!
//! OliviaDB network API: agent memory and layer-1 reads over HTTPS, REST/JSON with
//! server-sent events for watches. The contract is `spec/oliviadb-api.openapi.json`.
//!
//! Every request is authenticated ([`auth`]), turned into a session of the caller's
//! identity over the process's shared [`oliviadb_mcp::Core`], and served by the same tool code
//! as the MCP server ([`oliviadb_mcp::Server::call_tool`]): policies, masks, sealed handles,
//! the injection guard and the erasure confirmation are one implementation for both
//! transports. A [`Provider`] decides what a session sees beyond memory (an agent policy,
//! operational data through an agent view): the enterprise layer plugs the replica's
//! agent PSBs in there.
//!
//! Errors are RFC 9457 problem documents (`application/problem+json`) with a
//! `retryable` member. TLS is 1.3 only; plain HTTP is accepted only on a loopback
//! address (development).

// rustls 0.23.48 deprecates the ring provider constructor (no post-quantum key exchange); the
// ring provider is chosen on purpose, so the warning is allowed in this file.
#![allow(deprecated)]

/// A line on standard error that never panics: `eprintln!` panics when the write fails (a log
/// pipe whose reader is gone gives `EPIPE`), and a panic in a request, the maintenance task or
/// the main thread would end work silently. A failed log write is dropped.
#[macro_export]
macro_rules! elog {
    ($($arg:tt)*) => {{
        use ::std::io::Write as _;
        let _ = writeln!(::std::io::stderr().lock(), $($arg)*);
    }};
}

mod audit_file;
pub mod auth;
mod bulk;
pub mod cdc;
pub mod cert_expiry;
pub mod config;
pub mod console;
pub mod dli;
pub mod dli_programs;
mod dli_who;
pub mod drain;
pub mod health;
pub mod history;
pub mod indexadvice;
mod inputs;
mod json_ints;
pub mod layouts;
pub mod limits;
pub mod mcp;
pub mod mem0;
mod memory_view;
pub mod memquery;
pub mod models;
pub mod models_external;
pub mod native;
mod native_metrics;
mod observability;
pub mod openapi;
pub mod pitr;
mod reorg;
pub mod reports;
pub mod resp;
mod shape;
pub mod sql;
pub mod start;
mod sys_metrics;
#[cfg(feature = "test-hooks")]
pub mod testhooks;
pub mod typestats;
pub mod wire;

use auth::{AuthConfig, Caller};
use bytes::Bytes;
use http_body_util::{BodyExt, Full, StreamBody, combinators::BoxBody};
use hyper::body::{Frame, Incoming};
use hyper::{Request, Response};
use oliviadb_core::sync::RwLockExt;
use oliviadb_mcp::{Core, Server};
use oliviadb_memory::sync::MutexExt;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

pub type Body = BoxBody<Bytes, Infallible>;

/// The OpenAPI document of this API: a copy of `spec/oliviadb-api.openapi.json` kept inside the crate, so that the published crate
/// builds without the repository around it; `tests/openapi.rs` checks that the two are the
/// generated document.
pub const OPENAPI: &str = include_str!("../openapi/oliviadb-api.openapi.json");

/// Largest request body accepted.
pub const MAX_BODY: usize = 1 << 20;

/// What a session of a caller sees beyond memory.
pub trait Provider: Send + Sync {
    /// The session for an authenticated caller (attach an agent policy, operational data,
    /// ...). The default: memory only, no restricting policy.
    fn session(&self, core: &Arc<Core>, caller: &Caller) -> Result<Server, String> {
        Ok(Server::session(core.clone(), caller.identity.clone()))
    }

    /// An operator report (`GET /v1/admin/stats`, `GET /v1/admin/check`; callers with the
    /// admin profile): `None` when this provider has no report by that name.
    fn report(&self, _name: &str) -> Option<Result<Value, String>> {
        None
    }

    /// What this node's reads can give, for the consistency of access profiles: a
    /// single node or a primary is the leader; a replica says it is a follower and its
    /// lag when it knows it.
    fn freshness(&self) -> oliviadb_schema::guard::Freshness {
        oliviadb_schema::guard::Freshness::LEADER
    }

    /// A number that changes whenever the operational data this provider's sessions read
    /// changes (a source's version), so that event streams wake only then; `None` (the
    /// default for a provider with data): unknown, the streams look at every interval.
    fn change_mark(&self) -> Option<u64> {
        None
    }
}

/// What this server can do, by name (spec/native-protocol.md 4.12): a client reads the list before it
/// sends an option an older server would refuse or ignore. `GET /v1/capabilities` answers it over HTTP,
/// READY's `features` option over the native protocol.
pub const FEATURES: &[&str] = &[
    "asof.time",
    "catalog.fields",
    "catalog.native",
    "errors.provenance",
    "keys.auto",
    "limits",
    "list.desc",
    "list.from",
    "txn.aggregate-version",
    "txn.conditions",
    "txn.idempotency",
    "txn.idempotency-lookup",
    "txn.require",
    "txn.condition-of",
    "errors.conflicts",
    "read.fetch",
    "txn.returning",
    "versions.string",
    "watch.caught-up",
    "watch.start-ack",
];

/// What one transaction may hold (spec `server-limits.md` 7): the bound on records of a
/// `txn scope cross` profile without `max`, the bound on records whatever the profile says,
/// and the bytes it writes. Over any: 413 `txn-too-large`, nothing written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TxnLimits {
    pub default_records: u32,
    pub max_records: u32,
    pub max_bytes: usize,
}

impl Default for TxnLimits {
    fn default() -> Self {
        TxnLimits { default_records: 100, max_records: 256, max_bytes: 4 << 20 }
    }
}

/// The access profiles a server enforces (`spec/schema.md` 6).
pub struct AccessProfiles {
    pub profiles: oliviadb_schema::guard::Profiles,
    /// A staging server: profiles in observe mode are honoured, and a caller without a
    /// profile is let through and recorded. In production observe mode is refused and
    /// a caller without a profile reads no data.
    pub staging: bool,
    /// The transactions' limits.
    pub txn: TxnLimits,
}

impl AccessProfiles {
    /// What `schema check` would refuse in this schema were it new, one line each: served as it is.
    pub fn warnings(&self) -> Vec<String> {
        oliviadb_schema::check::deploy_problems(&self.profiles.schema).into_iter().map(|p| p.msg).collect()
    }

    pub fn new(schema: oliviadb_schema::Schema, staging: bool) -> Result<AccessProfiles, String> {
        let profiles = oliviadb_schema::guard::Profiles::new(schema);
        if !staging && let Some(p) = profiles.observing().first() {
            return Err(format!("profile {p} is in observe mode, which a production server refuses (set \"environment\": \"staging\")"));
        }
        Ok(AccessProfiles { profiles, staging, txn: TxnLimits::default() })
    }

    /// The server's transaction limits and its kill switch for transactions across
    /// records (spec `server-limits.md` 7, `spec/schema.md` 6.2): with `cross_txn` false a
    /// service or agent profile that says `txn scope cross` keeps the server from starting,
    /// as does a profile whose `max N records` is over `max_records`.
    pub fn with_txn(mut self, limits: TxnLimits, cross_txn: bool) -> Result<AccessProfiles, String> {
        use oliviadb_schema::ir::PrincipalKind;
        if !cross_txn && self.profiles.schema.profiles.iter().any(|p| p.cross_aggregate && p.txn_inferred) {
            // Nobody wrote `cross`: with the kill switch on, such a profile stays one aggregate.
            let mut schema = self.profiles.schema.clone();
            for p in schema.profiles.iter_mut().filter(|p| p.txn_inferred) {
                p.cross_aggregate = false;
            }
            self.profiles = oliviadb_schema::guard::Profiles::new(schema);
        }
        for p in &self.profiles.schema.profiles {
            if !cross_txn && p.cross_aggregate && p.kind != PrincipalKind::Program {
                return Err(format!("profile {} says txn scope cross, which this server's configuration turns off (\"cross_txn\": false)", p.name));
            }
            if let Some(m) = p.txn_max_records
                && m > limits.max_records
            {
                return Err(format!(
                    "profile {}: txn scope cross max {m} records is over this server's txn_limits.max_records ({})",
                    p.name, limits.max_records
                ));
            }
        }
        self.txn = limits;
        Ok(self)
    }

    /// The guard of a caller: its profile, or an empty one (nothing granted).
    pub fn guard(&self, principal: &str) -> Arc<oliviadb_schema::guard::Guard> {
        self.profiles.for_principal(principal).unwrap_or_else(|| {
            let mut p = oliviadb_schema::ir::Profile::new("(no profile)", oliviadb_schema::ir::PrincipalKind::Service, principal);
            p.observe = self.staging;
            Arc::new(oliviadb_schema::guard::Guard::new(&self.profiles.schema, p))
        })
    }
}

/// Memory only.
pub struct MemoryOnly;

impl Provider for MemoryOnly {
    /// No operational data: only the memory changes.
    fn change_mark(&self) -> Option<u64> {
        Some(0)
    }
}

#[derive(Default)]
struct HttpMetrics {
    by_route: BTreeMap<(&'static str, u16), u64>,
    durations: BTreeMap<&'static str, native_metrics::HistBins>,
}

#[derive(Clone, Copy)]
pub(crate) struct BackupStatus {
    pub(crate) timestamp_secs: u64,
    pub(crate) duration_secs: f64,
    pub(crate) ok: bool,
    /// When the last successful one ended: a failed attempt keeps it.
    pub(crate) last_success_secs: Option<u64>,
}

pub(crate) struct Metrics {
    http: Mutex<HttpMetrics>,
    otel_http_duration: std::sync::OnceLock<oliviadb_observe::otlp::Histogram<f64>>,
    in_flight: AtomicU64,
    /// Looks of event streams at their watch or change position.
    stream_polls: AtomicU64,
    http_changes: AtomicU64,
    native: Arc<native_metrics::NativeMetrics>,
    /// Nodes hidden and removed because they expired (spec/schema.md 4.12).
    expiry: Arc<native::expiry::ExpiryStats>,
    /// Looks of the streams' notifier at the change mark, and the times it woke the streams.
    notifier_looks: AtomicU64,
    notifier_wakes: AtomicU64,
    txn: Mutex<TxnMetrics>,
    type_stats: typestats::History,
    usage: indexadvice::Usage,
    sql_queries: AtomicU64,
    sql_errors: AtomicU64,
    sql_duration: Mutex<native_metrics::HistBins>,
    otel_sql_duration: std::sync::OnceLock<oliviadb_observe::otlp::Histogram<f64>>,
    dli_calls: AtomicU64,
    dli_errors: AtomicU64,
    dli_duration: Mutex<native_metrics::HistBins>,
    otel_dli_duration: std::sync::OnceLock<oliviadb_observe::otlp::Histogram<f64>>,
    mcp_tools: Mutex<BTreeMap<&'static str, (u64, u64)>>,
    backup: Mutex<Option<BackupStatus>>,
    // Shared handles so `/metrics` and OTLP callbacks read the exact same live state.
    core: Arc<Core>,
    data_dir: std::path::PathBuf,
    pitr_archive: Arc<pitr::ArchiveStatus>,
    keys: Arc<std::sync::RwLock<Option<Arc<Vec<auth::ApiKey>>>>>,
    initial_keys: Vec<auth::ApiKey>,
    key_reloads: Arc<AtomicU64>,
    key_reload_failures: Arc<AtomicU64>,
    jwks_remote: Option<Arc<auth::RemoteJwks>>,
    jwks_file_cache: Option<auth::JwksCache>,
    audit_enabled: std::sync::atomic::AtomicBool,
    audit_health: Arc<AuditHealth>,
    dli: std::sync::RwLock<Option<Arc<dli::Dli>>>,
    tls: std::sync::RwLock<Option<Arc<CertReloader>>>,
    /// The native data plane, for what is read from it at a scrape.
    native_data: std::sync::OnceLock<Arc<native::Native>>,
}

impl Metrics {
    #[allow(clippy::too_many_arguments)]
    fn new(
        core: Arc<Core>,
        pitr_archive: Arc<pitr::ArchiveStatus>,
        keys: Arc<std::sync::RwLock<Option<Arc<Vec<auth::ApiKey>>>>>,
        initial_keys: Vec<auth::ApiKey>,
        key_reloads: Arc<AtomicU64>,
        key_reload_failures: Arc<AtomicU64>,
        jwks_remote: Option<Arc<auth::RemoteJwks>>,
        jwks_file_cache: Option<auth::JwksCache>,
        audit_health: Arc<AuditHealth>,
    ) -> Self {
        let data_dir = core.memory().with_tree(true, |db| std::path::PathBuf::from(db.dir()));
        Self {
            http: Mutex::default(),
            otel_http_duration: std::sync::OnceLock::new(),
            in_flight: AtomicU64::new(0),
            stream_polls: AtomicU64::new(0),
            http_changes: AtomicU64::new(0),
            native: Arc::default(),
            expiry: Arc::default(),
            notifier_looks: AtomicU64::new(0),
            notifier_wakes: AtomicU64::new(0),
            txn: Mutex::default(),
            type_stats: typestats::History::default(),
            usage: indexadvice::Usage::default(),
            sql_queries: AtomicU64::new(0),
            sql_errors: AtomicU64::new(0),
            sql_duration: Mutex::default(),
            otel_sql_duration: std::sync::OnceLock::new(),
            dli_calls: AtomicU64::new(0),
            dli_errors: AtomicU64::new(0),
            dli_duration: Mutex::default(),
            otel_dli_duration: std::sync::OnceLock::new(),
            mcp_tools: Mutex::default(),
            backup: Mutex::default(),
            core,
            data_dir,
            pitr_archive,
            keys,
            initial_keys,
            key_reloads,
            key_reload_failures,
            jwks_remote,
            jwks_file_cache,
            audit_enabled: std::sync::atomic::AtomicBool::new(false),
            audit_health,
            dli: std::sync::RwLock::new(None),
            tls: std::sync::RwLock::new(None),
            native_data: std::sync::OnceLock::new(),
        }
    }

    /// The lag of the asynchronous indexes ([`native::Native::index_lag`]).
    pub(crate) fn index_lag(&self, count: bool) -> Vec<native::lag::Lag> {
        self.native_data.get().map_or_else(Vec::new, |n| n.index_lag(count))
    }

    #[inline]
    pub(crate) fn record_http(&self, route: &'static str, status: u16, elapsed: std::time::Duration) {
        {
            let mut h = self.http.lock_ok();
            *h.by_route.entry((route, status)).or_insert(0) += 1;
            h.durations.entry(route).or_default().record(elapsed);
        }
        if let Some(h) = self.otel_http_duration.get() {
            h.record(elapsed.as_secs_f64(), &[oliviadb_observe::otlp::KeyValue::new("route", route)]);
        }
    }

    pub(crate) fn record_sql(&self, ok: bool, elapsed: std::time::Duration) {
        self.sql_queries.fetch_add(1, Ordering::Relaxed);
        if !ok {
            self.sql_errors.fetch_add(1, Ordering::Relaxed);
        }
        self.sql_duration.lock_ok().record(elapsed);
        if let Some(h) = self.otel_sql_duration.get() {
            h.record(elapsed.as_secs_f64(), &[]);
        }
    }

    pub(crate) fn record_dli(&self, ok: bool, elapsed: std::time::Duration) {
        self.dli_calls.fetch_add(1, Ordering::Relaxed);
        if !ok {
            self.dli_errors.fetch_add(1, Ordering::Relaxed);
        }
        self.dli_duration.lock_ok().record(elapsed);
        if let Some(h) = self.otel_dli_duration.get() {
            h.record(elapsed.as_secs_f64(), &[]);
        }
    }

    pub(crate) fn record_mcp_tool(&self, tool: &'static str, is_error: bool) {
        let mut m = self.mcp_tools.lock_ok();
        let entry = m.entry(tool).or_insert((0, 0));
        entry.0 += 1;
        if is_error {
            entry.1 += 1;
        }
    }

    pub(crate) fn record_backup(&self, duration: std::time::Duration, ok: bool) {
        let timestamp_secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let mut backup = self.backup.lock_ok();
        let last_success_secs = if ok { Some(timestamp_secs) } else { backup.and_then(|b| b.last_success_secs) };
        *backup = Some(BackupStatus { timestamp_secs, duration_secs: duration.as_secs_f64(), ok, last_success_secs });
    }

    pub(crate) fn api_keys_snapshot(&self) -> Arc<Vec<auth::ApiKey>> {
        match &*self.keys.read_ok() {
            Some(k) => k.clone(),
            None => Arc::new(self.initial_keys.clone()),
        }
    }
}

/// Committed transactions, by one record (`[0]`) or several (`[1]`), and refused ones by
/// status (spec `server-limits.md` 7, "Metrics").
#[derive(Default)]
struct TxnMetrics {
    commits: [u64; 2],
    attempts: [u64; 2],
    pessimistic: [u64; 2],
    records: u64,
    refused: BTreeMap<u16, u64>,
}

impl App {
    /// Count a committed transaction of `records` records with its report.
    pub(crate) fn count_txn(&self, records: usize, rep: &oliviadb_core::otx::TxReport) {
        let mut m = self.metrics.txn.lock_ok();
        let i = usize::from(records > 1);
        m.commits[i] += 1;
        m.attempts[i] += u64::from(rep.attempts);
        m.pessimistic[i] += u64::from(rep.pessimistic);
        if records > 1 {
            m.records += records as u64;
        }
    }

    /// Count a transaction refused by a scope, a bound or a limit.
    pub(crate) fn count_txn_refused(&self, status: u16) {
        *self.metrics.txn.lock_ok().refused.entry(status).or_insert(0) += 1;
    }

    /// Whether an audit sink is configured.
    pub(crate) fn has_audit(&self) -> bool {
        self.audit.is_some()
    }

    /// The audit entry of a committed transaction that wrote several records.
    pub(crate) fn audit_txn(&self, mut entry: Value) {
        // Every line has a `protocol` (docs/operations.md, "The audit log"): the event lines of the
        // native aggregate API (`txn`, `proposal.*`) are `native`, the operator's view of an
        // agent's memory (`memory.view`) a `http` route (OliviaDB/oliviadb#290).
        if entry.get("protocol").is_none() {
            let protocol = match entry["event"].as_str().unwrap_or("") {
                "memory.view" => "http",
                _ if ARRIVED_BY_HTTP.get() => "http",
                _ => "native",
            };
            entry["protocol"] = json!(protocol);
        }
        if let Some(a) = &self.audit {
            let mut w = a.lock_ok();
            self.audit_health.write(&mut **w, &entry);
        }
    }
}

/// Whether the audit log can be written: the write errors counted, the last one told on
/// standard error (at most one line in ten seconds), and under `audit_fail: "closed"` the
/// refusal of requests while the last write failed.
#[derive(Default)]
pub struct AuditHealth {
    errors: AtomicU64,
    /// Whether the last write failed (cleared by the next one that succeeds).
    failing: std::sync::atomic::AtomicBool,
    closed: std::sync::atomic::AtomicBool,
    /// Whether the last write left part of a line: the next one starts on a new line.
    torn: std::sync::atomic::AtomicBool,
    last_log_ms: AtomicU64,
    last_probe_ms: AtomicU64,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

impl AuditHealth {
    /// Write one line and flush it; a failure is counted and told (rate limited).
    ///
    /// The line is built in memory and handed over in one `write_all`, so a full volume cuts
    /// it at most once; after a failure the next entry starts on a new line, so the cut one
    /// (an unparsable fragment) is not glued to a good entry (#282).
    fn write(&self, w: &mut dyn std::io::Write, line: &dyn std::fmt::Display) -> bool {
        let mut buf = String::new();
        if self.torn.load(Ordering::Relaxed) {
            buf.push('\n');
        }
        buf.push_str(&line.to_string());
        buf.push('\n');
        let written = w.write_all(buf.as_bytes());
        self.torn.store(written.is_err(), Ordering::Relaxed);
        match written.and_then(|()| w.flush()) {
            Ok(()) => {
                self.failing.store(false, Ordering::Relaxed);
                true
            }
            Err(e) => {
                self.failed(&e);
                false
            }
        }
    }

    /// Count a failure and tell it (rate limited).
    fn failed(&self, e: &std::io::Error) {
        let n = self.errors.fetch_add(1, Ordering::Relaxed) + 1;
        self.failing.store(true, Ordering::Relaxed);
        let now = now_ms();
        let last = self.last_log_ms.load(Ordering::Relaxed);
        if (last == 0 || now.saturating_sub(last) >= 10_000) && self.last_log_ms.compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed).is_ok() {
            let mode = if self.closed.load(Ordering::Relaxed) { "requests are refused (audit_fail: closed)" } else { "requests go on (audit_fail: open)" };
            elog!("oliviadb-server: ERROR: the audit log cannot be written ({e}); {n} audit writes failed so far; {mode}");
        }
    }

    /// The audit entries that could not be written since the start.
    pub fn errors(&self) -> u64 {
        self.errors.load(Ordering::Relaxed)
    }
}

type SqlReloadFn = Box<dyn Fn(&Value, &std::path::Path) -> Result<Box<dyn FnOnce()>, String> + Send + Sync>;

pub(crate) enum SqlReload {
    BuiltIn(Box<sql::Reload>),
    Custom(SqlReloadFn),
}

impl SqlReload {
    fn prepare(&self, section: &Value, base: &std::path::Path) -> Result<Box<dyn FnOnce()>, String> {
        match self {
            SqlReload::BuiltIn(r) => r.prepare(section, base),
            SqlReload::Custom(f) => f(section, base),
        }
    }
}

pub struct App {
    /// Requests in work and the refusal of new ones while the server shuts down (`drain`).
    pub drain: Arc<drain::Drain>,
    pub core: Arc<Core>,
    /// Seals a `next` that must not name what it stopped on (spec/native-protocol.md 4.6):
    /// derived from the master key, so it is good after a restart and on the other node.
    pub(crate) cursor_key: [u8; 32],
    /// The authentication the server started with. The API keys in force are [`App::api_keys`]:
    /// a reload replaces them.
    pub auth: AuthConfig,
    /// The API keys a reload put in force; None until the first reload, when `auth.api_keys`
    /// are the keys in force.
    keys: Arc<std::sync::RwLock<Option<Arc<Vec<auth::ApiKey>>>>>,
    /// The configuration file a reload reads the API keys from.
    config_path: Option<std::path::PathBuf>,
    /// The `jwt` block of that file at start: a reload does not read a new one into force.
    /// The certificate and key files of the server's `tls`, which a reload reads again.
    tls_files: std::sync::OnceLock<(std::path::PathBuf, std::path::PathBuf)>,
    /// The SQL listeners whose users a reload reads again.
    /// Reload hooks of the SQL listeners (`oliviadb-server`'s own and any registered by an
    /// embedding binary via [`App::add_sql_reload`]).
    pub(crate) sql_reloads: Mutex<Vec<SqlReload>>,
    jwt_at_start: Option<Value>,
    config_at_start: Option<serde_json::Map<String, Value>>,
    /// Reloads of the API keys: done, and refused (the old keys stayed).
    key_reloads: Arc<std::sync::atomic::AtomicU64>,
    key_reload_failures: Arc<std::sync::atomic::AtomicU64>,
    pub provider: Arc<dyn Provider>,
    metrics: Arc<Metrics>,
    pub observe: oliviadb_observe::Observe,
    hot: Option<observability::Hot>,
    /// One JSON line per request (identity, route, status, trace).
    audit: Option<Arc<Mutex<Box<dyn std::io::Write + Send>>>>,
    audit_path: Option<std::path::PathBuf>,
    /// The audit log's write errors (`/v1/admin/stats`, `/metrics`) and `audit_fail`.
    pub audit_health: Arc<AuditHealth>,
    /// The server's own PITR archive schedule (`pitr_archive`).
    pub pitr_archive: Arc<pitr::ArchiveStatus>,
    /// Access profiles enforced on data calls.
    pub access: Option<Arc<AccessProfiles>>,
    /// How often watch streams look for changes.
    pub watch_interval: std::time::Duration,
    /// The native data plane: aggregates of the schema served under profiles.
    pub native: Option<Arc<native::Native>>,
    /// The test-only fault hooks, in a build with the feature `test-hooks` started with
    /// `--test-hooks` (docs/test-hooks.md).
    #[cfg(feature = "test-hooks")]
    pub test_hooks: Option<Arc<testhooks::Hooks>>,
    external_native: bool,
    /// Whether this binary serves native aggregates (`false` on `oliviadb-agent-server`, so
    /// `/v1/capabilities` does not advertise `txn.*`/`list.*` features that answer 404;
    /// OliviaDB/oliviadb-enterprise#49).
    serves_native: bool,
    /// An engine inside its caller's process, with no configuration a refusal could name.
    pub(crate) embedded: bool,
    /// Decides how far history is released ([`App::set_history`]).
    history: Option<Arc<oliviadb_core::retention::Keeper>>,
    /// The time before which the keeper released nothing when it was attached.
    history_from_ms: Option<u64>,
    reorg: reorg::Jobs,
    /// Waits before answering failed authentications, per address (both listeners).
    pub backoff: Arc<wire::Backoff>,
    /// The DL/I databases served read only (`GET /v1/dli/...`), when configured.
    pub dli: Option<Arc<dli::Dli>>,
    /// Whether MCP sessions get the data tools ([`mcp::DataTools`]; `mcp_data`, default true).
    pub mcp_data: bool,
    /// The tool groups of MCP sessions (`mcp_tools`; `None`: all).
    pub mcp_tools: Option<oliviadb_mcp::ToolGroups>,
    /// Principals (tenant, principal) whose API keys say `"mcp_data": false`: their MCP
    /// sessions get memory and agent state only, whatever the server-wide `mcp_data` says.
    pub mcp_data_off: std::collections::HashSet<(String, String)>,
    /// Whether the proposals routes and tools are on (`proposals`, default true).
    pub proposals: bool,
    /// `audit_proposal_text: "redacted"`: proposal free text (reason, decision, error) is kept out
    /// of the audit log; its length and a keyed digest (HMAC-SHA-256 under `audit_digest_key`) are
    /// written instead.
    pub audit_proposal_redacted: bool,
    /// The key of that digest. The server binary derives it from the data directory's `master.key`
    /// (so it is the same after a restart and never written to the log); an `App` built in a
    /// process starts with a random key of its own.
    pub audit_digest_key: [u8; 32],
    /// The limits every `memory_query` runs under (`memory_query` in the configuration).
    pub memory_query: oliviadb_sql::exec::Limits,
    /// The trusted HTTP origin of this server, derived from its configured public URL.
    pub mcp_origin: Option<String>,
    /// Open event streams (`/v1/watches/{id}/events`, `/v1/changes` as SSE).
    pub streams: StreamLimits,
    /// The HTTP listener's connection limits and deadlines (spec `server-limits.md` 8).
    pub http: limits::HttpLimits,
    open_streams: Arc<Mutex<HashMap<String, usize>>>,
    /// Request rates per client address and per caller (`http_limits`, spec server-limits.md 8).
    rates_by_address: limits::Rates<std::net::IpAddr>,
    rates_by_caller: limits::Rates<String>,
    /// Places in the blocking pool (`http_limits.max_blocking`), made at the first request.
    blocking: std::sync::OnceLock<Arc<tokio::sync::Semaphore>>,
    /// The one notifier of the event streams ([`App::changes`]), started with the first stream.
    ticker: std::sync::OnceLock<tokio::sync::watch::Receiver<u64>>,
    /// Why this server is not ready yet though it serves ([`App::finish_erasures_in_background`]):
    /// `/readyz` answers 503, retryable, while set.
    startup_unready: std::sync::RwLock<Option<String>>,
}

/// Event streams a server keeps open (spec `server-limits.md`, "Event streams"): one more is
/// answered 429.
#[derive(Clone, Debug)]
pub struct StreamLimits {
    pub max_total: usize,
    pub max_per_principal: usize,
}

impl Default for StreamLimits {
    fn default() -> Self {
        StreamLimits { max_total: 256, max_per_principal: 8 }
    }
}

/// The slot of a change stream of a native connection: the connection takes it at CANCEL, the
/// stream's task gives it back otherwise.
pub(crate) type SharedSlot = Arc<Mutex<Option<StreamSlot>>>;

/// A place among the open streams, given back when the stream ends.
pub(crate) struct StreamSlot {
    open: Arc<Mutex<HashMap<String, usize>>>,
    who: String,
}

impl Drop for StreamSlot {
    fn drop(&mut self) {
        let mut o = self.open.lock_ok();
        if let Some(n) = o.get_mut(&self.who) {
            *n -= 1;
            if *n == 0 {
                o.remove(&self.who);
            }
        }
    }
}

/// The credential a long-lived connection or stream authenticated with, checked again as it
/// goes on: a key that expired or was removed by a reload, a token past its `exp` (or whose
/// signing key left the key set), ends the connection or stream with 401 as a new request
/// would get. The check runs at most every `RECHECK` (a token's signature is verified each
/// time).
#[derive(Debug, Clone)]
pub struct Credential {
    header: String,
    /// The end user's token of a request made on behalf of a principal (`OliviaDB-On-Behalf-Of`).
    on_behalf: Option<String>,
    last: std::time::Instant,
}

impl Credential {
    const RECHECK: std::time::Duration = std::time::Duration::from_millis(250);

    /// The credential as the `Authorization` header value.
    pub fn new(header: String) -> Credential {
        Credential { header, on_behalf: None, last: std::time::Instant::now() }
    }

    /// The credential of a stream opened on behalf of an end user: the service's key and the
    /// end user's token are both checked again.
    pub fn on_behalf(mut self, token: Option<String>) -> Credential {
        self.on_behalf = token;
        self
    }

    /// Whether the credential still authenticates now (at most every `RECHECK`).
    pub fn check(&mut self, app: &App) -> Result<(), auth::Unauthorized> {
        if self.last.elapsed() < Self::RECHECK {
            return Ok(());
        }
        self.last = std::time::Instant::now();
        let service = app.authenticate(Some(&self.header))?;
        match &self.on_behalf {
            Some(t) => app.acting(&service, Some(t)).map(|_| ()).map_err(|e| auth::Unauthorized(e.why)),
            None => Ok(()),
        }
    }
}

impl App {
    /// A place for one more event stream of `caller`, or 429. The place comes back when a stream
    /// ends, so the refusal is retryable (spec server-limits.md section 2).
    fn stream_slot(&self, caller: &Caller) -> Result<StreamSlot, Problem> {
        let who = format!("{}/{}", caller.identity.tenant, caller.identity.principal);
        let full = |detail: String| Problem { retryable: true, ..Problem::new(429, "too-many-requests", detail) };
        let mut o = self.open_streams.lock_ok();
        let total: usize = o.values().sum();
        if total >= self.streams.max_total {
            return Err(full(format!("{total} event streams are open on this server (at most {})", self.streams.max_total)));
        }
        let n = o.entry(who.clone()).or_insert(0);
        if *n >= self.streams.max_per_principal {
            return Err(full(format!("{n} event streams of this principal are open (at most {})", self.streams.max_per_principal)));
        }
        *n += 1;
        Ok(StreamSlot { open: self.open_streams.clone(), who })
    }
}

/// The refusal of a token that was not judged (see [`auth::Unauthorized::status`]).
pub(crate) fn unjudged(why: String) -> Problem {
    let mut p = Problem::new(503, "unavailable", why);
    p.retryable = true;
    p
}

impl App {
    pub fn new(core: Arc<Core>, auth: AuthConfig, provider: Arc<dyn Provider>) -> App {
        if !core.has_confirm_base() {
            core.set_confirm_base("/v1/admin/confirmations/");
        }
        let keys: Arc<std::sync::RwLock<Option<Arc<Vec<auth::ApiKey>>>>> = Arc::new(std::sync::RwLock::new(None));
        let key_reloads = Arc::new(AtomicU64::new(0));
        let key_reload_failures = Arc::new(AtomicU64::new(0));
        let audit_health = Arc::new(AuditHealth::default());
        let pitr_archive = Arc::new(pitr::ArchiveStatus::default());
        auth.fetch_keys_in_background();
        let jwks_remote = auth.jwt.as_ref().and_then(|j| j.jwks_remote.clone());
        let jwks_file_cache = auth.jwt.as_ref().filter(|j| j.jwks_file.is_some()).map(|j| j.jwks_cache.clone());
        let metrics = Arc::new(Metrics::new(
            core.clone(),
            pitr_archive.clone(),
            keys.clone(),
            auth.api_keys.clone(),
            key_reloads.clone(),
            key_reload_failures.clone(),
            jwks_remote,
            jwks_file_cache,
            audit_health.clone(),
        ));
        App {
            drain: Default::default(),
            cursor_key: core.memory().derived_key("oliviadb sealed listing cursor"),
            core,
            keys,
            config_path: None,
            tls_files: Default::default(),
            sql_reloads: Default::default(),
            jwt_at_start: None,
            config_at_start: None,
            key_reloads,
            key_reload_failures,
            auth,
            provider,
            metrics,
            observe: Default::default(),
            hot: None,
            audit: None,
            audit_path: None,
            audit_health,
            pitr_archive,
            access: None,
            watch_interval: std::time::Duration::from_millis(250),
            native: None,
            #[cfg(feature = "test-hooks")]
            test_hooks: None,
            external_native: false,
            serves_native: true,
            embedded: false,
            history: None,
            history_from_ms: None,
            reorg: Default::default(),
            backoff: Default::default(),
            dli: None,
            mcp_data: true,
            mcp_tools: None,
            mcp_data_off: Default::default(),
            proposals: true,
            audit_proposal_redacted: false,
            audit_digest_key: oliviadb_memory::crypto::random(),
            memory_query: memquery::SqlEngine::default().limits,
            mcp_origin: None,
            streams: StreamLimits::default(),
            http: limits::HttpLimits::default(),
            open_streams: Arc::new(Mutex::new(HashMap::new())),
            rates_by_address: limits::Rates::default(),
            rates_by_caller: limits::Rates::default(),
            blocking: std::sync::OnceLock::new(),
            ticker: std::sync::OnceLock::new(),
            startup_unready: std::sync::RwLock::new(None),
        }
    }

    /// Remove, beside the callers, what is left of the erasures of agent memory that a stop had
    /// interrupted, once [`oliviadb_memory::Memory::prepare_interrupted_erasures`] has run.
    /// `/readyz` answers 503 with the reason until none is left; one that fails is tried again.
    /// It counts as a write in work: a stop of the server waits for its current step only.
    pub fn finish_erasures_in_background(self: &Arc<App>, log: impl Fn(&str) + Send + 'static) -> Result<(), String> {
        let app = self.clone();
        let set = |app: &App, why: Option<&str>| *app.startup_unready.write_ok() = why.map(String::from);
        set(&app, Some("finishing an interrupted erasure"));
        std::thread::Builder::new()
            .name("erasures".into())
            .spawn(move || {
                let mut pause = std::time::Duration::from_secs(1);
                loop {
                    {
                        let Some(_working) = app.drain.enter(true) else { return };
                        match app.core.memory().finish_interrupted_erasures_until(&log, &|| app.drain.draining()) {
                            Ok(0) => break,
                            Ok(_) => {}
                            Err(e) => log(&format!("interrupted erasures: {e}")),
                        }
                    }
                    set(&app, Some("an interrupted erasure could not be finished yet; it is tried again (see the server's log)"));
                    std::thread::sleep(pause);
                    pause = (pause * 2).min(std::time::Duration::from_secs(60));
                }
                set(&app, None);
            })
            .map(|_| ())
            .map_err(|e| format!("the thread that finishes erasures: {e}"))
    }

    /// Use the same counters for Prometheus and OTLP. Call once before serving.
    pub fn with_observability(mut self, otlp: &oliviadb_observe::otlp::Otlp) -> App {
        self.observe = otlp.observe.clone();
        if let Some(provider) = &otlp.meter_provider {
            observability::register_metrics(&self.metrics, provider);
        }
        self
    }

    /// Enable bounded, in-memory hot aggregate and key counters.
    pub fn with_hot_profiling(mut self) -> App {
        self.hot = Some(observability::Hot::new());
        self
    }

    /// The configuration file a reload (`SIGHUP`, `POST /v1/admin/reload`) reads the API keys from.
    pub fn with_config_path(self, p: std::path::PathBuf) -> App {
        let at_start = config::FileAsRead::read(&p);
        self.with_config_read(p, &at_start)
    }

    /// [`App::with_config_path`] with what the file held when the process started, for an
    /// application built later than that: a `jwt` block (or another part read at start only)
    /// changed in between is then reported by the next reload.
    pub fn with_config_read(mut self, p: std::path::PathBuf, at_start: &config::FileAsRead) -> App {
        self.jwt_at_start = at_start.jwt.clone();
        self.config_at_start = at_start.sections.clone();
        self.config_path = Some(p);
        self
    }

    /// The API keys in force now.
    pub fn api_keys(&self) -> Arc<Vec<auth::ApiKey>> {
        match &*self.keys.read_ok() {
            Some(k) => k.clone(),
            None => Arc::new(self.auth.api_keys.clone()),
        }
    }

    /// Authenticate from an `Authorization` header against the keys in force now.
    pub fn authenticate(&self, header: Option<&str>) -> Result<Caller, auth::Unauthorized> {
        match &*self.keys.read_ok() {
            Some(k) => self.auth.authenticate_with(k, header),
            None => self.auth.authenticate(header),
        }
    }

    /// The caller a request is for: `service` itself, or, with the end user's token
    /// `on_behalf` (`OliviaDB-On-Behalf-Of`), the end user the service acts for
    /// ([`auth::AuthConfig::act_for`]).
    pub fn acting(&self, service: &Caller, on_behalf: Option<&str>) -> Result<Caller, auth::ActRefused> {
        match on_behalf {
            None => Ok(service.clone()),
            Some(t) => self.auth.act_for(&self.api_keys(), service, t),
        }
    }

    /// Read again what can change without a restart: the API keys of the configuration file,
    /// the TLS certificate of every listener, the users of the SQL listener, and open the audit
    /// log again. `SIGHUP` and `POST /v1/admin/reload` are both this function.
    ///
    /// A key removed is refused from the next request on, also on a native or Redis connection
    /// or a change stream already open (they check their credential again, see
    /// [`Credential`]); a session of the SQL listener keeps its identity until it closes. New
    /// connections get the new certificate. Keys, certificate and users are read and checked
    /// first; when one of them does not load, all three stay as they were. Everything else in
    /// the file (listeners, schema, `jwt`, `mcp_data` ...) is read at start only; each changed
    /// section is named in `restart_needed`.
    /// A configured JWKS URL is fetched again at once. One audit line records the reload:
    /// who asked (`source`), the ids of the keys added and removed, never a key.
    pub fn reload_api_keys(&self, source: &str, caller: Option<&Caller>) -> Result<Value, String> {
        use std::sync::atomic::Ordering::Relaxed;
        let done = |status: u16, extra: Value| audit_line(self, "admin", caller, "RELOAD", "api_keys", status, None, extra);
        // First, so that the line of this reload goes to the file that is now open.
        let audit_log = self.reopen_audit();
        let Some(path) = &self.config_path else {
            return Err("this server was not started from a configuration file".into());
        };
        let reloads = self.sql_reloads.lock_ok();
        let tls = self.metrics.tls.read_ok().clone();
        let read = || {
            let (keys, jwt) = isolated(|| config::check_transport(path).and_then(|()| config::load_identities(path))).map_err(|e| ("API keys", e))?;
            let pair = match (&tls, self.tls_files.get()) {
                (Some(_), Some((cert, key))) => Some(
                    isolated(|| {
                        let rd = |p: &std::path::Path| std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()));
                        certified_key(&rd(cert)?, &rd(key)?)
                    })
                    .map_err(|e| ("TLS certificate", e))?,
                ),
                _ => None,
            };
            let start = config::start_only(path).map_err(|e| ("configuration", e))?;
            let users = isolated(|| {
                let section = start.get("sql").cloned().unwrap_or(Value::Null);
                let base = path.parent().unwrap_or(std::path::Path::new("."));
                reloads.iter().map(|r| r.prepare(&section, base)).collect::<Result<Vec<_>, String>>()
            })
            .map_err(|e| ("SQL users", e))?;
            Ok((keys, jwt, pair, start, users))
        };
        let (new, jwt, pair, start, users) = match read() {
            Ok(x) => x,
            Err((part, e)) => {
                self.key_reload_failures.fetch_add(1, Relaxed);
                if part == "TLS certificate" {
                    elog!("oliviadb-server: TLS certificate NOT reloaded, the old one stays: {e}");
                }
                elog!("oliviadb-server: reload ({source}) refused, the keys stay as they were, as do the certificate and the SQL users: {part}: {e}");
                done(422, json!({"source": source, "part": part, "error": e}));
                // Keep the full filesystem path in the server log and audit entry; return only the
                // filename and parse position to the HTTP caller (Refs OliviaDB/oliviadb#950).
                let tls_files = self.tls_files.get().into_iter().flat_map(|(c, k)| [c, k]);
                let public = std::iter::once(path).chain(tls_files).fold(e, |e, p| match p.file_name().and_then(|n| n.to_str()) {
                    Some(name) if !p.as_os_str().is_empty() => e.replace(&p.display().to_string(), name),
                    _ => e,
                });
                return Err(format!("{part}: {public}"));
            }
        };
        let mut reloaded = vec!["api_keys"];
        if let (Some(r), Some(pair), Some((cert, _))) = (&tls, pair, self.tls_files.get()) {
            let dropped = r.put(pair);
            reloaded.push("tls_certificate");
            elog!("oliviadb-server: TLS certificate reloaded from {}", cert.display());
            if !dropped.is_empty() {
                elog!(
                    "oliviadb-server: warning: the new TLS certificate is not for {}, which the one before was: a client that connects by such a name will refuse it",
                    dropped.join(", ")
                );
            }
        }
        if !users.is_empty() {
            users.into_iter().for_each(|put| put());
            reloaded.push("sql_users");
        }
        if audit_log == Some(true) {
            reloaded.push("audit_log");
        }
        let label = |k: &auth::ApiKey| (auth::key_label(k), k.sha256);
        let old = self.api_keys();
        let (before, after): (Vec<_>, Vec<_>) = (old.iter().map(label).collect(), new.iter().map(label).collect());
        let names = |a: &[(String, [u8; 32])], b: &[(String, [u8; 32])]| -> Vec<String> { a.iter().filter(|x| !b.contains(x)).map(|x| x.0.clone()).collect() };
        let (added, removed) = (names(&after, &before), names(&before, &after));
        let n = new.len();
        warn_expiring(&new);
        *self.keys.write_ok() = Some(Arc::new(new));
        // The tenant of DL/I entries that name none follows the keys in force.
        for (_, line) in self.dli.iter().flat_map(|d| d.notices(self)) {
            elog!("oliviadb-server: {line}");
        }
        if let Some(r) = self.auth.jwt.as_ref().and_then(|j| j.jwks_remote.as_ref()) {
            r.refresh_now();
        }
        self.key_reloads.fetch_add(1, Relaxed);
        elog!("oliviadb-server: reload of the API keys ({source}): {n} keys, added {added:?}, removed {removed:?}; read again: {}", reloaded.join(", "));
        let mut report = json!({"api_keys": n, "added": added, "removed": removed, "reloaded": reloaded});
        if audit_log == Some(false) {
            report["not_reloaded"] = json!({"audit_log": "it cannot be opened again (see the server log); the file open until now is written on"});
        }
        let mut waiting = std::collections::BTreeSet::new();
        if self.jwt_at_start.as_ref().is_some_and(|old| *old != jwt) {
            elog!("oliviadb-server: the jwt block changed: it is read at start only, restart the server to put it in force");
            waiting.insert("jwt".to_string());
        }
        if let (Some(mut old), mut now) = (self.config_at_start.clone(), start) {
            // The SQL users have just been read again.
            if !reloads.is_empty() {
                for m in [&mut old, &mut now] {
                    if let Some(sql) = m.get_mut("sql").and_then(Value::as_object_mut) {
                        sql.remove("users");
                    }
                }
            }
            let mut changed = std::collections::BTreeSet::new();
            for k in old.keys().chain(now.keys()) {
                if old.get(k) == now.get(k) {
                    continue;
                }
                // Name the start-only subkeys of `sql` (e.g. `sql.listen`, `sql.tls`) instead of
                // bare `sql`, which would contradict `sql.users` having just been reloaded
                // (OliviaDB/oliviadb-enterprise#46 item 7).
                if k == "sql"
                    && let (Some(Value::Object(os)), Some(Value::Object(ns))) = (old.get(k), now.get(k))
                {
                    for sk in os.keys().chain(ns.keys()) {
                        if os.get(sk) != ns.get(sk) {
                            changed.insert(format!("sql.{sk}"));
                        }
                    }
                    continue;
                }
                changed.insert(k.clone());
            }
            if !changed.is_empty() {
                let list = changed.iter().map(String::as_str).collect::<Vec<_>>().join(", ");
                elog!("oliviadb-server: changed in the configuration and read at start only: {list}; restart the server to put it in force");
                waiting.extend(changed);
            }
        }
        if !waiting.is_empty() {
            report["restart_needed"] = json!(waiting);
        }
        done(200, json!({"source": source, "api_keys": n, "added": added, "removed": removed, "reloaded": reloaded}));
        Ok(report)
    }

    /// Register a callback that prepares and commits a reload of `sql.users` from the
    /// configuration file (for binaries that run their own SQL listener, such as
    /// `oliviadb-agent-server`). `prepare` receives the `sql` section and the configuration
    /// directory and returns the closure that puts the new users in force once every part
    /// of the reload has been checked.
    pub fn add_sql_reload(&self, prepare: impl Fn(&Value, &std::path::Path) -> Result<Box<dyn FnOnce()>, String> + Send + Sync + 'static) {
        self.sql_reloads.lock_ok().push(SqlReload::Custom(Box::new(prepare)));
    }

    /// Turn the test-only fault hooks on (docs/test-hooks.md). Only a build with the cargo
    /// feature `test-hooks` has this; the binary calls it for `--test-hooks` on an ephemeral store.
    #[cfg(feature = "test-hooks")]
    pub fn with_test_hooks(mut self) -> App {
        self.test_hooks = Some(Arc::default());
        self
    }

    pub fn with_audit(mut self, w: Box<dyn std::io::Write + Send>) -> App {
        self.audit = Some(Arc::new(Mutex::new(w)));
        self.metrics.audit_enabled.store(true, Ordering::Relaxed);
        self
    }

    /// Attach the server's reloadable TLS certificate handle so `/metrics` and OTLP export
    /// report the leaf and chain expiry timestamps and reflect reloads.
    pub fn with_tls(self, reloader: &Arc<CertReloader>) -> App {
        self.set_tls(reloader);
        self
    }

    /// Attach or replace the server's reloadable TLS certificate handle for metrics.
    pub fn set_tls(&self, reloader: &Arc<CertReloader>) {
        *self.metrics.tls.write_ok() = Some(reloader.clone());
    }

    /// Attach DL/I databases so both the HTTP/native handlers and OTLP/Prometheus metrics see them.
    pub fn with_dli(mut self, dli: Arc<dli::Dli>) -> App {
        *self.metrics.dli.write_ok() = Some(dli.clone());
        self.dli = Some(dli);
        self
    }

    /// What an orderly stop records of the DL/I stores ([`dli::Dli::record_close`]).
    pub fn record_dli_close(&self) -> Result<(), String> {
        self.dli.as_ref().map_or(Ok(()), |d| d.record_close())
    }

    /// `audit_fail: "closed"`: while the audit log cannot be written, requests are refused
    /// with 503 (see [`App::audit_gate`]). Open (the default) counts and tells the failure and
    /// serves on.
    pub fn with_audit_fail_closed(self, closed: bool) -> App {
        self.audit_health.closed.store(closed, Ordering::Relaxed);
        self
    }

    /// Write the audit log to the file `path` and remember it, so that
    /// [`App::reopen_audit`] can open it again.
    pub fn with_audit_file(mut self, path: &std::path::Path) -> std::io::Result<App> {
        let f = audit_file::AuditFile::open(path)?;
        self.audit_path = Some(path.to_path_buf());
        Ok(self.with_audit(Box::new(f)))
    }

    /// Where the certificate of [`App::set_tls`] came from: a reload reads these files again.
    pub fn set_tls_files(&self, cert: std::path::PathBuf, key: std::path::PathBuf) {
        let _ = self.tls_files.set((cert, key));
    }

    /// Open `audit_log` again (after a rotation or a delete). When it cannot be opened, the
    /// file open until now stays. `None`: the server writes no audit file.
    pub fn reopen_audit(&self) -> Option<bool> {
        let (path, a) = (self.audit_path.as_ref()?, self.audit.as_ref()?);
        match audit_file::AuditFile::open(path) {
            Ok(f) => {
                *a.lock_ok() = Box::new(f);
                self.audit_health.last_probe_ms.store(0, Ordering::Relaxed);
                Some(true)
            }
            Err(e) => {
                elog!("oliviadb-server: ERROR: {}: the audit log cannot be opened again: {e}", path.display());
                Some(false)
            }
        }
    }

    /// Under `audit_fail: "closed"` and a failing audit log: the refusal (503, retryable).
    /// While it fails, one request a second writes a probe line to the log, so the server
    /// serves again as soon as the log can be written. Always Ok without an audit log or in
    /// open mode.
    pub fn audit_gate(&self) -> Result<(), Problem> {
        let h = &self.audit_health;
        // Only a file can stop being written without a write failing: it is looked at here too.
        if !h.closed.load(Ordering::Relaxed) || (!h.failing.load(Ordering::Relaxed) && self.audit_path.is_none()) {
            return Ok(());
        }
        if let Some(a) = &self.audit {
            let mut w = a.lock_ok();
            // A file that is gone is seen here too, not only by the next request's line.
            match w.flush() {
                Err(e) if !h.failing.load(Ordering::Relaxed) => h.failed(&e),
                Err(_) => {}
                Ok(()) if !h.failing.load(Ordering::Relaxed) => return Ok(()),
                Ok(()) => {
                    let now = now_ms();
                    let last = h.last_probe_ms.load(Ordering::Relaxed);
                    if now.saturating_sub(last) >= 1000
                        && h.last_probe_ms.compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed).is_ok()
                        && h.write(&mut **w, &json!({"ts_ms": now, "protocol": "audit", "method": "PROBE", "path": "audit", "status": 200}))
                    {
                        return Ok(());
                    }
                }
            }
        }
        let mut p =
            Problem::new(503, "audit-unavailable", "the audit log cannot be written and this server is set to refuse requests then (audit_fail: closed)");
        p.retryable = true;
        Err(p)
    }

    /// Enforce access profiles on data calls.
    pub fn with_profiles(mut self, p: AccessProfiles) -> App {
        self.access = Some(Arc::new(p));
        self
    }

    /// The server's handlers inside the caller's process (`oliviadb-embedded`): refusals name
    /// the bounds themselves, not the settings of a server.
    pub fn as_embedded(mut self) -> App {
        self.embedded = true;
        self
    }

    /// Serve the aggregates of the enforced schema natively (`native`): their layouts
    /// are registered in memory's state tree. Without profiles, or when the schema
    /// declares no aggregate with typed keys, nothing changes.
    pub fn with_native_data(mut self) -> Result<App, String> {
        let Some(ap) = &self.access else { return Ok(self) };
        let stats = self.metrics.expiry.clone();
        self.native = native::Native::open(self.core.memory(), &ap.profiles.schema)?.map(|mut n| {
            n.expiry_stats = stats;
            Arc::new(n)
        });
        if let Some(n) = &self.native {
            let _ = self.metrics.native_data.set(n.clone());
        }
        self.external_native = false;
        Ok(self)
    }

    /// Serve typed native aggregates through an alternate transaction backend.
    /// This does not replace the memory plane, SQL, or the DL/I provider.
    /// Mark this server as not serving native aggregates (`oliviadb-agent-server`), so
    /// `GET /v1/capabilities` omits native-aggregate features (`txn.*`, `list.*`, etc.).
    pub fn without_native_aggregates(mut self) -> App {
        self.serves_native = false;
        self
    }

    /// [`FEATURES`], and what the store adds to them.
    pub fn features(&self) -> Vec<&'static str> {
        let mut f = if self.serves_native {
            FEATURES.to_vec()
        } else {
            FEATURES
                .iter()
                .copied()
                .filter(|x| {
                    !x.starts_with("txn.")
                        && !x.starts_with("list.")
                        && !matches!(*x, "catalog.native" | "keys.auto" | "read.fetch" | "errors.conflicts" | "versions.string")
                })
                .collect()
        };
        if self.serves_native && self.native.as_ref().is_some_and(|n| n.has_handles()) {
            f.push("txn.id");
        }
        f
    }

    pub fn with_native_store(mut self, store: Arc<dyn native::store::Store>) -> Result<App, String> {
        let ap = self.access.as_ref().ok_or("alternate native storage requires schema profiles")?;
        let stats = self.metrics.expiry.clone();
        self.native = native::Native::open_with_store(self.core.memory(), &ap.profiles.schema, Some(store))?.map(|mut n| {
            n.expiry_stats = stats;
            Arc::new(n)
        });
        self.external_native = self.native.is_some();
        Ok(self)
    }

    /// Where records of calls let through by observe mode go: the audit log, or standard
    /// error without one.
    pub fn observer(&self) -> Arc<dyn Fn(&Value) + Send + Sync> {
        let audit = self.audit.clone();
        let health = self.audit_health.clone();
        Arc::new(move |v: &Value| match &audit {
            Some(a) => {
                let mut w = a.lock_ok();
                health.write(&mut **w, v);
            }
            None => crate::elog!("{v}"),
        })
    }

    /// The session of a caller: the provider's, under the caller's access profile when
    /// profiles are enforced. Calls let through by observe mode go to the audit log (or
    /// standard error without one).
    /// Looks of event streams at their watch or change position so far (diagnostics, tests;
    /// `oliviadb_stream_polls_total` of `/metrics`).
    pub fn stream_polls(&self) -> u64 {
        self.metrics.stream_polls.load(Ordering::Relaxed)
    }

    /// Looks of the streams' notifier at the change mark so far, and how many of them woke
    /// the streams (diagnostics, tests). A look counts after its wake-up was sent, so once
    /// the looks moved on with the wakes unchanged, the notifier has seen the current mark.
    pub fn notifier_counts(&self) -> (u64, u64) {
        (self.metrics.notifier_looks.load(Ordering::Acquire), self.metrics.notifier_wakes.load(Ordering::Acquire))
    }

    /// What the streams could report may have changed when this changes: the memory's latest
    /// transaction time and the provider's mark; `None` when unknown (operational data of a
    /// provider without a mark, native aggregates, DL/I databases).
    fn change_mark(&self) -> Option<(u64, u64)> {
        if self.native.is_some() || self.dli.is_some() {
            return None;
        }
        Some((self.core.memory().change_ts(), self.provider.change_mark()?))
    }

    /// The event streams' one notifier (security review SEC-06: no stream polls on its own
    /// timer): a task looks at [`App::change_mark`] every `watch_interval`, while any stream
    /// is open, and bumps the value when the mark changed (every time, when it is unknown).
    /// A stream looks at its position when the value changes, and at its keep-alive.
    fn changes(self: &Arc<Self>) -> tokio::sync::watch::Receiver<u64> {
        self.ticker
            .get_or_init(|| {
                let (tx, rx) = tokio::sync::watch::channel(0u64);
                let weak = Arc::downgrade(self);
                let every = self.watch_interval;
                tokio::spawn(async move {
                    let mut last: Option<(u64, u64)> = None;
                    let mut n = 0u64;
                    loop {
                        tokio::time::sleep(every).await;
                        // Only the receiver kept here: no stream is open.
                        if tx.receiver_count() <= 1 {
                            if weak.strong_count() == 0 {
                                return;
                            }
                            continue;
                        }
                        let Some(app) = weak.upgrade() else { return };
                        let a = app.clone();
                        let mark = tokio::task::spawn_blocking(move || a.change_mark()).await.ok().flatten();
                        if mark.is_none() || mark != last {
                            last = mark;
                            n += 1;
                            app.metrics.notifier_wakes.fetch_add(1, Ordering::Release);
                            tx.send_replace(n);
                        }
                        app.metrics.notifier_looks.fetch_add(1, Ordering::Release);
                    }
                });
                rx
            })
            .clone()
    }

    pub fn session(&self, caller: &Caller) -> Result<Server, String> {
        let srv = self
            .provider
            .session(&self.core, caller)?
            .with_memory_sql(Arc::new(memquery::SqlEngine { limits: self.memory_query.clone(), metrics: Some(self.metrics.clone()) }));
        let Some(ap) = &self.access else { return Ok(srv) };
        Ok(srv.with_access(oliviadb_mcp::AccessCheck {
            guard: ap.guard(&caller.identity.principal),
            freshness: self.provider.freshness(),
            observe: self.observer(),
        }))
    }
}

/// A problem document (RFC 9457).
#[derive(Debug, Clone)]
pub struct Problem {
    pub status: u16,
    pub kind: &'static str,
    pub detail: String,
    pub retryable: bool,
    /// The version a write of unknown outcome is in (`outcome-unknown`, 504).
    pub version: Option<u64>,
    /// Extension members of the problem document (RFC 9457, section 3.2): what `detail` says
    /// in words, as fields (`index`, `existing`, `grant`, `limit`, `field`, `target`, ...).
    pub members: Vec<(&'static str, Value)>,
    /// Allowed HTTP methods for a 405 Method Not Allowed response (RFC 9110 15.5.6).
    pub allow: Option<&'static str>,
}

/// `status kind: detail`, as the caller is sent them. Extension members are not printed.
impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}: {}", self.status, self.kind, self.detail)
    }
}

impl std::error::Error for Problem {}

impl Problem {
    pub fn new(status: u16, kind: &'static str, detail: impl Into<String>) -> Problem {
        let detail = if status >= 500 { oliviadb_core::error::for_caller(detail.into()) } else { detail.into() };
        Problem { status, kind, detail, retryable: false, version: None, members: vec![], allow: None }
    }

    /// 405 Method Not Allowed with the required `Allow` header (RFC 9110 15.5.6).
    pub fn method_not_allowed(allow: &'static str, detail: impl Into<String>) -> Problem {
        Problem { status: 405, kind: "method-not-allowed", detail: detail.into(), retryable: false, version: None, members: vec![], allow: Some(allow) }
    }

    /// This problem with one more extension member.
    pub fn with(mut self, name: &'static str, value: impl Into<Value>) -> Problem {
        self.members.push((name, value.into()));
        self
    }

    /// A write committed on this node but not confirmed (by the local sync or the standby
    /// in time): 504, not retryable, with the version to read it at. Sending it again
    /// blindly could apply it twice (docs/network-api.md, "Errors").
    pub fn outcome_unknown(version: Option<u64>, detail: impl Into<String>) -> Problem {
        let detail = oliviadb_core::error::for_caller(detail.into());
        Problem { status: 504, kind: "outcome-unknown", detail, retryable: false, version, members: vec![], allow: None }
    }

    pub fn json(&self) -> Value {
        let mut v = json!({
            "type": format!("https://olivia-db.com/problems/{}", self.kind),
            "title": self.kind.replace('-', " "),
            "status": self.status,
            "detail": self.detail,
            "retryable": self.retryable,
        });
        if let Some(n) = self.version {
            v["version"] = crate::native::big(n);
        }
        // The standard members above win over an extension member of the same name.
        for (k, x) in &self.members {
            if v.get(*k).is_none() {
                v[*k] = x.clone();
            }
        }
        v
    }

    /// A model service's lasting refusal (a configuration error or a request it rejects):
    /// 502, not retryable, the text for the operator without "unavailable, retry".
    pub(crate) fn model_refused(msg: &str) -> Option<Problem> {
        oliviadb_mcp::problem::model_refused(msg).map(Problem::from)
    }

    /// A data key that could not be used. One that is lost or damaged is a 503 that repeating
    /// does not mend (OliviaDB/oliviadb#1045); `what` names the step for anything else.
    pub(crate) fn key_store(what: &str, e: oliviadb_memory::crypto::CryptoError) -> Problem {
        let m = e.to_string();
        if m.contains(oliviadb_memory::crypto::DATA_KEY_FILE) { Problem::from_tool(m) } else { crate::native::keys::internal(format!("{what}: {m}")) }
    }

    /// A failed tool call to a status: the tool messages are those of the MCP server.
    /// A body the JSON reader refused. Depth alone is the same refusal as one level over the
    /// document limit.
    fn unreadable_body(path: &str, e: &serde_json::Error) -> Problem {
        use oliviadb_memory::state::{MAX_VALUE_DEPTH, nesting_refusal, over_reader_depth};
        if !over_reader_depth(e) {
            Problem::new(400, "malformed-json", e.to_string())
        } else if path.starts_with("/v1/state/") {
            Problem::new(422, "invalid-request", nesting_refusal()).with("limit", MAX_VALUE_DEPTH as u64)
        } else {
            Problem::new(422, "invalid-request", "the request body is nested too deeply to be read")
        }
    }

    pub(crate) fn from_tool(msg: String) -> Problem {
        oliviadb_mcp::problem::of_message(msg).into()
    }
}

impl From<oliviadb_mcp::problem::ToolProblem> for Problem {
    fn from(p: oliviadb_mcp::problem::ToolProblem) -> Problem {
        Problem { status: p.status, kind: p.kind, detail: p.detail, retryable: p.retryable, version: p.version, members: p.members, allow: None }
    }
}

/// `{"status": "ok"}` of `/healthz` and `/readyz`, with `models` naming a model service whose
/// last requests all failed (`consecutive_failures` of 3 or more; the server stays ready, as
/// requests that need no model work, and the node takes a request that needs one as a 503).
fn model_status(app: &App) -> Value {
    let failing: Vec<Value> = app
        .core
        .memory()
        .model_health()
        .into_iter()
        .filter(|(_, h)| h.consecutive_failures >= 3)
        .map(|(role, h)| json!({"model": role, "id": h.model, "consecutive_failures": h.consecutive_failures}))
        .collect();
    if failing.is_empty() { json!({"status": "ok"}) } else { json!({"status": "ok", "models_failing": failing}) }
}

/// The `traceparent` of a request as the audit line and the answer carry it: only a value of the
/// size and characters the W3C Trace Context header has (version 00 is 55 characters; a later
/// version may add fields, so up to 128), else none. An unauthenticated caller must not make a line
/// of the audit log as long as a header can be.
fn loggable_traceparent(v: &str) -> Option<String> {
    (v.len() <= 128 && v.bytes().all(|b| (0x21..0x7f).contains(&b))).then(|| v.to_string())
}

/// A read of the configuration that panics is a read that failed: the thread or task that asked (the
/// reload on SIGHUP) goes on, and the next reload works.
fn isolated<T>(read: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(read)).unwrap_or_else(|_| Err("reading the configuration failed (see the log)".into()))
}

#[cfg(test)]
mod isolation_tests {
    #[test]
    fn a_read_that_panics_is_an_error() {
        assert_eq!(super::isolated::<()>(|| panic!("boom")), Err("reading the configuration failed (see the log)".to_string()));
        assert_eq!(super::isolated(|| Ok(1)), Ok(1));
    }
}

#[cfg(test)]
mod both_names_tests {
    use super::Problem;

    /// Issue 609: a request that gives a setting under both its names is 422, not a 409 that retry logic reads as a
    /// version conflict (the message names `expected_version`).
    #[test]
    fn both_names_of_one_setting_is_422() {
        let p = Problem::from_tool("give expected_revision or its deprecated alias expected_version, not both".into());
        assert_eq!(p.status, 422, "{}", p.detail);
    }
}

#[cfg(test)]
mod traceparent_tests {
    use super::loggable_traceparent;

    #[test]
    fn only_a_traceparent_of_header_size_is_logged() {
        let ok = "00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01";
        assert_eq!(loggable_traceparent(ok).as_deref(), Some(ok));
        assert_eq!(loggable_traceparent(&"a".repeat(7000)), None);
        assert_eq!(loggable_traceparent("00-a b"), None);
    }
}

pub(crate) fn full(b: impl Into<Bytes>) -> Body {
    Full::new(b.into()).map_err(|e: Infallible| match e {}).boxed()
}

pub(crate) fn json_response(status: u16, v: &Value, extra: &[(&str, String)]) -> Response<Body> {
    let mut r = Response::builder()
        .status(status)
        .header("content-type", if status >= 400 { "application/problem+json" } else { "application/json" })
        .header("cache-control", "private, no-store");
    for (k, v) in extra {
        r = r.header(*k, v);
    }
    r.body(full(v.to_string())).unwrap()
}

/// [`json_response`] for JSON text written by the handler.
fn raw_json_response(status: u16, b: Vec<u8>, extra: &[(&str, String)]) -> Response<Body> {
    let mut r = Response::builder()
        .status(status)
        .header("content-type", if status >= 400 { "application/problem+json" } else { "application/json" })
        .header("cache-control", "private, no-store");
    for (k, v) in extra {
        r = r.header(*k, v);
    }
    r.body(full(b)).unwrap()
}

/// The `WWW-Authenticate` challenges of a 401: the schemes the server accepts (`Token` and
/// `Bearer` both carry an API key, `Bearer` an OAuth access token) and, when OAuth is
/// configured, the URL of the protected resource metadata (RFC 9728, section 5.1).
///
/// A 401 on the MCP endpoint (`/mcp`) names the document suffixed with that path, whatever the
/// audience's own path is: RFC 9728 section 3.3 makes the metadata's `resource` the URL the
/// well-known URI was formed from, and an MCP client compares it with the endpoint it called
/// (#273).
fn challenges(app: &App, request_path: &str) -> Vec<(&'static str, String)> {
    let mut bearer = "Bearer realm=\"oliviadb\"".to_string();
    if let Some(j) = &app.auth.jwt {
        // The resource identifier is the audience: its origin hosts the metadata, at the
        // path-suffixed well-known URI when the resource has a path.
        let rest = j.audience.split_once("://").map_or(j.audience.as_str(), |x| x.1);
        let (scheme, host_path) = (j.audience.split_once("://").map_or("https", |x| x.0), rest);
        let (host, path) = host_path.split_once('/').map_or((host_path, ""), |(h, p)| (h, p));
        let suffix = if request_path == "/mcp" {
            "/mcp".to_string()
        } else if path.is_empty() {
            String::new()
        } else {
            format!("/{path}")
        };
        bearer.push_str(&format!(", resource_metadata=\"{scheme}://{host}/.well-known/oauth-protected-resource{suffix}\""));
    }
    vec![("www-authenticate", bearer), ("www-authenticate", "Token realm=\"oliviadb\"".to_string())]
}

fn problem(p: &Problem) -> Response<Body> {
    let mut extra = vec![];
    if p.retryable {
        extra.push(("retry-after", "1".to_string()));
    }
    if p.status == 401 {
        extra.push(("www-authenticate", "Token realm=\"oliviadb\", Bearer realm=\"oliviadb\"".to_string()));
    }
    if let Some(allow) = p.allow {
        extra.push(("allow", allow.to_string()));
    }
    // A 413 is sent without the body being read, and the server then ends the connection: say so
    // (RFC 9110, 9.6), or a client keeps the connection for its next request and that request
    // meets a closed socket (a reset or EPIPE reported as "outcome unknown", OliviaDB/oliviadb#175).
    if p.status == 413 {
        extra.push(("connection", "close".to_string()));
    }
    json_response(p.status, &p.json(), &extra)
}

/// A client generated from the OpenAPI document sends the `{path}` parameter of
/// `/v1/aggregates/{path}` (and `/v1/dli/{path}`) as one value, percent-encoding its slashes:
/// `Customer%2FB0001%2FAccount%2F1`. The first segment of a path is an aggregate (or database)
/// name, which has no slash, so a `%2F` there can only be such an encoded path: it is decoded
/// once, and the result is the path a client that writes the slashes would have sent (a key
/// part keeps its own encoding: `a%2Fb` becomes `a%252Fb` in the generated form and `a%2Fb`
/// here). Any other path is returned as it is.
pub(crate) fn fold_encoded_path(path: &str) -> String {
    for prefix in ["/v1/aggregates/", "/v1/dli/"] {
        if let Some(rest) = path.strip_prefix(prefix) {
            let first = rest.split('/').next().unwrap_or("");
            if first.contains("%2F") || first.contains("%2f") {
                let b = rest.as_bytes();
                let mut out = Vec::with_capacity(b.len());
                let mut i = 0;
                while i < b.len() {
                    if b[i] == b'%'
                        && i + 2 < b.len()
                        && let Some(v) = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok())
                    {
                        out.push(v);
                        i += 3;
                    } else {
                        out.push(b[i]);
                        i += 1;
                    }
                }
                if let Ok(s) = String::from_utf8(out) {
                    return format!("{prefix}{s}");
                }
            }
        }
    }
    path.to_string()
}

#[cfg(test)]
mod fold_tests {
    use super::fold_encoded_path;

    /// Refs OliviaDB/oliviadb#313: a generated client sends `{path}` as one encoded value.
    #[test]
    fn a_path_a_generated_client_encodes_as_one_value_is_the_path_with_slashes() {
        assert_eq!(fold_encoded_path("/v1/aggregates/Customer%2FB0001"), "/v1/aggregates/Customer/B0001");
        assert_eq!(fold_encoded_path("/v1/aggregates/Customer%2fB0001%2FAccount%2F1"), "/v1/aggregates/Customer/B0001/Account/1");
        // A key part with a slash of its own is encoded twice in that form, once in the plain form.
        assert_eq!(fold_encoded_path("/v1/aggregates/Customer%2Fa%252Fb"), "/v1/aggregates/Customer/a%2Fb");
        assert_eq!(fold_encoded_path("/v1/aggregates/Customer/a%2Fb"), "/v1/aggregates/Customer/a%2Fb");
        assert_eq!(fold_encoded_path("/v1/dli/DB%2FSEG%2Fk"), "/v1/dli/DB/SEG/k");
        assert_eq!(fold_encoded_path("/v1/lookup/ix"), "/v1/lookup/ix");
    }
}

/// Percent-decoding of a query component (`+` is a space).
pub(crate) fn pct(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => match u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("zz"), 16) {
                Ok(v) => {
                    out.push(v);
                    i += 2;
                }
                Err(_) => out.push(b'%'),
            },
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The parameters of a query string, percent-decoded (`+` is a space). The query-plan parameter
/// is `explain=plan|stats` (issue 257); it is carried inside as the older `profile=explain|stats`,
/// which stays accepted as a deprecated alias.
pub fn query(q: Option<&str>) -> BTreeMap<String, String> {
    q.unwrap_or("")
        .split('&')
        .filter(|x| !x.is_empty())
        .map(|kv| kv.split_once('=').map_or((pct(kv), String::new()), |(k, v)| (pct(k), pct(v))))
        .map(|(k, v)| if k == "explain" { ("profile".to_string(), if v == "plan" { "explain".to_string() } else { v }) } else { (k, v) })
        .collect()
}

/// Which tool a route calls.
fn tool_of(method: &str, path: &str) -> Option<&'static str> {
    Some(match (method, path) {
        ("POST", "/v1/memory/remember") => "memory_remember",
        ("POST", "/v1/memory/recall") => "memory_recall",
        ("POST", "/v1/memory/search") => "memory_search",
        ("POST", "/v1/memory/read") => "memory_read",
        ("POST", "/v1/memory/query") => "memory_query",
        ("POST", "/v1/memory/expand") => "memory_expand",
        ("POST", "/v1/memory/feedback") => "memory_feedback",
        ("POST", "/v1/memory/facts") => "memory_assert",
        ("POST", "/v1/memory/facts/retract") => "memory_retract",
        ("POST", "/v1/memory/attributes") => "memory_attribute",
        ("POST", "/v1/admin/memory/aliases") => "memory_add_alias",
        ("POST", "/v1/admin/memory/aliases/remove") => "memory_remove_alias",
        ("POST", "/v1/memory/episodes/retract") => "memory_episode_retract",
        ("POST", "/v1/memory/facts/list") => "memory_list_facts",
        ("POST", "/v1/memory/episodes/list") => "memory_list_episodes",
        ("POST", "/v1/memory/export") => "memory_export",
        ("POST", "/v1/memory/consolidate") => "memory_consolidate",
        ("POST", "/v1/admin/subjects/export") => "memory_export_subject",
        ("POST", "/v1/admin/subjects/erase") => "memory_erase_subject",
        ("POST", "/v1/admin/memory/index/purge") => "memory_index_purge",
        ("POST", "/v1/data/recall") => "data_recall",
        ("POST", "/v1/state/put") => "state_put",
        ("POST", "/v1/state/update") => "state_update",
        ("POST", "/v1/state/append") => "state_append",
        ("POST", "/v1/state/delete") => "state_delete",
        ("POST", "/v1/state/get") => "state_get",
        ("POST", "/v1/state/get_many") => "state_get_many",
        ("POST", "/v1/state/list") => "state_list",
        ("POST", "/v1/state/namespaces") => "state_namespaces",
        ("POST", "/v1/state/search") => "state_search",
        ("POST", "/v1/swarm/claim") => "swarm_claim",
        ("POST", "/v1/swarm/heartbeat") => "swarm_heartbeat",
        ("POST", "/v1/swarm/release") => "swarm_release",
        _ => return None,
    })
}

/// `If-Match` and `If-None-Match` of a write to a node (RFC 9110 13.1): `If-Match` takes
/// strong entity tags (the `ETag` of a read of the node) or `*`, `If-None-Match` only `*`
/// (create only if absent). Anything else is refused, not ignored (issue 259).
fn conditional(method: &str, path: &str, headers: &hyper::HeaderMap) -> Result<Option<native::Cond>, Problem> {
    if method == "POST" && path == "/v1/txn" {
        // Header conditions are for node routes (docs/network-api.md): a transaction that carried one would
        // be applied unguarded, so it is refused (issue 597). Its guards are `unchanged`, `check` and `if_version`.
        if let Some(h) = ["if-match", "if-none-match"].into_iter().find(|n| headers.contains_key(*n)) {
            return Err(Problem::new(
                422,
                "invalid-request",
                format!("{h}: a header condition guards one node; POST /v1/txn takes `unchanged`, `check` or `if_version` operations instead"),
            ));
        }
        return Ok(None);
    }
    if !path.starts_with("/v1/aggregates/") || !matches!(method, "POST" | "PUT" | "PATCH" | "DELETE") {
        return Ok(None);
    }
    let get = |n: &str| -> Result<Option<String>, Problem> {
        headers.get(n).map(|v| v.to_str().map(str::to_string).map_err(|_| Problem::new(400, "invalid-request", format!("{n}: not text")))).transpose()
    };
    match (get("if-match")?, get("if-none-match")?) {
        (None, None) => Ok(None),
        (Some(_), Some(_)) => Err(Problem::new(422, "invalid-request", "If-Match and If-None-Match in one request")),
        (None, Some(n)) if n.trim() == "*" => Ok(Some(native::Cond::NoneMatchAny)),
        (None, Some(_)) => Err(Problem::new(422, "invalid-request", "If-None-Match on a write takes * (create only if absent)")),
        (Some(m), None) => {
            let tags: Vec<String> = m.split(',').map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect();
            if tags.is_empty() || tags.iter().any(|t| t != "*" && !(t.len() >= 2 && t.starts_with('"') && t.ends_with('"'))) {
                return Err(Problem::new(422, "invalid-request", "If-Match takes strong entity tags (the ETag of a read of the node, quoted) or *"));
            }
            Ok(Some(native::Cond::Match(tags)))
        }
    }
}

/// The custom-method spellings of three routes (OliviaDB/oliviadb#259): the same handlers as
/// the paths they alias, so authorization, limits and metrics see one route.
fn route_alias(path: &str) -> String {
    match path {
        "/v1/aggregates:batch-get" => "/v1/aggregates:batchGet".into(),
        "/v1/admin/aggregates:erase" => "/v1/admin/aggregates/erase".into(),
        "/v1/admin/subjects:erase" => "/v1/admin/subjects/erase".into(),
        p => p.into(),
    }
}

thread_local! {
    /// Set while a request that arrived over HTTP is handled on this thread: the event lines of the
    /// native aggregate API (`txn`, `proposal.*`) then say `"protocol": "http"`, not `native`
    /// (OliviaDB/oliviadb#598). The native binary protocol and in-process callers do not set it.
    static ARRIVED_BY_HTTP: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn over_http<T>(f: impl FnOnce() -> T) -> T {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            ARRIVED_BY_HTTP.set(self.0);
        }
    }
    let _restore = Restore(ARRIVED_BY_HTTP.replace(true));
    f()
}

/// One request answered as the HTTP API answers it, for a caller that a program names itself in
/// its own process (`oliviadb-embedded`): every route that answers once, and `GET /v1/changes` as
/// one batch. There is no authentication, rate limit or audit line here, and no event stream,
/// `/mcp`, health or metrics route. `path` may carry a query; an empty `body` is none.
pub fn request_in_process(app: &App, caller: &Caller, method: &str, path: &str, body: &[u8]) -> Result<(u16, Value), Problem> {
    let (path, raw) = match path.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (path, None),
    };
    let path = route_alias(&fold_encoded_path(path));
    if method == "GET" && path == "/v1/changes" {
        let (paths, from, limit) = cdc::query(raw)?;
        let (changes, position) = cdc::batch(app, caller, &paths, from.as_deref().unwrap_or("now"), limit)?;
        return Ok((200, json!({"changes": changes, "position": position})));
    }
    let q = query(raw);
    handle_sync(app, caller, method, &path, &q, &hyper::HeaderMap::new(), body).map(|(st, reply)| (st, reply.into_value()))
}

/// Serve one authenticated, non-streaming request (runs on a blocking thread: memory
/// calls are synchronous).
fn handle_sync(
    app: &App,
    caller: &Caller,
    method: &str,
    path: &str,
    q: &BTreeMap<String, String>,
    headers: &hyper::HeaderMap,
    body: &[u8],
) -> Result<(u16, native::Reply), Problem> {
    // The test hooks (cargo feature `test-hooks`, `--test-hooks`; docs/test-hooks.md) act here,
    // where both transports enter.
    #[cfg(feature = "test-hooks")]
    if let Some(h) = &app.test_hooks {
        return testhooks::around(h, app, caller, method, path, q, headers, body);
    }
    handle_sync_inner(app, caller, method, path, q, headers, body)
}

/// Routes that honour `Idempotency-Key` (spec/schema.md 6.4; `/v1/memory/remember` takes it as `step_id`).
/// Every other route refuses the header (and the native parameter `idempotency-key`) with 400 naming it.
fn supports_idempotency_key(method: &str, path: &str) -> bool {
    (method == "POST" && path == "/v1/txn")
        || (path.starts_with("/v1/aggregates/") && matches!(method, "POST" | "PUT" | "PATCH" | "DELETE"))
        || (method == "POST" && path == "/v1/memory/remember")
}

pub(crate) fn unsupported_idempotency_key(method: &str, path: &str) -> Problem {
    Problem::new(
        400,
        "invalid-request",
        format!(
            "Idempotency-Key: {method} {path} does not support idempotency keys (supported on POST /v1/txn, POST/PUT/PATCH/DELETE /v1/aggregates/..., and POST /v1/memory/remember)"
        ),
    )
}

fn handle_sync_inner(
    app: &App,
    caller: &Caller,
    method: &str,
    path: &str,
    q: &BTreeMap<String, String>,
    headers: &hyper::HeaderMap,
    body: &[u8],
) -> Result<(u16, native::Reply), Problem> {
    // In work until this returns, whoever is waiting for the answer: the drain on shutdown waits
    // for it (a request that may write, any method but GET, past its deadline too).
    let Some(_work) = app.drain.enter(method != "GET") else { return Err(shutting_down_problem()) };
    if !supports_idempotency_key(method, path) && (headers.contains_key("idempotency-key") || q.contains_key("idempotency-key")) {
        return Err(unsupported_idempotency_key(method, path));
    }
    inputs::check_query(method, path, q)?;
    if matches!(path, bulk::EXPORT | bulk::LOAD) {
        return bulk::handle(app, caller, method, path, q, body).map(|(st, v)| (st, native::Reply::Json(v)));
    }
    if path == typestats::PATH {
        return typestats::handle(app, caller, method, q).map(|(st, v)| (st, native::Reply::Json(v)));
    }
    if path == indexadvice::PATH {
        return indexadvice::handle(app, caller, method, q).map(|(st, v)| (st, native::Reply::Json(v)));
    }
    if path == pitr::BEGIN_PATH {
        return pitr::begin(app, caller, method, body).map(|(st, v)| (st, native::Reply::Json(v)));
    }
    if path == pitr::PATH {
        return pitr::handle(app, caller, method, q, body).map(|(st, v)| (st, native::Reply::Json(v)));
    }
    if path == reorg::PATH {
        return reorg::handle(app, caller, method, q, body).map(|(st, v)| (st, native::Reply::Json(v)));
    }
    if method == "GET" && path == "/v1/admin/hot" {
        return observability::hot(app, caller, q).map(|v| (200, native::Reply::Json(v)));
    }
    let cond = conditional(method, path, headers)?;
    // `Idempotency-Key` on a transaction or a one-node write (OliviaDB/oliviadb#322): the same as
    // `idempotency_key` in the body; the native protocol sends it as the request parameter
    // `idempotency-key`.
    if (method == "POST" && path == "/v1/txn" || path.starts_with("/v1/aggregates/") && matches!(method, "POST" | "PUT" | "PATCH" | "DELETE"))
        && (headers.contains_key("idempotency-key") || headers.contains_key("oliviadb-txn-id"))
    {
        let mut q2 = q.clone();
        if let Some(raw) = headers.get("idempotency-key") {
            let k = raw.to_str().map_err(|_| Problem::new(400, "invalid-request", "Idempotency-Key: header value must be valid UTF-8 text"))?;
            if let Some(other) = q.get("idempotency-key").filter(|o| o.as_str() != k) {
                return Err(Problem::new(400, "invalid-request", format!("idempotency-key: the header says {k:?} and the parameter {other:?}")));
            }
            q2.insert("idempotency-key".into(), k.to_string());
        }
        if let Some(h) = headers.get("oliviadb-txn-id") {
            let h = h.to_str().map_err(|_| Problem::new(422, "invalid-request", "txn_id: not text"))?;
            if q.get("txn-id").is_some_and(|o| o != h) {
                return Err(Problem::new(422, "invalid-request", "txn_id: the header and the parameter name two handles"));
            }
            q2.insert("txn-id".into(), h.to_string());
        }
        if let Some(r) = native::handle_cond(app, caller, method, path, &q2, body, cond.clone()) {
            return r;
        }
    }
    if let Some(r) = native::handle_cond(app, caller, method, path, q, body, cond) {
        return r;
    }
    if let Some(r) = dli::handle(app, caller, method, path, q) {
        return r.map(|(st, v)| (st, native::Reply::Json(v)));
    }
    if let Some(r) = layouts::handle(app, caller, method, path) {
        return r.map(|(st, v)| (st, native::Reply::Json(v)));
    }
    handle_other(app, caller, method, path, q, headers, body).map(|(st, v)| (st, native::Reply::Json(v)))
}

/// [`handle_sync`] for everything but native aggregates.
fn handle_other(
    app: &App,
    caller: &Caller,
    method: &str,
    path: &str,
    q: &BTreeMap<String, String>,
    headers: &hyper::HeaderMap,
    body: &[u8],
) -> Result<(u16, Value), Problem> {
    let srv = app.session(caller).map_err(|e| Problem::new(403, "forbidden", e))?;
    let parse = || -> Result<Value, Problem> {
        if body.is_empty() {
            return Ok(json!({}));
        }
        json_ints::check_integers(body).map_err(|e| Problem::new(422, "invalid-request", e))?;
        let v: Value = serde_json::from_slice(body).map_err(|e| Problem::unreadable_body(path, &e))?;
        if !v.is_object() {
            return Err(Problem::new(400, "malformed-json", "the body must be a JSON object"));
        }
        Ok(v)
    };
    let call = |tool: &str, args: &Value, rs: Option<&str>| -> Result<Value, Problem> {
        srv.call_tool_state(tool, args, rs).map_err(|e| match e {
            None => Problem::new(403, "forbidden", srv.refusal(tool)),
            Some(m) => {
                let mut p = Problem::from_tool(m);
                // REMEMBER is idempotent per step id (the same step sent again replays the
                // first call's result once its writes are confirmed): safe to resend.
                if p.kind == "outcome-unknown" && tool == "memory_remember" {
                    p.retryable = true;
                }
                p
            }
        })
    };
    if let Some(tool) = tool_of(method, path) {
        // The memory and state routes take no query parameters of their own: a misspelled or
        // invented one is refused by name, as on the native routes, not ignored (issue 296).
        native::refuse_unknown_params(q, &format!("{method} {path}"), &["traceparent", "profile"])?;
        let mut args = parse()?;
        if tool == "memory_remember"
            && let Some(raw) = headers.get("idempotency-key")
        {
            let k = raw.to_str().map_err(|_| Problem::new(400, "invalid-request", "Idempotency-Key: header value must be valid UTF-8 text"))?;
            match args.get("step_id").and_then(Value::as_str) {
                Some(s) if s != k => {
                    return Err(Problem::new(422, "invalid-request", format!("Idempotency-Key: the body step_id says {s:?} and the header says {k:?}")));
                }
                None if args.get("step_id").is_none() => {
                    args["step_id"] = json!(k);
                }
                _ => {}
            }
        }
        let rs = match args.as_object_mut().and_then(|o| o.remove("request_state")) {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s),
            Some(_) => return Err(Problem::new(422, "invalid-request", "request_state: a string").with("member", "request_state")),
        };
        let r = call(tool, &args, rs.as_deref())?;
        if r.get("input_required").is_some() {
            return Ok((202, r));
        }
        return Ok((200, r));
    }
    // The operator's read-only view of another principal's memory (profile memory_audit).
    if let Some(tool) = path.strip_prefix("/v1/admin/memory/view/") {
        if method != "POST" {
            return Err(Problem::method_not_allowed("POST", "POST"));
        }
        return memory_view::view(app, caller, tool, &parse()?);
    }
    // Confirmations (subject erasure): a request that cannot be undone waits until another
    // principal with the admin scope confirms it here (the step-up outside the channel
    // that made it). GET shows what waits, POST confirms.
    if let Some(nonce) = path.strip_prefix("/v1/admin/confirmations/") {
        if !caller.identity.profiles.contains(&oliviadb_mcp::Profile::Admin) {
            return Err(Problem::new(403, "forbidden", "confirmations need the admin scope"));
        }
        let tenant = &caller.identity.tenant;
        return match method {
            "GET" => {
                let (p, approved) =
                    app.core.pending_confirmation(nonce, tenant).ok_or_else(|| Problem::new(404, "not-found", format!("no pending confirmation {nonce}")))?;
                let mut v = p.to_json();
                v["confirmed"] = json!(approved);
                Ok((200, v))
            }
            "POST" => {
                let p = app
                    .core
                    .confirm(nonce, tenant, &caller.identity.principal)
                    .map_err(|(st, m)| Problem::new(st, if st == 404 { "not-found" } else { "forbidden" }, m))?;
                let mut v = p.to_json();
                v["confirmed"] = json!(true);
                v["confirmed_by"] = json!(caller.identity.principal);
                Ok((200, v))
            }
            _ => Err(Problem::method_not_allowed("GET, POST", "GET or POST")),
        };
    }
    match (method, path) {
        ("GET", "/v1/path") => {
            native::refuse_unknown_params(q, "GET /v1/path", &["p", "traceparent"])?;
            let p = q.get("p").ok_or_else(|| Problem::new(400, "invalid-request", "query parameter p (the path) is required"))?;
            Ok((200, call("memory_browse", &json!({"path": p}), None)?))
        }
        ("GET", "/v1/data/catalog") => {
            native::refuse_unknown_params(q, "GET /v1/data/catalog", &["traceparent"])?;
            native::need(caller, oliviadb_mcp::Profile::Read, "the data catalog needs the read scope (oliviadb.read)")?;
            // The operational data (DL/I and agent data) and, when a schema declares native
            // aggregates, those the caller's profile reads under `aggregates` (issue 138: a
            // server of native aggregates alone has no operational data, which is not an error).
            let browsed = call("memory_browse", &json!({"path": "CATALOG"}), None);
            let Some(n) = &app.native else { return Ok((200, browsed?)) };
            let mut v = match browsed {
                Ok(v) => v,
                Err(p) if p.status == 404 || p.status == 403 => json!({"collections": []}),
                Err(p) => return Err(p),
            };
            v["aggregates"] = json!(n.console_catalog(app, caller));
            // Whether this key's profile keeps results for idempotency keys: a client learns it
            // here, before the first write, and not from a refusal.
            if let Some(keep) = n.view(app, caller).ok().and_then(|view| view.guard.profile.idempotency.clone()) {
                v["idempotency_keep"] = keep.into();
            }
            // The schema served: a typed client compares its generated SCHEMA and VERSION.
            v["schema"] = json!({"name": n.schema_name(), "version": n.schema_version()});
            Ok((200, v))
        }
        ("POST", "/v1/admin/reload") => {
            native::refuse_unknown_params(q, "POST /v1/admin/reload", &["traceparent", "profile"])?;
            if !caller.identity.profiles.contains(&oliviadb_mcp::Profile::Admin) {
                return Err(Problem::new(403, "forbidden", "a reload needs the admin scope"));
            }
            app.reload_api_keys("POST /v1/admin/reload", Some(caller)).map(|v| (200, v)).map_err(|e| {
                if app.config_path.is_none() {
                    Problem::new(409, "conflict", e)
                } else {
                    Problem::new(422, "invalid-request", format!("the API keys stay as they were, as do the certificate and the SQL users: {e}"))
                }
            })
        }
        ("GET", "/v1/admin/stats") | ("GET", "/v1/admin/check") => {
            native::refuse_unknown_params(q, &format!("GET {path}"), &["traceparent"])?;
            if !caller.identity.profiles.contains(&oliviadb_mcp::Profile::Admin) {
                return Err(Problem::new(403, "forbidden", "operator reports need the admin scope"));
            }
            let name = &path["/v1/admin/".len()..];
            // The provider's report when it has one (the enterprise agent server: its
            // DL/I replica), else the open server's own over its storage.
            let r = app.provider.report(name).or_else(|| reports::storage_report(app.core.memory(), app.native.as_deref(), name).map(Ok));
            match r {
                Some(Ok(mut v)) => {
                    if name == "check"
                        && let Some(a) = &app.access
                    {
                        reports::add_schema_warnings(&mut v, &a.warnings());
                    }
                    // The native aggregates' listing indexes against their nodes (entries
                    // missing, in excess or different, per type; 0 when they agree).
                    // Where a DL/I call's time goes, summed since the process started (the
                    // counters of oliviadb_core::srvcount): breakdowns are differences of two
                    // readings.
                    if name == "stats"
                        && let Value::Object(o) = &mut v
                    {
                        let c: serde_json::Map<String, Value> = oliviadb_core::srvcount::snapshot().into_iter().map(|(k, n)| (k, json!(n))).collect();
                        o.insert("dli_server".into(), Value::Object(c));
                        if let Some(h) = app.history_report() {
                            o.insert("history".into(), h);
                        }
                        if let Some(n) = &app.native
                            && !n.external()
                        {
                            o.insert("index_builds".into(), Value::Object(n.index_progress()?));
                        }
                        o.insert(
                            "audit".into(),
                            json!({
                                "configured": app.audit.is_some(),
                                "write_errors": app.audit_health.errors(),
                                "failing": app.audit_health.failing.load(Ordering::Relaxed),
                                "fail_closed": app.audit_health.closed.load(Ordering::Relaxed),
                            }),
                        );
                    }
                    // The DL/I databases of a `dli` section: their check and record locality
                    // beside the server's trees (it reads every database and holds the DL/I
                    // system while it runs, as `oliviadb check --online` does; #436).
                    if name == "check"
                        && let Some(d) = &app.dli
                        && let Value::Object(o) = &mut v
                    {
                        for (warning, message) in d.notices(app) {
                            let add = if warning { reports::warn } else { reports::info };
                            add(o, "dli-access", &message);
                        }
                    }
                    if name == "check"
                        && let Some(d) = &app.dli
                        && let Value::Object(_) = &v
                    {
                        let cs = d.charset();
                        let rep =
                            d.engine().with_system(|sys| sys.check(u64::MAX, cs)).map_err(|e| Problem::new(500, "internal", format!("DL/I check: {e}")))?;
                        let dj: Value = serde_json::from_str(&rep.to_json().canonical()).map_err(|e| Problem::new(500, "internal", e.to_string()))?;
                        reports::merge_dli_check(&mut v, &dj);
                        reports::add_mapping_findings(&mut v, &d.mapping_findings());
                    }
                    if name == "check"
                        && let Some(n) = &app.native
                        && let Value::Object(o) = &mut v
                    {
                        let c = n.check_listings().map_err(|e| Problem::new(500, "internal", e))?;
                        o.insert("listing_indexes".into(), json!(c));
                        let builds = n.index_progress()?;
                        for (name, b) in &builds {
                            let listed = b["duplicates"].as_array().into_iter().flatten();
                            for message in listed.chain([&b["duplicate"]]).filter_map(Value::as_str) {
                                reports::warn(o, "index-conflict", message);
                            }
                            if let Some(n) = b["duplicates_not_listed"].as_u64().filter(|n| *n > 0) {
                                let message = format!("unique index {name}: {n} more duplicates, listed once those above are resolved");
                                reports::warn(o, "index-conflict", &message);
                            }
                        }
                        o.insert("index_builds".into(), Value::Object(builds));
                    }
                    Ok((200, v))
                }
                Some(Err(e)) => Err(Problem::new(500, "internal", e)),
                None => Err(Problem::new(404, "not-found", format!("this server has no {name} report"))),
            }
        }
        ("GET", "/v1/capabilities") => {
            let t = app.access.as_ref().map(|a| a.txn.clone()).unwrap_or_default();
            let mut limits = json!({"txn_max_records": t.max_records, "txn_max_bytes": t.max_bytes, "txn_default_records": t.default_records});
            if let Some(n) = &app.native
                && n.history_window_ms() != u64::MAX
            {
                limits["history_ms"] = json!(n.history_window_ms());
            }
            let server = json!({"version": oliviadb_core::build_info::VERSION, "commit": oliviadb_core::build_info::COMMIT, "profile": oliviadb_core::build_info::PROFILE});
            Ok((200, json!({"features": app.features(), "limits": limits, "server": server})))
        }
        ("POST", "/v1/watches") => {
            // A watch no key without `read` could read is not made (OliviaDB/oliviadb#1147).
            need_watch_read(caller)?;
            native::refuse_unknown_params(q, "POST /v1/watches", &["traceparent", "profile"])?;
            let a = parse()?;
            if let Some(k) = a.as_object().into_iter().flatten().map(|(k, _)| k).find(|k| !matches!(k.as_str(), "paths" | "entities")) {
                return Err(Problem::new(422, "invalid-request", format!("unknown member {k:?} of POST /v1/watches (it takes: paths, entities)"))
                    .with("member", k.as_str()));
            }
            let (tool, args) =
                if a.get("paths").is_some() { ("data_watch", json!({"paths": a["paths"]})) } else { ("memory_watch", json!({"entities": a["entities"]})) };
            let r = call(tool, &args, None)?;
            let uri = r["uri"].as_str().unwrap_or("").to_string();
            let id = uri.rsplit('/').next().unwrap_or("").to_string();
            Ok((201, json!({"id": id, "uri": uri})))
        }
        ("GET", p) if p.starts_with("/v1/watches/") && !p.ends_with("/events") => {
            let id = &p["/v1/watches/".len()..];
            need_watch_read(caller)?;
            srv.poll();
            srv.read_path(&format!("watch/{id}")).map(|v| (200, v)).map_err(|e| Problem::new(404, "not-found", e))
        }
        _ => match mem0::handle(&srv, method, path, q, body) {
            Some(Ok(r)) => Ok(r),
            Some(Err(mem0::Mem0Error(st, m))) => Ok((st, json!({"error": m, "detail": m}))),
            None => Err(Problem::new(404, "not-found", format!("no route {method} {path}"))),
        },
    }
}

/// Keys that expire within this many seconds are named in a warning at start and at each reload,
/// and are the ones `oliviadb_api_key_expires_in_seconds` shows falling towards zero.
const EXPIRY_WARNING_S: i64 = 14 * 86400;

/// Warn (standard error) of the keys that expire within `EXPIRY_WARNING_S` and of those that
/// already have: by `id`, never by key.
pub fn warn_expiring(keys: &[auth::ApiKey]) {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    for k in keys {
        if let Some(e) = k.expires_ms {
            let left = e / 1000 - now;
            if left <= 0 {
                elog!("oliviadb-server: WARNING: API key {} has expired and is refused; remove it", auth::key_label(k));
            } else if left <= EXPIRY_WARNING_S {
                elog!("oliviadb-server: WARNING: API key {} expires in {} days", auth::key_label(k), left / 86400);
            }
        }
    }
}

/// One line of the audit log for an HTTP request (`protocol` "http").
pub(crate) fn audit(app: &App, caller: Option<&Caller>, method: &str, path: &str, status: u16, trace: Option<&str>) {
    audit_line(app, "http", caller, method, path, status, trace, Value::Null);
}

/// One line of the audit log: who, over which protocol (`http`, `native`, `resp`, `dli`,
/// `sql`, `mcp`), what and how it ended. `extra` (an object) adds fields: the MCP tool and
/// the paths it names, the tables of an SQL statement, the key a refused request used.
#[allow(clippy::too_many_arguments)]
pub(crate) fn audit_line(app: &App, protocol: &str, caller: Option<&Caller>, method: &str, path: &str, status: u16, trace: Option<&str>, extra: Value) {
    if let Some(a) = &app.audit {
        let mut line = json!({
            "ts_ms": std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0),
            "protocol": protocol,
            "tenant": caller.map(|c| c.identity.tenant.clone()),
            "principal": caller.map(|c| c.identity.principal.clone()),
            "user": caller.and_then(|c| c.user.clone()),
            "auth": caller.map(|c| c.method),
            "key": caller.and_then(|c| c.key_id.clone()),
            "method": method, "path": path, "status": status, "traceparent": trace,
        });
        if let (Some(o), Value::Object(x)) = (line.as_object_mut(), extra) {
            for (k, v) in x {
                o.insert(k, v);
            }
        }
        let mut w = a.lock_ok();
        app.audit_health.write(&mut **w, &line);
    }
}

/// What an MCP request over `POST /mcp` asks, for the audit line: per JSON-RPC message its
/// method, the tool of a `tools/call` and the arguments that name data (`path`, `paths`,
/// `index`, `namespace`, `aggregate`), never values. With the answer (`reply`, the JSON body
/// the server sent) each message also says how it ended: `"isError": true` for a tool that
/// answered with a tool error (a refusal, a replayed or foreign confirmation, a missing
/// grant), `"error": CODE` for a JSON-RPC error, so that a refused call is not logged like a
/// successful one (OliviaDB/oliviadb#273). A message the answer does not name (a notification)
/// has neither.
fn mcp_audit_extra_value(parsed: Option<&Value>, reply: Option<&Value>) -> Value {
    let answers: Vec<&Value> = match reply {
        Some(Value::Array(v)) => v.iter().collect(),
        Some(v) if v.is_object() => vec![v],
        _ => vec![],
    };
    let one = |m: &Value| {
        let mut o = json!({"rpc": m["method"]});
        if let Some(t) = m.pointer("/params/name").and_then(|t| t.as_str()) {
            o["tool"] = json!(t);
        }
        if let Some(a) = m.pointer("/params/arguments").and_then(|a| a.as_object()) {
            for k in ["path", "paths", "index", "namespace", "namespace_prefix", "aggregate"] {
                if let Some(v) = a.get(k) {
                    o[k] = v.clone();
                }
            }
        }
        // The answer with the message's id (a lone message and a lone answer pair up even
        // when the answer has the id null: a request that could not be read).
        let id = m.get("id");
        let ans =
            answers.iter().find(|r| id.is_some_and(|i| r.get("id") == Some(i))).or(if answers.len() == 1 && id.is_some() { answers.first() } else { None });
        if let Some(r) = ans {
            if let Some(c) = r.pointer("/error/code") {
                o["error"] = c.clone();
            } else if r.pointer("/result/isError") == Some(&json!(true)) {
                o["isError"] = json!(true);
            }
        }
        o
    };
    match parsed {
        Some(Value::Array(v)) => json!({"mcp": v.iter().map(one).collect::<Vec<_>>()}),
        Some(m) => json!({"mcp": [one(m)]}),
        None => json!({"mcp": []}),
    }
}

fn write_prom_sample(t: &mut String, name: &str, labels: &[(&str, &str)], value: impl std::fmt::Display) {
    t.push_str(name);
    if !labels.is_empty() {
        t.push('{');
        for (i, (key, val)) in labels.iter().enumerate() {
            if i != 0 {
                t.push(',');
            }
            let _ = std::fmt::Write::write_fmt(t, format_args!("{key}=\"{}\"", val.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n")));
        }
        t.push('}');
    }
    let _ = std::fmt::Write::write_fmt(t, format_args!(" {value}\n"));
}

fn metrics_text(app: &App) -> String {
    use observability::{F64Metric, I64Metric, Metric};
    use std::fmt::Write as _;
    // If a caller assigned `app.dli = Some(...)` directly, mirror it into `metrics.dli` so
    // Prometheus and OTLP observe identical DL/I tree options.
    if let Some(dli) = &app.dli
        && app.metrics.dli.read_ok().is_none()
    {
        *app.metrics.dli.write_ok() = Some(dli.clone());
    }
    let mut t = String::new();
    for metric in Metric::ALL {
        let name = metric.name();
        let kind = if metric.gauge() { "gauge" } else { "counter" };
        let mut header_written = false;
        metric.visit(&app.metrics, |value, labels| {
            if !header_written {
                let _ = writeln!(t, "# TYPE {name} {kind}");
                header_written = true;
            }
            write_prom_sample(&mut t, name, labels, value);
        });
        if !header_written && metric.always_emit_type() {
            let _ = writeln!(t, "# TYPE {name} {kind}");
        }
    }
    for metric in I64Metric::ALL {
        let name = metric.name();
        let mut header_written = false;
        metric.visit(&app.metrics, |value, labels| {
            if !header_written {
                let _ = writeln!(t, "# TYPE {name} gauge");
                header_written = true;
            }
            write_prom_sample(&mut t, name, labels, value);
        });
        if !header_written && metric.always_emit_type() {
            let _ = writeln!(t, "# TYPE {name} gauge");
        }
    }
    for metric in F64Metric::ALL {
        let name = metric.name();
        let kind = if metric.gauge() { "gauge" } else { "counter" };
        let mut header_written = false;
        metric.visit(&app.metrics, |value, labels| {
            if !header_written {
                let _ = writeln!(t, "# TYPE {name} {kind}");
                header_written = true;
            }
            write_prom_sample(&mut t, name, labels, value);
        });
    }
    {
        const HTTP_HIST: &str = "oliviadb_http_request_duration_seconds";
        let _ = writeln!(t, "# TYPE {HTTP_HIST} histogram");
        for (route, hist) in &app.metrics.http.lock_ok().durations {
            hist.write_series(&mut t, HTTP_HIST, Some(("route", route)));
        }
    }
    app.metrics.native.write_histograms(&mut t);
    {
        const SQL_HIST: &str = "oliviadb_sql_query_duration_seconds";
        let h = app.metrics.sql_duration.lock_ok();
        if h.count() > 0 {
            let _ = writeln!(t, "# TYPE {SQL_HIST} histogram");
            h.write_series(&mut t, SQL_HIST, None);
        }
    }
    {
        const DLI_HIST: &str = "oliviadb_dli_call_duration_seconds";
        let h = app.metrics.dli_duration.lock_ok();
        if h.count() > 0 {
            let _ = writeln!(t, "# TYPE {DLI_HIST} histogram");
            h.write_series(&mut t, DLI_HIST, None);
        }
    }
    #[cfg(feature = "test-hooks")]
    if let Some(h) = &app.test_hooks {
        t.push_str(&h.metrics_text());
    }
    t
}

/// The route label for metrics: fixed paths as they are, variable segments folded so cardinality
/// stays strictly bounded (never a raw key or arbitrary path).
pub(crate) fn route_label(path: &str) -> &'static str {
    if path.starts_with("/console") {
        return "/console";
    }
    if path.starts_with("/v1/aggregates/") {
        return "/v1/aggregates/{path}";
    }
    if path == "/v1/aggregates:batchGet" {
        return "/v1/aggregates:batchGet";
    }
    if path.starts_with("/v1/lookup/") {
        return "/v1/lookup/{index}";
    }
    if path.starts_with("/v1/find/") {
        return "/v1/find/{type}";
    }
    if path.starts_with("/v1/text-search/") {
        return "/v1/text-search/{index}";
    }
    if path.starts_with("/v1/vector-search/") {
        return "/v1/vector-search/{index}";
    }
    if path.starts_with("/v1/search/") {
        return "/v1/search/{aggregate}";
    }
    if path.starts_with("/v1/layouts/") {
        return "/v1/layouts/{id}";
    }
    if let Some(rest) = path.strip_prefix("/v1/proposals/") {
        return match rest.split_once('/') {
            Some((_, "approve")) => "/v1/proposals/{id}/approve",
            Some((_, "reject")) => "/v1/proposals/{id}/reject",
            Some((_, "withdraw")) => "/v1/proposals/{id}/withdraw",
            _ => "/v1/proposals/{id}",
        };
    }
    if path.starts_with("/v1/admin/layouts/") {
        return "/v1/admin/layouts/{id}";
    }
    if path.starts_with("/v1/dli/") {
        return "/v1/dli/{path}";
    }
    if let Some(rest) = path.strip_prefix("/v1/watches/") {
        return if rest.ends_with("/events") { "/v1/watches/{id}/events" } else { "/v1/watches/{id}" };
    }
    if ["/v1/memories", "/v2/", "/v3/", "/v1/ping", "/v1/entities", "/v1/batch", "/v1/feedback", "/v1/event"].iter().any(|p| path.starts_with(p)) {
        return "mem0";
    }
    match path {
        "/v1/memory/remember" => "/v1/memory/remember",
        "/v1/memory/recall" => "/v1/memory/recall",
        "/v1/memory/search" => "/v1/memory/search",
        "/v1/memory/read" => "/v1/memory/read",
        "/v1/memory/query" => "/v1/memory/query",
        "/v1/memory/expand" => "/v1/memory/expand",
        "/v1/memory/feedback" => "/v1/memory/feedback",
        "/v1/memory/facts" => "/v1/memory/facts",
        "/v1/memory/facts/retract" => "/v1/memory/facts/retract",
        "/v1/memory/attributes" => "/v1/memory/attributes",
        "/v1/admin/memory/aliases" => "/v1/admin/memory/aliases",
        "/v1/admin/memory/aliases/remove" => "/v1/admin/memory/aliases/remove",
        "/v1/memory/episodes/retract" => "/v1/memory/episodes/retract",
        "/v1/memory/facts/list" => "/v1/memory/facts/list",
        "/v1/memory/episodes/list" => "/v1/memory/episodes/list",
        "/v1/memory/export" => "/v1/memory/export",
        "/v1/memory/consolidate" => "/v1/memory/consolidate",
        "/v1/admin/subjects/export" => "/v1/admin/subjects/export",
        "/v1/admin/subjects/erase" => "/v1/admin/subjects/erase",
        "/v1/admin/memory/index/purge" => "/v1/admin/memory/index/purge",
        "/v1/data/recall" => "/v1/data/recall",
        "/v1/state/put" => "/v1/state/put",
        "/v1/state/update" => "/v1/state/update",
        "/v1/state/append" => "/v1/state/append",
        "/v1/state/delete" => "/v1/state/delete",
        "/v1/state/get" => "/v1/state/get",
        "/v1/state/get_many" => "/v1/state/get_many",
        "/v1/state/list" => "/v1/state/list",
        "/v1/state/namespaces" => "/v1/state/namespaces",
        "/v1/state/search" => "/v1/state/search",
        "/v1/swarm/claim" => "/v1/swarm/claim",
        "/v1/swarm/heartbeat" => "/v1/swarm/heartbeat",
        "/v1/swarm/release" => "/v1/swarm/release",
        "/v1/path" => "/v1/path",
        "/v1/data/catalog" => "/v1/data/catalog",
        "/v1/watches" => "/v1/watches",
        "/healthz" => "/healthz",
        "/livez" => "/livez",
        "/readyz" => "/readyz",
        "/metrics" => "/metrics",
        "/v1/openapi.json" => "/v1/openapi.json",
        "/mcp" => "/mcp",
        "/v1/admin/hot" => "/v1/admin/hot",
        reorg::PATH => reorg::PATH,
        pitr::PATH => pitr::PATH,
        pitr::BEGIN_PATH => pitr::BEGIN_PATH,
        typestats::PATH => typestats::PATH,
        indexadvice::PATH => indexadvice::PATH,
        "/v1/admin/stats" => "/v1/admin/stats",
        "/v1/admin/check" => "/v1/admin/check",
        "/v1/admin/reload" => "/v1/admin/reload",
        "/v1/changes" => "/v1/changes",
        "/v1/txn" => "/v1/txn",
        "/v1/proposals" => "/v1/proposals",
        "/v1/admin/aggregates/erase" => "/v1/admin/aggregates/erase",
        "/v1/admin/layouts" => "/v1/admin/layouts",
        _ => "other",
    }
}

/// Serve one HTTP request.
/// 429 `rate-limited`. `Retry-After` is whole seconds, at least 1 (RFC 9110 10.2.3, the only
/// form it has); the exact wait, which for a token bucket is usually a few milliseconds, is in
/// the `retry-after-ms` header and the problem's `retry_after_ms`, for clients that can sleep
/// that long instead of a whole second. `who` names the limit.
fn rate_limited(who: &str, wait: std::time::Duration) -> Response<Body> {
    let secs = wait.as_secs_f64().ceil().max(1.0) as u64;
    let ms = (wait.as_secs_f64() * 1000.0).ceil().max(1.0) as u64;
    let mut p = Problem::new(429, "rate-limited", format!("too many requests {who} (http_limits); retry after {ms} ms")).with("retry_after_ms", ms);
    p.retryable = true;
    json_response(429, &p.json(), &[("retry-after", secs.to_string()), ("retry-after-ms", ms.to_string())])
}

/// Admission to the blocking pool shared by HTTP and native requests (spec server-limits.md 8).
/// A request that times out waiting for a place must not run.
async fn blocking_slot(app: &App) -> Result<tokio::sync::OwnedSemaphorePermit, Problem> {
    let sem = app.blocking.get_or_init(|| Arc::new(tokio::sync::Semaphore::new(app.http.max_blocking.max(1)))).clone();
    match tokio::time::timeout(app.http.blocking_wait, sem.acquire_owned()).await {
        Ok(Ok(p)) => Ok(p),
        _ => {
            let mut p = Problem::new(503, "busy", format!("{} requests are being worked on (http_limits.max_blocking); retry", app.http.max_blocking));
            p.retryable = true;
            Err(p)
        }
    }
}

async fn blocking_place(app: &App) -> Result<tokio::sync::OwnedSemaphorePermit, Box<Response<Body>>> {
    blocking_slot(app).await.map_err(|p| Box::new(json_response(p.status, &p.json(), &[("retry-after", "1".to_string())])))
}

pub async fn handle(app: Arc<App>, req: Request<Incoming>) -> Result<Response<Body>, Infallible> {
    let started = std::time::Instant::now();
    app.metrics.in_flight.fetch_add(1, Ordering::Relaxed);
    let route = route_label(req.uri().path());
    let observation = observability::http_request(&app, &req);
    let mut r = handle_inner(&app, req, &observation).await;
    // Every answer says its content type is not to be guessed (the console's files already do).
    r.headers_mut().entry("x-content-type-options").or_insert(hyper::header::HeaderValue::from_static("nosniff"));
    app.metrics.in_flight.fetch_sub(1, Ordering::Relaxed);
    let status = r.status().as_u16();
    app.metrics.record_http(route, status, started.elapsed());
    observation.finish(status);
    Ok(r)
}

/// 503 for a request that arrives while the server shuts down: it is refused before it starts, so
/// it was not done and is sent again (`retryable`), to this node when it is back or to another.
pub(crate) fn shutting_down_problem() -> Problem {
    let mut p = Problem::new(503, "shutting-down", "the server is shutting down (SIGTERM) and takes no new requests; retry");
    p.retryable = true;
    p
}

fn shutting_down() -> Response<Body> {
    json_response(503, &shutting_down_problem().json(), &[("retry-after", "1".to_string()), ("connection", "close".to_string())])
}

async fn handle_inner(app: &Arc<App>, req: Request<Incoming>, observation: &oliviadb_observe::Request) -> Response<Body> {
    let method = req.method().as_str().to_string();
    let path = route_alias(&fold_encoded_path(req.uri().path()));
    // Once the server drains every request but the liveness probe is refused (the asks that
    // start work are also refused where they run, `handle_sync`).
    if app.drain.draining() && path != "/healthz" {
        return shutting_down();
    }
    match (method.as_str(), path.as_str()) {
        // A server whose storage froze its writes (a failed write or sync: a full disk) is alive
        // and serves reads, but it is not ready for write traffic: `/healthz` says `frozen` with
        // the kind of failure and the store's role (no path: these two routes take no key),
        // `/readyz` is 503 retryable, as a node of
        // a pair is, so a load balancer takes it out. A restart after the cause is fixed recovers.
        ("GET", "/healthz") => {
            return match app.core.memory().frozen_public().or_else(|| app.core.memory().key_write_failing_public()) {
                Some(why) => json_response(200, &json!({"status": "frozen", "detail": why}), &[]),
                None => json_response(200, &model_status(app), &[]),
            };
        }
        ("GET", "/readyz") => {
            if let Some(why) = app.startup_unready.read_ok().clone() {
                let mut p = Problem::new(503, "unavailable", format!("not ready: {why}"));
                p.retryable = true;
                return json_response(503, &p.json(), &[("retry-after", "1".to_string())]);
            }
            // `audit_fail: closed` with a log that cannot be written refuses every request: the
            // node is not ready either (the gate also probes the log, so it recovers when the
            // log can be written again; #282).
            if let Err(p) = app.audit_gate() {
                return json_response(503, &p.json(), &[("retry-after", "5".to_string())]);
            }
            return match app
                .core
                .memory()
                .frozen_public()
                .map(|w| format!("{w}; fix the storage and restart"))
                .or_else(|| app.core.memory().key_write_failing_public())
            {
                Some(why) => {
                    let mut p = Problem::new(503, "unavailable", format!("not ready: {why}"));
                    p.retryable = true;
                    json_response(503, &p.json(), &[("retry-after", "5".to_string())])
                }
                None => json_response(200, &model_status(app), &[]),
            };
        }
        ("GET", "/v1/openapi.json") => {
            if let Err(p) = inputs::check_query(&method, &path, &query(req.uri().query())) {
                return problem(&p);
            }
            return Response::builder().status(200).header("content-type", "application/json").body(full(OPENAPI)).unwrap();
        }
        ("GET" | "HEAD", "/console") | ("GET" | "HEAD", "/console/") | ("GET" | "HEAD", "/console/app.js") | ("GET" | "HEAD", "/console/app.css") => {
            return console::asset(&path);
        }
        // The console has these files only: another path under it is not found (it holds no data,
        // so no key is asked for it).
        ("GET" | "HEAD", p) if p.starts_with("/console/") => {
            return json_response(404, &json!({"type": "not-found", "title": "not found", "status": 404, "detail": "the console has no such file"}), &[]);
        }
        _ => {}
    }
    // Requests per client address, before anything is read or checked (spec server-limits.md 8).
    if let Some(PeerIp(ip)) = req.extensions().get::<PeerIp>()
        && let Err(wait) = app.rates_by_address.take(&limits::address_key(*ip), app.http.rate_per_address)
    {
        return rate_limited("from this address", wait);
    }
    if path == "/mcp" {
        if method != "POST" {
            return Response::builder().status(405).header("allow", "POST").body(full(String::new())).unwrap();
        }
        if !mcp::origin_ok(req.headers(), app.mcp_origin.as_deref()) {
            // A JSON-RPC error, so `application/json`: it is not a problem document (issue 417).
            return Response::builder()
                .status(403)
                .header("content-type", "application/json")
                .header("cache-control", "private, no-store")
                .body(full(json!({"jsonrpc": "2.0", "error": {"code": -32600, "message": "Origin not allowed"}}).to_string()))
                .unwrap();
        }
    }
    // OAuth 2.0 Protected Resource Metadata (RFC 9728), served without credentials: a client
    // that has none cannot otherwise find the authorization server (MCP specification 2026-07-28,
    // basic/authorization/authorization-server-discovery.mdx, "Protected Resource Metadata
    // Discovery Requirements": at the root or suffixed with the MCP endpoint's path).
    if method == "GET" && (path == "/.well-known/oauth-protected-resource" || path.starts_with("/.well-known/oauth-protected-resource/")) {
        return match &app.auth.jwt {
            Some(j) => {
                // RFC 9728 section 3.3: `resource` is the identifier the well-known URI was
                // made from, so a path suffix in the request is the path of the resource.
                let suffix = path.strip_prefix("/.well-known/oauth-protected-resource").unwrap_or("");
                let resource = match suffix {
                    "" => j.audience.clone(),
                    s => {
                        let (scheme, rest) = j.audience.split_once("://").unwrap_or(("https", j.audience.as_str()));
                        format!("{scheme}://{}{s}", rest.split('/').next().unwrap_or(rest))
                    }
                };
                json_response(
                    200,
                    &json!({"resource": resource, "authorization_servers": [j.issuer], "bearer_methods_supported": ["header"], "resource_name": "OliviaDB"}),
                    &[],
                )
            }
            None => problem(&Problem::new(404, "not-found", "OAuth is not configured on this server: it accepts API keys (Authorization: Token <key>)")),
        };
    }
    let trace = req.headers().get("traceparent").and_then(|v| v.to_str().ok()).and_then(loggable_traceparent);
    let caller = match app.authenticate(req.headers().get("authorization").and_then(|v| v.to_str().ok())) {
        Ok(c) => c,
        Err(e) if e.status() == 503 => {
            audit_line(app, "http", None, &method, &path, 503, trace.as_deref(), Value::Null);
            return problem(&unjudged(e.0));
        }
        Err(e) => {
            // A credential that did not authenticate: answered after the address's back-off
            // (spec/native-protocol.md section 3; the native listener waits alike).
            if req.headers().contains_key("authorization")
                && let Some(PeerIp(ip)) = req.extensions().get::<PeerIp>()
            {
                tokio::time::sleep(app.backoff.failed(*ip)).await;
            }
            // Who still uses an expired or unknown key: its `id`, or a prefix of its hash.
            let hint = app.auth.key_hint_of(&app.api_keys(), req.headers().get("authorization").and_then(|v| v.to_str().ok()));
            audit_line(app, "http", None, &method, &path, 401, trace.as_deref(), json!({"key": hint}));
            let p = Problem::new(401, "unauthorized", e.0);
            return json_response(401, &p.json(), &challenges(app, &path));
        }
    };
    // audit_fail: "closed": no request is served while the audit log cannot be written (the
    // operator's views of the server stay readable).
    if !(method == "GET" && (path == "/metrics" || path == "/v1/admin/stats"))
        && let Err(p) = app.audit_gate()
    {
        return problem(&p);
    }
    // Requests per caller: an API key's id when it has one, else the identity.
    let who = match &caller.key_id {
        Some(k) => format!("key\0{k}"),
        None => format!("id\0{}\0{}", caller.identity.tenant, caller.identity.principal),
    };
    if let Err(wait) = app.rates_by_caller.take(&who, app.http.rate_per_caller) {
        audit(app, Some(&caller), &method, &path, 429, trace.as_deref());
        return rate_limited("of this caller", wait);
    }
    // A service acting for an end user (OliviaDB/oliviadb#332): the rate limit above was the
    // service's; from here on the request is the end user's (profile, `rows` rules, `$user`).
    // A header that is there but is not one readable value stands for no token at all and is
    // refused below; the request must never go on as the service's own.
    let mut sent = req.headers().get_all("oliviadb-on-behalf-of").iter();
    let on_behalf = match (sent.next(), sent.next()) {
        (None, _) => None,
        (Some(v), None) => Some(v.to_str().unwrap_or_default().to_string()),
        _ => Some(String::new()),
    };
    let caller = match app.acting(&caller, on_behalf.as_deref()) {
        Ok(c) => c,
        Err(e) => {
            audit(app, Some(&caller), &method, &path, e.status, trace.as_deref());
            if e.status == 503 {
                return problem(&unjudged(e.why));
            }
            let p = Problem::new(e.status, if e.status == 401 { "unauthorized" } else { "forbidden" }, e.why);
            return if e.status == 401 { json_response(401, &p.json(), &challenges(app, &path)) } else { problem(&p) };
        }
    };
    if req.headers().contains_key("idempotency-key") && !supports_idempotency_key(&method, &path) {
        let p = unsupported_idempotency_key(&method, &path);
        audit(app, Some(&caller), &method, &path, 400, trace.as_deref());
        return problem(&p);
    }
    // The request counters show which APIs are used and how much: an operator's
    // (the admin scope), as the other operator reports (spec server-limits.md, "Metrics").
    // Unknown query parameters are accepted and ignored (as in 0.6.5) because Prometheus
    // scrapers and proxies frequently add their own query parameters.
    if method == "GET" && path == "/metrics" {
        let r = if caller.identity.profiles.contains(&oliviadb_mcp::Profile::Admin) {
            Response::builder().status(200).header("content-type", "text/plain; version=0.0.4").body(full(metrics_text(app))).unwrap()
        } else {
            problem(&Problem::new(403, "forbidden", "the metrics are given to callers with the admin scope"))
        };
        audit(app, Some(&caller), &method, &path, r.status().as_u16(), trace.as_deref());
        return r;
    }
    let mut q = query(req.uri().query());
    // The shape of a collection answer (issue 259): asked for by `shape` or `Accept`.
    let shape_kind = shape::kind(&method, &path);
    let want_v2 = if shape_kind.is_some() {
        let accept = req.headers().get("accept").and_then(|v| v.to_str().ok());
        match shape::wanted(q.remove("shape").as_deref(), accept) {
            Ok(w) => w,
            Err(p) => {
                audit(app, Some(&caller), &method, &path, p.status, trace.as_deref());
                return problem(&p);
            }
        }
    } else {
        false
    };
    if method == "GET"
        && let Some(id) = path.strip_prefix("/v1/watches/").and_then(|r| r.strip_suffix("/events"))
    {
        if let Err(p) = inputs::check_query(&method, &path, &q) {
            audit(app, Some(&caller), &method, &path, p.status, trace.as_deref());
            return problem(&p);
        }
        let last = req.headers().get("last-event-id").and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<usize>().ok());
        let cred =
            Credential::new(req.headers().get("authorization").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string()).on_behalf(on_behalf.clone());
        let r = watch_stream(app.clone(), caller.clone(), cred, id.to_string(), last, observation.scope()).await;
        audit(app, Some(&caller), &method, &path, r.status().as_u16(), trace.as_deref());
        return r;
    }
    if method == "GET" && path == "/v1/changes" {
        let (paths, from, limit) = match cdc::query(req.uri().query()) {
            Ok(q) => q,
            Err(p) => {
                audit(app, Some(&caller), &method, &path, p.status, trace.as_deref());
                return problem(&p);
            }
        };
        let last = req.headers().get("last-event-id").and_then(|v| v.to_str().ok()).map(String::from);
        let from = last.or(from).unwrap_or_else(|| "now".into());
        let sse = req.headers().get("accept").and_then(|v| v.to_str().ok()).is_some_and(|a| a.contains("text/event-stream"));
        let cred =
            Credential::new(req.headers().get("authorization").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string()).on_behalf(on_behalf.clone());
        let r = changes(app.clone(), caller.clone(), cred, paths, from, limit, sse, observation.scope()).await;
        audit(app, Some(&caller), &method, &path, r.status().as_u16(), trace.as_deref());
        return r;
    }
    // A body that announces itself over the limit is refused before it is read, so before a
    // client that sent `Expect: 100-continue` is told to send it: it reads the 413 and does not
    // write megabytes into a connection the server then closes (a reset of the send hides the
    // answer: the client reports "outcome unknown", OliviaDB/oliviadb#175).
    if req.headers().get("content-length").and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse::<usize>().ok()).is_some_and(|n| n > MAX_BODY) {
        return problem(&Problem::new(413, "body-too-large", format!("request bodies are limited to {MAX_BODY} bytes")));
    }
    let headers = req.headers().clone();
    // The whole body within body_timeout (spec server-limits.md 8): a client that sends it
    // slowly does not hold the connection and its request open longer.
    let body = match tokio::time::timeout(app.http.body_timeout, http_body_util::Limited::new(req.into_body(), MAX_BODY).collect()).await {
        Ok(Ok(b)) => b.to_bytes(),
        Ok(Err(_)) => return problem(&Problem::new(413, "body-too-large", format!("request bodies are limited to {MAX_BODY} bytes"))),
        Err(_) => {
            let mut p = Problem::new(
                408,
                "request-timeout",
                format!("the request body did not arrive within {} ms (body_timeout_ms)", app.http.body_timeout.as_millis()),
            );
            p.retryable = true;
            let r = problem(&p);
            audit(app, Some(&caller), &method, &path, 408, trace.as_deref());
            return r;
        }
    };
    if path == "/mcp" {
        let parsed = serde_json::from_slice::<Value>(&body).ok();
        if app.observe.enabled() {
            observation.name(observability::mcp_span_name(parsed.as_ref(), |tool| mcp::may_call(app, &caller, tool)));
        }
        let mcp_msgs = if app.audit.is_some() { parsed.clone() } else { None };
        let parsed_obj = parsed.filter(Value::is_object);
        // A tool call that reads one node, a card lookup, a short listing or one state key runs
        // on the task that received it, as the same read over HTTP does (`native::small_read`).
        // One that reads past the budget runs again on the blocking pool.
        let first = match &parsed_obj {
            Some(msg) if mcp::small_read_parsed(app, msg) => native::inline(|| observation.run(|| mcp::post_parsed(app, &caller, &headers, msg))).ok(),
            _ => None,
        };
        let r = match first {
            Some(r) => r,
            None => {
                let place = match blocking_place(app).await {
                    Ok(p) => p,
                    Err(r) => {
                        audit(app, Some(&caller), &method, &path, 503, trace.as_deref());
                        return *r;
                    }
                };
                let (a, c) = (app.clone(), caller.clone());
                let scope = observation.scope();
                tokio::task::spawn_blocking(move || {
                    let _place = place;
                    scope.run(|| match &parsed_obj {
                        Some(msg) => mcp::post_parsed(&a, &c, &headers, msg),
                        None => mcp::post(&a, &c, &headers, &body),
                    })
                })
                .await
                .unwrap_or_else(|e| problem(&crate::join_failed(e)))
            }
        };
        // With an audit log the answer is read back (it is a complete JSON body, not a stream),
        // so that the line says which messages the server refused.
        let r = if app.audit.is_some() {
            let (parts, body) = r.into_parts();
            let bytes = http_body_util::BodyExt::collect(body).await.map(|b| b.to_bytes()).unwrap_or_default();
            let reply = serde_json::from_slice::<Value>(&bytes).ok();
            audit_line(
                app,
                "mcp",
                Some(&caller),
                &method,
                &path,
                parts.status.as_u16(),
                trace.as_deref(),
                mcp_audit_extra_value(mcp_msgs.as_ref(), reply.as_ref()),
            );
            Response::from_parts(parts, full(bytes))
        } else {
            r
        };
        return r;
    }
    let a = app.clone();
    let c = caller.clone();
    let (m2, p2) = (method.clone(), path.clone());
    let q_empty = q.is_empty();
    let first = if native::small_read(&a, &m2, &p2, &q) {
        native::inline(|| observation.run(|| over_http(|| handle_sync(&a, &c, &m2, &p2, &q, &headers, &body)))).ok()
    } else {
        None
    };
    let out = match first {
        Some(r) => Ok(r),
        None => {
            let place = match blocking_place(app).await {
                Ok(p) => p,
                Err(r) => {
                    audit(app, Some(&caller), &method, &path, 503, trace.as_deref());
                    return *r;
                }
            };
            let scope = observation.scope();
            tokio::task::spawn_blocking(move || {
                let _place = place;
                scope.run(|| over_http(|| handle_sync(&a, &c, &m2, &p2, &q, &headers, &body)))
            })
            .await
        }
    };
    let mut extra = vec![];
    if let Some(t) = &trace {
        extra.push(("traceparent", t.clone()));
    }
    let out = out.map(|r| {
        r.map(|(st, rep)| match shape_kind {
            Some(k) if st == 200 => {
                if want_v2 {
                    extra.push(("vary", "accept".to_string()));
                    (st, shape::to_v2(k, rep))
                } else {
                    if shape::is_old(k, &rep) {
                        extra.push(("deprecation", "true".to_string()));
                    }
                    (st, rep)
                }
            }
            _ => (st, rep),
        })
    });
    // The handle of a write, as a header too (spec/native-protocol.md 4.15).
    if method != "GET"
        && let Ok(Ok((_, native::Reply::Json(v)))) = &out
        && let Some(id) = v.get("txn_id").and_then(Value::as_str)
    {
        extra.push(("oliviadb-txn-id", id.to_string()));
    }
    let resp = match out {
        Ok(Ok((st, native::Reply::Json(v)))) => json_response(st, &v, &extra),
        Ok(Ok((st, native::Reply::Raw(b)))) => {
            // The validator of a plain node read (a read shaped by parameters is another representation).
            if st == 200
                && method == "GET"
                && q_empty
                && path.starts_with("/v1/aggregates/")
                && let Some(tag) = native::node_etag(&b)
            {
                extra.push(("etag", tag));
            }
            raw_json_response(st, b, &extra)
        }
        Ok(Err(p)) => problem(&p),
        Err(e) => problem(&crate::join_failed(e)),
    };
    audit(app, Some(&caller), &method, &path, resp.status().as_u16(), trace.as_deref());
    resp
}

/// The read of a watch and of its events needs the read scope: `read_path` refuses it too,
/// this gives the refusal its status.
fn need_watch_read(caller: &Caller) -> Result<(), Problem> {
    native::need(caller, oliviadb_mcp::Profile::Read, "a watch needs the read scope (oliviadb.read)")
}

/// `GET /v1/watches/{id}/events`: server-sent events, one per change the watch saw
/// (`id:` its position, so a client resumes with `Last-Event-ID`), a comment every 15 s.
async fn watch_stream(app: Arc<App>, caller: Caller, mut cred: Credential, id: String, last: Option<usize>, scope: oliviadb_observe::Scope) -> Response<Body> {
    let slot = match app.stream_slot(&caller) {
        Ok(s) => s,
        Err(p) => return problem(&p),
    };
    let a = app.clone();
    let (c, i) = (caller.clone(), id.clone());
    let first = tokio::task::spawn_blocking(move || {
        scope.run(|| -> Result<(), Problem> {
            need_watch_read(&c)?;
            let srv = a.session(&c).map_err(|e| Problem::new(403, "forbidden", e))?;
            srv.read_path(&format!("watch/{i}")).map(|_| ()).map_err(|e| Problem::new(404, "not-found", e))
        })
    })
    .await;
    match first {
        Ok(Ok(())) => {}
        Ok(Err(p)) => return problem(&p),
        Err(e) => return problem(&crate::join_failed(e)),
    }
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Frame<Bytes>, Infallible>>(64);
    let mut changes = app.changes();
    changes.borrow_and_update();
    let stream = app.drain.stream();
    tokio::spawn(async move {
        let _slot = slot;
        let _open = stream;
        let mut sent = last.map_or(0, |l| l + 1);
        let mut beat = tokio::time::Instant::now();
        loop {
            app.metrics.stream_polls.fetch_add(1, Ordering::Relaxed);
            let (a, c, i) = (app.clone(), caller.clone(), id.clone());
            let evs = tokio::task::spawn_blocking(move || -> Option<(usize, Vec<Value>)> {
                let srv = a.session(&c).ok()?;
                srv.poll();
                let w = srv.read_path(&format!("watch/{i}")).ok()?;
                Some((w["first"].as_u64().unwrap_or(0) as usize, w["events"].as_array().cloned().unwrap_or_default()))
            })
            .await
            .ok()
            .flatten();
            let Some((first, evs)) = evs else { break };
            // Events before `first` were dropped (the watch keeps its latest ones): the stream
            // goes on from the oldest kept, and the ids show the gap.
            let from = sent;
            for (n, e) in evs.iter().enumerate().map(|(k, e)| (first + k, e)).filter(|(n, _)| *n >= from) {
                let frame = format!("id: {n}\nevent: change\ndata: {e}\n\n");
                if tx.send(Ok(Frame::data(Bytes::from(frame)))).await.is_err() {
                    return;
                }
                sent = n + 1;
            }
            if beat.elapsed() >= KEEP_ALIVE {
                if tx.send(Ok(Frame::data(Bytes::from_static(b": keep-alive\n\n")))).await.is_err() {
                    return;
                }
                beat = tokio::time::Instant::now();
            }
            if !wait_for_change(&mut changes, &tx, beat, &mut cred, &app, false).await {
                return;
            }
        }
    });
    let body = StreamBody::new(tokio_stream::wrappers::ReceiverStream::new(rx)).boxed();
    Response::builder().status(200).header("content-type", "text/event-stream").header("cache-control", "no-store").body(body).unwrap()
}

/// A stream's comment line every 15 s keeps proxies from closing it.
const KEEP_ALIVE: std::time::Duration = std::time::Duration::from_secs(15);

/// Until the notifier says something may have changed, or the keep-alive after `beat` is due;
/// false when the client is gone (or the notifier ended) or when the stream's credential no
/// longer authenticates (the stream then gets one `error` event with the 401 problem first).
async fn wait_for_change(
    changes: &mut tokio::sync::watch::Receiver<u64>,
    tx: &tokio::sync::mpsc::Sender<Result<Frame<Bytes>, Infallible>>,
    beat: tokio::time::Instant,
    cred: &mut Credential,
    app: &App,
    behind: bool,
) -> bool {
    loop {
        // A reader that is behind (the last batch was full) does not wait; the checks
        // below still apply.
        let go = if behind {
            Some(!tx.is_closed())
        } else {
            tokio::select! {
                _ = app.drain.begun() => Some(true),
                r = changes.changed() => Some(r.is_ok()),
                _ = tokio::time::sleep_until(beat + KEEP_ALIVE) => Some(true),
                _ = tx.closed() => Some(false),
                _ = tokio::time::sleep(std::time::Duration::from_secs(1)) => None,
            }
        };
        if go == Some(false) {
            return false;
        }
        if let Err(e) = cred.check(app) {
            let p = Problem::new(401, "unauthorized", e.0);
            let _ = tx.send(Ok(Frame::data(Bytes::from(format!("event: error\ndata: {}\n\n", p.json()))))).await;
            return false;
        }
        // The server drains (SIGTERM): the stream ends cleanly with the retryable problem, so that a
        // client resumes from its last event id (docs/operations.md) instead of finding the
        // connection cut by the exit (issue 292).
        if app.drain.draining() {
            let p = shutting_down_problem();
            let _ = tx.send(Ok(Frame::data(Bytes::from(format!("event: error\ndata: {}\n\n", p.json()))))).await;
            return false;
        }
        if go.is_some() {
            return true;
        }
    }
}

/// `GET /v1/changes` ([`cdc`]): a JSON batch, or server-sent events that go on.
#[allow(clippy::too_many_arguments)]
async fn changes(
    app: Arc<App>,
    caller: Caller,
    mut cred: Credential,
    paths: Vec<String>,
    from: String,
    limit: usize,
    sse: bool,
    scope: oliviadb_observe::Scope,
) -> Response<Body> {
    let slot = if sse {
        match app.stream_slot(&caller) {
            Ok(s) => Some(s),
            Err(p) => return problem(&p),
        }
    } else {
        None
    };
    let (a, c, p, f) = (app.clone(), caller.clone(), paths.clone(), from.clone());
    let first = tokio::task::spawn_blocking(move || scope.run(|| cdc::batch(&a, &c, &p, &f, limit))).await;
    let (recs, mut pos) = match first {
        Ok(Ok(x)) => x,
        Ok(Err(p)) => return problem(&p),
        Err(e) => return problem(&crate::join_failed(e)),
    };
    if !sse {
        return json_response(200, &json!({"changes": recs, "position": pos}), &[]);
    }
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Frame<Bytes>, Infallible>>(64);
    let mut changes = app.changes();
    changes.borrow_and_update();
    let stream = app.drain.stream();
    tokio::spawn(async move {
        let _slot = slot;
        let _open = stream;
        let _stream = native_metrics::Gauge::enter(&app.metrics.http_changes);
        let mut recs = recs;
        let mut beat = tokio::time::Instant::now();
        // The start is fixed (the first batch above has been read); say where it is. No `id`: a
        // reconnecting client's Last-Event-ID stays the last record's position.
        let at = if from == "now" { pos.clone() } else { from };
        let started = format!("event: started\ndata: {}\n\n", json!({"position": at}));
        if tx.send(Ok(Frame::data(Bytes::from(started)))).await.is_err() {
            return;
        }
        loop {
            for r in &recs {
                let frame = format!("id: {}\nevent: change\ndata: {r}\n\n", r["position"].as_str().unwrap_or(""));
                if tx.send(Ok(Frame::data(Bytes::from(frame)))).await.is_err() {
                    return;
                }
                beat = tokio::time::Instant::now();
            }
            if beat.elapsed() >= KEEP_ALIVE {
                if tx.send(Ok(Frame::data(Bytes::from_static(b": keep-alive\n\n")))).await.is_err() {
                    return;
                }
                beat = tokio::time::Instant::now();
            }
            if !wait_for_change(&mut changes, &tx, beat, &mut cred, &app, recs.len() >= limit).await {
                return;
            }
            app.metrics.stream_polls.fetch_add(1, Ordering::Relaxed);
            let (a, c, p, f) = (app.clone(), caller.clone(), paths.clone(), pos.clone());
            match tokio::task::spawn_blocking(move || cdc::batch(&a, &c, &p, &f, limit)).await {
                Ok(Ok((r, next))) => {
                    recs = r;
                    pos = next;
                }
                // The node can no longer serve (stopped, demoted): end the stream; the
                // client resumes from its last event id elsewhere.
                _ => return,
            }
        }
    });
    let body = StreamBody::new(tokio_stream::wrappers::ReceiverStream::new(rx)).boxed();
    Response::builder().status(200).header("content-type", "text/event-stream").header("cache-control", "no-store").body(body).unwrap()
}

/// TLS 1.3 only, from PEM certificate chain and private key.
pub fn tls_config(cert_pem: &[u8], key_pem: &[u8]) -> Result<Arc<rustls::ServerConfig>, String> {
    tls_config_reloadable(cert_pem, key_pem).map(|x| x.0)
}

/// The certificate a TLS listener presents, replaceable while the server runs
/// (`SIGHUP`: the server reads the certificate and key files again; connections already open
/// keep the certificate they started with, new ones get the new one).
#[derive(Debug)]
pub struct CertReloader {
    state: std::sync::RwLock<(Arc<rustls::sign::CertifiedKey>, cert_expiry::CertExpiry)>,
}

const EXPLICIT_CURVE: &str = "an EC key with explicit curve parameters (LibreSSL's openssl, the one of macOS, writes these unless told otherwise); \
    make the key and its certificate again with `-pkeyopt ec_param_enc:named_curve`, or with OpenSSL 3 or later";

/// Whether a DER key spells out a prime-field curve: the field type's identifier
/// (1.2.840.10045.1.1) is part of explicit parameters only.
fn has_explicit_curve(der: &[u8]) -> bool {
    const PRIME_FIELD: [u8; 9] = [0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x01, 0x01];
    der.windows(PRIME_FIELD.len()).any(|w| w == PRIME_FIELD)
}

fn certified_key(cert_pem: &[u8], key_pem: &[u8]) -> Result<(rustls::sign::CertifiedKey, cert_expiry::CertExpiry), String> {
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(cert_pem).collect::<Result<_, _>>().map_err(|e| format!("certificate: {e:?}"))?;
    if certs.is_empty() {
        return Err("certificate: no certificate in the file".into());
    }
    let expiry = cert_expiry::parse_chain(&certs)?;
    let key = PrivateKeyDer::from_pem_slice(key_pem).map_err(|e| format!("private key: {e:?}"))?;
    let provider = rustls::crypto::ring::default_provider();
    // The library reads an EC key only when it names its curve: say so for one that spells
    // the curve's parameters out instead.
    let explicit = has_explicit_curve(key.secret_der());
    let k = CertifiedKey::from_der(certs, key, &provider).map_err(|e| if explicit { format!("private key: {EXPLICIT_CURVE} ({e})") } else { e.to_string() })?;
    Ok((k, expiry))
}

use rustls::sign::CertifiedKey;

impl CertReloader {
    /// Replace the certificate with the one in these PEM files' contents; a pair that does not
    /// parse or whose key does not match the certificate is refused and the old one stays.
    pub fn reload(&self, cert_pem: &[u8], key_pem: &[u8]) -> Result<(), String> {
        let pair = certified_key(cert_pem, key_pem)?;
        self.put(pair);
        Ok(())
    }

    /// Present the new pair; the names the one before had and this one has not.
    fn put(&self, (k, expiry): (CertifiedKey, cert_expiry::CertExpiry)) -> Vec<String> {
        let mut state = self.state.write().unwrap_or_else(|e| e.into_inner());
        let dropped = match (state.0.cert.first(), k.cert.first()) {
            (Some(old), Some(new)) => cert_expiry::dropped_names(old, new),
            _ => vec![],
        };
        *state = (Arc::new(k), expiry);
        dropped
    }

    /// A configuration that presents this certificate, as it is replaced, for the SQL
    /// listener: the versions and suites of [`oliviadb_sql::server::tls_builder`], and no
    /// ALPN list (a PostgreSQL client may name a protocol of its own).
    pub(crate) fn sql_config(self: Arc<Self>, require_tls13: bool) -> Result<Arc<rustls::ServerConfig>, String> {
        Ok(Arc::new(oliviadb_sql::server::tls_builder(require_tls13)?.with_cert_resolver(self)))
    }

    /// Expiry timestamps (Unix epoch seconds) of the currently loaded leaf and chain certificates.
    pub fn expiry(&self) -> cert_expiry::CertExpiry {
        self.state.read().unwrap_or_else(|e| e.into_inner()).1
    }
}

impl rustls::server::ResolvesServerCert for CertReloader {
    fn resolve(&self, _: rustls::server::ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        Some(self.state.read().unwrap_or_else(|e| e.into_inner()).0.clone())
    }
}

/// [`tls_config`] and the handle that replaces its certificate later.
pub fn tls_config_reloadable(cert_pem: &[u8], key_pem: &[u8]) -> Result<(Arc<rustls::ServerConfig>, Arc<CertReloader>), String> {
    let (k, expiry) = certified_key(cert_pem, key_pem)?;
    let reloader = Arc::new(CertReloader { state: std::sync::RwLock::new((Arc::new(k), expiry)) });
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut cfg = rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| e.to_string())?
        .with_no_client_auth()
        .with_cert_resolver(reloader.clone());
    cfg.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Ok((Arc::new(cfg), reloader))
}

static NODELAY_CONNECTIONS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Test counter: HTTP connections accepted with TCP_NODELAY set.
#[doc(hidden)]
pub fn nodelay_connections() -> u64 {
    NODELAY_CONNECTIONS.load(Ordering::Relaxed)
}

/// Accept connections until the listener fails. Without TLS the listener must be on a
/// loopback address.
pub async fn serve(app: Arc<App>, listener: tokio::net::TcpListener, tls: Option<Arc<rustls::ServerConfig>>) -> std::io::Result<()> {
    let limits = app.http.clone();
    serve_with(listener, tls, limits, move |req| {
        let app = app.clone();
        Box::pin(async move { handle(app, req).await })
    })
    .await
}

/// The peer's address of an HTTP request (set by the listener).
#[derive(Clone, Copy)]
pub struct PeerIp(pub std::net::IpAddr);

type Handler = Arc<dyn Fn(Request<Incoming>) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Response<Body>, Infallible>> + Send>> + Send + Sync>;

async fn serve_with<F>(listener: tokio::net::TcpListener, tls: Option<Arc<rustls::ServerConfig>>, limits: limits::HttpLimits, f: F) -> std::io::Result<()>
where
    F: Fn(Request<Incoming>) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Response<Body>, Infallible>> + Send>> + Send + Sync + 'static,
{
    let local: SocketAddr = listener.local_addr()?;
    if tls.is_none() && !local.ip().is_loopback() {
        return Err(std::io::Error::other("plain HTTP is only served on a loopback address; configure TLS"));
    }
    let acceptor = tls.map(tokio_rustls::TlsAcceptor::from);
    let f: Handler = Arc::new(f);
    let conns = limits::Connections::new();
    let limits = Arc::new(limits);
    loop {
        let (sock, peer) = listener.accept().await?;
        // Responses go out as a few small writes (head, body; TLS records): with Nagle's
        // algorithm the second waits for the ACK of the first, which a peer holds back up to
        // 40 ms (delayed ACK; Linux tcp(7), TCP_NODELAY): the p99 of a request/response
        // exchange sat at 44 ms on a keep-alive connection. The native listener does the same.
        if sock.set_nodelay(true).is_ok() {
            NODELAY_CONNECTIONS.fetch_add(1, Ordering::Relaxed);
        }
        // Over a connection limit: closed at once, before TLS, nothing read (spec
        // server-limits.md 8).
        let Ok(slot) = conns.admit(Some(peer.ip()), limits.max_connections, limits.max_connections_per_address) else {
            drop(sock);
            continue;
        };
        let (f, acceptor, limits) = (f.clone(), acceptor.clone(), limits.clone());
        tokio::spawn(async move {
            let _slot = slot;
            let activity = limits::Activity::new();
            let a2 = activity.clone();
            let svc = hyper::service::service_fn(move |mut req: Request<Incoming>| {
                req.extensions_mut().insert(PeerIp(peer.ip()));
                let inflight = a2.begin();
                let answer = f(req);
                async move {
                    let r = answer.await?;
                    Ok::<_, Infallible>(r.map(|body| limits::Tracked { body, _req: inflight }))
                }
            });
            let mut builder = hyper_util::server::conn::auto::Builder::new(hyper_util::rt::TokioExecutor::new());
            builder.http1().timer(hyper_util::rt::TokioTimer::new()).header_read_timeout(limits.header_timeout);
            builder.http2().timer(hyper_util::rt::TokioTimer::new());
            // Before the first request starts, a connection that sends nothing is closed after
            // header_timeout (10 s default); between requests, after idle_timeout (60 s default;
            // OliviaDB/oliviadb-enterprise#48).
            let idle = activity.idle(limits.header_timeout, limits.idle_timeout);
            match acceptor {
                Some(acc) => {
                    let Ok(Ok(s)) = tokio::time::timeout(limits.handshake_timeout, acc.accept(sock)).await else { return };
                    tokio::select! {
                        _ = builder.serve_connection(hyper_util::rt::TokioIo::new(s), svc) => {}
                        _ = idle => {}
                    }
                }
                None => {
                    tokio::select! {
                        _ = builder.serve_connection(hyper_util::rt::TokioIo::new(sock), svc) => {}
                        _ = idle => {}
                    }
                }
            }
        });
    }
}

/// The listener of a high-availability node: until the node is primary (and has opened
/// memory) every request but `/healthz` is answered `503` with a retryable problem
/// document and `Retry-After`, naming the primary when known (`oliviadb-primary` header and
/// `primary` member), so that clients try their other endpoints; `/readyz` is 503 too.
/// While [`HaListener::unready`] holds a reason before that (a primary that does not serve
/// yet), the answers say that reason instead of naming this node as not the primary.
/// Once [`HaListener::activate`] hands over the application it serves as usual, except
/// that `/readyz` answers 503 while [`HaListener::unready`] holds a reason (a primary
/// whose storage froze: it is about to give up its role).
#[derive(Default)]
pub struct HaListener {
    app: std::sync::RwLock<Option<Arc<App>>>,
    /// The listener's connection limits and deadlines (spec `server-limits.md` 8); set
    /// before [`serve_ha`].
    pub limits: std::sync::RwLock<limits::HttpLimits>,
    /// The primary's URL as clients reach it, when this node knows it.
    pub primary: std::sync::RwLock<Option<String>>,
    /// Why this node is not ready although it serves (`/readyz` 503).
    pub unready: std::sync::RwLock<Option<String>>,
    /// Asked on every `/readyz` as well: a reason not to be ready that the application
    /// knows at once (a write that froze the storage), before the node's loop has set
    /// [`HaListener::unready`].
    pub probe: std::sync::RwLock<Option<Probe>>,
    /// Asked after a request is done and before its answer leaves, and before each event of
    /// a stream: why this node may no longer answer (another node may have taken over, so
    /// what was just read may be old).
    pub read_gate: std::sync::RwLock<Option<ReadGate>>,
    /// The pair's own metric lines, added to `/metrics`; a node that does not serve gives
    /// only these (plus the TLS certificate gauges when [`HaListener::tls`] is set).
    pub gauges: std::sync::RwLock<Option<Gauges>>,
    /// The listener's reloadable TLS certificate handle, so a standby's `/metrics` reports
    /// `oliviadb_tls_cert_expires_in_seconds` as the primary does (OliviaDB/oliviadb-enterprise#34).
    pub tls: std::sync::RwLock<Option<Arc<CertReloader>>>,
    /// Set by [`HaListener::drain`]: every request but `/healthz` is refused, 503 `shutting-down`.
    draining: std::sync::atomic::AtomicBool,
}

/// The text of [`HaListener::gauges`], in the format of `/metrics`.
pub type Gauges = Arc<dyn Fn() -> String + Send + Sync>;

/// The check of [`HaListener::read_gate`]. It may take a while (a question to the peer).
pub type ReadGate = Arc<dyn Fn() -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<String>> + Send>> + Send + Sync>;

/// The answer in place of one that must not leave. A request that only reads was not done and
/// is sent again elsewhere (503); any other may have been applied, so its outcome is unknown
/// (504). The connection is closed: a kept one would come back to this node.
fn gated(read: bool, why: &str) -> Response<Body> {
    let mut p = if read {
        let mut p = Problem::new(503, "unavailable", format!("this node may not answer: {why}"));
        p.retryable = true;
        p
    } else {
        Problem::new(504, "outcome-unknown", format!("this node may not answer: {why}; the request may have been applied: read before you send it again"))
    };
    p.retryable = read;
    let mut extra = vec![("connection", "close".to_string())];
    if read {
        extra.push(("retry-after", "1".to_string()));
    }
    json_response(p.status, &p.json(), &extra)
}

/// Whether a request cannot have changed anything.
fn only_reads(method: &hyper::Method, path: &str) -> bool {
    method == hyper::Method::GET
        || method == hyper::Method::HEAD
        || matches!(
            path,
            "/v1/memory/recall"
                | "/v1/memory/search"
                | "/v1/memory/read"
                | "/v1/memory/query"
                | "/v1/memory/expand"
                | "/v1/memory/facts/list"
                | "/v1/memory/episodes/list"
                | "/v1/memory/export"
                | "/v1/admin/subjects/export"
                | "/v1/data/recall"
                | "/v1/state/get"
                | "/v1/state/get_many"
                | "/v1/state/list"
                | "/v1/state/namespaces"
                | "/v1/state/search"
        )
}

/// A stream whose every frame passes the gate before it leaves; the first one that may not
/// ends it (the client resumes elsewhere from its last event id).
fn gate_stream(r: Response<Body>, gate: ReadGate) -> Response<Body> {
    let (parts, mut body) = r.into_parts();
    let (tx, rx) = tokio::sync::mpsc::channel(1);
    tokio::spawn(async move {
        loop {
            let frame = tokio::select! {
                f = body.frame() => f,
                _ = tx.closed() => return,
            };
            let Some(frame) = frame else { return };
            if gate().await.is_some() || tx.send(frame).await.is_err() {
                return;
            }
        }
    });
    Response::from_parts(parts, StreamBody::new(tokio_stream::wrappers::ReceiverStream::new(rx)).boxed())
}

/// A readiness check, asked at each `/readyz` request: why not ready, if not (the text the
/// answer gives).
pub type Probe = Arc<dyn Fn() -> Option<String> + Send + Sync>;

impl HaListener {
    pub fn new() -> Arc<HaListener> {
        Arc::new(HaListener::default())
    }

    pub fn activate(&self, app: Arc<App>) {
        if let Some(n) = &app.native
            && let Err(e) = n.serve_as_primary()
        {
            // The maintenance pass tries again.
            crate::elog!("{}", serde_json::json!({"index_check_not_written":e}));
        }
        if self.draining.load(std::sync::atomic::Ordering::SeqCst) {
            app.drain.begin();
        }
        *self.app.write_ok() = Some(app);
    }

    /// The node is shutting down (OliviaDB/oliviadb#173, `drain`): new requests are refused (503
    /// `shutting-down`, retryable, `/readyz` 503, `/healthz` still answers) and the requests in
    /// work finish, for up to `grace` for those that only read and as long as it takes for those
    /// that may write. Returns how many reads the deadline cut. A node that is not primary has no
    /// requests in work and returns at once; one that becomes primary meanwhile does not serve.
    /// The binary that runs the node calls this on SIGTERM before it hands the role over and exits.
    pub fn drain(&self, grace: std::time::Duration, log: impl FnMut(usize, usize)) -> usize {
        self.draining.store(true, std::sync::atomic::Ordering::SeqCst);
        let app = self.app.read_ok().clone();
        match app {
            Some(app) => {
                app.drain.begin();
                app.drain.wait(grace, log)
            }
            None => 0,
        }
    }

    pub fn is_active(&self) -> bool {
        self.app.read_ok().is_some()
    }

    fn standby_response(&self, path: &str) -> Response<Body> {
        if path == "/healthz" {
            return json_response(200, &json!({"status": "standby"}), &[]);
        }
        let primary = self.primary.read_ok().clone();
        let why = self.unready.read_ok().clone();
        let detail = why.map_or_else(|| "this node is not the primary: retry, or use another endpoint".to_string(), |w| format!("not ready: {w}"));
        let mut p = Problem::new(503, "unavailable", detail);
        p.retryable = true;
        let mut v = p.json();
        // Closed, so that the next try is a new connection: a balancer may then take it to
        // the primary.
        let mut extra = vec![("retry-after", "1".to_string()), ("connection", "close".to_string())];
        if let Some(u) = &primary {
            v["primary"] = json!(u);
            extra.push(("oliviadb-primary", u.clone()));
        }
        json_response(503, &v, &extra)
    }
}

/// Serve an [`HaListener`].
pub async fn serve_ha(ha: Arc<HaListener>, listener: tokio::net::TcpListener, tls: Option<Arc<rustls::ServerConfig>>) -> std::io::Result<()> {
    let limits = ha.limits.read_ok().clone();
    serve_with(listener, tls, limits, move |req| {
        let ha = ha.clone();
        Box::pin(async move {
            let app = ha.app.read_ok().clone();
            if ha.draining.load(std::sync::atomic::Ordering::SeqCst) && req.uri().path() != "/healthz" {
                return Ok(shutting_down());
            }
            if app.is_some()
                && req.uri().path() == "/readyz"
                && let Some(why) = ha.unready.read_ok().clone().or_else(|| {
                    let p = ha.probe.read_ok().clone();
                    p.and_then(|p| p())
                })
            {
                let mut p = Problem::new(503, "unavailable", format!("not ready: {why}"));
                p.retryable = true;
                return Ok(json_response(503, &p.json(), &[("retry-after", "1".to_string())]));
            }
            let path = route_alias(&fold_encoded_path(req.uri().path()));
            let gauges = (path == "/metrics").then(|| ha.gauges.read_ok().clone()).flatten();
            let Some(app) = app else {
                if path == "/metrics" {
                    let tls = ha.tls.read_ok().clone();
                    if gauges.is_some() || tls.is_some() {
                        let mut text = gauges.map(|g| g()).unwrap_or_default();
                        if let Some(t) = tls {
                            text.push_str(&observability::render_tls_metrics(&t));
                        }
                        return Ok(Response::builder().status(200).header("content-type", "text/plain; version=0.0.4").body(full(text)).unwrap());
                    }
                }
                return Ok(ha.standby_response(req.uri().path()));
            };
            // What says nothing about the data is answered anyway.
            let gate = ha.read_gate.read_ok().clone().filter(|_| !matches!(path.as_str(), "/healthz" | "/readyz" | "/metrics" | "/v1/openapi.json"));
            let Some(gate) = gate else {
                let Ok(r) = handle(app, req).await;
                // Only for a caller the server gave its own metrics.
                return Ok(match gauges {
                    Some(g) if r.status() == 200 => {
                        let (parts, body) = r.into_parts();
                        let mut text = body.collect().await.map(|b| b.to_bytes().to_vec()).unwrap_or_default();
                        text.extend_from_slice(g().as_bytes());
                        Response::from_parts(parts, full(text))
                    }
                    _ => r,
                });
            };
            let read = only_reads(req.method(), &path);
            let Ok(r) = handle(app, req).await;
            // Asked after the request is done: what it read was current if no other node had
            // taken over by now.
            if let Some(why) = gate().await {
                // A refusal that says "not done" tells nothing of the data: it stands, and
                // the connection is closed.
                return Ok(if r.status() == 503 {
                    let mut r = r;
                    r.headers_mut().insert(hyper::header::CONNECTION, hyper::header::HeaderValue::from_static("close"));
                    r
                } else {
                    gated(read, &why)
                });
            }
            let stream = r.headers().get("content-type").is_some_and(|v| v.as_bytes().starts_with(b"text/event-stream"));
            Ok(if stream { gate_stream(r, gate) } else { r })
        })
    })
    .await
}

/// The problem for a request task that panicked or was cancelled: the client gets a plain
/// message, the details (the panic text, lock names) go to the log only.
pub fn join_failed(e: tokio::task::JoinError) -> Problem {
    elog!("request task failed: {e}");
    Problem::new(500, "internal", "internal error; the request was not completed")
}

#[cfg(test)]
mod from_tool_tests {
    use super::Problem;

    /// OliviaDB/oliviadb#296: a write that fails because the key store cannot be written (a full
    /// disk) was not applied and can be sent again: 503 retryable, as the other writes of a
    /// write freeze, not 422.
    #[test]
    fn a_key_store_error_is_a_retryable_503() {
        for m in ["key store: No space left on device (os error 28)", "unavailable, retry: key store: No space left on device"] {
            let p = Problem::from_tool(m.to_string());
            assert_eq!((p.status, p.retryable), (503, true), "{m}");
        }
        let p = Problem::from_tool("invalid: a field is too long".to_string());
        assert_eq!((p.status, p.retryable), (422, false));
    }

    /// Issue 1050: a block that fails its checksum is a fault of the server's storage, not of
    /// the request: 500 `data-damaged`, not retried, the text kept. Memory and data routes.
    #[test]
    fn a_damaged_block_is_a_500_data_damaged() {
        let e = oliviadb_core::Error::Corruption("table 1 slot 0x5a0: table: block checksum mismatch (file durable/t-00000001.sst)".into());
        let text = format!("engine: {e}");
        for p in [Problem::from_tool(text.clone()), Problem::from_tool(format!("{text} (SQLSTATE XX000)")), Problem::from(e)] {
            assert_eq!((p.status, p.kind, p.retryable), (500, "data-damaged", false), "{}", p.detail);
            assert!(p.detail.contains("block checksum mismatch (file <file>)") && !p.detail.contains("t-00000001"), "{}", p.detail);
        }
    }

    /// A key file that is lost or does not open stays so until a person puts it back: clients
    /// repeat what is marked retryable on their own, so it is not.
    #[test]
    fn a_lost_or_damaged_key_is_a_503_that_is_not_retried() {
        let lost = oliviadb_memory::crypto::CryptoError::Lost("keys/6b".into()).to_string();
        let damaged = format!("integrity: {}6b does not open under the master key", oliviadb_memory::crypto::DATA_KEY_FILE);
        for m in [lost.clone(), format!("key store: {lost}"), damaged.clone(), format!("key store: {damaged}")] {
            let p = Problem::from_tool(m.clone());
            assert_eq!((p.status, p.retryable), (503, false), "{m}");
        }
    }
}

#[cfg(test)]
mod freeze_retry_tests {
    use super::*;

    /// The freeze an operator ends is not retryable (issue 950); an HA node's freeze is, because
    /// the standby takes over (docs/ha-internals.md).
    #[test]
    fn only_the_operators_freeze_is_not_retryable() {
        let core = oliviadb_core::Error::Poisoned.to_string();
        let p = Problem::from_tool(core);
        assert_eq!((p.status, p.retryable), (503, false), "{}", p.detail);
        let p = Problem::from_tool("writes frozen on this node (disk): the standby takes over; retry".into());
        assert_eq!((p.status, p.retryable), (503, true), "{}", p.detail);
    }
}

#[cfg(test)]
mod read_gate_tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// A stream ends at the first event that may not leave: what was queued before the gate
    /// closed and not yet sent stays on the node.
    #[tokio::test]
    async fn a_stream_ends_when_the_gate_closes() {
        let (tx, rx) = tokio::sync::mpsc::channel::<Result<Frame<Bytes>, Infallible>>(4);
        let r = Response::new(StreamBody::new(tokio_stream::wrappers::ReceiverStream::new(rx)).boxed());
        let closed = Arc::new(AtomicBool::new(false));
        let c = closed.clone();
        let gate: ReadGate = Arc::new(move || {
            let no = c.load(Ordering::SeqCst).then(|| "no lease".to_string());
            Box::pin(async move { no })
        });
        let mut body = gate_stream(r, gate).into_body();
        tx.send(Ok(Frame::data(Bytes::from_static(b"one")))).await.unwrap();
        let first = body.frame().await.unwrap().unwrap().into_data().unwrap();
        assert_eq!(&first[..], b"one");
        closed.store(true, Ordering::SeqCst);
        tx.send(Ok(Frame::data(Bytes::from_static(b"two")))).await.unwrap();
        assert!(body.frame().await.is_none());
    }
}
