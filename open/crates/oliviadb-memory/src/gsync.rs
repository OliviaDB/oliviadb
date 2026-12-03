// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Group commit for a tree opened without `sync`: writers commit under the tree's lock and
//! then wait here until a log sync covers their commit. One waiter syncs (without the
//! tree's lock, so others keep committing) while the rest wait; one sync acknowledges
//! every commit made before it started.

use oliviadb_core::{Db, Error};
use std::sync::{Condvar, Mutex};

#[derive(Default)]
struct State {
    synced: u64,
    busy: bool,
    syncs: u64,
}

#[derive(Default)]
pub struct GroupSync {
    state: Mutex<State>,
    cv: Condvar,
}

impl GroupSync {
    /// Return once every commit `db` has made so far is durable.
    pub fn wait(&self, db: &std::sync::RwLock<Db>) -> Result<(), Error> {
        self.wait_on(|| db.write().unwrap_or_else(|e| e.into_inner()))
    }

    /// The same for a tree behind another lock (`lock` gives it exclusively).
    pub fn wait_on<G: std::ops::DerefMut<Target = Db>>(&self, lock: impl Fn() -> G) -> Result<(), Error> {
        let target = lock().last_ts();
        let mut g = self.state.lock().unwrap();
        loop {
            if g.synced >= target {
                return Ok(());
            }
            if !g.busy {
                g.busy = true;
                drop(g);
                // A sync handle taken under the tree's lock, used without it.
                let handle = lock().log_syncer();
                let r = match handle {
                    Some((sync, upto)) => sync().map(|_| upto),
                    None => lock().sync_log(),
                };
                g = self.state.lock().unwrap();
                g.busy = false;
                g.syncs += 1;
                if let Ok(u) = &r {
                    g.synced = g.synced.max(*u);
                }
                self.cv.notify_all();
                r?;
                continue;
            }
            g = self.cv.wait(g).unwrap();
        }
    }

    /// Log syncs so far.
    pub fn syncs(&self) -> u64 {
        self.state.lock().unwrap().syncs
    }
}
