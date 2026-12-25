// SPDX-License-Identifier: Apache-2.0
//! Connections that have not authenticated yet: a listener holds at most so many of them. While
//! there is room nobody is refused, whatever the address. When there is none, a newcomer waits a
//! short while for a place to free itself. After [`GRACE`] one from an address that holds fewer
//! places than the heaviest takes the oldest place of that one, so that one address cannot shut
//! out another; a newcomer of the heaviest address waits up to [`WAIT`] and is then refused. An
//! authenticated connection leaves the count.

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// The listeners that are counted, as they are named in the metric.
pub const LISTENERS: [&str; 3] = ["native", "resp", "sql"];
static REFUSED: [AtomicU64; 3] = [AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0)];

/// A refusal is written to standard error at most this often.
const LOG_EVERY: Duration = Duration::from_secs(10);
/// How long a newcomer waits for a place, far below the time a connection has to authenticate.
pub const WAIT: Duration = Duration::from_secs(2);
/// How long it waits for a place to free itself before one is taken from a heavier address:
/// honest logins that fill the pool after a restart are over by then.
pub const GRACE: Duration = Duration::from_secs(1);
/// How often it looks again.
pub const WAIT_STEP: Duration = Duration::from_millis(10);
/// Newcomers that may wait at once on a listener; one more is refused at once.
const MAX_QUEUED: usize = 128;

/// Ends the connection that gives its place up.
pub type Closer = Arc<dyn Fn() + Send + Sync>;

/// Refused connections of each listener since the process started.
pub fn refused() -> impl Iterator<Item = (&'static str, u64)> {
    LISTENERS.into_iter().zip(REFUSED.iter().map(|n| n.load(Relaxed)))
}

/// Why there is no place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Full {
    Total(usize),
    Address(usize),
}

impl std::fmt::Display for Full {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Full::Total(n) => write!(f, "{n} connections on this listener have not authenticated yet"),
            Full::Address(n) => write!(f, "{n} connections from this address have not authenticated yet (max_unauthenticated_per_address)"),
        }
    }
}

#[derive(Default)]
struct Open {
    all: usize,
    next: u64,
    queued: usize,
    /// The places of each address, the oldest first.
    by_address: HashMap<IpAddr, VecDeque<(u64, Closer)>>,
    logged: Option<Instant>,
    unlogged: u64,
}

impl Open {
    fn remove(&mut self, ip: IpAddr, id: Option<u64>) -> Option<Closer> {
        let places = self.by_address.get_mut(&ip)?;
        let at = match id {
            Some(id) => places.iter().position(|(i, _)| *i == id)?,
            None => 0,
        };
        let (_, closer) = places.remove(at)?;
        if places.is_empty() {
            self.by_address.remove(&ip);
        }
        self.all -= 1;
        Some(closer)
    }
}

/// The waiting connections of one listener.
pub struct Waiting {
    listener: usize,
    open: Mutex<Open>,
}

impl Waiting {
    /// `listener`: one of [`LISTENERS`].
    pub fn new(listener: &str) -> Arc<Waiting> {
        let listener = LISTENERS.iter().position(|l| *l == listener).unwrap_or(0);
        Arc::new(Waiting { listener, open: Mutex::default() })
    }

    fn lock(&self) -> MutexGuard<'_, Open> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A connection from `ip` that has to authenticate; `total` and `per_address` of 0 are no
    /// limit. `closer` ends it if its place is given to another. With all places taken it is told
    /// to wait; when too many wait already, a place is taken for it (or it is refused) at once.
    pub fn arrive(self: &Arc<Self>, ip: IpAddr, total: usize, per_address: usize, closer: Closer) -> Arrival {
        let full = match self.take(ip, total, per_address, &closer, false) {
            Ok(place) => return Arrival::Placed(place),
            Err(full) => full,
        };
        if matches!(full, Full::Total(_)) {
            let mut o = self.lock();
            if o.queued < MAX_QUEUED {
                o.queued += 1;
                drop(o);
                return Arrival::Wait(Pending { of: self.clone(), ip, total, per_address, closer, since: Instant::now() });
            }
            drop(o);
            // No waiting for this one: the queue must not be a way to shut others out.
            return match self.take(ip, total, per_address, &closer, true) {
                Ok(place) => Arrival::Placed(place),
                Err(full) => {
                    self.refuse(ip, full);
                    Arrival::Refused(full)
                }
            };
        }
        self.refuse(ip, full);
        Arrival::Refused(full)
    }

    /// A free place, or with `evict` the oldest one of the address that holds the most, unless
    /// that is `ip` (or `ip` holds as many).
    fn take(self: &Arc<Self>, ip: IpAddr, total: usize, per_address: usize, closer: &Closer, evict: bool) -> Result<Place, Full> {
        let mut o = self.lock();
        let here = o.by_address.get(&ip).map_or(0, VecDeque::len);
        if per_address > 0 && here >= per_address {
            return Err(Full::Address(here));
        }
        let mut evicted = None;
        if total > 0 && o.all >= total {
            // The heaviest address, and among equals the one that has waited longest.
            let heaviest = o.by_address.iter().max_by_key(|(_, p)| (p.len(), std::cmp::Reverse(p.front().map_or(0, |f| f.0))));
            match heaviest.map(|(a, p)| (*a, p.len())) {
                Some((other, most)) if evict && here < most => evicted = o.remove(other, None).map(|close| (other, close)),
                _ => return Err(Full::Total(o.all)),
            }
        }
        o.next += 1;
        let id = o.next;
        o.by_address.entry(ip).or_default().push_back((id, closer.clone()));
        o.all += 1;
        drop(o);
        if let Some((other, close)) = evicted {
            close();
            // The one that gave its place up is counted and logged as turned away.
            self.refuse(other, Full::Total(total));
        }
        Ok(Place { of: self.clone(), ip, id })
    }

    /// Counts a connection that is turned away, and logs it now and then.
    fn refuse(&self, ip: IpAddr, full: Full) {
        REFUSED[self.listener].fetch_add(1, Relaxed);
        let mut o = self.lock();
        o.unlogged += 1;
        if o.logged.is_none_or(|t| t.elapsed() >= LOG_EVERY) {
            let name = LISTENERS[self.listener];
            let n = std::mem::take(&mut o.unlogged);
            o.logged = Some(Instant::now());
            drop(o);
            use std::io::Write;
            let _ = writeln!(std::io::stderr(), "oliviadb: {name} listener: a connection from {ip} was refused: {full} ({n} refused since the last such line)");
        }
    }
}

/// What a new connection gets.
pub enum Arrival {
    Placed(Place),
    /// No place yet: [`Pending::poll`] every [`WAIT_STEP`].
    Wait(Pending),
    Refused(Full),
}

/// A connection that waits for a place.
pub struct Pending {
    of: Arc<Waiting>,
    ip: IpAddr,
    total: usize,
    per_address: usize,
    closer: Closer,
    since: Instant,
}

impl Pending {
    /// The place, or the refusal once [`WAIT`] is over; `None` to go on waiting.
    pub fn poll(&mut self) -> Option<Result<Place, Full>> {
        self.poll_at(Instant::now())
    }

    fn poll_at(&mut self, now: Instant) -> Option<Result<Place, Full>> {
        let waited = now.saturating_duration_since(self.since);
        match self.of.take(self.ip, self.total, self.per_address, &self.closer, waited >= GRACE) {
            Ok(place) => Some(Ok(place)),
            Err(full) if waited >= WAIT => {
                self.of.refuse(self.ip, full);
                Some(Err(full))
            }
            Err(_) => None,
        }
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.of.lock().queued -= 1;
    }
}

/// Held by a connection until it has authenticated (or ends).
pub struct Place {
    of: Arc<Waiting>,
    ip: IpAddr,
    id: u64,
}

impl Drop for Place {
    fn drop(&mut self) {
        // Already gone when the place was given up.
        let _ = self.of.lock().remove(self.ip, Some(self.id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(n: u8) -> IpAddr {
        IpAddr::from([10, 0, 0, n])
    }

    /// A pool of four places, all taken by address 1, and the count of places it gave up.
    fn full() -> (Arc<Waiting>, Closer, Arc<AtomicU64>, Vec<Place>) {
        let w = Waiting::new("sql");
        let closed = Arc::new(AtomicU64::new(0));
        let closer: Closer = {
            let closed = closed.clone();
            Arc::new(move || {
                closed.fetch_add(1, Relaxed);
            })
        };
        let held = (0..4)
            .map(|_| match w.arrive(ip(1), 4, 0, closer.clone()) {
                Arrival::Placed(p) => p,
                _ => panic!("no place"),
            })
            .collect();
        (w, closer, closed, held)
    }

    fn waits(w: &Arc<Waiting>, n: u8, closer: &Closer) -> Pending {
        match w.arrive(ip(n), 4, 0, closer.clone()) {
            Arrival::Wait(p) => p,
            _ => panic!("not told to wait"),
        }
    }

    #[test]
    fn a_lighter_address_takes_a_place_only_after_the_grace() {
        let (w, closer, closed, _held) = full();
        let mut p = waits(&w, 2, &closer);
        let since = p.since;
        assert!(p.poll_at(since).is_none());
        assert!(p.poll_at(since + GRACE - WAIT_STEP).is_none());
        assert_eq!(closed.load(Relaxed), 0);
        assert!(matches!(p.poll_at(since + GRACE), Some(Ok(_))));
        assert_eq!(closed.load(Relaxed), 1);
    }

    #[test]
    fn with_a_full_queue_a_lighter_address_takes_a_place_at_once() {
        let (w, closer, closed, _held) = full();
        let _queue: Vec<Pending> = (0..MAX_QUEUED).map(|_| waits(&w, 1, &closer)).collect();
        let other = w.arrive(ip(2), 4, 0, closer.clone());
        assert!(matches!(other, Arrival::Placed(_)));
        assert_eq!(closed.load(Relaxed), 1);
        // The heaviest address itself is refused.
        assert!(matches!(w.arrive(ip(1), 4, 0, closer.clone()), Arrival::Refused(Full::Total(_))));
    }

    #[test]
    fn a_place_that_frees_itself_costs_nobody_theirs() {
        let (w, closer, closed, mut held) = full();
        let mut p = waits(&w, 2, &closer);
        held.pop();
        assert!(matches!(p.poll_at(p.since), Some(Ok(_))));
        assert_eq!(closed.load(Relaxed), 0);
    }

    #[test]
    fn the_total_holds_and_the_heaviest_newcomer_is_refused_at_last() {
        let (w, closer, closed, mut held) = full();
        let mut own = waits(&w, 1, &closer);
        let since = own.since;
        assert!(own.poll_at(since + GRACE).is_none());
        assert!(matches!(own.poll_at(since + WAIT), Some(Err(Full::Total(4)))));
        for n in 2..40 {
            let mut p = waits(&w, n, &closer);
            if let Some(Ok(place)) = p.poll_at(p.since + GRACE) {
                held.push(place);
            }
            assert!(w.lock().all <= 4);
        }
        assert_eq!(closed.load(Relaxed), 38);
        held.clear();
        assert_eq!(w.lock().all, 0);
    }
}

// ---- the pause after a failed authentication ----

/// Whom a failed authentication is counted against.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PauseKey {
    /// The address of a TCP peer.
    Ip(std::net::IpAddr),
    /// The user id of the peer of a Unix socket.
    Uid(u32),
}

impl From<std::net::IpAddr> for PauseKey {
    fn from(ip: std::net::IpAddr) -> PauseKey {
        PauseKey::Ip(ip)
    }
}

/// Waiting before the answer to a failed authentication (native protocol specification,
/// section 3): 100 ms, doubling per further failure of the same peer up to 5 s; forgotten
/// after 10 minutes without one. One of these serves every listener of a server.
#[derive(Default)]
pub struct Backoff {
    m: std::sync::Mutex<std::collections::HashMap<PauseKey, (u32, std::time::Instant)>>,
}

impl Backoff {
    /// Records a failure of `peer` and returns how long to wait before answering it.
    pub fn failed(&self, peer: impl Into<PauseKey>) -> std::time::Duration {
        let mut m = self.m.lock().unwrap_or_else(|e| e.into_inner());
        let now = std::time::Instant::now();
        m.retain(|_, (_, t)| now.duration_since(*t) < std::time::Duration::from_secs(600));
        let e = m.entry(peer.into()).or_insert((0, now));
        e.0 = e.0.saturating_add(1);
        e.1 = now;
        std::time::Duration::from_millis((100u64 << (e.0 - 1).min(6)).min(5000))
    }
}

#[cfg(test)]
mod backoff_tests {
    use super::{Backoff, PauseKey};

    /// 100 ms, doubling per further failure of the same peer up to 5 s (native protocol
    /// specification, section 3).
    #[test]
    fn each_peer_has_its_own_pause() {
        let b = Backoff::default();
        let ms: Vec<u128> = (0..8).map(|_| b.failed(PauseKey::Uid(7)).as_millis()).collect();
        assert_eq!(ms, [100, 200, 400, 800, 1600, 3200, 5000, 5000]);
        assert_eq!(b.failed(PauseKey::Uid(8)).as_millis(), 100);
        assert_eq!(b.failed(std::net::IpAddr::from([127, 0, 0, 1])).as_millis(), 100);
    }
}
