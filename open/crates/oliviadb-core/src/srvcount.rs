// SPDX-License-Identifier: Apache-2.0
//! Server-wide counters of where a DL/I call's time goes, read through the admin statistics
//! (`GET /v1/admin/stats`, section `dli_server`). They are plain monotone sums since the
//! process started: a breakdown is the difference of two readings divided by the difference
//! of `calls`, not an inference from other cells.
//!
//! * `calls`: calls the engine ran (a call of a group counts each member).
//! * `engine_ns`: time inside the engine for those calls, lock waits included.
//! * `lock_wait_ns`: of it, time asleep waiting for a record lock to change.
//! * `system_wait_ns`: of it, time waiting for the system lock (calls that run alone).
//! * `queue_ns`, `queued`: time frames spent between being received and running on the
//!   blocking pool, and how many were queued.
//! * `inline`, `inline_ns`: frames answered on the receiving task, and the time they took.
//! * `commits`, `commit_ns`: sync points and program ends, and their time (the group commit wait).
//! * `commit_settle_ns`, `commit_lock_ns`, `commit_log_ns`: of `commit_ns`, the time settling the
//!   program's read-ahead (results run and not given are put back), waiting for the system lock,
//!   and in the engine's sync point or program end (the log write), and `commit_wait_ns`, the wait
//!   after that for the commit to be durable (group commit, the log's sync).
//! * `ahead_results`, `ahead_ns`: results run ahead of programs, and the time they took.
//! * `requests`: DL/I requests received (round trips: a call, a group, a settle, ...).
//! * `read_aheads`: read-aheads that gave results; `ahead_unused`: results of them the
//!   program was not given (settled at fewer, or taken back).
//! * `pattern_learned`: call patterns a client sent that differ from its last one on the PCB;
//!   `pattern_aheads`: read-aheads run for a pattern that gave results; `pattern_hits`: those the
//!   program was given in full; `pattern_misses`: those it left unused in part;
//!   `pattern_unused`: results of them it was not given.
//! * `gc_waits`, `gc_wait_ns`: writes that waited for a log sync (group commit) and the time they waited.
//! * `gc_syncs`, `gc_sync_ns`, `gc_handle_ns`: log syncs the waiters ran, the time in the sync call and
//!   the time taking the sync handle under the tree's lock. Writes per sync = `gc_waits` / `gc_syncs`.
//! * `gc_lead_wait_ns`: time leaders waited for further writers to join their sync.
//! * `gc_covered`: commits each sync covered (sum), by the tree's commit count between syncs.
//! * `wal_commits`, `wal_append_ns`, `wal_write_ns`, `wal_sync_ns`: commits written to a log, the time queueing
//!   one (under the tree's lock), the time the syncing thread spent writing the queue, and the time in syncs a commit made itself (trees opened with `sync`).
//! * `read_bytes`, `reads`, `read_ns`: block reads from the table files and the time in them.
//!   The reads of a call are inside `engine_ns` and `inline_ns`.

use std::sync::atomic::{AtomicU64, Ordering};

macro_rules! counters {
    ($($name:ident),*) => {
        $(pub static $name: AtomicU64 = AtomicU64::new(0);)*
        /// Every counter by name.
        pub fn snapshot() -> Vec<(String, u64)> {
            vec![$((stringify!($name).to_ascii_lowercase(), $name.load(Ordering::Relaxed))),*]
        }
    };
}

counters!(
    CALLS,
    ENGINE_NS,
    LOCK_WAIT_NS,
    SYSTEM_WAIT_NS,
    QUEUE_NS,
    QUEUED,
    INLINE,
    INLINE_NS,
    READ_BYTES,
    READS,
    READ_NS,
    COMMITS,
    COMMIT_NS,
    COMMIT_SETTLE_NS,
    COMMIT_LOCK_NS,
    COMMIT_LOG_NS,
    COMMIT_WAIT_NS,
    AHEAD_RESULTS,
    AHEAD_NS,
    REQUESTS,
    DLI_BYTES_IN,
    DLI_BYTES_OUT,
    READ_AHEADS,
    AHEAD_UNUSED,
    PATTERN_LEARNED,
    PATTERN_AHEADS,
    PATTERN_HITS,
    PATTERN_MISSES,
    PATTERN_UNUSED,
    GC_WAITS,
    GC_WAIT_NS,
    GC_SYNCS,
    GC_SYNC_NS,
    GC_HANDLE_NS,
    GC_COVERED,
    GC_LEAD_WAIT_NS,
    WAL_COMMITS,
    WAL_APPEND_NS,
    WAL_WRITE_NS,
    WAL_SYNC_NS
);

/// Add `v` to a counter.
#[inline]
pub fn add(c: &AtomicU64, v: u64) {
    c.fetch_add(v, Ordering::Relaxed);
}

/// Add the time since `t0` to a counter.
#[inline]
pub fn since(c: &AtomicU64, t0: std::time::Instant) {
    add(c, t0.elapsed().as_nanos() as u64);
}

/// Adds the time from its creation to a counter when dropped.
pub struct Span(&'static AtomicU64, std::time::Instant);

impl Span {
    pub fn new(c: &'static AtomicU64) -> Span {
        Span(c, std::time::Instant::now())
    }
}

impl Drop for Span {
    fn drop(&mut self) {
        since(self.0, self.1);
    }
}
