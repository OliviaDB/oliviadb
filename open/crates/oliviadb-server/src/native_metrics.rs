// SPDX-License-Identifier: Apache-2.0
//! Measurements of native sessions and requests, collected even with tracing disabled.

use oliviadb_core::sync::MutexExt;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// Inclusive upper bounds (nanoseconds, Prometheus label in seconds). The last bin
// in OpStats holds durations past the largest finite bound.
const BOUNDS: [(u128, &str); 10] = [
    (100_000, "0.0001"),
    (500_000, "0.0005"),
    (1_000_000, "0.001"),
    (5_000_000, "0.005"),
    (10_000_000, "0.01"),
    (50_000_000, "0.05"),
    (100_000_000, "0.1"),
    (500_000_000, "0.5"),
    (1_000_000_000, "1"),
    (5_000_000_000, "5"),
];

#[derive(Default)]
struct OpStats {
    status: BTreeMap<u16, u64>,
    bins: [u64; BOUNDS.len() + 1],
    nanos: u128,
}

#[derive(Default)]
pub(crate) struct NativeMetrics {
    pub(crate) connections: AtomicU64,
    pub(crate) in_flight: AtomicU64,
    pub(crate) changes: AtomicU64,
    pub(crate) controls: AtomicU64,
    pub(crate) refused_connections: AtomicU64,
    pub(crate) refused_streams: AtomicU64,
    /// Times a credit-controlled change stream stopped for want of credit (spec section 3).
    pub(crate) credit_pauses: AtomicU64,
    ops: Mutex<BTreeMap<&'static str, OpStats>>,
}

pub(crate) struct Gauge<'a>(&'a AtomicU64);

impl<'a> Gauge<'a> {
    pub(crate) fn enter(counter: &'a AtomicU64) -> Self {
        counter.fetch_add(1, Relaxed);
        Self(counter)
    }
}

impl Drop for Gauge<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Relaxed);
    }
}

pub(crate) struct Measured {
    metrics: Arc<NativeMetrics>,
    op: &'static str,
    started: Instant,
    change: bool,
}

impl Drop for Measured {
    fn drop(&mut self) {
        self.metrics.active(self.change).fetch_sub(1, Relaxed);
    }
}

impl Measured {
    /// Records the request; returns the time it took, for a caller that counts it too
    /// (one clock read serves both).
    pub(crate) fn finish(self, status: u16) -> Duration {
        let elapsed = self.started.elapsed();
        self.metrics.record(self.op, status, elapsed);
        elapsed
    }
}

impl NativeMetrics {
    fn active(&self, change: bool) -> &AtomicU64 {
        if change { &self.changes } else { &self.in_flight }
    }

    pub(crate) fn request(self: &Arc<Self>, op: &'static str, change: bool) -> Measured {
        self.active(change).fetch_add(1, Relaxed);
        Measured { metrics: self.clone(), op, started: Instant::now(), change }
    }

    fn record(&self, op: &'static str, status: u16, elapsed: Duration) {
        let nanos = elapsed.as_nanos();
        let bin = BOUNDS.partition_point(|(bound, _)| *bound < nanos);
        let mut ops = self.ops.lock_ok();
        let stats = ops.entry(op).or_default();
        *stats.status.entry(status).or_default() += 1;
        stats.bins[bin] += 1;
        stats.nanos += nanos;
    }

    pub(crate) fn visit_requests(&self, mut sample: impl FnMut(u64, &[(&'static str, &str)])) {
        for (op, stats) in &*self.ops.lock_ok() {
            for (status, count) in &stats.status {
                sample(*count, &[("op", op), ("status", &status.to_string())]);
            }
        }
    }

    pub(crate) fn write_histograms(&self, text: &mut String) {
        const NAME: &str = "oliviadb_native_request_duration_seconds";
        let _ = writeln!(text, "# TYPE {NAME} histogram");
        for (op, stats) in &*self.ops.lock_ok() {
            let mut count = 0;
            for ((_, le), bin) in BOUNDS.into_iter().zip(stats.bins) {
                count += bin;
                let _ = writeln!(text, "{NAME}_bucket{{op=\"{op}\",le=\"{le}\"}} {count}");
            }
            count += stats.bins[BOUNDS.len()];
            let _ = writeln!(text, "{NAME}_bucket{{op=\"{op}\",le=\"+Inf\"}} {count}");
            let _ = writeln!(text, "{NAME}_count{{op=\"{op}\"}} {count}");
            let _ = writeln!(text, "{NAME}_sum{{op=\"{op}\"}} {}", stats.nanos as f64 / 1e9);
        }
    }
}
