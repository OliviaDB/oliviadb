// SPDX-License-Identifier: Apache-2.0
//! Group commit for a tree opened without `sync`: writers commit under the tree's lock and
//! then wait here until a log sync covers their commit. One waiter syncs (without the
//! tree's lock, so others keep committing) while the rest wait; one sync acknowledges
//! every commit made before it started. The scheme is `oliviadb_core::gcommit`.

use oliviadb_core::syncpub::SyncPub;
use oliviadb_core::{Db, Error};
use std::sync::RwLock;

#[derive(Default)]
pub struct GroupSync {
    group: oliviadb_core::gcommit::Group,
}

impl GroupSync {
    /// Return once every commit `db` has made so far is durable.
    /// The version and the sync handle need the tree shared only: a writer committing (or a
    /// reader) does not hold them up, and only a tree without a handle takes the lock
    /// exclusively, to sync.
    pub fn wait(&self, db: &RwLock<Db>) -> Result<(), Error> {
        use oliviadb_core::srvcount as sc;
        let target = db.read().unwrap_or_else(|e| e.into_inner()).last_ts();
        self.group.wait(target, || {
            let t_handle = std::time::Instant::now();
            let handle = db.read().unwrap_or_else(|e| e.into_inner()).log_syncer();
            sc::since(&sc::GC_HANDLE_NS, t_handle);
            match handle {
                Some((sync, upto)) => sync().map(|_| upto),
                None => db.write().unwrap_or_else(|e| e.into_inner()).sync_log(),
            }
        })
    }

    /// Return once every commit appended so far is durable, taking neither the version nor
    /// the sync handle under the tree's lock (`oliviadb_core::syncpub`): a writer queued for
    /// the lock does not hold the sync up. `fallback` syncs through the tree (exclusively)
    /// where no handle is published (a poisoned or frozen tree reports its error there).
    pub fn wait_pub(&self, p: &SyncPub, fallback: impl Fn() -> Result<u64, Error>) -> Result<(), Error> {
        self.wait_pub_to(p, p.appended(), fallback)
    }

    /// Return once every commit up to `target` is durable, taking neither the version nor
    /// the sync handle under the tree's lock (`oliviadb_core::syncpub`).
    pub fn wait_pub_to(&self, p: &SyncPub, target: u64, fallback: impl Fn() -> Result<u64, Error>) -> Result<(), Error> {
        use oliviadb_core::srvcount as sc;
        self.group.wait(target, || {
            let t_handle = std::time::Instant::now();
            let handle = p.syncer();
            sc::since(&sc::GC_HANDLE_NS, t_handle);
            match handle {
                Some((sync, upto)) => sync().map(|_| upto),
                None => fallback(),
            }
        })
    }

    /// The same for a tree behind another lock (`lock` gives it exclusively).
    pub fn wait_on<G: std::ops::DerefMut<Target = Db>>(&self, lock: impl Fn() -> G) -> Result<(), Error> {
        use oliviadb_core::srvcount as sc;
        let target = lock().last_ts();
        self.group.wait(target, || {
            // A sync handle taken under the tree's lock, used without it.
            let t_handle = std::time::Instant::now();
            let handle = lock().log_syncer();
            sc::since(&sc::GC_HANDLE_NS, t_handle);
            match handle {
                Some((sync, upto)) => sync().map(|_| upto),
                None => lock().sync_log(),
            }
        })
    }

    /// The newest commit version a finished sync covers (see [`oliviadb_core::gcommit::Group::synced`]).
    pub fn synced(&self) -> u64 {
        self.group.synced()
    }

    /// Log syncs so far.
    pub fn syncs(&self) -> u64 {
        self.group.syncs()
    }
}
