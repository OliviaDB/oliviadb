// SPDX-License-Identifier: Apache-2.0
//! Group commit of a log: writers commit under their tree's lock without syncing, then wait
//! here until a log sync covers their commit. One waiter (the leader) syncs, without the
//! tree's lock, while the rest wait; one sync acknowledges every commit made before it
//! started. A write is acknowledged only after a sync that covers it.
//!
//! A leader that syncs the moment it arrives covers only the writers that happen to be
//! waiting already. Closed-loop clients released by one sync come back one after the
//! other, so the first to return would sync alone and the other fifteen would wait for a
//! second sync: two syncs for sixteen writes where one would do. The leader therefore waits
//! a short, bounded time for the writers the previous syncs showed to be concurrent
//! ([`Group::sync_with`]):
//!
//! * it waits only while fewer than `expected` writers wait, where `expected` is the number
//!   the last sync covered plus those that queued while it ran (a closed loop of n clients
//!   gives n; a single writer never waits, and a writer count that drops is noticed after
//!   one sync);
//! * it stops at once when `expected` writers wait;
//! * it never waits longer than a quarter of the time a sync took (smoothed), and never
//!   longer than [`MAX_DELAY`]: on a log whose sync takes 50 us the wait is at most 12 us.
//!
//! The wait changes only when a sync is made, never what a sync covers or whether a write
//! is acknowledged without one.

use crate::error::{Error, Result};
use crate::srvcount as sc;
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

/// The longest a leader waits for further writers to join its sync.
pub const MAX_DELAY: Duration = Duration::from_micros(2000);

/// `OLIVIADB_GROUP_COMMIT_DELAY=off` makes every leader sync at once (the scheme before the
/// delay), to measure what the delay gives on a host. Read once.
fn delay_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("OLIVIADB_GROUP_COMMIT_DELAY").map_or(true, |v| v != "off"))
}

#[derive(Default)]
struct State {
    /// The newest commit version a finished sync covers.
    synced: u64,
    /// A leader is syncing (or waiting to).
    busy: bool,
    syncs: u64,
    /// Writers that entered [`Group::wait`] so far (a ticket each).
    entered: u64,
    /// Tickets up to this one belong to a sync that started: they no longer count as waiting.
    released: u64,
    /// Writers inside [`Group::wait`] that no sync has started for.
    waiting: u32,
    /// Writers that make up the group the next sync can have: the last sync's, and those
    /// that queued while it ran.
    expected: u32,
    /// Smoothed duration of a sync, nanoseconds (0: none seen).
    sync_ns: u64,
    /// Syncs a leader made at once or after waiting for `expected` writers, and syncs it cut
    /// short at the delay bound (diagnostics).
    waited: u64,
}

/// The group commit of one log.
#[derive(Default)]
pub struct Group {
    state: Mutex<State>,
    /// Writers whose commit a sync covered.
    done: Condvar,
    /// A writer joined the waiters (the leader is waiting for them).
    arrived: Condvar,
}

impl Group {
    /// The newest commit version a finished sync covers: every commit up to it is durable.
    pub fn synced(&self) -> u64 {
        self.state.lock().unwrap().synced
    }

    /// Log syncs made so far.
    pub fn syncs(&self) -> u64 {
        self.state.lock().unwrap().syncs
    }

    /// Syncs that waited for other writers before starting.
    pub fn delayed_syncs(&self) -> u64 {
        self.state.lock().unwrap().waited
    }

    /// Return once a sync covers version `upto`. `sync` makes a sync and returns the newest
    /// version it covers (it takes its handle under the tree's lock and syncs without it);
    /// it runs on the thread that became the leader, with the group's lock released.
    pub fn wait(&self, upto: u64, mut sync: impl FnMut() -> Result<u64>) -> Result<()> {
        let t0 = Instant::now();
        let r = self.wait_inner(upto, &mut sync);
        sc::add(&sc::GC_WAITS, 1);
        sc::since(&sc::GC_WAIT_NS, t0);
        r
    }

    fn wait_inner(&self, upto: u64, sync: &mut dyn FnMut() -> Result<u64>) -> Result<()> {
        let mut g = self.state.lock().unwrap();
        if g.synced >= upto {
            return Ok(());
        }
        g.waiting += 1;
        g.entered += 1;
        let ticket = g.entered;
        self.arrived.notify_one();
        let r = loop {
            if g.synced >= upto {
                break Ok(());
            }
            if !g.busy {
                g.busy = true;
                g = self.lead(g);
                // The writers this sync covers: every commit before its handle is taken, and
                // a writer counts as waiting before it committed no later than this point.
                let covered = g.waiting;
                g.waiting = 0;
                g.released = g.entered;
                let t_sync = Instant::now();
                drop(g);
                let r = {
                    let _sync = oliviadb_observe::timed(oliviadb_observe::Phase::Sync);
                    sync()
                };
                let took = t_sync.elapsed().as_nanos() as u64;
                sc::add(&sc::GC_SYNC_NS, took);
                sc::add(&sc::GC_SYNCS, 1);
                sc::add(&sc::GC_COVERED, u64::from(covered));
                g = self.state.lock().unwrap();
                g.busy = false;
                g.syncs += 1;
                if let Ok(u) = &r {
                    // Everyone in the system: those this sync covered will be back, and those that
                    // joined the queue while it ran are waiting now.
                    g.expected = covered + g.waiting;
                    g.sync_ns = if g.sync_ns == 0 { took } else { (g.sync_ns * 3 + took) / 4 };
                    g.synced = g.synced.max(*u);
                }
                self.done.notify_all();
                match r {
                    Err(e) => break Err(e),
                    // This sync started after the writer arrived: what it does not cover, no
                    // later sync is known to cover either. Waiting on would loop.
                    Ok(u) if u < upto => {
                        break Err(Error::Invalid(format!("the log sync covers version {u} only, not {upto}: the wait cannot end")));
                    }
                    Ok(_) => continue,
                }
            }
            g = self.done.wait(g).unwrap();
        };
        if ticket > g.released {
            g.waiting -= 1;
        }
        r
    }

    /// The leader's wait for the writers the earlier syncs showed to be concurrent.
    fn lead<'a>(&'a self, mut g: std::sync::MutexGuard<'a, State>) -> std::sync::MutexGuard<'a, State> {
        if !delay_enabled() || g.expected <= 1 || g.waiting >= g.expected {
            return g;
        }
        let bound = Duration::from_nanos(g.sync_ns / 4).min(MAX_DELAY);
        if bound.is_zero() {
            return g;
        }
        let t0 = Instant::now();
        g.waited += 1;
        // No arrival for a third of the bound ends the wait early: the writers that were
        // going to come have come, and the rest are slow or gone.
        let idle = bound / 3;
        let mut seen = g.entered;
        let mut quiet_since = t0;
        while g.waiting < g.expected {
            let left = bound.saturating_sub(t0.elapsed());
            if left.is_zero() {
                break;
            }
            g = self.arrived.wait_timeout(g, left.min(idle)).unwrap().0;
            if g.entered != seen {
                seen = g.entered;
                quiet_since = Instant::now();
            } else if quiet_since.elapsed() >= idle {
                break;
            }
        }
        sc::since(&sc::GC_LEAD_WAIT_NS, t0);
        g
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// A log whose sync takes `ms` and covers every commit made before it started.
    struct Log {
        version: AtomicU64,
        durable: AtomicU64,
        syncs: AtomicU64,
    }

    impl Log {
        fn new() -> Arc<Log> {
            Arc::new(Log { version: AtomicU64::new(0), durable: AtomicU64::new(0), syncs: AtomicU64::new(0) })
        }
        fn commit(&self) -> u64 {
            self.version.fetch_add(1, Ordering::SeqCst) + 1
        }
        fn sync(&self, ms: u64) -> Result<u64> {
            let upto = self.version.load(Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(ms));
            self.durable.fetch_max(upto, Ordering::SeqCst);
            self.syncs.fetch_add(1, Ordering::SeqCst);
            Ok(upto)
        }
    }

    fn run(clients: usize, rounds: usize, ms: u64) -> (Arc<Log>, Arc<Group>) {
        let log = Log::new();
        let group = Arc::new(Group::default());
        let hs: Vec<_> = (0..clients)
            .enumerate()
            .map(|(i, _)| {
                let (log, group) = (log.clone(), group.clone());
                std::thread::spawn(move || {
                    for _ in 0..rounds {
                        let v = log.commit();
                        group.wait(v, || log.sync(ms)).unwrap();
                        // Acknowledged: a sync covers the commit (the property that matters).
                        assert!(log.durable.load(Ordering::SeqCst) >= v, "acknowledged before its sync");
                        // The client's turnaround: released together, they come back one by one.
                        std::thread::sleep(Duration::from_micros(40 * i as u64));
                    }
                })
            })
            .collect();
        for h in hs {
            h.join().unwrap();
        }
        (log, group)
    }

    /// A version no sync can cover (nothing appended it) must end the wait with an error: a
    /// waiter never loops on syncs that make no progress.
    #[test]
    fn a_wait_no_sync_can_satisfy_ends_in_an_error() {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let group = Group::default();
            let _ = tx.send(group.wait(10, || Ok(3)).is_err());
        });
        assert!(rx.recv_timeout(Duration::from_secs(10)).expect("the wait loops"), "acknowledged without a covering sync");
    }

    #[test]
    fn a_write_is_acknowledged_only_after_a_sync_that_covers_it() {
        run(8, 30, 1);
    }

    #[test]
    fn concurrent_writers_share_syncs() {
        // Without the leader's wait the first writer back syncs alone and the rest wait for
        // a second sync: 2 syncs per 16 writes, 80 syncs for these 640 writes (measured with
        // OLIVIADB_GROUP_COMMIT_DELAY=off). With it a group is most of the 16: 41 to 43
        // syncs on an idle machine. How many join a group depends on when the scheduler runs
        // 16 threads inside a wait of at most 1 ms, so a loaded machine gives 54 to 61 and an
        // unlucky run can give 80. The assertion is on counts, not time: a run needs at least
        // 10 writes per sync (64 syncs, clearly below the 80 of no wait), and a run that
        // misses is repeated; a leader that does not wait misses all of the attempts.
        let writes = 16 * 40;
        let mut seen = Vec::new();
        for _ in 0..4 {
            let (log, _) = run(16, 40, 4);
            let syncs = log.syncs.load(Ordering::SeqCst);
            eprintln!("{writes} writes in {syncs} syncs");
            if writes / syncs >= 10 {
                return;
            }
            seen.push(syncs);
        }
        panic!("{writes} writes never shared syncs well: syncs per attempt {seen:?}");
    }

    #[test]
    fn a_single_writer_never_waits_for_others() {
        let (log, group) = run(1, 50, 1);
        assert_eq!(log.syncs.load(Ordering::SeqCst), 50);
        assert_eq!(group.delayed_syncs(), 0);
    }

    #[test]
    fn a_failed_sync_is_not_an_acknowledgement() {
        let g = Group::default();
        let r = g.wait(1, || Err(Error::Invalid("disk".into())));
        assert!(r.is_err());
        // A later writer is not told its commit is durable by the failed sync.
        assert_eq!(g.state.lock().unwrap().synced, 0);
        assert!(g.wait(2, || Ok(2)).is_ok());
    }
}
