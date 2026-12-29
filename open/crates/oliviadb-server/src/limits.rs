// SPDX-License-Identifier: Apache-2.0
//! Connection limits and deadlines of the listeners (spec/server-limits.md 8): how many
//! connections a listener holds, in all and from one client address, and how long a
//! connection may take for its TLS handshake, a request's head, a request's body, and how long
//! it may sit with no request in flight. A connection past a limit is closed; nothing is
//! queued behind a slow client.

use bytes::Bytes;
use oliviadb_core::sync::MutexExt;
use oliviadb_core::waiting::{Arrival, Place};
use std::collections::HashMap;
use std::convert::Infallible;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

/// The HTTP listener's limits (`http_limits` in the server's configuration).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpLimits {
    /// Open connections of the listener; one more is closed at once, before TLS.
    pub max_connections: usize,
    /// Open connections from one client address; 0: no limit of its own.
    pub max_connections_per_address: usize,
    /// Connections of the Redis-protocol facade from one address that have not authenticated
    /// yet (0: no limit).
    pub max_unauthenticated_per_address: usize,
    /// From the accepted connection to the end of the TLS handshake.
    pub handshake_timeout: Duration,
    /// A request's head (HTTP/1.1: request line and headers), from its first byte.
    pub header_timeout: Duration,
    /// A request's whole body, from the end of its head; past it 408.
    pub body_timeout: Duration,
    /// A connection with no request in flight (keep-alive between requests, or a client that
    /// connected and sent nothing) is closed after this long.
    pub idle_timeout: Duration,
    /// Requests per second from one client address (an IPv6 address counts by its /64), and
    /// how many may come at once after a quiet time; past it 429 with `Retry-After`. 0: none.
    pub rate_per_address: Rate,
    /// Requests per second of one authenticated caller (an API key's identity, a token's
    /// subject); 0: none.
    pub rate_per_caller: Rate,
    /// Requests worked on at a time by the blocking pool (memory, state, aggregates, MCP); a
    /// request waits up to `blocking_wait` for a place, then 503 `busy`, retryable.
    pub max_blocking: usize,
    pub blocking_wait: Duration,
}

/// A token bucket's rate (per second) and burst; a rate of 0 is no limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rate {
    pub per_second: u32,
    pub burst: u32,
}

impl HttpLimits {
    /// The request rates in one line, for the start-up log (an operator sees what throttles a
    /// load test).
    pub fn rates_line(&self) -> String {
        let r = |r: Rate| if r.per_second == 0 { "no limit".to_string() } else { format!("{}/s, burst {}", r.per_second, r.burst) };
        format!("http_limits rates: per address {}, per caller {} (0 switches a limit off)", r(self.rate_per_address), r(self.rate_per_caller))
    }
}

impl Default for HttpLimits {
    fn default() -> HttpLimits {
        HttpLimits {
            max_connections: 1024,
            max_connections_per_address: 256,
            max_unauthenticated_per_address: 0,
            handshake_timeout: Duration::from_secs(10),
            header_timeout: Duration::from_secs(10),
            body_timeout: Duration::from_secs(60),
            idle_timeout: Duration::from_secs(60),
            rate_per_address: Rate { per_second: 20_000, burst: 40_000 },
            rate_per_caller: Rate { per_second: 10_000, burst: 20_000 },
            max_blocking: 256,
            blocking_wait: Duration::from_secs(5),
        }
    }
}

/// Why a connection was not admitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The listener holds its `max_connections`.
    Total(usize),
    /// The client's address holds its `max_connections_per_address`.
    Address(usize),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::Total(n) => write!(f, "{n} connections are open on this listener (max_connections)"),
            Refusal::Address(n) => write!(f, "{n} connections are open from this address (max_connections_per_address)"),
        }
    }
}

/// The place among the connections that have not authenticated: at once, or for a newcomer that
/// was told to wait as soon as it gets one; `None` when it is refused.
pub(crate) async fn place(arrival: Arrival) -> Option<Place> {
    match arrival {
        Arrival::Placed(place) => Some(place),
        Arrival::Refused(_) => None,
        Arrival::Wait(mut pending) => loop {
            tokio::time::sleep(oliviadb_core::waiting::WAIT_STEP).await;
            if let Some(got) = pending.poll() {
                break got.ok();
            }
        },
    }
}

/// Connections open on every listener of the process (HTTP, native, Redis facade): the graceful
/// shutdown stays until they are closed or quiet (`crate::drain::Drain::linger`).
static OPEN_TOTAL: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Connections open now on every listener of the process.
pub fn open_total() -> usize {
    OPEN_TOTAL.load(std::sync::atomic::Ordering::SeqCst)
}

/// The open connections of one listener, in all and per client address.
#[derive(Default)]
pub struct Connections {
    open: Mutex<(usize, HashMap<IpAddr, usize>)>,
}

impl Connections {
    pub fn new() -> Arc<Connections> {
        Arc::new(Connections::default())
    }

    /// A place for one more connection from `ip` (`None`: a Unix socket, counted in all only),
    /// given back when the [`Slot`] is dropped.
    pub fn admit(self: &Arc<Self>, ip: Option<IpAddr>, max: usize, per_address: usize) -> Result<Slot, Refusal> {
        let mut o = self.open.lock_ok();
        if o.0 >= max {
            return Err(Refusal::Total(o.0));
        }
        if let Some(ip) = ip {
            let n = o.1.entry(ip).or_insert(0);
            if per_address > 0 && *n >= per_address {
                return Err(Refusal::Address(*n));
            }
            *n += 1;
        }
        o.0 += 1;
        OPEN_TOTAL.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(Slot { of: self.clone(), ip })
    }

    /// Connections open now, in all.
    pub fn open(&self) -> usize {
        self.open.lock_ok().0
    }
}

/// One admitted connection.
pub struct Slot {
    of: Arc<Connections>,
    ip: Option<IpAddr>,
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut o = self.of.open.lock_ok();
        o.0 -= 1;
        if let Some(ip) = self.ip
            && let Some(n) = o.1.get_mut(&ip)
        {
            *n -= 1;
            if *n == 0 {
                o.1.remove(&ip);
            }
        }
    }
}

/// Token buckets by key (a client address, a caller): each holds up to `burst` requests and
/// refills at `per_second`. At most [`Rates::MAX_KEYS`] buckets are kept: when there are that
/// many, the full ones (a key quiet long enough to have its whole burst again) are dropped,
/// which forgets nothing a limit needs.
pub struct Rates<K> {
    table: Mutex<RateTable<K>>,
}

struct RateTable<K> {
    buckets: HashMap<K, (f64, Instant)>,
    // Throttle scans while all buckets still account for recent requests.
    sweep_at: Option<Instant>,
}

impl<K: std::hash::Hash + Eq + Clone> Default for Rates<K> {
    fn default() -> Rates<K> {
        Rates { table: Mutex::new(RateTable { buckets: HashMap::new(), sweep_at: None }) }
    }
}

impl<K: std::hash::Hash + Eq + Clone> Rates<K> {
    pub const MAX_KEYS: usize = 65_536;

    /// One request of `k`: `Ok`, or how long until the next one is allowed.
    pub fn take(&self, k: &K, rate: Rate) -> Result<(), Duration> {
        if rate.per_second == 0 {
            return Ok(());
        }
        let (per, burst) = (rate.per_second as f64, rate.burst.max(1) as f64);
        let mut m = self.table.lock_ok();
        let now = Instant::now();
        if m.buckets.len() >= Self::MAX_KEYS && !m.buckets.contains_key(k) {
            if let Some(at) = m.sweep_at
                && at > now
            {
                return Err(at.duration_since(now));
            }
            m.buckets.retain(|_, (t, at)| *t + now.duration_since(*at).as_secs_f64() * per < burst);
            if m.buckets.len() >= Self::MAX_KEYS {
                let retry = Duration::from_secs(1);
                m.sweep_at = Some(now + retry);
                return Err(retry);
            }
            m.sweep_at = None;
        }
        let b = m.buckets.entry(k.clone()).or_insert((burst, now));
        b.0 = (b.0 + now.duration_since(b.1).as_secs_f64() * per).min(burst);
        b.1 = now;
        if b.0 >= 1.0 {
            b.0 -= 1.0;
            Ok(())
        } else {
            Err(Duration::from_secs_f64((1.0 - b.0) / per))
        }
    }

    /// Buckets kept now.
    pub fn len(&self) -> usize {
        self.table.lock_ok().buckets.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// The key of a client address's bucket: an IPv4 address, or the /64 of an IPv6 address (one
/// host usually holds a whole /64).
pub fn address_key(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V4(_) => ip,
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => {
                let s = v6.segments();
                IpAddr::V6(std::net::Ipv6Addr::new(s[0], s[1], s[2], s[3], 0, 0, 0, 0))
            }
        },
    }
}

/// The requests in flight on one connection, since when none has been, and whether a first
/// request has started yet (before the first request, the first-head deadline applies even
/// if the client has sent no bytes yet; OliviaDB/oliviadb-enterprise#48).
pub(crate) struct Activity {
    state: Mutex<(usize, Instant, bool)>,
    changed: tokio::sync::Notify,
}

impl Activity {
    pub(crate) fn new() -> Arc<Activity> {
        Arc::new(Activity { state: Mutex::new((0, Instant::now(), false)), changed: tokio::sync::Notify::new() })
    }

    /// A request starts; it is in flight until the guard is dropped (with the response's body).
    pub(crate) fn begin(self: &Arc<Self>) -> InFlight {
        let mut s = self.state.lock_ok();
        s.0 += 1;
        s.2 = true;
        drop(s);
        self.changed.notify_one();
        InFlight(self.clone())
    }

    /// Returns once no request has been in flight for the active timeout: `first_head.min(idle)`
    /// before the first request starts, and `idle` thereafter. Bytes that trickle in without
    /// completing a request's head do not count as a request.
    pub(crate) async fn idle(&self, first_head: Duration, idle: Duration) {
        loop {
            let (n, since, seen) = *self.state.lock_ok();
            if n == 0 {
                let limit = if seen { idle } else { first_head.min(idle) };
                let left = limit.saturating_sub(since.elapsed());
                if left.is_zero() {
                    return;
                }
                tokio::select! {
                    _ = tokio::time::sleep(left) => {}
                    _ = self.changed.notified() => {}
                }
            } else {
                self.changed.notified().await;
            }
        }
    }
}

/// A request in flight on its connection.
pub(crate) struct InFlight(Arc<Activity>);

impl Drop for InFlight {
    fn drop(&mut self) {
        let mut s = self.0.state.lock_ok();
        s.0 -= 1;
        if s.0 == 0 {
            s.1 = Instant::now();
        }
        drop(s);
        self.0.changed.notify_one();
    }
}

/// A response body that keeps its request in flight until it has been sent (or dropped).
pub(crate) struct Tracked {
    pub(crate) body: crate::Body,
    pub(crate) _req: InFlight,
}

impl hyper::body::Body for Tracked {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<hyper::body::Frame<Bytes>, Infallible>>> {
        Pin::new(&mut self.body).poll_frame(cx)
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> hyper::body::SizeHint {
        self.body.size_hint()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buckets_refill_and_are_kept_bounded() {
        let r: Rates<u32> = Rates::default();
        let rate = Rate { per_second: 10, burst: 3 };
        for _ in 0..3 {
            r.take(&1, rate).unwrap();
        }
        let wait = r.take(&1, rate).unwrap_err();
        assert!(wait > Duration::ZERO && wait <= Duration::from_millis(100), "{wait:?}");
        r.take(&2, rate).unwrap();
        assert!(r.take(&1, Rate { per_second: 0, burst: 0 }).is_ok(), "0: no limit");
        // Past MAX_KEYS the full buckets go; the drained one stays.
        let big: Rates<u32> = Rates::default();
        let one = Rate { per_second: 1, burst: 1 };
        big.take(&0, one).unwrap();
        for k in 1..Rates::<u32>::MAX_KEYS as u32 {
            big.table.lock().unwrap().buckets.insert(k, (1.0, Instant::now()));
        }
        big.take(&u32::MAX, one).unwrap();
        assert_eq!(big.len(), 2, "the drained bucket and the new one");
        assert!(big.take(&0, one).is_err(), "the drained bucket was kept");
    }

    /// Issue 302: a panic in a request that held one of these process-wide locks used to make
    /// every later request panic on the poisoned lock. The state they guard is a counter and a map
    /// whose every update leaves them valid, so the lock is taken again after a panic.
    #[test]
    fn a_panic_while_holding_a_limit_lock_does_not_fail_every_later_request() {
        let conns = Connections::new();
        let c2 = conns.clone();
        let _ = std::thread::spawn(move || {
            let _g = c2.open.lock().unwrap();
            panic!("a request panics holding the connection table");
        })
        .join();
        assert!(conns.open.is_poisoned(), "the lock is poisoned (the test's premise)");
        let slot = conns.admit(None, 10, 0).expect("a connection is still admitted");
        assert_eq!(conns.open(), 1);
        drop(slot);
        assert_eq!(conns.open(), 0);

        let rates: Arc<Rates<u32>> = Arc::new(Rates::default());
        let r2 = rates.clone();
        let _ = std::thread::spawn(move || {
            let _g = r2.table.lock().unwrap();
            panic!("a request panics holding the rate table");
        })
        .join();
        assert!(rates.table.is_poisoned());
        assert!(rates.take(&1, Rate { per_second: 10, burst: 3 }).is_ok(), "a rate is still taken");
    }

    #[test]
    fn a_full_rate_table_preserves_drained_buckets_and_refuses_new_keys() {
        let r: Rates<usize> = Rates::default();
        let rate = Rate { per_second: 1, burst: 3600 };
        let now = Instant::now();
        r.table.lock().unwrap().buckets.extend((0..Rates::<usize>::MAX_KEYS).map(|k| (k, (0.0, now))));
        assert!(r.take(&usize::MAX, rate).is_err());
        assert_eq!(r.len(), Rates::<usize>::MAX_KEYS);
        assert!(r.take(&0, rate).is_err());
    }

    #[test]
    fn an_ipv6_client_counts_by_its_64() {
        let a: IpAddr = "2001:db8:1:2:aaaa::1".parse().unwrap();
        let b: IpAddr = "2001:db8:1:2:bbbb::2".parse().unwrap();
        assert_eq!(address_key(a), address_key(b));
        assert_ne!(address_key(a), address_key("2001:db8:1:3::1".parse().unwrap()));
        assert_eq!(address_key("::ffff:10.0.0.1".parse().unwrap()), "10.0.0.1".parse::<IpAddr>().unwrap());
    }

    #[test]
    fn places_in_all_and_per_address_are_given_back() {
        let c = Connections::new();
        let (a, b): (IpAddr, IpAddr) = ("10.0.0.1".parse().unwrap(), "10.0.0.2".parse().unwrap());
        let s1 = c.admit(Some(a), 3, 2).unwrap();
        let s2 = c.admit(Some(a), 3, 2).unwrap();
        assert_eq!(c.admit(Some(a), 3, 2).err(), Some(Refusal::Address(2)));
        let s3 = c.admit(Some(b), 3, 2).unwrap();
        assert_eq!(c.admit(Some(b), 3, 2).err(), Some(Refusal::Total(3)));
        assert_eq!(c.admit(None, 3, 2).err(), Some(Refusal::Total(3)));
        drop(s1);
        let s4 = c.admit(Some(a), 3, 2).unwrap();
        drop((s2, s3, s4));
        assert_eq!(c.open(), 0);
        assert!(c.open.lock().unwrap().1.is_empty(), "no address is kept once its connections are gone");
        // 0 per address: no limit of its own.
        let all: Vec<_> = (0..5).map(|_| c.admit(Some(a), 5, 0).unwrap()).collect();
        assert_eq!(all.len(), 5);
    }
}
