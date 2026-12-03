// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! The order memory takes its locks in: the recall index, then the durable tree, then the
//! session tree (`INDEX` < `DURABLE` < `SESSION`). A call holds at most one lock of each
//! and takes them in that order, so two calls never wait for each other in a cycle. Calls
//! that read the index hold the index's read lock for the whole call and lock each tree
//! for each read (so a callback of the caller, a row predicate, may read memory again);
//! writers take the write locks in the same order and hold them to the end of the commit.
//!
//! Every lock taken through this module is checked: taking a lock while one of the same or
//! a later rank is held panics, naming both. It is an invariant check, on in every build
//! (a few instructions per lock): a breach is a bug that could deadlock, found even when the
//! timing that would deadlock does not occur. `tests/lock_stress.rs` (every kind of call at
//! once under a watchdog) and the HA simulator are what give confidence none remains.

use std::cell::Cell;
use std::ops::{Deref, DerefMut};
use std::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard, TryLockError};

pub(crate) const INDEX: u8 = 0;
pub(crate) const DURABLE: u8 = 1;
pub(crate) const SESSION: u8 = 2;
const NAMES: [&str; 3] = ["recall index", "durable tree", "session tree"];

thread_local! {
    /// The ranks this thread holds, one bit each.
    static HELD: Cell<u8> = const { Cell::new(0) };
}

fn check(rank: u8) {
    HELD.with(|h| {
        let held = h.get();
        if held >> rank != 0 {
            let later = (rank..3).find(|r| held & (1 << r) != 0).unwrap_or(rank);
            panic!(
                "lock order: taking the {} while holding the {} (order: recall index, durable tree, session tree)",
                NAMES[rank as usize], NAMES[later as usize]
            );
        }
        h.set(held | (1 << rank));
    });
}

/// A guard that clears its rank when dropped.
pub(crate) struct Ranked<G> {
    g: G,
    rank: u8,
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
    Ranked { g: l.read().unwrap_or_else(|e| e.into_inner()), rank }
}

pub(crate) fn write<T>(l: &RwLock<T>, rank: u8) -> Ranked<RwLockWriteGuard<'_, T>> {
    check(rank);
    Ranked { g: l.write().unwrap_or_else(|e| e.into_inner()), rank }
}

pub(crate) fn try_read<T>(l: &RwLock<T>, rank: u8) -> Option<Ranked<RwLockReadGuard<'_, T>>> {
    check(rank);
    match l.try_read() {
        Ok(g) => Some(Ranked { g, rank }),
        Err(TryLockError::Poisoned(e)) => Some(Ranked { g: e.into_inner(), rank }),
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
        let _c = read(&s, SESSION);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _b = write(&i, INDEX);
        }));
        assert!(r.is_err(), "the index after the session tree must be refused");
    }
}
