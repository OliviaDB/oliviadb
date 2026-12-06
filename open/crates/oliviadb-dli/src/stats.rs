// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Call statistics of a DL/I system (docs/operations.md, "Statistics"): per program (PSB),
//! PCB and function, the number of calls, the status codes they ended with and their
//! latency (a log-linear histogram: percentiles are given as the upper bound of the
//! bucket they fall in, at most 19 % above the true value). Calls that had to wait for a
//! lock (status `WAIT`, repeated by the host) are counted with their own status.

use crate::status::Status;
use oliviadb_core::json::Json;
use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

/// Sub-buckets per power of two: a bucket spans a quarter of its power of two, so its
/// upper bound overstates a value by at most a quarter.
const SUB: u32 = 4;
const BUCKETS: usize = (64 * SUB) as usize;

/// A latency histogram in nanoseconds.
#[derive(Clone)]
pub struct Histogram {
    counts: Box<[u64; BUCKETS]>,
    pub n: u64,
    pub sum_ns: u128,
    pub max_ns: u64,
}

impl Default for Histogram {
    fn default() -> Histogram {
        Histogram { counts: Box::new([0; BUCKETS]), n: 0, sum_ns: 0, max_ns: 0 }
    }
}

impl std::fmt::Debug for Histogram {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Histogram {{ n: {}, max_ns: {} }}", self.n, self.max_ns)
    }
}

/// The bucket of a value: values below 2^2 have their own buckets; above, the power of two
/// and the next two bits.
fn bucket(ns: u64) -> usize {
    if ns < SUB as u64 {
        return ns as usize;
    }
    let p = 63 - ns.leading_zeros(); // >= 2
    let sub = (ns >> (p - 2)) & 3;
    ((p - 1) * SUB + sub as u32) as usize
}

/// The largest value of a bucket.
fn upper(b: usize) -> u64 {
    if b < SUB as usize {
        return b as u64;
    }
    let p = b as u32 / SUB + 1;
    let sub = b as u64 % SUB as u64;
    let lo = (1u64 << p) | (sub << (p - 2));
    // The width less one first: the last bucket ends at u64::MAX, and lo plus its width
    // would not fit.
    lo + ((1u64 << (p - 2)) - 1)
}

impl Histogram {
    pub fn record(&mut self, ns: u64) {
        self.counts[bucket(ns)] += 1;
        self.n += 1;
        self.sum_ns += ns as u128;
        self.max_ns = self.max_ns.max(ns);
    }

    /// The value at quantile `q` (0..=1): the upper bound of the bucket holding the
    /// ceil(q * n)-th smallest value, never above the maximum seen.
    pub fn quantile(&self, q: f64) -> u64 {
        if self.n == 0 {
            return 0;
        }
        let rank = ((q * self.n as f64).ceil() as u64).clamp(1, self.n);
        let mut seen = 0;
        for (b, &c) in self.counts.iter().enumerate() {
            seen += c;
            if seen >= rank {
                return upper(b).min(self.max_ns);
            }
        }
        self.max_ns
    }

    /// Add another histogram's values.
    pub fn merge(&mut self, o: &Histogram) {
        for (a, b) in self.counts.iter_mut().zip(o.counts.iter()) {
            *a += *b;
        }
        self.n += o.n;
        self.sum_ns += o.sum_ns;
        self.max_ns = self.max_ns.max(o.max_ns);
    }

    pub fn mean_ns(&self) -> u64 {
        if self.n == 0 { 0 } else { (self.sum_ns / self.n as u128) as u64 }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Counter {
    pub calls: u64,
    /// Status code -> calls (`"  "` for blank, `WAIT` for a lock wait).
    pub statuses: BTreeMap<String, u64>,
    pub latency: Histogram,
}

/// One row: (program, PCB, function).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CallKey {
    pub program: String,
    /// `IO` for the I/O PCB, else the PCB's number (1-based) and its database.
    pub pcb: String,
    pub func: String,
}

#[derive(Debug, Clone, Default)]
pub struct CallStats {
    pub rows: HashMap<CallKey, Counter>,
    /// Programs scheduled, by PSB.
    pub scheduled: HashMap<String, u64>,
    /// Wall-clock milliseconds since 1970 of the start (or the last reset).
    pub since_millis: u64,
}

fn now_millis() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

impl CallStats {
    pub fn new() -> CallStats {
        CallStats { since_millis: now_millis(), ..Default::default() }
    }

    pub fn record(&mut self, key: &CallKey, status: Status, took: Duration) {
        if !self.rows.contains_key(key) {
            self.rows.insert(key.clone(), Counter::default());
        }
        let c = self.rows.get_mut(key).expect("the row");
        c.calls += 1;
        let s = if status == Status::WAIT { "WAIT" } else { status.as_str() };
        match c.statuses.get_mut(s) {
            Some(n) => *n += 1,
            None => {
                c.statuses.insert(s.to_string(), 1);
            }
        }
        c.latency.record(took.as_nanos().min(u64::MAX as u128) as u64);
    }

    /// Add another's rows and scheduled programs (a shard of [`SharedStats`]).
    pub fn merge(&mut self, o: &CallStats) {
        for (k, c) in &o.rows {
            let m = self.rows.entry(k.clone()).or_default();
            m.calls += c.calls;
            for (st, n) in &c.statuses {
                *m.statuses.entry(st.clone()).or_default() += n;
            }
            m.latency.merge(&c.latency);
        }
        for (p, n) in &o.scheduled {
            *self.scheduled.entry(p.clone()).or_default() += n;
        }
    }

    pub fn reset(&mut self) {
        *self = CallStats::new();
    }

    /// The statistics as JSON: `{"since_millis":..,"programs":[{"program":..,"scheduled":..,
    /// "calls":..,"rows":[{"pcb":..,"func":..,"calls":..,"status":{..},"latency_us":{"p50":..,
    /// "p95":..,"p99":..,"max":..,"mean":..}}]}]}`; latencies in microseconds with three
    /// decimals.
    pub fn to_json(&self) -> Json {
        let us = |ns: u64| Json::Num(format!("{}.{:03}", ns / 1000, ns % 1000));
        let mut progs: BTreeMap<String, Vec<(&CallKey, &Counter)>> = BTreeMap::new();
        for (k, c) in &self.rows {
            progs.entry(k.program.clone()).or_default().push((k, c));
        }
        for p in self.scheduled.keys() {
            progs.entry(p.clone()).or_default();
        }
        let mut out = vec![];
        for (p, mut rows) in progs {
            rows.sort_by(|a, b| a.0.cmp(b.0));
            let mut o = BTreeMap::new();
            o.insert("program".to_string(), Json::Str(p.clone()));
            o.insert("scheduled".to_string(), Json::Int(*self.scheduled.get(&p).unwrap_or(&0) as i64));
            o.insert("calls".to_string(), Json::Int(rows.iter().map(|r| r.1.calls).sum::<u64>() as i64));
            let rs = rows
                .iter()
                .map(|(k, c)| {
                    let mut r = BTreeMap::new();
                    r.insert("pcb".to_string(), Json::Str(k.pcb.clone()));
                    r.insert("func".to_string(), Json::Str(k.func.clone()));
                    r.insert("calls".to_string(), Json::Int(c.calls as i64));
                    r.insert("status".to_string(), Json::Obj(c.statuses.iter().map(|(s, n)| (s.clone(), Json::Int(*n as i64))).collect()));
                    let mut l = BTreeMap::new();
                    for (name, q) in [("p50", 0.5), ("p95", 0.95), ("p99", 0.99)] {
                        l.insert(name.to_string(), us(c.latency.quantile(q)));
                    }
                    l.insert("max".to_string(), us(c.latency.max_ns));
                    l.insert("mean".to_string(), us(c.latency.mean_ns()));
                    r.insert("latency_us".to_string(), Json::Obj(l));
                    Json::Obj(r)
                })
                .collect();
            o.insert("rows".to_string(), Json::Arr(rs));
            out.push(Json::Obj(o));
        }
        let mut j = BTreeMap::new();
        j.insert("since_millis".to_string(), Json::Str(self.since_millis.to_string()));
        j.insert("programs".to_string(), Json::Arr(out));
        Json::Obj(j)
    }

    /// A table for people: one line per (program, PCB, function).
    pub fn to_text(&self) -> String {
        let mut keys: Vec<&CallKey> = self.rows.keys().collect();
        keys.sort();
        let mut s = format!(
            "{:<8} {:<14} {:<4} {:>10} {:>10} {:>10} {:>10} {:>10}  status\n",
            "program", "pcb", "func", "calls", "p50 us", "p95 us", "p99 us", "max us"
        );
        for k in keys {
            let c = &self.rows[k];
            let us = |ns: u64| format!("{:.1}", ns as f64 / 1000.0);
            let st: Vec<String> = c.statuses.iter().map(|(s, n)| format!("'{s}'={n}")).collect();
            s += &format!(
                "{:<8} {:<14} {:<4} {:>10} {:>10} {:>10} {:>10} {:>10}  {}\n",
                k.program,
                k.pcb,
                k.func,
                c.calls,
                us(c.latency.quantile(0.5)),
                us(c.latency.quantile(0.95)),
                us(c.latency.quantile(0.99)),
                us(c.latency.max_ns),
                st.join(" ")
            );
        }
        s
    }
}

/// The call statistics of a system, kept in shards (by program) so that programs whose calls
/// run at once ([`crate::Program::call_shared`]) do not all wait for one lock to count them.
pub struct SharedStats {
    shards: Box<[parking_lot::Mutex<CallStats>]>,
}

const STAT_SHARDS: usize = 16;

impl Default for SharedStats {
    fn default() -> SharedStats {
        SharedStats::new()
    }
}

impl SharedStats {
    pub fn new() -> SharedStats {
        SharedStats { shards: (0..STAT_SHARDS).map(|_| parking_lot::Mutex::new(CallStats::new())).collect() }
    }

    /// Count a call of program `prog` (its number in the lock table).
    pub fn record(&self, prog: u64, key: &CallKey, status: Status, took: Duration) {
        self.shards[prog as usize % STAT_SHARDS].lock().record(key, status, took);
    }

    /// Count a program scheduled with PSB `psb`.
    pub fn scheduled(&self, psb: &str) {
        *self.shards[0].lock().scheduled.entry(psb.to_string()).or_default() += 1;
    }

    /// The statistics so far, every shard's together.
    pub fn snapshot(&self) -> CallStats {
        let mut all = CallStats { since_millis: self.shards[0].lock().since_millis, ..Default::default() };
        for sh in self.shards.iter() {
            all.merge(&sh.lock());
        }
        all
    }

    /// [`CallStats::to_json`] of the [`SharedStats::snapshot`].
    pub fn to_json(&self) -> Json {
        self.snapshot().to_json()
    }

    pub fn reset(&self) {
        for sh in self.shards.iter() {
            sh.lock().reset();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buckets_cover_every_value_once() {
        // Each value falls in the bucket whose upper bound is the first at or above it.
        for v in (0..5000u64).chain([1 << 20, (1 << 20) + 1, u64::MAX / 3, u64::MAX]) {
            let b = bucket(v);
            assert!(upper(b) >= v, "{v} in bucket {b} up to {}", upper(b));
            if b > 0 {
                assert!(upper(b - 1) < v, "{v}: bucket {} up to {} would hold it", b - 1, upper(b - 1));
            }
        }
        // Width: at most a quarter of the lower bound above 4.
        for b in 4..=bucket(u64::MAX) {
            let lo = upper(b - 1) + 1;
            assert!(upper(b) - lo < lo.div_ceil(4) + 1, "bucket {b}");
        }
    }

    #[test]
    fn percentiles_of_a_known_distribution() {
        // 1..=1000 microseconds, one call each: the exact p50 is 500 us, p99 990 us; the
        // histogram answers with its bucket's upper bound, within 25 % above.
        let mut h = Histogram::default();
        for us in 1..=1000u64 {
            h.record(us * 1000);
        }
        for (q, exact) in [(0.5, 500_000u64), (0.95, 950_000), (0.99, 990_000)] {
            let got = h.quantile(q);
            assert!(got >= exact && got <= exact + exact / 4, "q{q}: {got} for {exact}");
        }
        assert_eq!(h.quantile(1.0), 1_000_000);
        assert_eq!(h.max_ns, 1_000_000);
        assert_eq!(h.mean_ns(), 500_500);
    }
}
