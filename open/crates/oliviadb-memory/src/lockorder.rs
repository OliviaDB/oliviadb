// SPDX-License-Identifier: Apache-2.0
//! The order memory takes its locks in: the recall index, then the durable tree, then the
//! session tree (`INDEX` < `DURABLE` < `SESSION`). A call holds at most one lock of each
//! and takes them in that order, so two calls never wait for each other in a cycle. Calls
//! that read the index hold the index's read lock for the whole call and lock each tree
//! for each read (so a callback of the caller, a row predicate, may read memory again);
//! writers take the write locks in the same order and hold them to the end of the commit.
//!
//! Every lock taken through this module is checked: taking a lock while one of the same or
//! a later rank is held is a breach, naming both. It is an invariant check, on in every build
//! (a few instructions per lock): a breach is a bug that could deadlock, found even when the
//! timing that would deadlock does not occur. A test or debug build (`debug_assertions`) panics
//! at a breach, so the bug is found. A release build does not crash the thread (a panic with a
//! lock held poisons it for every other call): the breach is counted ([`breaches`], the metric
//! `oliviadb_lock_order_breaches_total`), the first one is logged with both lock names, and the
//! call goes on, as it would without the check. Alert on the counter: it is a bug to report. `tests/lock_stress.rs` (every kind of call at
//! once under a watchdog) and the HA simulator are what give confidence none remains.

use oliviadb_core::Db;
use oliviadb_core::lockwatch::{Exclusive, LockWatch};
use std::cell::Cell;
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard, TryLockError};

pub(crate) const INDEX: u8 = 0;
pub(crate) const DURABLE: u8 = 1;
pub(crate) const SESSION: u8 = 2;
const NAMES: [&str; 3] = ["recall index", "durable tree", "session tree"];

thread_local! {
    /// The ranks this thread holds, one bit each.
    static HELD: Cell<u8> = const { Cell::new(0) };
}

/// What readers waited for each of these locks, and the long holds of the two trees. One set
/// for the process, as its counter of breaches is.
static WATCH: [LockWatch; 3] = [LockWatch::new(), LockWatch::new(), LockWatch::new()];

/// The counters of the lock of `rank`.
pub(crate) fn watch(rank: u8) -> &'static LockWatch {
    &WATCH[rank as usize]
}

static BREACHES: AtomicU64 = AtomicU64::new(0);

/// How many lock-order breaches this process has survived (release builds; a debug build panics).
pub fn breaches() -> u64 {
    BREACHES.load(Ordering::Relaxed)
}

thread_local! {
    /// How many [`Held`] marks this thread has.
    static OTHER: Cell<u32> = const { Cell::new(0) };
}

/// A mark that this thread holds something another request can wait for (a lock outside the
/// three above, an open transaction): no model is asked while it lives (`crate::gate`). It
/// stays on the thread that took it (not `Send`).
pub struct Held(std::marker::PhantomData<*const ()>);

impl Held {
    pub fn new() -> Held {
        OTHER.with(|c| c.set(c.get() + 1));
        Held(std::marker::PhantomData)
    }
}

impl Default for Held {
    fn default() -> Held {
        Held::new()
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        OTHER.with(|c| c.set(c.get() - 1));
    }
}

/// Whether this thread holds one of these locks or a [`Held`] mark.
pub(crate) fn holds() -> bool {
    HELD.with(|h| h.get() != 0) || OTHER.with(|c| c.get() != 0)
}

/// A guard with its mark.
pub(crate) struct Marked<G> {
    g: G,
    _held: Held,
}

impl<G: Deref> Deref for Marked<G> {
    type Target = G::Target;
    fn deref(&self) -> &G::Target {
        &self.g
    }
}

impl<G: DerefMut> DerefMut for Marked<G> {
    fn deref_mut(&mut self) -> &mut G::Target {
        &mut self.g
    }
}

/// A `RwLock` whose guards are marked.
#[derive(Default)]
pub(crate) struct CountedRw<T>(RwLock<T>);

impl<T> CountedRw<T> {
    pub(crate) fn new(t: T) -> Self {
        CountedRw(RwLock::new(t))
    }
    pub(crate) fn read_ok(&self) -> Marked<RwLockReadGuard<'_, T>> {
        let g = self.0.read().unwrap_or_else(|e| e.into_inner());
        Marked { g, _held: Held::new() }
    }
    pub(crate) fn write_ok(&self) -> Marked<RwLockWriteGuard<'_, T>> {
        let g = self.0.write().unwrap_or_else(|e| e.into_inner());
        Marked { g, _held: Held::new() }
    }
}

/// A `Mutex` whose guards are marked.
#[derive(Default)]
pub(crate) struct Counted<T>(std::sync::Mutex<T>);

impl<T> Counted<T> {
    pub(crate) fn new(t: T) -> Self {
        Counted(std::sync::Mutex::new(t))
    }
    pub(crate) fn lock_ok(&self) -> Marked<std::sync::MutexGuard<'_, T>> {
        let g = self.0.lock().unwrap_or_else(|e| e.into_inner());
        Marked { g, _held: Held::new() }
    }
}

/// The breach of taking `rank` while `held` (one bit per rank) is held, described, or None.
fn breach(held: u8, rank: u8) -> Option<String> {
    if held >> rank == 0 {
        return None;
    }
    let later = (rank..3).find(|r| held & (1 << r) != 0).unwrap_or(rank);
    Some(format!(
        "lock order: taking the {} while holding the {} (order: recall index, durable tree, session tree)",
        NAMES[rank as usize], NAMES[later as usize]
    ))
}

fn check(rank: u8) {
    HELD.with(|h| {
        let held = h.get();
        if let Some(why) = breach(held, rank) {
            if cfg!(debug_assertions) {
                panic!("{why}");
            }
            if BREACHES.fetch_add(1, Ordering::Relaxed) == 0 {
                eprintln!("oliviadb-memory: {why}; going on (further breaches are counted in oliviadb_lock_order_breaches_total, not logged)");
            }
        }
        h.set(held | (1 << rank));
    });
}

/// A guard that clears its rank when dropped.
pub(crate) struct Ranked<G> {
    g: G,
    rank: u8,
    /// Declared after `g`, so dropped after the lock is released: the time the lock was held.
    _hold: oliviadb_observe::PhaseGuard,
}

impl<G> Drop for Ranked<G> {
    fn drop(&mut self) {
        HELD.with(|h| h.set(h.get() & !(1 << self.rank)));
    }
}

impl<G: Deref> Deref for Ranked<G> {
    type Target = G::Target;
    fn deref(&self) -> &G::Target {
        &self.g
    }
}

impl<G: DerefMut> DerefMut for Ranked<G> {
    fn deref_mut(&mut self) -> &mut G::Target {
        &mut self.g
    }
}

pub(crate) fn read<T>(l: &RwLock<T>, rank: u8) -> Ranked<RwLockReadGuard<'_, T>> {
    check(rank);
    let _phase = oliviadb_observe::phase(oliviadb_observe::Phase::LockWait);
    Ranked { g: watch(rank).read(l), rank, _hold: oliviadb_observe::timed(oliviadb_observe::Phase::LockHold) }
}

pub(crate) fn write<T>(l: &RwLock<T>, rank: u8) -> Ranked<RwLockWriteGuard<'_, T>> {
    check(rank);
    let _phase = oliviadb_observe::phase(oliviadb_observe::Phase::LockWait);
    Ranked { g: l.write().unwrap_or_else(|e| e.into_inner()), rank, _hold: oliviadb_observe::timed(oliviadb_observe::Phase::LockHold) }
}

/// [`write`] of a tree: the hold is timed, and a long one counted and logged.
#[track_caller]
pub(crate) fn write_tree(l: &RwLock<Db>, rank: u8) -> Ranked<Exclusive<'static, RwLockWriteGuard<'_, Db>>> {
    check(rank);
    let _phase = oliviadb_observe::phase(oliviadb_observe::Phase::LockWait);
    let tree = if rank == DURABLE { "durable" } else { "session" };
    let g = watch(rank).exclusive(l.write().unwrap_or_else(|e| e.into_inner()), tree, "write");
    Ranked { g, rank, _hold: oliviadb_observe::timed(oliviadb_observe::Phase::LockHold) }
}

pub(crate) fn try_read<T>(l: &RwLock<T>, rank: u8) -> Option<Ranked<RwLockReadGuard<'_, T>>> {
    check(rank);
    match l.try_read() {
        Ok(g) => Some(Ranked { g, rank, _hold: oliviadb_observe::timed(oliviadb_observe::Phase::LockHold) }),
        Err(TryLockError::Poisoned(e)) => Some(Ranked { g: e.into_inner(), rank, _hold: oliviadb_observe::timed(oliviadb_observe::Phase::LockHold) }),
        Err(TryLockError::WouldBlock) => {
            HELD.with(|h| h.set(h.get() & !(1 << rank)));
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_order_is_checked() {
        let (d, i, s) = (RwLock::new(()), RwLock::new(()), RwLock::new(()));
        {
            let _b = write(&i, INDEX);
            let _a = read(&d, DURABLE);
            let _c = read(&s, SESSION);
        }
        assert_eq!(breach(1 << SESSION, INDEX).as_deref().map(|m| m.contains("recall index")), Some(true));
        assert!(breach(1 << INDEX, DURABLE).is_none());
        let before = breaches();
        let _c = read(&s, SESSION);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _b = write(&i, INDEX);
        }));
        if cfg!(debug_assertions) {
            assert!(r.is_err(), "the index after the session tree must be refused");
            assert_eq!(breaches(), before);
        } else {
            // A release build survives it: counted, the lock is taken and released, the next call is fine.
            assert!(r.is_ok(), "a release build must not panic at a breach");
            assert_eq!(breaches(), before + 1);
            drop(_c);
            let _again = write(&i, INDEX);
            assert!(i.try_read().is_err(), "the lock is held by `_again`");
        }
    }
}
