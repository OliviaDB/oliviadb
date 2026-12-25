// SPDX-License-Identifier: Apache-2.0
//! Time. Versions in the key are hybrid logical clock timestamps: the upper 48 bits are
//! wall-clock milliseconds, the lower 16 bits a logical counter. On one node the commit
//! timestamp only has to grow strictly; the physical part keeps it close to real time so
//! that "as of date D" reads mean what they say. The clock source is a trait so that the
//! simulator runs on simulated time.

use std::sync::atomic::{AtomicU64, Ordering};

pub trait Clock: Send + Sync {
    /// Milliseconds since the Unix epoch.
    fn now_millis(&self) -> u64;
}

#[derive(Default, Debug)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_millis(&self) -> u64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
    }
}

/// Milliseconds since the clock was made, on the system's monotonic clock: it does not follow
/// the wall clock when that is set.
#[derive(Debug)]
pub struct MonotonicClock(std::time::Instant);

impl Default for MonotonicClock {
    fn default() -> MonotonicClock {
        MonotonicClock(std::time::Instant::now())
    }
}

impl Clock for MonotonicClock {
    fn now_millis(&self) -> u64 {
        self.0.elapsed().as_millis() as u64
    }
}

/// A clock that only moves when told to (simulator, tests).
#[derive(Default, Debug)]
pub struct ManualClock(pub AtomicU64);

impl ManualClock {
    pub fn new(ms: u64) -> ManualClock {
        ManualClock(AtomicU64::new(ms))
    }
    pub fn advance(&self, ms: u64) {
        self.0.fetch_add(ms, Ordering::SeqCst);
    }
}

impl Clock for ManualClock {
    fn now_millis(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

pub const LOGICAL_BITS: u32 = 16;

/// Hybrid logical clock state.
#[derive(Debug, Clone, Copy, Default)]
pub struct Hlc {
    last: u64,
}

impl Hlc {
    pub fn new(last: u64) -> Hlc {
        Hlc { last }
    }

    /// The next timestamp: strictly greater than every timestamp issued or observed.
    pub fn next(&mut self, clock: &dyn Clock) -> u64 {
        let phys = clock.now_millis() << LOGICAL_BITS;
        self.last = if phys > self.last { phys } else { self.last + 1 };
        self.last
    }

    /// Take a timestamp seen elsewhere into account (recovery, replication).
    pub fn observe(&mut self, ts: u64) {
        if ts > self.last {
            self.last = ts;
        }
    }

    pub fn last(&self) -> u64 {
        self.last
    }
}

/// Wall-clock milliseconds of an HLC timestamp.
pub fn millis_of(ts: u64) -> u64 {
    ts >> LOGICAL_BITS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strictly_increasing_even_when_clock_stalls_or_goes_back() {
        let c = ManualClock::new(1000);
        let mut h = Hlc::default();
        let a = h.next(&c);
        let b = h.next(&c);
        assert!(b > a);
        c.0.store(10, Ordering::SeqCst);
        let d = h.next(&c);
        assert!(d > b);
        c.0.store(5000, Ordering::SeqCst);
        let e = h.next(&c);
        assert_eq!(millis_of(e), 5000);
    }
}
