// SPDX-License-Identifier: Apache-2.0
//! Measurements of native sessions and requests, plus shared latency histogram buckets,
//! collected even with tracing disabled.

use oliviadb_core::sync::MutexExt;
use oliviadb_observe::otlp::{Histogram, KeyValue};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

// Inclusive upper bounds (nanoseconds, Prometheus label in seconds). The last bin
// in HistBins holds durations past the largest finite bound.
pub(crate) const BOUNDS: [(u128, &str); 10] = [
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

pub(crate) const BOUNDS_F64: [f64; 10] = [0.0001, 0.0005, 0.001, 0.005, 0.01, 0.05, 0.1, 0.5, 1.0, 5.0];

/// Reusable Prometheus duration histogram accumulator using [`BOUNDS`].
#[derive(Default)]
pub(crate) struct HistBins {
    pub(crate) bins: [u64; BOUNDS.len() + 1],
    pub(crate) nanos: u128,
}

impl HistBins {
    #[inline]
    pub(crate) fn record(&mut self, elapsed: Duration) {
        let nanos = elapsed.as_nanos();
        let bin = BOUNDS.partition_point(|(bound, _)| *bound < nanos);
        self.bins[bin] += 1;
        self.nanos += nanos;
    }

    pub(crate) fn count(&self) -> u64 {
        self.bins.iter().sum()
    }

    pub(crate) fn write_series(&self, text: &mut String, name: &str, label: Option<(&str, &str)>) {
        let mut count = 0u64;
        for ((_, le), bin) in BOUNDS.into_iter().zip(self.bins) {
            count += bin;
            match label {
                Some((k, v)) => {
                    let _ = writeln!(text, "{name}_bucket{{{k}=\"{v}\",le=\"{le}\"}} {count}");
                }
                None => {
                    let _ = writeln!(text, "{name}_bucket{{le=\"{le}\"}} {count}");
                }
            }
        }
        count += self.bins[BOUNDS.len()];
        match label {
            Some((k, v)) => {
                let _ = writeln!(text, "{name}_bucket{{{k}=\"{v}\",le=\"+Inf\"}} {count}");
                let _ = writeln!(text, "{name}_count{{{k}=\"{v}\"}} {count}");
                let _ = writeln!(text, "{name}_sum{{{k}=\"{v}\"}} {}", self.nanos as f64 / 1e9);
            }
            None => {
                let _ = writeln!(text, "{name}_bucket{{le=\"+Inf\"}} {count}");
                let _ = writeln!(text, "{name}_count {count}");
                let _ = writeln!(text, "{name}_sum {}", self.nanos as f64 / 1e9);
            }
        }
    }
}

#[derive(Default)]
struct OpStats {
    status: BTreeMap<u16, u64>,
    hist: HistBins,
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
    otel_duration: OnceLock<Histogram<f64>>,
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
    pub(crate) fn set_otel_duration(&self, h: Histogram<f64>) {
        let _ = self.otel_duration.set(h);
    }

    fn active(&self, change: bool) -> &AtomicU64 {
        if change { &self.changes } else { &self.in_flight }
    }

    pub(crate) fn request(self: &Arc<Self>, op: &'static str, change: bool) -> Measured {
        self.active(change).fetch_add(1, Relaxed);
        Measured { metrics: self.clone(), op, started: Instant::now(), change }
    }

    fn record(&self, op: &'static str, status: u16, elapsed: Duration) {
        {
            let mut ops = self.ops.lock_ok();
            let stats = ops.entry(op).or_default();
            *stats.status.entry(status).or_default() += 1;
            stats.hist.record(elapsed);
        }
        if let Some(h) = self.otel_duration.get() {
            h.record(elapsed.as_secs_f64(), &[KeyValue::new("op", op)]);
        }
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
            stats.hist.write_series(text, NAME, Some(("op", op)));
        }
    }
}
