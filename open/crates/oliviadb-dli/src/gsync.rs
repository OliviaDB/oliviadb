// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Group commit of DL/I sync points. A program whose host opts in
//! ([`crate::program::Program::set_group_commit`]) writes its unit of work to the store's log
//! under the system's lock without syncing it, keeps its locks, and the host waits here
//! after releasing the system's lock: one waiter syncs the log (outside the system's lock,
//! so other programs keep committing), the others wait for it, and one sync acknowledges
//! every commit made before it started. The program's locks are released only once its
//! commit is durable ([`crate::program::Program::after_durable`]), so no other program
//! reads or changes what it wrote before then.

use crate::system::System;
use oliviadb_core::Error;
use std::sync::{Arc, Condvar, Mutex, RwLock};

/// How a host keeps its [`System`]: behind a mutex, or a reader-writer lock under which
/// retrieval calls share it ([`crate::Program::call_shared`]).
pub trait SystemLock {
    fn shared<R>(&self, f: impl FnOnce(&System) -> R) -> R;
    fn exclusive<R>(&self, f: impl FnOnce(&mut System) -> R) -> R;
}

impl SystemLock for Mutex<System> {
    fn shared<R>(&self, f: impl FnOnce(&System) -> R) -> R {
        f(&self.lock().unwrap_or_else(|e| e.into_inner()))
    }
    fn exclusive<R>(&self, f: impl FnOnce(&mut System) -> R) -> R {
        f(&mut self.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

impl<T: SystemLock> SystemLock for Arc<T> {
    fn shared<R>(&self, f: impl FnOnce(&System) -> R) -> R {
        (**self).shared(f)
    }
    fn exclusive<R>(&self, f: impl FnOnce(&mut System) -> R) -> R {
        (**self).exclusive(f)
    }
}

impl SystemLock for RwLock<System> {
    fn shared<R>(&self, f: impl FnOnce(&System) -> R) -> R {
        f(&self.read().unwrap_or_else(|e| e.into_inner()))
    }
    fn exclusive<R>(&self, f: impl FnOnce(&mut System) -> R) -> R {
        f(&mut self.write().unwrap_or_else(|e| e.into_inner()))
    }
}

#[derive(Default)]
struct State {
    synced: u64,
    busy: bool,
    syncs: u64,
}

/// The group commit of one store.
#[derive(Default)]
pub struct GroupSync {
    state: Mutex<State>,
    cv: Condvar,
}

impl GroupSync {
    /// Log syncs made so far.
    pub fn syncs(&self) -> u64 {
        self.state.lock().unwrap().syncs
    }
}

/// A commit written to store `ix`'s log at version `upto`, not yet synced.
pub struct PendingSync {
    pub(crate) group: Arc<GroupSync>,
    pub(crate) ix: usize,
    pub(crate) upto: u64,
}

impl PendingSync {
    /// Return once the commit is durable. `sys` is the system's lock, taken only briefly to
    /// get a sync handle of the store's log; the sync itself runs without it.
    pub fn wait<S: SystemLock + ?Sized>(&self, sys: &S) -> Result<(), Error> {
        let g = &self.group;
        let mut st = g.state.lock().unwrap();
        loop {
            if st.synced >= self.upto {
                return Ok(());
            }
            if !st.busy {
                st.busy = true;
                drop(st);
                let handle = sys.shared(|s| s.db_at(self.ix).log_syncer());
                let r = match handle {
                    Some((sync, upto)) => sync().map(|_| upto),
                    None => sys.exclusive(|s| s.db_mut(self.ix).sync_log()),
                };
                st = g.state.lock().unwrap();
                st.busy = false;
                st.syncs += 1;
                if let Ok(u) = &r {
                    st.synced = st.synced.max(*u);
                }
                g.cv.notify_all();
                r?;
                continue;
            }
            st = g.cv.wait(st).unwrap();
        }
    }
}
