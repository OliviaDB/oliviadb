// SPDX-License-Identifier: Apache-2.0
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

pub mod auth;
pub mod cdc;
pub mod config;
pub mod console;
pub mod dli;
pub mod dli_programs;
pub mod layouts;
pub mod limits;
pub mod mcp;
pub mod mem0;
pub mod memquery;
pub mod models;
pub mod models_external;
pub mod native;
pub mod openapi;
pub mod reports;
pub mod resp;
pub mod sql;
pub mod wire;

use auth::{AuthConfig, Caller};
use bytes::Bytes;
use http_body_util::{BodyExt, Full, StreamBody, combinators::BoxBody};
use hyper::body::{Frame, Incoming};
use hyper::{Request, Response};
use oliviadb_mcp::{Core, Server};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

pub type Body = BoxBody<Bytes, Infallible>;

/// The OpenAPI document of this API.
pub const OPENAPI: &str = include_str!("../../../../spec/oliviadb-api.openapi.json");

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
        TxnLimits { default_records: 16, max_records: 256, max_bytes: 4 << 20 }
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
struct Metrics {
    by_route: Mutex<BTreeMap<(String, u16), u64>>,
    in_flight: AtomicU64,
    /// Looks of event streams at their watch or change position.
    stream_polls: AtomicU64,
    /// Looks of the streams' notifier at the change mark, and the times it woke the streams.
    notifier_looks: AtomicU64,
    notifier_wakes: AtomicU64,
    txn: Mutex<TxnMetrics>,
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
        let mut m = self.metrics.txn.lock().unwrap();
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
        *self.metrics.txn.lock().unwrap().refused.entry(status).or_insert(0) += 1;
    }

    /// The audit entry of a committed transaction that wrote several records.
    pub(crate) fn audit_txn(&self, entry: Value) {
        if let Some(a) = &self.audit {
            let mut w = a.lock().unwrap();
            let _ = writeln!(w, "{entry}");
            let _ = w.flush();
        }
    }
}

pub struct App {
    pub core: Arc<Core>,
    pub auth: AuthConfig,
    pub provider: Arc<dyn Provider>,
    metrics: Metrics,
    /// One JSON line per request (identity, route, status, trace).
    audit: Option<Arc<Mutex<Box<dyn std::io::Write + Send>>>>,
    /// Access profiles enforced on data calls.
    pub access: Option<Arc<AccessProfiles>>,
    /// How often watch streams look for changes.
    pub watch_interval: std::time::Duration,
    /// The native data plane: aggregates of the schema served under profiles.
    pub native: Option<Arc<native::Native>>,
    /// Waits before answering failed authentications, per address (both listeners).
    pub backoff: wire::Backoff,
    /// The DL/I databases served read only (`GET /v1/dli/...`), when configured.
    pub dli: Option<Arc<dli::Dli>>,
    /// Whether MCP sessions get the data tools ([`mcp::DataTools`]; `mcp_data`, default true).
    pub mcp_data: bool,
    /// Principals (tenant, principal) whose API keys say `"mcp_data": false`: their MCP
    /// sessions get memory and agent state only, whatever the server-wide `mcp_data` says.
    pub mcp_data_off: std::collections::HashSet<(String, String)>,
    /// Whether the proposals routes and tools are on (`proposals`, default true).
    pub proposals: bool,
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

/// A place among the open streams, given back when the stream ends.
struct StreamSlot {
    open: Arc<Mutex<HashMap<String, usize>>>,
    who: String,
}

impl Drop for StreamSlot {
    fn drop(&mut self) {
        let mut o = self.open.lock().unwrap();
        if let Some(n) = o.get_mut(&self.who) {
            *n -= 1;
            if *n == 0 {
                o.remove(&self.who);
            }
        }
    }
}

impl App {
    /// A place for one more event stream of `caller`, or 429.
    fn stream_slot(&self, caller: &Caller) -> Result<StreamSlot, Problem> {
        let who = format!("{}/{}", caller.identity.tenant, caller.identity.principal);
        let mut o = self.open_streams.lock().unwrap();
        let total: usize = o.values().sum();
        if total >= self.streams.max_total {
            return Err(Problem::new(429, "too-many-requests", format!("{total} event streams are open on this server (at most {})", self.streams.max_total)));
        }
        let n = o.entry(who.clone()).or_insert(0);
        if *n >= self.streams.max_per_principal {
            return Err(Problem::new(
                429,
                "too-many-requests",
                format!("{n} event streams of this principal are open (at most {})", self.streams.max_per_principal),
            ));
        }
        *n += 1;
        Ok(StreamSlot { open: self.open_streams.clone(), who })
    }
}

impl App {
    pub fn new(core: Arc<Core>, auth: AuthConfig, provider: Arc<dyn Provider>) -> App {
        App {
            core,
            auth,
            provider,
            metrics: Metrics::default(),
            audit: None,
            access: None,
            watch_interval: std::time::Duration::from_millis(250),
            native: None,
            backoff: wire::Backoff::default(),
            dli: None,
            mcp_data: true,
            mcp_data_off: Default::default(),
            proposals: true,
            mcp_origin: None,
            streams: StreamLimits::default(),
            http: limits::HttpLimits::default(),
            open_streams: Arc::new(Mutex::new(HashMap::new())),
            rates_by_address: limits::Rates::default(),
            rates_by_caller: limits::Rates::default(),
            blocking: std::sync::OnceLock::new(),
            ticker: std::sync::OnceLock::new(),
        }
    }

    pub fn with_audit(mut self, w: Box<dyn std::io::Write + Send>) -> App {
        self.audit = Some(Arc::new(Mutex::new(w)));
        self
    }

    /// Enforce access profiles on data calls.
    pub fn with_profiles(mut self, p: AccessProfiles) -> App {
        self.access = Some(Arc::new(p));
        self
    }

    /// Serve the aggregates of the enforced schema natively (`native`): their layouts
    /// are registered in memory's state tree. Without profiles, or when the schema
    /// declares no aggregate with typed keys, nothing changes.
    pub fn with_native_data(mut self) -> Result<App, String> {
        let Some(ap) = &self.access else { return Ok(self) };
        self.native = native::Native::open(self.core.memory(), &ap.profiles.schema)?.map(Arc::new);
        Ok(self)
    }

    /// Serve typed native aggregates through an alternate transaction backend.
    /// This does not replace the memory plane, SQL, or the DL/I provider.
    pub fn with_native_store(mut self, store: Arc<dyn native::store::Store>) -> Result<App, String> {
        let ap = self.access.as_ref().ok_or("alternate native storage requires schema profiles")?;
        self.native = native::Native::open_with_store(self.core.memory(), &ap.profiles.schema, Some(store))?.map(Arc::new);
        Ok(self)
    }

    /// Where records of calls let through by observe mode go: the audit log, or standard
    /// error without one.
    pub fn observer(&self) -> Arc<dyn Fn(&Value) + Send + Sync> {
        let audit = self.audit.clone();
        Arc::new(move |v: &Value| match &audit {
            Some(a) => {
                let mut w = a.lock().unwrap();
                let _ = writeln!(w, "{v}");
                let _ = w.flush();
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
        Some((self.core.memory().last_ts(), self.provider.change_mark()?))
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
        let srv = self.provider.session(&self.core, caller)?.with_memory_sql(Arc::new(memquery::SqlEngine::default()));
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
}

impl Problem {
    pub fn new(status: u16, kind: &'static str, detail: impl Into<String>) -> Problem {
        Problem { status, kind, detail: detail.into(), retryable: false, version: None, members: vec![] }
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
        Problem { status: 504, kind: "outcome-unknown", detail: detail.into(), retryable: false, version, members: vec![] }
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

    /// A failed tool call to a status: the tool messages are those of the MCP server.
    pub(crate) fn from_tool(msg: String) -> Problem {
        let m = msg.to_ascii_lowercase();
        if let Some(i) = m.find(oliviadb_memory::OUTCOME_UNKNOWN) {
            // "outcome unknown: committed on this node (in version N) ..."
            let version = m[i..].split("in version ").nth(1).and_then(|r| r.split(')').next()).and_then(|n| n.trim().parse().ok());
            return Problem::outcome_unknown(version, msg);
        }
        let (status, kind) = if m.starts_with(oliviadb_mcp::REFUSED_BY_PROFILE) || m.starts_with("forbidden: ") {
            (403, "forbidden")
        } else if m.starts_with("quota exceeded") {
            (429, "too-many-requests")
        } else if m.contains("retryable") || m.contains("standby") || m.contains("blocked") || m.contains("unavailable") || m.contains("not primary") {
            (503, "unavailable")
        } else if m.contains("expected_version") || m.contains("version conflict") || m.contains("conflict") {
            (409, "conflict")
        } else if m.contains("min_ts") || m.contains("not yet applied") || m.contains("newer than") {
            (412, "not-yet-visible")
        } else if m.contains("not found") || m.contains("not visible") || m.contains("no such") || m.contains("not in this pack") || m.contains("unknown path")
        {
            (404, "not-found")
        } else if m.contains("not confirmed") || m.contains("confirmation") {
            (403, "confirmation-required")
        } else {
            (422, "invalid-request")
        };
        Problem { status, kind, detail: msg, retryable: status == 503 || status == 429, version: None, members: vec![] }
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
fn challenges(app: &App) -> Vec<(&'static str, String)> {
    let mut bearer = "Bearer realm=\"oliviadb\"".to_string();
    if let Some(j) = &app.auth.jwt {
        // The resource identifier is the audience: its origin hosts the metadata, at the
        // path-suffixed well-known URI when the resource has a path.
        let rest = j.audience.split_once("://").map_or(j.audience.as_str(), |x| x.1);
        let (scheme, host_path) = (j.audience.split_once("://").map_or("https", |x| x.0), rest);
        let (host, path) = host_path.split_once('/').map_or((host_path, ""), |(h, p)| (h, p));
        let suffix = if path.is_empty() { String::new() } else { format!("/{path}") };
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
    json_response(p.status, &p.json(), &extra)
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

fn query(q: Option<&str>) -> BTreeMap<String, String> {
    q.unwrap_or("").split('&').filter(|x| !x.is_empty()).map(|kv| kv.split_once('=').map_or((pct(kv), String::new()), |(k, v)| (pct(k), pct(v)))).collect()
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
        ("POST", "/v1/state/list") => "state_list",
        ("POST", "/v1/state/namespaces") => "state_namespaces",
        ("POST", "/v1/state/search") => "state_search",
        _ => return None,
    })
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
    if let Some(r) = native::handle_reply(app, caller, method, path, q, body) {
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
        let v: Value = serde_json::from_slice(body).map_err(|e| Problem::new(400, "malformed-json", e.to_string()))?;
        if !v.is_object() {
            return Err(Problem::new(400, "malformed-json", "the body must be a JSON object"));
        }
        Ok(v)
    };
    let call = |tool: &str, args: &Value, rs: Option<&str>| -> Result<Value, Problem> {
        srv.call_tool_state(tool, args, rs).map_err(|e| match e {
            None => Problem::new(403, "forbidden", format!("{tool} is not granted to this caller")),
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
        let mut args = parse()?;
        if tool == "memory_remember"
            && args.get("step_id").is_none()
            && let Some(k) = headers.get("idempotency-key").and_then(|v| v.to_str().ok())
        {
            args["step_id"] = json!(k);
        }
        let rs = args.as_object_mut().and_then(|o| o.remove("request_state")).and_then(|v| v.as_str().map(String::from));
        let r = call(tool, &args, rs.as_deref())?;
        if r.get("input_required").is_some() {
            return Ok((202, r));
        }
        return Ok((200, r));
    }
    // Confirmations (subject erasure): a request that cannot be undone waits until another
    // principal with the admin profile confirms it here (the step-up outside the channel
    // that made it). GET shows what waits, POST confirms.
    if let Some(nonce) = path.strip_prefix("/v1/admin/confirmations/") {
        if !caller.identity.profiles.contains(&oliviadb_mcp::Profile::Admin) {
            return Err(Problem::new(403, "forbidden", "confirmations need the admin profile"));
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
            _ => Err(Problem::new(405, "method-not-allowed", "GET or POST")),
        };
    }
    match (method, path) {
        ("GET", "/v1/path") => {
            let p = q.get("p").ok_or_else(|| Problem::new(400, "invalid-request", "query parameter p (the path) is required"))?;
            Ok((200, call("memory_browse", &json!({"path": p}), None)?))
        }
        ("GET", "/v1/data/catalog") => Ok((200, call("memory_browse", &json!({"path": "CATALOG"}), None)?)),
        ("GET", "/v1/admin/stats") | ("GET", "/v1/admin/check") => {
            if !caller.identity.profiles.contains(&oliviadb_mcp::Profile::Admin) {
                return Err(Problem::new(403, "forbidden", "operator reports need the admin profile"));
            }
            let name = &path["/v1/admin/".len()..];
            // The provider's report when it has one (the enterprise agent server: its
            // DL/I replica), else the open server's own over its storage.
            let r = app.provider.report(name).or_else(|| reports::storage_report(app.core.memory(), name).map(Ok));
            match r {
                Some(Ok(mut v)) => {
                    // The native aggregates' listing indexes against their nodes (entries
                    // missing, in excess or different, per type; 0 when they agree).
                    if name == "check"
                        && let Some(n) = &app.native
                        && let Value::Object(o) = &mut v
                    {
                        let c = n.check_listings().map_err(|e| Problem::new(500, "internal", e))?;
                        o.insert("listing_indexes".into(), json!(c));
                    }
                    Ok((200, v))
                }
                Some(Err(e)) => Err(Problem::new(500, "internal", e)),
                None => Err(Problem::new(404, "not-found", format!("this server has no {name} report"))),
            }
        }
        ("POST", "/v1/watches") => {
            let a = parse()?;
            let (tool, args) =
                if a.get("paths").is_some() { ("data_watch", json!({"paths": a["paths"]})) } else { ("memory_watch", json!({"entities": a["entities"]})) };
            let r = call(tool, &args, None)?;
            let uri = r["uri"].as_str().unwrap_or("").to_string();
            let id = uri.rsplit('/').next().unwrap_or("").to_string();
            Ok((201, json!({"id": id, "uri": uri})))
        }
        ("GET", p) if p.starts_with("/v1/watches/") && !p.ends_with("/events") => {
            let id = &p["/v1/watches/".len()..];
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

pub(crate) fn audit(app: &App, caller: Option<&Caller>, method: &str, path: &str, status: u16, trace: Option<&str>) {
    if let Some(a) = &app.audit {
        let line = json!({
            "ts_ms": std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0),
            "tenant": caller.map(|c| c.identity.tenant.clone()),
            "principal": caller.map(|c| c.identity.principal.clone()),
            "user": caller.and_then(|c| c.user.clone()),
            "auth": caller.map(|c| c.method),
            "key": caller.and_then(|c| c.key_id.clone()),
            "method": method, "path": path, "status": status, "traceparent": trace,
        });
        let mut w = a.lock().unwrap();
        let _ = writeln!(w, "{line}");
        let _ = w.flush();
    }
}

use std::io::Write as _;

fn metrics_text(app: &App) -> String {
    let mut t = String::from("# TYPE oliviadb_http_requests_total counter\n");
    for ((route, st), n) in app.metrics.by_route.lock().unwrap().iter() {
        t.push_str(&format!("oliviadb_http_requests_total{{route=\"{route}\",status=\"{st}\"}} {n}\n"));
    }
    t.push_str(&format!("# TYPE oliviadb_http_in_flight gauge\noliviadb_http_in_flight {}\n", app.metrics.in_flight.load(Ordering::Relaxed)));
    t.push_str(&format!("# TYPE oliviadb_stream_polls_total counter\noliviadb_stream_polls_total {}\n", app.metrics.stream_polls.load(Ordering::Relaxed)));
    let m = app.metrics.txn.lock().unwrap();
    for (name, v) in [("commits", m.commits), ("attempts", m.attempts), ("pessimistic", m.pessimistic)] {
        t.push_str(&format!("# TYPE oliviadb_txn_{name}_total counter\n"));
        for (label, n) in ["one", "several"].iter().zip(v) {
            t.push_str(&format!("oliviadb_txn_{name}_total{{records=\"{label}\"}} {n}\n"));
        }
    }
    t.push_str(&format!("# TYPE oliviadb_txn_records_total counter\noliviadb_txn_records_total {}\n", m.records));
    t.push_str("# TYPE oliviadb_txn_refused_total counter\n");
    for st in [403u16, 413] {
        t.push_str(&format!("oliviadb_txn_refused_total{{status=\"{st}\"}} {}\n", m.refused.get(&st).copied().unwrap_or(0)));
    }
    t
}

/// The route label for metrics: fixed paths as they are, watch ids folded.
fn route_label(path: &str) -> String {
    if path.starts_with("/console") {
        return "/console".into();
    }
    if path.starts_with("/v1/aggregates/") {
        return "/v1/aggregates/{path}".into();
    }
    if path.starts_with("/v1/lookup/") {
        return "/v1/lookup/{index}".into();
    }
    if path.starts_with("/v1/vector-search/") {
        return "/v1/vector-search/{index}".into();
    }
    if path.starts_with("/v1/search/") {
        return "/v1/search/{aggregate}".into();
    }
    if path.starts_with("/v1/layouts/") {
        return "/v1/layouts/{id}".into();
    }
    if let Some(rest) = path.strip_prefix("/v1/proposals/") {
        return match rest.split_once('/') {
            Some((_, action)) if matches!(action, "approve" | "reject" | "withdraw") => format!("/v1/proposals/{{id}}/{action}"),
            _ => "/v1/proposals/{id}".into(),
        };
    }
    if path.starts_with("/v1/admin/layouts/") {
        return "/v1/admin/layouts/{id}".into();
    }
    if path.starts_with("/v1/dli/") {
        return "/v1/dli/{path}".into();
    }
    if let Some(rest) = path.strip_prefix("/v1/watches/") {
        return if rest.ends_with("/events") { "/v1/watches/{id}/events".into() } else { "/v1/watches/{id}".into() };
    }
    if ["/v1/memories", "/v2/", "/v3/", "/v1/ping", "/v1/entities", "/v1/batch", "/v1/feedback", "/v1/event"].iter().any(|p| path.starts_with(p)) {
        return "mem0".into();
    }
    if tool_of("POST", path).is_some()
        || matches!(
            path,
            "/v1/path"
                | "/v1/data/catalog"
                | "/v1/watches"
                | "/healthz"
                | "/readyz"
                | "/metrics"
                | "/v1/openapi.json"
                | "/mcp"
                | "/v1/admin/stats"
                | "/v1/admin/check"
                | "/v1/changes"
                | "/v1/txn"
                | "/v1/proposals"
                | "/v1/admin/aggregates/erase"
                | "/v1/admin/layouts"
        )
    {
        path.to_string()
    } else {
        "other".into()
    }
}

/// Serve one HTTP request.
/// 429 `rate-limited` with `Retry-After` (whole seconds, at least 1): `who` names the limit.
fn rate_limited(who: &str, wait: std::time::Duration) -> Response<Body> {
    let secs = wait.as_secs_f64().ceil().max(1.0) as u64;
    let mut p = Problem::new(429, "rate-limited", format!("too many requests {who} (http_limits); retry after {secs} s"));
    p.retryable = true;
    json_response(429, &p.json(), &[("retry-after", secs.to_string())])
}

/// A place in the blocking pool, waited for up to `blocking_wait`; else 503 `busy`, retryable
/// (spec server-limits.md 8): the pool's threads are bounded, a burst of slow requests waits
/// in line instead of starting a thread each.
async fn blocking_place(app: &App) -> Result<tokio::sync::OwnedSemaphorePermit, Box<Response<Body>>> {
    let sem = app.blocking.get_or_init(|| Arc::new(tokio::sync::Semaphore::new(app.http.max_blocking.max(1)))).clone();
    match tokio::time::timeout(app.http.blocking_wait, sem.acquire_owned()).await {
        Ok(Ok(p)) => Ok(p),
        _ => {
            let mut p = Problem::new(503, "busy", format!("{} requests are being worked on (http_limits.max_blocking); retry", app.http.max_blocking));
            p.retryable = true;
            Err(Box::new(json_response(503, &p.json(), &[("retry-after", "1".to_string())])))
        }
    }
}

pub async fn handle(app: Arc<App>, req: Request<Incoming>) -> Result<Response<Body>, Infallible> {
    app.metrics.in_flight.fetch_add(1, Ordering::Relaxed);
    let method = req.method().as_str().to_string();
    let path = req.uri().path().to_string();
    let r = handle_inner(&app, req).await;
    app.metrics.in_flight.fetch_sub(1, Ordering::Relaxed);
    *app.metrics.by_route.lock().unwrap().entry((route_label(&path), r.status().as_u16())).or_insert(0) += 1;
    let _ = method;
    Ok(r)
}

async fn handle_inner(app: &Arc<App>, req: Request<Incoming>) -> Response<Body> {
    let method = req.method().as_str().to_string();
    let path = req.uri().path().to_string();
    match (method.as_str(), path.as_str()) {
        ("GET", "/healthz") | ("GET", "/readyz") => return json_response(200, &json!({"status": "ok"}), &[]),
        ("GET", "/v1/openapi.json") => {
            return Response::builder().status(200).header("content-type", "application/json").body(full(OPENAPI)).unwrap();
        }
        ("GET", "/console") | ("GET", "/console/") | ("GET", "/console/app.js") | ("GET", "/console/app.css") => return console::asset(&path),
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
            return json_response(403, &json!({"jsonrpc": "2.0", "error": {"code": -32600, "message": "Origin not allowed"}}), &[]);
        }
    }
    // OAuth 2.0 Protected Resource Metadata (RFC 9728), served without credentials: a client
    // that has none cannot otherwise find the authorization server (MCP specification 2026-07-28,
    // basic/authorization/authorization-server-discovery.mdx, "Protected Resource Metadata
    // Discovery Requirements": at the root or suffixed with the MCP endpoint's path).
    if method == "GET" && (path == "/.well-known/oauth-protected-resource" || path.starts_with("/.well-known/oauth-protected-resource/")) {
        return match &app.auth.jwt {
            Some(j) => json_response(
                200,
                &json!({"resource": j.audience, "authorization_servers": [j.issuer], "bearer_methods_supported": ["header"], "resource_name": "OliviaDB"}),
                &[],
            ),
            None => problem(&Problem::new(404, "not-found", "OAuth is not configured on this server: it accepts API keys (Authorization: Token <key>)")),
        };
    }
    let trace = req.headers().get("traceparent").and_then(|v| v.to_str().ok()).map(String::from);
    let caller = match app.auth.authenticate(req.headers().get("authorization").and_then(|v| v.to_str().ok())) {
        Ok(c) => c,
        Err(e) => {
            // A credential that did not authenticate: answered after the address's back-off
            // (spec/native-protocol.md section 3; the native listener waits alike).
            if req.headers().contains_key("authorization")
                && let Some(PeerIp(ip)) = req.extensions().get::<PeerIp>()
            {
                tokio::time::sleep(app.backoff.failed(*ip)).await;
            }
            audit(app, None, &method, &path, 401, trace.as_deref());
            let p = Problem::new(401, "unauthorized", e.0);
            return json_response(401, &p.json(), &challenges(app));
        }
    };
    // Requests per caller: an API key's id when it has one, else the identity.
    let who = match &caller.key_id {
        Some(k) => format!("key\0{k}"),
        None => format!("id\0{}\0{}", caller.identity.tenant, caller.identity.principal),
    };
    if let Err(wait) = app.rates_by_caller.take(&who, app.http.rate_per_caller) {
        audit(app, Some(&caller), &method, &path, 429, trace.as_deref());
        return rate_limited("of this caller", wait);
    }
    // The request counters show which APIs are used and how much: an operator's
    // (the admin profile), as the other operator reports (spec server-limits.md, "Metrics").
    if method == "GET" && path == "/metrics" {
        let r = if caller.identity.profiles.contains(&oliviadb_mcp::Profile::Admin) {
            Response::builder().status(200).header("content-type", "text/plain; version=0.0.4").body(full(metrics_text(app))).unwrap()
        } else {
            problem(&Problem::new(403, "forbidden", "the metrics are given to callers with the admin profile"))
        };
        audit(app, Some(&caller), &method, &path, r.status().as_u16(), trace.as_deref());
        return r;
    }
    let q = query(req.uri().query());
    if method == "GET"
        && let Some(id) = path.strip_prefix("/v1/watches/").and_then(|r| r.strip_suffix("/events"))
    {
        let last = req.headers().get("last-event-id").and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<usize>().ok());
        let r = watch_stream(app.clone(), caller.clone(), id.to_string(), last).await;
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
        let r = changes(app.clone(), caller.clone(), paths, from, limit, sse).await;
        audit(app, Some(&caller), &method, &path, r.status().as_u16(), trace.as_deref());
        return r;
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
        let place = match blocking_place(app).await {
            Ok(p) => p,
            Err(r) => {
                audit(app, Some(&caller), &method, &path, 503, trace.as_deref());
                return *r;
            }
        };
        let (a, c) = (app.clone(), caller.clone());
        let r = tokio::task::spawn_blocking(move || {
            let _place = place;
            mcp::post(&a, &c, &headers, &body)
        })
        .await
        .unwrap_or_else(|e| problem(&crate::join_failed(e)));
        audit(app, Some(&caller), &method, &path, r.status().as_u16(), trace.as_deref());
        return r;
    }
    let a = app.clone();
    let c = caller.clone();
    let (m2, p2) = (method.clone(), path.clone());
    let first = if native::small_read(&a, &m2, &p2, &q) { native::inline(|| handle_sync(&a, &c, &m2, &p2, &q, &headers, &body)).ok() } else { None };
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
            tokio::task::spawn_blocking(move || {
                let _place = place;
                handle_sync(&a, &c, &m2, &p2, &q, &headers, &body)
            })
            .await
        }
    };
    let mut extra = vec![];
    if let Some(t) = &trace {
        extra.push(("traceparent", t.clone()));
    }
    let resp = match out {
        Ok(Ok((st, native::Reply::Json(v)))) => json_response(st, &v, &extra),
        Ok(Ok((st, native::Reply::Raw(b)))) => raw_json_response(st, b, &extra),
        Ok(Err(p)) => problem(&p),
        Err(e) => problem(&crate::join_failed(e)),
    };
    audit(app, Some(&caller), &method, &path, resp.status().as_u16(), trace.as_deref());
    resp
}

/// `GET /v1/watches/{id}/events`: server-sent events, one per change the watch saw
/// (`id:` its position, so a client resumes with `Last-Event-ID`), a comment every 15 s.
async fn watch_stream(app: Arc<App>, caller: Caller, id: String, last: Option<usize>) -> Response<Body> {
    let slot = match app.stream_slot(&caller) {
        Ok(s) => s,
        Err(p) => return problem(&p),
    };
    let a = app.clone();
    let (c, i) = (caller.clone(), id.clone());
    let first = tokio::task::spawn_blocking(move || -> Result<(), Problem> {
        let srv = a.session(&c).map_err(|e| Problem::new(403, "forbidden", e))?;
        srv.read_path(&format!("watch/{i}")).map(|_| ()).map_err(|e| Problem::new(404, "not-found", e))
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
    tokio::spawn(async move {
        let _slot = slot;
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
            if !wait_for_change(&mut changes, &tx, beat).await {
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
/// false when the client is gone (or the notifier ended).
async fn wait_for_change(
    changes: &mut tokio::sync::watch::Receiver<u64>,
    tx: &tokio::sync::mpsc::Sender<Result<Frame<Bytes>, Infallible>>,
    beat: tokio::time::Instant,
) -> bool {
    tokio::select! {
        r = changes.changed() => r.is_ok(),
        _ = tokio::time::sleep_until(beat + KEEP_ALIVE) => true,
        _ = tx.closed() => false,
    }
}

/// `GET /v1/changes` ([`cdc`]): a JSON batch, or server-sent events that go on.
async fn changes(app: Arc<App>, caller: Caller, paths: Vec<String>, from: String, limit: usize, sse: bool) -> Response<Body> {
    let slot = if sse {
        match app.stream_slot(&caller) {
            Ok(s) => Some(s),
            Err(p) => return problem(&p),
        }
    } else {
        None
    };
    let (a, c, p, f) = (app.clone(), caller.clone(), paths.clone(), from.clone());
    let first = tokio::task::spawn_blocking(move || cdc::batch(&a, &c, &p, &f, limit)).await;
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
    tokio::spawn(async move {
        let _slot = slot;
        let mut recs = recs;
        let mut beat = tokio::time::Instant::now();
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
            if !wait_for_change(&mut changes, &tx, beat).await {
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
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(cert_pem).collect::<Result<_, _>>().map_err(|e| format!("certificate: {e:?}"))?;
    let key = PrivateKeyDer::from_pem_slice(key_pem).map_err(|e| format!("private key: {e:?}"))?;
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut cfg = rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| e.to_string())?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| e.to_string())?;
    cfg.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Ok(Arc::new(cfg))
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
            // A connection with no request in flight for idle_timeout is closed, whatever
            // bytes trickle in meanwhile.
            let idle = activity.idle(limits.idle_timeout);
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
}

/// A readiness check: why not ready, if not.
pub type Probe = Arc<dyn Fn() -> Option<String> + Send + Sync>;

impl HaListener {
    pub fn new() -> Arc<HaListener> {
        Arc::new(HaListener::default())
    }

    pub fn activate(&self, app: Arc<App>) {
        *self.app.write().unwrap() = Some(app);
    }

    pub fn is_active(&self) -> bool {
        self.app.read().unwrap().is_some()
    }

    fn standby_response(&self, path: &str) -> Response<Body> {
        if path == "/healthz" {
            return json_response(200, &json!({"status": "standby"}), &[]);
        }
        let primary = self.primary.read().unwrap().clone();
        let mut p = Problem::new(503, "unavailable", "this node is not the primary: retry, or use another endpoint");
        p.retryable = true;
        let mut v = p.json();
        let mut extra = vec![("retry-after", "1".to_string())];
        if let Some(u) = &primary {
            v["primary"] = json!(u);
            extra.push(("oliviadb-primary", u.clone()));
        }
        json_response(503, &v, &extra)
    }
}

/// Serve an [`HaListener`].
pub async fn serve_ha(ha: Arc<HaListener>, listener: tokio::net::TcpListener, tls: Option<Arc<rustls::ServerConfig>>) -> std::io::Result<()> {
    let limits = ha.limits.read().unwrap().clone();
    serve_with(listener, tls, limits, move |req| {
        let ha = ha.clone();
        Box::pin(async move {
            let app = ha.app.read().unwrap().clone();
            if app.is_some()
                && req.uri().path() == "/readyz"
                && let Some(why) = ha.unready.read().unwrap().clone().or_else(|| {
                    let p = ha.probe.read().unwrap().clone();
                    p.and_then(|p| p().map(|w| format!("storage frozen ({w}): the standby takes over")))
                })
            {
                let mut p = Problem::new(503, "unavailable", format!("not ready: {why}"));
                p.retryable = true;
                return Ok(json_response(503, &p.json(), &[("retry-after", "1".to_string())]));
            }
            match app {
                Some(app) => handle(app, req).await,
                None => Ok(ha.standby_response(req.uri().path())),
            }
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
