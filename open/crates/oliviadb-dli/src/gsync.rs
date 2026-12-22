// SPDX-License-Identifier: Apache-2.0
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
use std::sync::{Arc, Mutex, RwLock};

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

/// A [`System`] shared by the threads of a host (a DL/I server): retrieval calls hold it
/// shared ([`crate::Program::call_shared`]), every other request holds it alone (`lock`).
/// `lock` is the exclusive hold under the name a `Mutex` has, so code that held the system
/// through a mutex reads the same.
pub struct SharedSystem(RwLock<System>);

impl SharedSystem {
    pub fn new(sys: System) -> SharedSystem {
        SharedSystem(RwLock::new(sys))
    }
    /// The system alone.
    pub fn lock(&self) -> std::sync::LockResult<std::sync::RwLockWriteGuard<'_, System>> {
        self.0.write()
    }
    pub fn try_lock(&self) -> std::sync::TryLockResult<std::sync::RwLockWriteGuard<'_, System>> {
        self.0.try_write()
    }
    /// The system shared with other readers.
    pub fn read(&self) -> std::sync::LockResult<std::sync::RwLockReadGuard<'_, System>> {
        self.0.read()
    }
    pub fn try_read(&self) -> std::sync::TryLockResult<std::sync::RwLockReadGuard<'_, System>> {
        self.0.try_read()
    }
}

/// A system as a reader of it was given it: behind a mutex of the reader's own, or the
/// host's [`SharedSystem`] (a DL/I server's engine, whose calls run beside the reader's).
#[derive(Clone)]
pub enum SystemHandle {
    Mutex(Arc<Mutex<System>>),
    Shared(Arc<SharedSystem>),
}

/// The system held alone through a [`SystemHandle`].
pub enum SystemGuard<'a> {
    Mutex(std::sync::MutexGuard<'a, System>),
    Shared(std::sync::RwLockWriteGuard<'a, System>),
}

impl std::ops::Deref for SystemGuard<'_> {
    type Target = System;
    fn deref(&self) -> &System {
        match self {
            SystemGuard::Mutex(g) => g,
            SystemGuard::Shared(g) => g,
        }
    }
}

impl std::ops::DerefMut for SystemGuard<'_> {
    fn deref_mut(&mut self) -> &mut System {
        match self {
            SystemGuard::Mutex(g) => g,
            SystemGuard::Shared(g) => g,
        }
    }
}

impl SystemHandle {
    /// The system alone. A poisoned lock is taken as it is (a panic elsewhere left the
    /// system as it was); the `Result` is the shape `Mutex::lock` has, so callers read alike.
    pub fn lock(&self) -> Result<SystemGuard<'_>, std::convert::Infallible> {
        Ok(match self {
            SystemHandle::Mutex(m) => SystemGuard::Mutex(m.lock().unwrap_or_else(|e| e.into_inner())),
            SystemHandle::Shared(m) => SystemGuard::Shared(m.lock().unwrap_or_else(|e| e.into_inner())),
        })
    }
}

impl From<Arc<Mutex<System>>> for SystemHandle {
    fn from(m: Arc<Mutex<System>>) -> SystemHandle {
        SystemHandle::Mutex(m)
    }
}

impl From<Arc<SharedSystem>> for SystemHandle {
    fn from(m: Arc<SharedSystem>) -> SystemHandle {
        SystemHandle::Shared(m)
    }
}

impl SystemLock for SharedSystem {
    fn shared<R>(&self, f: impl FnOnce(&System) -> R) -> R {
        self.0.shared(f)
    }
    fn exclusive<R>(&self, f: impl FnOnce(&mut System) -> R) -> R {
        self.0.exclusive(f)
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

/// The group commit of one store.
#[derive(Default)]
pub struct GroupSync {
    group: oliviadb_core::gcommit::Group,
}

impl GroupSync {
    /// Log syncs made so far.
    pub fn syncs(&self) -> u64 {
        self.group.syncs()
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
        use oliviadb_core::srvcount as sc;
        let _phase = oliviadb_observe::phase(oliviadb_observe::Phase::GroupCommitWait);
        self.group.group.wait(self.upto, || {
            let t_handle = std::time::Instant::now();
            let handle = sys.shared(|s| s.db_at(self.ix).log_syncer());
            sc::since(&sc::GC_HANDLE_NS, t_handle);
            match handle {
                Some((sync, upto)) => match sync() {
                    Ok(()) => Ok(upto),
                    Err(e) => {
                        sys.exclusive(|s| s.db_mut(self.ix).mark_sync_failed(&e));
                        Err(e)
                    }
                },
                None => sys.exclusive(|s| s.db_mut(self.ix).sync_log()),
            }
        })
    }
}
