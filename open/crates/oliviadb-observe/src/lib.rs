// SPDX-License-Identifier: Apache-2.0
//! Internal crate of OliviaDB; no stability guarantee. Use `oliviadb-embedded` (Rust) or a client library.
//!
//! Value-free instrumentation shared by the server, query engines and storage. Never
//! pass request paths, statements, credentials or arbitrary error text to these hooks.

#[cfg(feature = "otlp")]
pub mod otlp;

use opentelemetry::propagation::{Extractor, TextMapPropagator};
use opentelemetry::trace::{Span, SpanKind, Status, TraceContextExt, Tracer, TracerProvider};
use opentelemetry::{Context, KeyValue};
use opentelemetry_sdk::propagation::TraceContextPropagator;
use opentelemetry_sdk::trace::{SdkTracer, SdkTracerProvider};
use std::borrow::Cow;
use std::cell::RefCell;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    Native,
    Mcp,
    Dli,
    Http,
    Sql,
}

impl Protocol {
    fn name(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Mcp => "mcp",
            Self::Dli => "dli",
            Self::Http => "http",
            Self::Sql => "sql",
        }
    }
}

/// Static operation names only (from a protocol dispatcher, not a request argument).
#[derive(Clone, Default)]
pub struct Observe {
    tracer: Option<SdkTracer>,
    slow: Option<Duration>,
    dli_log: bool,
    trace_health: bool,
}

impl Observe {
    pub fn new(provider: Option<&SdkTracerProvider>, slow: Option<Duration>, dli_log: bool) -> Self {
        Self { tracer: provider.map(|p| p.tracer("oliviadb")), slow, dli_log, trace_health: false }
    }

    pub fn with_trace_health(mut self, trace_health: bool) -> Self {
        self.trace_health = trace_health;
        self
    }

    #[inline]
    pub fn trace_health(&self) -> bool {
        self.trace_health
    }

    #[inline]
    pub fn enabled(&self) -> bool {
        self.tracer.is_some() || self.slow.is_some() || self.dli_log
    }

    #[inline]
    pub fn request(&self, protocol: Protocol, operation: &'static str, carrier: Option<&str>, stats: bool) -> Request {
        if !self.enabled() && !stats {
            return Request::default();
        }
        let context = self.tracer.as_ref().and_then(|tracer| {
            let parent = carrier.map_or_else(Context::new, |c| TraceContextPropagator::new().extract(&Carrier(c)));
            let span = tracer
                .span_builder(operation)
                .with_kind(SpanKind::Server)
                .with_attributes([
                    KeyValue::new("db.system.name", "oliviadb"),
                    KeyValue::new("db.system", "oliviadb"),
                    KeyValue::new("db.operation.name", operation),
                    KeyValue::new("db.operation", operation),
                    KeyValue::new("oliviadb.protocol", protocol.name()),
                ])
                .start_with_context(tracer, &parent);
            if span.is_recording() { Some(parent.with_span(span)) } else { None }
        });
        Request {
            scope: Scope {
                tracer: self.tracer.clone().filter(|_| context.is_some()),
                counters: context.is_some().then(Default::default),
                context,
                stats: stats.then(Default::default),
            },
            log: (self.slow.is_some() || self.dli_log && protocol == Protocol::Dli).then(|| Log {
                start: Instant::now(),
                protocol,
                operation,
                slow: self.slow,
                dli_log: self.dli_log && protocol == Protocol::Dli,
            }),
            http: false,
            operation,
        }
    }
}

/// The `traceparent` grammar of W3C Trace Context, section 3.2.2 (version-format): two
/// lowercase hex digits of version (`ff` is invalid), then 32 digits of trace-id, 16 of
/// parent-id and 2 of trace-flags, all lowercase hex, separated by `-`, neither id all
/// zero. A version above `00` may carry more fields after the flags, each after a `-`;
/// version `00` carries none. The SDK's parser does not check the lengths, so the
/// header is checked here before it is used. https://www.w3.org/TR/trace-context/#traceparent-header
fn well_formed(header: &str) -> bool {
    let hex = |s: &str| s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    let b = header.as_bytes();
    if b.len() < 55 || !header.is_ascii() || b[2] != b'-' || b[35] != b'-' || b[52] != b'-' {
        return false;
    }
    let (version, trace, parent, flags) = (&header[..2], &header[3..35], &header[36..52], &header[53..55]);
    if !(hex(version) && hex(trace) && hex(parent) && hex(flags)) || version == "ff" {
        return false;
    }
    if trace.bytes().all(|c| c == b'0') || parent.bytes().all(|c| c == b'0') {
        return false;
    }
    if version == "00" { b.len() == 55 } else { b.len() == 55 || b[55] == b'-' }
}

struct Carrier<'a>(&'a str);
impl Extractor for Carrier<'_> {
    fn get(&self, key: &str) -> Option<&str> {
        match key {
            "traceparent" if well_formed(self.0) => Some(self.0),
            _ => None,
        }
    }

    fn keys(&self) -> Vec<&str> {
        vec!["traceparent"]
    }
}

#[derive(Default)]
pub struct Request {
    scope: Scope,
    log: Option<Log>,
    http: bool,
    operation: &'static str,
}

struct Log {
    start: Instant,
    protocol: Protocol,
    operation: &'static str,
    slow: Option<Duration>,
    dli_log: bool,
}

impl Log {
    fn kind(&self, elapsed: Duration) -> Option<&'static str> {
        if self.slow.is_some_and(|threshold| elapsed >= threshold) { Some("slow_request") } else { self.dli_log.then_some("dli_call") }
    }
}

impl Request {
    pub fn scope(&self) -> Scope {
        self.scope.clone()
    }

    /// Run a synchronous piece of a request. Clone its scope when crossing to another
    /// thread. Never hold a thread-local context across an async suspension.
    #[inline]
    pub fn run<T>(&self, f: impl FnOnce() -> T) -> T {
        self.scope.run(f)
    }

    /// Name the request's span after what it does (`POST /v1/memory/recall`, `mcp tools/call
    /// memory_recall`): a route template or a catalogue name, never a path with keys, a
    /// statement or an argument. The span is first named by its protocol's operation.
    pub fn name(&self, name: impl Into<Cow<'static, str>>) {
        if let Some(cx) = &self.scope.context {
            cx.span().update_name(name);
        }
    }

    /// Attach OpenTelemetry HTTP server semantic convention attributes
    /// (`https://opentelemetry.io/docs/specs/semconv/http/http-spans/`).
    /// `method` must be a bounded HTTP method (unknown values fold to `_OTHER`), `route` a
    /// low-cardinality route template (never a raw path or key), `scheme` `"http"` or `"https"`,
    /// and `server_address` the sanitized host name without port.
    pub fn set_http(&mut self, method: &'static str, route: Option<&'static str>, scheme: &'static str, server_address: Option<&str>) {
        self.http = true;
        if let Some(cx) = &self.scope.context {
            let span = cx.span();
            span.set_attribute(KeyValue::new("http.request.method", method));
            if let Some(route) = route {
                span.set_attribute(KeyValue::new("http.route", route));
            }
            span.set_attribute(KeyValue::new("url.scheme", scheme));
            if let Some(addr) = server_address {
                span.set_attribute(KeyValue::new("server.address", addr.to_owned()));
            }
        }
    }

    pub fn stats(&self) -> Option<Stats> {
        self.scope.stats.as_ref().map(|s| s.lock().unwrap().clone())
    }

    #[inline]
    pub fn finish(self, status: u16) {
        if let Some(cx) = &self.scope.context {
            let span = cx.span();
            if let (Some(tracer), Some(c)) = (&self.scope.tracer, &self.scope.counters) {
                let reads = c.reads.load(Ordering::Relaxed);
                if reads > 0 {
                    // One span for all the storage reads of the request: how many, how many bytes, the time in them.
                    let (end, took) = (SystemTime::now(), Duration::from_nanos(c.read_ns.load(Ordering::Relaxed)));
                    let mut summary = tracer
                        .span_builder("storage.read")
                        .with_start_time(end.checked_sub(took).unwrap_or(end))
                        .with_attributes([
                            KeyValue::new("oliviadb.storage.reads", i64::try_from(reads).unwrap_or(i64::MAX)),
                            KeyValue::new("oliviadb.storage.read_bytes", i64::try_from(c.read_bytes.load(Ordering::Relaxed)).unwrap_or(i64::MAX)),
                        ])
                        .start_with_context(tracer, cx);
                    summary.end_with_timestamp(end);
                }
                let omitted = c.omitted.load(Ordering::Relaxed);
                if omitted > 0 {
                    span.set_attribute(KeyValue::new("oliviadb.spans_omitted", i64::try_from(omitted).unwrap_or(i64::MAX)));
                }
            }
            // OpenTelemetry database spans, `db.collection.name` and `db.query.summary`
            // (https://opentelemetry.io/docs/specs/semconv/db/database-spans/): the target only
            // when one collection was read, the summary `{operation} {target}`.
            if let Some(c) = &self.scope.counters {
                let names = c.collections.lock().unwrap();
                if let (1, Some(name)) = (names.len(), names.first()) {
                    span.set_attribute(KeyValue::new("db.collection.name", name.clone()));
                    span.set_attribute(KeyValue::new("db.query.summary", format!("{} {name}", self.operation)));
                }
            }
            span.set_attribute(KeyValue::new("oliviadb.status_code", i64::from(status)));
            if self.http {
                span.set_attribute(KeyValue::new("http.response.status_code", i64::from(status)));
            }
            // OpenTelemetry HTTP semantic conventions (Status section,
            // https://opentelemetry.io/docs/specs/semconv/http/http-spans/):
            // for SpanKind::Server, 1xx-4xx leave the span status Unset; Error is for 5xx only.
            // The native and DL/I spans are not HTTP spans and report every refusal.
            if status >= if self.http { 500 } else { 400 } {
                if self.http {
                    span.set_attribute(KeyValue::new("error.type", status.to_string()));
                }
                if !self.http {
                    // The same conventions: both only when the operation failed.
                    span.set_attribute(KeyValue::new("db.response.status_code", status.to_string()));
                    span.set_attribute(KeyValue::new("error.type", status.to_string()));
                }
                span.set_status(Status::error("request failed"));
            }
            span.end();
        }
        if let Some(log) = self.log {
            let elapsed = log.start.elapsed();
            if let Some(kind) = log.kind(elapsed) {
                use std::io::Write as _;
                let _ = writeln!(
                    std::io::stderr().lock(),
                    "oliviadb {kind} protocol={} operation={} status={status} duration_us={}",
                    log.protocol.name(),
                    log.operation,
                    elapsed.as_micros(),
                );
            }
        }
    }
}

#[derive(Default, Clone)]
pub struct Scope {
    tracer: Option<SdkTracer>,
    context: Option<Context>,
    stats: Option<Arc<Mutex<Stats>>>,
    counters: Option<Arc<Counters>>,
}

/// What a traced request counts instead of exporting one span for each: its storage reads (one
/// summary span at the end), and the phase spans past a bound (issue 286: one slow memory query
/// made a trace of 8 553 spans, past what collectors and the batch exporter keep).
#[derive(Default)]
struct Counters {
    reads: AtomicU64,
    read_bytes: AtomicU64,
    read_ns: AtomicU64,
    /// Phase spans started, by phase.
    spans: [AtomicU32; PHASES.len()],
    /// Phase spans not started because the phase had its [`MAX_PHASE_SPANS`].
    omitted: AtomicU64,
    /// The collections the request read, by their catalogue names (see [`collection`]).
    collections: Mutex<std::collections::BTreeSet<String>>,
}

/// Most spans of one phase (other than storage reads) one request exports; the time of the rest is
/// in the request's statistics and counted in `oliviadb.spans_omitted` on the request's span.
pub const MAX_PHASE_SPANS: u32 = 32;

thread_local! {
    static ACTIVE: RefCell<Scope> = const { RefCell::new(Scope { tracer: None, context: None, stats: None, counters: None }) };
}

impl Scope {
    #[inline]
    pub fn run<T>(&self, f: impl FnOnce() -> T) -> T {
        if self.context.is_none() && self.stats.is_none() {
            return f();
        }
        struct Restore(Option<Scope>);
        impl Drop for Restore {
            fn drop(&mut self) {
                ACTIVE.replace(self.0.take().unwrap());
            }
        }
        let _restore = Restore(Some(ACTIVE.replace(self.clone())));
        let _context = self.context.clone().map(Context::attach);
        f()
    }
}

/// Name the collection the current request read: a name from the catalogue (an aggregate
/// type), never text a caller sent. A request that read several names none on its span.
#[inline]
pub fn collection(name: &str) {
    ACTIVE.with_borrow(|a| {
        let Some(c) = &a.counters else { return };
        let mut names = c.collections.lock().unwrap();
        if names.len() < 2 && !names.contains(name) {
            names.insert(name.to_string());
        }
    });
}

/// Collect diagnostics for a synchronous operation under the current request span.
pub fn profile<T>(f: impl FnOnce() -> T) -> (T, Stats) {
    let mut scope = ACTIVE.with_borrow(Clone::clone);
    let stats = Arc::new(Mutex::new(Stats::default()));
    scope.stats = Some(stats.clone());
    let value = scope.run(f);
    let stats = stats.lock().unwrap().clone();
    (value, stats)
}

#[derive(Clone, Copy)]
pub enum Phase {
    Read,
    Write,
    Commit,
    GroupCommitWait,
    LockWait,
    VectorIndex,
    Bm25Index,
    Embed,
    Rerank,
    Replication,
    /// Time a storage lock is held (the serial section a writer queues for).
    LockHold,
    /// Time in a log sync (fsync) made on behalf of the request.
    Sync,
}

pub const PHASES: [Phase; 12] = [
    Phase::Read,
    Phase::Write,
    Phase::Commit,
    Phase::GroupCommitWait,
    Phase::LockWait,
    Phase::VectorIndex,
    Phase::Bm25Index,
    Phase::Embed,
    Phase::Rerank,
    Phase::Replication,
    Phase::LockHold,
    Phase::Sync,
];

impl Phase {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Read => "storage.read",
            Self::Write => "storage.write",
            Self::Commit => "storage.commit",
            Self::GroupCommitWait => "storage.group_commit_wait",
            Self::LockWait => "storage.lock_wait",
            Self::VectorIndex => "index.vector.maintain",
            Self::Bm25Index => "index.bm25.maintain",
            Self::Embed => "model.embed",
            Self::Rerank => "model.rerank",
            Self::Replication => "replication",
            Self::LockHold => "storage.lock_hold",
            Self::Sync => "storage.sync",
        }
    }
}

/// Logical reads and returned storage bytes (not disk I/O or response sizes), and inclusive
/// phase times. Nested phases may overlap; never add the times together for elapsed time.
#[derive(Clone, Default)]
pub struct Stats {
    pub reads: u64,
    pub bytes: u64,
    times_ns: [u64; PHASES.len()],
    counts: [u64; PHASES.len()],
    pub dli: DliPlan,
    pub blocks: BlockStats,
}

/// Which kind of storage block a lookup is for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BlockKind {
    Data,
    Filter,
    IndexPartition,
}

/// What one operation cost at the block level (diagnostics, issue 434): every lookup in the
/// node's block cache the operation made, counted on the thread that runs it, so that other
/// requests running at the same time are not in it (the process-wide counters of the DL/I STAT
/// call are).
#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct BlockStats {
    /// Distinct data blocks touched.
    pub data_blocks: u64,
    /// Cache lookups of blocks of every kind, and how many were found / not found.
    pub cache_hits: u64,
    pub cache_misses: u64,
    /// Blocks of every kind read from disk (the misses that were read).
    pub disk_reads: u64,
    /// Distinct tables (sorted string tables) consulted.
    pub tables: u64,
    /// Lookups of index partitions and of filter partitions (hit or miss).
    pub index_partitions: u64,
    pub filter_partitions: u64,
    /// The data blocks the operation's reads span: for each table, the distance from its
    /// first to its last data block touched, inclusive, summed over the tables. The blocks
    /// of a record stored together span few; one spread over a table spans many.
    pub block_span: u64,
    seen_data: std::collections::BTreeSet<(u64, u32)>,
    seen_tables: std::collections::BTreeSet<u64>,
    ranges: std::collections::BTreeMap<u64, (u32, u32)>,
}

/// Count one lookup of block `slot` of table `table` in the block cache: found (`hit`) or
/// not, and read from disk when not. A no-op unless the thread is inside [`profile`].
#[inline]
pub fn block_access(kind: BlockKind, table: u64, slot: u32, hit: bool, read: bool) {
    ACTIVE.with_borrow(|a| {
        let Some(stats) = &a.stats else { return };
        let mut stats = stats.lock().unwrap();
        let b = &mut stats.blocks;
        if hit {
            b.cache_hits += 1;
        } else {
            b.cache_misses += 1;
        }
        b.disk_reads += u64::from(read);
        b.seen_tables.insert(table);
        b.tables = b.seen_tables.len() as u64;
        match kind {
            BlockKind::Data => {
                if b.seen_data.insert((table, slot)) {
                    b.data_blocks += 1;
                }
                let r = b.ranges.entry(table).or_insert((slot, slot));
                r.0 = r.0.min(slot);
                r.1 = r.1.max(slot);
                b.block_span = b.ranges.values().map(|(lo, hi)| u64::from(hi - lo) + 1).sum();
            }
            BlockKind::Filter => b.filter_partitions += 1,
            BlockKind::IndexPartition => b.index_partitions += 1,
        }
    });
}

/// Catalog names and counts only; no keys, SSAs or I/O areas.
#[derive(Clone, Default)]
pub struct DliPlan {
    pub path: Vec<String>,
    pub index: Option<String>,
    pub access: Option<&'static str>,
    pub segments_visited: u64,
}

pub struct DliProbe(Arc<Mutex<Stats>>);

#[inline]
pub fn dli_probe() -> Option<DliProbe> {
    ACTIVE.with_borrow(|a| a.stats.as_ref().map(|s| DliProbe(s.clone())))
}

impl DliProbe {
    pub fn path(&self, path: Vec<String>, index: String) {
        let mut stats = self.0.lock().unwrap();
        stats.dli.path = path;
        stats.dli.index = Some(index);
    }

    pub fn access(&self, access: &'static str) {
        self.0.lock().unwrap().dli.access = Some(access);
    }

    pub fn visit(&self) {
        let mut stats = self.0.lock().unwrap();
        stats.dli.segments_visited = stats.dli.segments_visited.saturating_add(1);
    }
}

impl Stats {
    pub fn nanos(&self, phase: Phase) -> u64 {
        self.times_ns[phase as usize]
    }

    /// How many times the request entered the phase (sections timed, not spans exported).
    pub fn count(&self, phase: Phase) -> u64 {
        self.counts[phase as usize]
    }
}

pub struct PhaseGuard {
    phase: Phase,
    stats: Option<(Arc<Mutex<Stats>>, Instant)>,
    /// A storage read of a traced request: counted, not a span.
    reads: Option<(Arc<Counters>, Instant)>,
    _span: Option<opentelemetry::ContextGuard>,
}

/// The returned guard belongs to a synchronous section, and must not cross an await.
#[inline]
pub fn phase(phase: Phase) -> PhaseGuard {
    ACTIVE.with_borrow(|active| {
        let is_read = matches!(phase, Phase::Read);
        let span = active.tracer.as_ref().and_then(|tracer| {
            // A storage read is counted on the request (one summary span at its end), not a span of its
            // own; the other phases export at most MAX_PHASE_SPANS spans each.
            if is_read {
                return None;
            }
            if let Some(c) = &active.counters
                && c.spans[phase as usize].fetch_add(1, Ordering::Relaxed) >= MAX_PHASE_SPANS
            {
                c.omitted.fetch_add(1, Ordering::Relaxed);
                return None;
            }
            let cx = Context::current();
            let span = tracer.start_with_context(phase.name(), &cx);
            Some(cx.with_span(span).attach())
        });
        PhaseGuard {
            phase,
            stats: active.stats.as_ref().map(|s| (s.clone(), Instant::now())),
            reads: active.counters.clone().filter(|_| is_read && active.tracer.is_some()).map(|c| (c, Instant::now())),
            _span: span,
        }
    })
}

/// A section timed for the request's statistics only (no span of its own): for sections too
/// short and too frequent to export, such as the hold of a lock. Nothing is recorded when no
/// request collects statistics.
#[inline]
pub fn timed(phase: Phase) -> PhaseGuard {
    ACTIVE.with_borrow(|active| PhaseGuard { phase, stats: active.stats.as_ref().map(|s| (s.clone(), Instant::now())), reads: None, _span: None })
}

impl PhaseGuard {
    /// Record one storage read, passing only its length (zero for a miss).
    #[inline]
    pub fn read(&self, bytes: usize) {
        if let Some((stats, _)) = &self.stats {
            let mut s = stats.lock().unwrap();
            s.reads = s.reads.saturating_add(1);
            s.bytes = s.bytes.saturating_add(bytes as u64);
        }
        if let Some((c, _)) = &self.reads {
            c.reads.fetch_add(1, Ordering::Relaxed);
            c.read_bytes.fetch_add(bytes as u64, Ordering::Relaxed);
        }
    }
}

impl Drop for PhaseGuard {
    fn drop(&mut self) {
        if let Some((c, start)) = &self.reads {
            c.read_ns.fetch_add(start.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64, Ordering::Relaxed);
        }
        if let Some((stats, start)) = &self.stats {
            let mut s = stats.lock().unwrap();
            let ns = &mut s.times_ns[self.phase as usize];
            *ns = ns.saturating_add(start.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64);
            let n = &mut s.counts[self.phase as usize];
            *n = n.saturating_add(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logs_switch_independently_and_include_the_threshold() {
        let threshold = Duration::from_millis(50);
        let short = Duration::from_millis(49);
        let none = Observe::default();
        assert!(none.request(Protocol::Dli, "dli.gu", None, false).log.is_none());
        let slow = Observe::new(None, Some(threshold), false);
        let log = slow.request(Protocol::Native, "GET", None, false).log.unwrap();
        assert_eq!(log.kind(short), None);
        assert_eq!(log.kind(threshold), Some("slow_request"));
        let dli = Observe::new(None, None, true);
        assert!(dli.request(Protocol::Mcp, "mcp.request", None, false).log.is_none());
        let log = dli.request(Protocol::Dli, "dli.gu", None, false).log.unwrap();
        assert_eq!(log.kind(Duration::ZERO), Some("dli_call"));
    }

    #[test]
    fn stats_are_scoped_and_count_storage_bytes_not_request_bytes() {
        let (_, stats) = profile(|| {
            phase(Phase::Read).read(13);
            let (_, nested) = profile(|| phase(Phase::Read).read(421));
            assert_eq!(nested.bytes, 421);
            phase(Phase::Read).read(0);
        });
        assert_eq!((stats.reads, stats.bytes), (2, 13));
        phase(Phase::Read).read(99);
        assert_eq!(profile(|| ()).1.reads, 0);
    }

    #[derive(Clone, Debug, Default)]
    struct Spans(Arc<Mutex<Vec<opentelemetry_sdk::trace::SpanData>>>);
    impl opentelemetry_sdk::trace::SpanExporter for Spans {
        async fn export(&self, batch: Vec<opentelemetry_sdk::trace::SpanData>) -> opentelemetry_sdk::error::OTelSdkResult {
            self.0.lock().unwrap().extend(batch);
            Ok(())
        }
    }

    /// W3C Trace Context section 3.2.2: version `ff`, an all-zero trace-id or parent-id,
    /// non-lowercase hex, a wrong length or a missing field make the header invalid, and
    /// a vendor then ignores it (the request starts a new trace). Section 3.2.2.3 and
    /// 3.2.2.4 give the lengths (32 and 16 hex digits).
    #[test]
    fn a_malformed_traceparent_starts_a_new_trace() {
        let good = "00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01";
        let bad = [
            "",
            "garbage",
            "ff-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01",
            "00-00000000000000000000000000000000-b7ad6b7169203331-01",
            "00-0af7651916cd43dd8448eb211c80319c-0000000000000000-01",
            "00-0AF7651916CD43DD8448EB211C80319C-b7ad6b7169203331-01",
            "00-0af7651916cd43dd8448eb211c80319c-B7AD6B7169203331-01",
            "00-0af7651916cd43dd8448eb211c80319-b7ad6b7169203331-01",
            "00-0af7651916cd43dd8448eb211c80319c-b7ad6b716920333-01",
            "00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331",
            "00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01-extra",
            "00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-0g",
            " 00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01",
            "00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01 ",
            "01-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01x",
        ];
        let spans = Spans::default();
        let provider = SdkTracerProvider::builder().with_simple_exporter(spans.clone()).build();
        let observe = Observe::new(Some(&provider), None, false);
        for carrier in std::iter::once(good).chain(bad) {
            observe.request(Protocol::Native, "GET", Some(carrier), false).finish(200);
        }
        observe.request(Protocol::Native, "GET", None, false).finish(200);
        // A later version's extra fields after the flags are allowed (section 3.2.4).
        observe.request(Protocol::Native, "GET", Some("01-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01-more"), false).finish(200);
        let spans = spans.0.lock().unwrap();
        assert_eq!(spans.len(), bad.len() + 3);
        assert_eq!(spans[bad.len() + 2].parent_span_id.to_string(), "b7ad6b7169203331");
        assert_eq!(spans[0].span_context.trace_id().to_string(), "0af7651916cd43dd8448eb211c80319c");
        assert_eq!(spans[0].parent_span_id.to_string(), "b7ad6b7169203331");
        for (carrier, span) in bad.iter().zip(&spans[1..]) {
            assert_eq!(span.parent_span_id, opentelemetry::trace::SpanId::INVALID, "{carrier:?} was accepted");
            assert_ne!(span.span_context.trace_id().to_string(), "0af7651916cd43dd8448eb211c80319c", "{carrier:?}");
        }
    }

    /// OpenTelemetry HTTP semantic conventions (https://opentelemetry.io/docs/specs/semconv/http/http-spans/):
    /// on a SERVER span, 4xx leaves status Unset and only 5xx sets Status::Error.
    #[test]
    fn http_server_span_status_is_unset_for_4xx_and_error_for_5xx() {
        let spans = Spans::default();
        let provider = SdkTracerProvider::builder().with_simple_exporter(spans.clone()).build();
        let observe = Observe::new(Some(&provider), None, false);
        for status in [200u16, 404, 422, 500, 503] {
            let mut req = observe.request(Protocol::Http, "GET", None, false);
            req.set_http("GET", Some("/v1/aggregates/{path}"), "https", Some("db.example"));
            req.finish(status);
        }
        let spans = spans.0.lock().unwrap();
        assert_eq!(spans.len(), 5);
        for (span, expected) in spans.iter().zip([200i64, 404, 422, 500, 503]) {
            let has = |k: &str, v: opentelemetry::Value| span.attributes.iter().any(|kv| kv.key.as_str() == k && kv.value == v);
            assert!(has("http.request.method", "GET".into()));
            assert!(has("http.response.status_code", expected.into()));
            assert!(has("http.route", "/v1/aggregates/{path}".into()));
            assert!(has("url.scheme", "https".into()));
            assert!(has("server.address", "db.example".into()));
            if expected >= 500 {
                assert!(matches!(span.status, Status::Error { .. }), "{expected} must set Error");
                assert!(has("error.type", expected.to_string().into()));
            } else {
                assert_eq!(span.status, Status::Unset, "{expected} must leave server span status Unset");
            }
        }
    }

    #[test]
    fn a_refusal_of_a_span_that_is_not_http_stays_an_error() {
        let spans = Spans::default();
        let provider = SdkTracerProvider::builder().with_simple_exporter(spans.clone()).build();
        Observe::new(Some(&provider), None, false).request(Protocol::Native, "REQUEST", None, false).finish(404);
        assert!(matches!(spans.0.lock().unwrap()[0].status, Status::Error { .. }));
    }
}
