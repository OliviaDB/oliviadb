// SPDX-License-Identifier: Apache-2.0
//! Graceful shutdown (OliviaDB/oliviadb#173, `docs/operations.md`): on SIGTERM or SIGINT the
//! server stops taking new requests (HTTP 503 `shutting-down`, `retryable: true` with
//! `Retry-After`, the native protocol's ERROR 503 the same; `/readyz` 503 so that a balancer stops
//! sending), lets the requests in flight finish for up to `shutdown_grace_ms` (default 30 s), and
//! then exits with 128 plus the signal number.
//!
//! A refused request was **not done** (it is refused before it starts), so a client may send it
//! again, to this node when it is back or to another: that is what `retryable: true` means
//! (`docs/network-api.md`, Errors). A request that has started is never cut halfway: the
//! deadline ends the wait for reads, streams and idle work, but a request that may write
//! (every method but GET) is waited for however long it takes, because the commit it is in
//! is either done or not, and a process that exits in the middle of it leaves the client with an
//! outcome it cannot know. Such a request is bounded by the store's own lock and sync timeouts;
//! a supervisor's SIGKILL is the last resort and is as safe as a crash (the log recovers).

use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
struct State {
    draining: bool,
    /// Requests that started and may still read or write.
    active: usize,
    /// Of those, the ones that may write.
    writers: usize,
    /// When a request was last refused because the server drains.
    last_refused: Option<Instant>,
}

/// How [`Drain::linger`] ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Linger {
    /// Every connection closed.
    Closed,
    /// No request was refused for the quiet time: the clients have stopped sending.
    Quiet,
    /// The longest wait ran out while requests were still being refused.
    Cap,
}

/// Counts the requests in work and refuses new ones once draining has begun.
pub struct Drain {
    state: Mutex<State>,
    changed: Condvar,
    /// `true` once draining has begun: what a stream waits on to end at once.
    begun: tokio::sync::watch::Sender<bool>,
    /// Change streams open (they are not requests in work; they end when draining begins).
    streams: std::sync::atomic::AtomicUsize,
}

impl Default for Drain {
    fn default() -> Drain {
        Drain { state: Mutex::default(), changed: Condvar::new(), begun: tokio::sync::watch::channel(false).0, streams: Default::default() }
    }
}

/// A change stream that is open: [`Drain::linger`] does not end while one is.
#[must_use = "the stream counts as open while this is held"]
pub struct StreamGuard(Arc<Drain>);

impl Drop for StreamGuard {
    fn drop(&mut self) {
        self.0.streams.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// A request in work; the drain waits for it until it is dropped.
#[must_use = "the request is in work while this is held"]
pub struct Active<'a> {
    drain: &'a Drain,
    writes: bool,
}

impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.drain.leave(self.writes);
    }
}

/// A request in work that owns its share of the drain, for the facades whose requests outlive a
/// borrow (a SQL session's thread, a Redis-protocol connection's task): the same as [`Active`].
#[must_use = "the request is in work while this is held"]
pub struct Held {
    drain: Arc<Drain>,
    writes: bool,
}

impl Drop for Held {
    fn drop(&mut self) {
        self.drain.leave(self.writes);
    }
}

impl Drain {
    /// A request starts: `None` once draining has begun (it is refused and not started).
    /// `writes`: it may write, so the drain waits for it past the deadline.
    pub fn enter(&self, writes: bool) -> Option<Active<'_>> {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if s.draining {
            s.last_refused = Some(Instant::now());
            return None;
        }
        s.active += 1;
        if writes {
            s.writers += 1;
        }
        Some(Active { drain: self, writes })
    }

    /// As [`Drain::enter`], for a holder that does not borrow the drain.
    pub fn enter_owned(self: &Arc<Self>, writes: bool) -> Option<Held> {
        let a = self.enter(writes)?;
        std::mem::forget(a);
        Some(Held { drain: self.clone(), writes })
    }

    fn leave(&self, writes: bool) {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        s.active -= 1;
        if writes {
            s.writers -= 1;
        }
        self.changed.notify_all();
    }

    /// Whether new requests are being refused.
    pub fn draining(&self) -> bool {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).draining
    }

    /// New requests are refused from now on, and the streams are told to end.
    pub fn begin(&self) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).draining = true;
        self.begun.send_replace(true);
    }

    /// Resolves once draining has begun (at once when it has).
    pub async fn begun(&self) {
        let mut rx = self.begun.subscribe();
        let _ = rx.wait_for(|b| *b).await;
    }

    /// A change stream opens; hold the guard until it ends.
    pub fn stream(self: &Arc<Self>) -> StreamGuard {
        self.streams.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        StreamGuard(self.clone())
    }

    /// Requests in work: all, and those that may write.
    pub fn counts(&self) -> (usize, usize) {
        let s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        (s.active, s.writers)
    }

    /// After the requests in work are done: keeps the process (and so the open connections) until
    /// the clients have been told. A request already sent on a connection the server holds is not
    /// yet read when the count of requests in work reaches zero; if the process exits then, the
    /// connection is dropped and the client cannot tell whether the request was done (issue 292).
    /// Here the server goes on answering, a refusal (503 `shutting-down`, not done) to each, and
    /// returns when no connection is open, or when no request was refused for `quiet`, or after
    /// `max`. Returns how it ended.
    pub fn linger(&self, quiet: Duration, max: Duration) -> Linger {
        let start = Instant::now();
        loop {
            if crate::limits::open_total() == 0 {
                return Linger::Closed;
            }
            let last = self.state.lock().unwrap_or_else(|e| e.into_inner()).last_refused.unwrap_or(start).max(start);
            let now = Instant::now();
            // Streams end by themselves when draining begins; waiting for them is what the quiet time
            // would otherwise cut short.
            if now.duration_since(last) >= quiet && self.streams.load(std::sync::atomic::Ordering::SeqCst) == 0 {
                return Linger::Quiet;
            }
            if now.duration_since(start) >= max {
                return Linger::Cap;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Blocks until no request is in work, or until `grace` has passed and none that may
    /// write is in work. Returns how many requests were still in work when it returned (they
    /// are reads that the deadline cuts); `log` is called about once a second while a write is
    /// waited for past the deadline.
    pub fn wait(&self, grace: Duration, mut log: impl FnMut(usize, usize)) -> usize {
        let deadline = Instant::now() + grace;
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            let now = Instant::now();
            if s.active == 0 {
                return 0;
            }
            if now >= deadline {
                if s.writers == 0 {
                    return s.active;
                }
                log(s.active, s.writers);
                let (g, _) = self.changed.wait_timeout(s, Duration::from_secs(1)).unwrap_or_else(|e| e.into_inner());
                s = g;
            } else {
                let (g, _) = self.changed.wait_timeout(s, deadline - now).unwrap_or_else(|e| e.into_inner());
                s = g;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_requests_are_refused_once_draining_and_the_wait_ends_when_they_finish() {
        let d = Arc::new(Drain::default());
        let a = d.enter(false).expect("not draining yet");
        let w = d.enter(true).expect("not draining yet");
        d.begin();
        assert!(d.enter(false).is_none() && d.enter(true).is_none(), "refused, not started");
        assert_eq!(d.counts(), (2, 1));
        let d2 = d.clone();
        let t = std::thread::spawn(move || d2.wait(Duration::from_secs(30), |_, _| {}));
        std::thread::sleep(Duration::from_millis(50));
        drop(a);
        drop(w);
        assert_eq!(t.join().unwrap(), 0);
    }

    #[test]
    fn the_deadline_cuts_reads_but_a_write_is_waited_for() {
        let d = Arc::new(Drain::default());
        let read = d.enter(false).unwrap();
        let write = d.enter(true).unwrap();
        d.begin();
        let d2 = d.clone();
        let t = std::thread::spawn(move || {
            let mut logged = 0;
            let left = d2.wait(Duration::from_millis(100), |_, w| {
                assert_eq!(w, 1);
                logged += 1;
            });
            (left, logged)
        });
        // Past the deadline, with the write still running: the wait has not returned.
        std::thread::sleep(Duration::from_millis(400));
        assert!(!t.is_finished(), "a write in work is waited for past the deadline");
        drop(write);
        let (left, logged) = t.join().unwrap();
        assert_eq!(left, 1, "the read the deadline cut");
        assert!(logged >= 1);
        drop(read);
    }

    #[test]
    fn the_linger_ends_when_the_connections_are_closed_or_the_refusals_stop() {
        let d = Drain::default();
        d.begin();
        // Nothing open (the tests of this module open none, but others may run in parallel in the
        // process: the quiet time is the bound that matters here).
        let t0 = Instant::now();
        let how = d.linger(Duration::from_millis(80), Duration::from_secs(10));
        assert!(matches!(how, Linger::Closed | Linger::Quiet), "{how:?}");
        assert!(t0.elapsed() < Duration::from_secs(5));
        // A refusal restarts the quiet time; refusals that never stop run into the cap, but only while a connection is open.
        let _hold = crate::limits::Connections::new().admit(None, 10, 0).unwrap();
        let d2 = Arc::new(Drain::default());
        d2.begin();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (d3, s3) = (d2.clone(), stop.clone());
        let t = std::thread::spawn(move || {
            while !s3.load(std::sync::atomic::Ordering::SeqCst) {
                let _ = d3.enter(false);
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        let how = d2.linger(Duration::from_millis(100), Duration::from_millis(400));
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        t.join().unwrap();
        assert_eq!(how, Linger::Cap, "requests kept arriving, so the server kept answering them");
        let how = d2.linger(Duration::from_millis(100), Duration::from_secs(10));
        assert_eq!(how, Linger::Quiet, "no refusal for the quiet time");
    }

    #[test]
    fn reads_alone_end_the_wait_at_the_deadline() {
        let d = Drain::default();
        let _read = d.enter(false).unwrap();
        d.begin();
        let t0 = Instant::now();
        assert_eq!(d.wait(Duration::from_millis(100), |_, _| {}), 1);
        assert!(t0.elapsed() < Duration::from_secs(5));
    }
}
