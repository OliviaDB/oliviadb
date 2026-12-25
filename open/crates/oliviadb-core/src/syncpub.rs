// SPDX-License-Identifier: Apache-2.0
//! What a group-commit waiter needs to sync a tree's log, published outside the tree's lock.
//!
//! A waiter must know the newest version appended to the log and hold a handle that syncs
//! the log (and the older logs still holding unsynced commits). Both used to be taken under
//! the tree's `RwLock`; with a writer queued for it, readers of the lock wait too, and a
//! sync that needed the handle waited behind every commit ahead of it (1 to 2 ms per sync
//! with 16 writers). The tree keeps a [`SyncPub`] up to date instead: `appended` after each
//! log append, the handles whenever the log changes (a switch to a new log, a flush). The
//! tree's writer, which holds its lock, takes the small mutex here for a few instructions;
//! a waiter takes only this one.
//!
//! Order that makes it safe: a version is published only after its commit was appended to
//! the log the published handles cover (the append, queued or written, comes first; a sync
//! through the handle writes what is queued before it syncs), and the handles of a new log
//! are published before the first commit to it. A waiter reads the version and the handles
//! together; a sync made through them covers every commit up to that version.

use crate::error::{Error, Result};
use crate::node::Node;
use crate::vfs::Syncer;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// Separate from the publication lock: only syncers wait behind disk I/O.
/// Each reopen replaces the entire generation, including its WAL sequence mark.
#[derive(Default)]
struct Generation {
    old_synced: Arc<AtomicU64>,
    retired: AtomicBool,
    covered: Mutex<Option<u64>>,
}

thread_local! {
    /// The newest version this thread committed to each tree (by its [`SyncPub`]) since it
    /// last asked to forget it ([`SyncPub::begin_own`]).
    static OWN: std::cell::RefCell<Vec<(usize, u64)>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[derive(Default)]
struct Snap {
    generation: Arc<Generation>,
    // Counts appends, not timestamps: a replicated group can extend the
    // current timestamp. A handle covers only the prefix it captured.
    serial: u64,
    /// The current log.
    cur: Option<Arc<Syncer>>,
    /// Older logs holding commits no sync has covered (by log sequence).
    old: Vec<(u64, Arc<Syncer>)>,
    /// Newest version appended to a log.
    appended: u64,
}

/// See the module's description. One per tree, shared with whoever waits for its syncs.
pub struct SyncPub {
    snap: Mutex<Snap>,

    node: Arc<Node>,
}

impl SyncPub {
    pub(crate) fn new(node: Arc<Node>, old_synced: Arc<AtomicU64>) -> Arc<SyncPub> {
        let generation = Arc::new(Generation { old_synced, ..Generation::default() });
        Arc::new(SyncPub { snap: Mutex::new(Snap { generation, ..Snap::default() }), node })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Snap> {
        self.snap.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The newest version appended to the log: a writer that committed waits for a sync
    /// covering at least this much.
    pub fn appended(&self) -> u64 {
        self.lock().appended
    }

    /// A handle that syncs the logs and the newest version it covers; `None` when the tree
    /// is poisoned or frozen, or its file system hands out no handle (sync through the
    /// tree then).
    pub fn syncer(&self) -> Option<(Syncer, u64)> {
        let s = self.lock();
        let generation = s.generation.clone();
        let node = self.node.clone();
        if generation.retired.load(Ordering::SeqCst) || node.is_frozen() {
            return None;
        }
        let cur = s.cur.clone()?;
        let done = generation.old_synced.load(Ordering::SeqCst);
        let old = s.old.iter().filter(|(q, _)| *q > done).cloned().collect::<Vec<_>>();
        let (serial, upto) = (s.serial, s.appended);
        drop(s);
        let sync: Syncer = Box::new(move || {
            let mut covered = generation.covered.lock().map_err(|_| Error::Poisoned)?;
            let check = || {
                if generation.retired.load(Ordering::SeqCst) || node.is_frozen() { Err(Error::Poisoned) } else { Ok(()) }
            };
            check()?;
            if covered.is_some_and(|end| end >= serial) {
                return Ok(());
            }
            for (seq, older) in &old {
                if *seq > generation.old_synced.load(Ordering::SeqCst) {
                    older()?;
                    generation.old_synced.fetch_max(*seq, Ordering::SeqCst);
                }
            }
            cur()?;
            check()?;
            *covered = Some(serial);
            Ok(())
        });
        Some((sync, upto))
    }

    fn id(&self) -> usize {
        std::ptr::from_ref(self) as usize
    }

    /// A write of this thread to the tree begins: forget what it committed before.
    pub fn begin_own(&self) {
        let id = self.id();
        OWN.with_borrow_mut(|v| v.retain(|e| e.0 != id));
    }

    /// The newest version this thread committed since [`SyncPub::begin_own`]: what its
    /// write waits for and reports. [`SyncPub::appended`] may already be another writer's.
    pub fn own(&self) -> Option<u64> {
        let id = self.id();
        OWN.with_borrow(|v| v.iter().find(|e| e.0 == id).map(|e| e.1))
    }

    /// A commit of version `ts` was appended to the log.
    pub(crate) fn appended_to(&self, ts: u64) {
        let id = self.id();
        OWN.with_borrow_mut(|v| match v.iter_mut().find(|e| e.0 == id) {
            Some(e) => e.1 = e.1.max(ts),
            None => v.push((id, ts)),
        });
        let mut s = self.lock();
        s.serial = s.serial.checked_add(1).expect("WAL append sequence exhausted");
        s.appended = s.appended.max(ts);
    }

    /// The handles changed (log switch, flush, open).
    pub(crate) fn set_logs(&self, cur: Option<Syncer>, old: Vec<(u64, Arc<Syncer>)>, appended: u64) {
        let mut s = self.lock();
        s.cur = cur.map(Arc::new);
        s.old = old;
        s.appended = s.appended.max(appended);
    }

    pub(crate) fn fail(&self) {
        self.lock().generation.retired.store(true, Ordering::SeqCst);
    }

    /// The tree was reopened: it is writable again, and holds versions up to `appended`.
    pub(crate) fn reset(&self, appended: u64, old_synced: Arc<AtomicU64>, cur: Option<Syncer>) {
        let mut s = self.lock();
        s.generation.retired.store(true, Ordering::SeqCst);
        let generation = Arc::new(Generation { old_synced, ..Generation::default() });
        *s = Snap { generation, cur: cur.map(Arc::new), appended, ..Snap::default() };
    }
}

/// Run `sync` with a handle of `p` (or `fallback` when it has none): the version it covers.
pub fn sync_through(p: &SyncPub, fallback: impl FnOnce() -> Result<u64>) -> Result<u64> {
    match p.syncer() {
        Some((sync, upto)) => sync().map(|()| upto),
        None => fallback(),
    }
}
