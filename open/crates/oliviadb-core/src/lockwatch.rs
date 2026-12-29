// SPDX-License-Identifier: Apache-2.0
//! What readers of a tree wait for its lock, and writers that hold it long
//! (`docs/observability.md`, "Tree locks").
//!
//! A tree shared by threads is behind a [`RwLock<Db>`]. A [`LockWatch`] beside it counts:
//!
//! * the readers that had to wait and for how long. A reader that gets the lock at once
//!   costs one `try_read`, the same atomic operation a `read` makes: no clock is read.
//! * the exclusive holds longer than a set time (1000 ms; `OLIVIADB_LOCK_HOLD_WARN_MS`, 0 to
//!   switch off), with one line on standard error for at most one of them in ten seconds. A
//!   hold costs two clock reads and a copy of the tree's counters; it is taken by commits and
//!   maintenance, not by reads.

use crate::db::{Db, Stats};
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{OnceLock, RwLock, RwLockReadGuard, RwLockWriteGuard, TryLockError};
use std::time::{Duration, Instant};

/// The shortest time between two logged lines of one tree.
const LINE_EVERY_MS: u64 = 10_000;

/// The set time of a long hold, from the environment.
fn default_warn_ms() -> u64 {
    static MS: OnceLock<u64> = OnceLock::new();
    *MS.get_or_init(|| std::env::var("OLIVIADB_LOCK_HOLD_WARN_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(1000))
}

fn since_start_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// The counters of one tree's lock.
#[derive(Debug, Default)]
pub struct LockWatch {
    waits: AtomicU64,
    wait_micros: AtomicU64,
    long_holds: AtomicU64,
    /// When the last line was written (milliseconds since the first, plus one; 0: never).
    logged_at: AtomicU64,
    unlogged: AtomicU64,
    /// The set time instead of the environment's, plus one (0: the environment's).
    warn_ms: AtomicU64,
}

/// What a [`LockWatch`] counted.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct LockStats {
    /// Readers that waited, and for how long in total.
    pub waits: u64,
    pub wait_micros: u64,
    /// Exclusive holds longer than the set time.
    pub long_holds: u64,
}

impl LockWatch {
    pub const fn new() -> LockWatch {
        LockWatch {
            waits: AtomicU64::new(0),
            wait_micros: AtomicU64::new(0),
            long_holds: AtomicU64::new(0),
            logged_at: AtomicU64::new(0),
            unlogged: AtomicU64::new(0),
            warn_ms: AtomicU64::new(0),
        }
    }

    pub fn stats(&self) -> LockStats {
        LockStats {
            waits: self.waits.load(Ordering::Relaxed),
            wait_micros: self.wait_micros.load(Ordering::Relaxed),
            long_holds: self.long_holds.load(Ordering::Relaxed),
        }
    }

    /// The set time of this lock, instead of the environment's.
    pub fn set_warn_ms(&self, ms: u64) {
        self.warn_ms.store(ms + 1, Ordering::Relaxed);
    }

    fn warn_after_ms(&self) -> u64 {
        match self.warn_ms.load(Ordering::Relaxed) {
            0 => default_warn_ms(),
            n => n - 1,
        }
    }

    /// Take the lock for reading, counting the wait if there is one.
    pub fn read<'a, T>(&self, lock: &'a RwLock<T>) -> RwLockReadGuard<'a, T> {
        match lock.try_read() {
            Ok(g) => g,
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
            Err(TryLockError::WouldBlock) => {
                let t = Instant::now();
                let g = lock.read().unwrap_or_else(|e| e.into_inner());
                self.waits.fetch_add(1, Ordering::Relaxed);
                self.wait_micros.fetch_add(t.elapsed().as_micros() as u64, Ordering::Relaxed);
                g
            }
        }
    }

    /// Take the lock alone, timing the hold. `tree` names the lock and `work` what takes it.
    #[track_caller]
    pub fn write<'a>(&'a self, lock: &'a RwLock<Db>, tree: &'static str, work: &'static str) -> Exclusive<'a, RwLockWriteGuard<'a, Db>> {
        let g = lock.write().unwrap_or_else(|e| e.into_inner());
        self.exclusive(g, tree, work)
    }

    /// A guard the caller took alone, timed from here.
    #[track_caller]
    pub fn exclusive<'a, G: DerefMut<Target = Db>>(&'a self, g: G, tree: &'static str, work: &'static str) -> Exclusive<'a, G> {
        let hold = self.hold(&g);
        Exclusive { g: Some(g), hold, watch: self, tree, work }
    }

    /// An exclusive hold begins: `db` is the tree just locked. End it with [`Hold::end`].
    #[track_caller]
    pub fn hold(&self, db: &Db) -> Hold {
        Hold { since: Instant::now(), before: db.stats, at: std::panic::Location::caller() }
    }

    /// The line to write for a hold of `held_ms`, if it is long and one is due now.
    fn long_line(&self, tree: &str, work: &str, held_ms: u64, (before, after): (&Stats, &Stats), at: &str, now_ms: u64) -> Option<String> {
        let warn = self.warn_after_ms();
        if warn == 0 || held_ms < warn {
            return None;
        }
        self.long_holds.fetch_add(1, Ordering::Relaxed);
        let last = self.logged_at.load(Ordering::Relaxed);
        let due = last == 0 || now_ms.saturating_sub(last - 1) >= LINE_EVERY_MS;
        if !due || self.logged_at.compare_exchange(last, now_ms + 1, Ordering::Relaxed, Ordering::Relaxed).is_err() {
            self.unlogged.fetch_add(1, Ordering::Relaxed);
            return None;
        }
        // The source of this workspace's crates only, never a path of the build machine.
        let at = at.rfind("oliviadb-").map_or(at, |i| &at[i..]).replace('\\', "/");
        Some(format!(
            "{{\"long_lock_hold\":{{\"tree\":\"{tree}\",\"work\":\"{work}\",\"held_ms\":{held_ms},\"stalled_ms\":{},\"flushes\":{},\"compactions\":{},\"at\":\"{at}\",\"not_logged\":{}}}}}",
            after.stall_micros.saturating_sub(before.stall_micros) / 1000,
            after.flushes.saturating_sub(before.flushes),
            after.compactions.saturating_sub(before.compactions),
            self.unlogged.swap(0, Ordering::Relaxed),
        ))
    }
}

/// An exclusive hold under way. It is ended with the tree still in hand, so that what the
/// hold did is known, and the line it returns is written after the lock is let go.
#[derive(Debug)]
pub struct Hold {
    since: Instant,
    before: Stats,
    at: &'static std::panic::Location<'static>,
}

impl Hold {
    /// `tree` names the lock; `work` says what took it (`commit`, `exclusive`).
    pub fn end(&self, watch: &LockWatch, tree: &str, work: &str, db: &Db) -> Option<String> {
        // Almost every hold ends here: nothing is formatted for a short one.
        let held = self.since.elapsed();
        let warn = watch.warn_after_ms();
        if warn == 0 || held < Duration::from_millis(warn) {
            return None;
        }
        let at = format!("{}:{}", self.at.file(), self.at.line());
        watch.long_line(tree, work, held.as_millis() as u64, (&self.before, &db.stats), &at, since_start_ms())
    }
}

/// A tree held alone, from [`LockWatch::write`].
pub struct Exclusive<'a, G: DerefMut<Target = Db>> {
    /// `Some` until the drop.
    g: Option<G>,
    hold: Hold,
    watch: &'a LockWatch,
    tree: &'static str,
    work: &'static str,
}

impl<G: DerefMut<Target = Db>> Deref for Exclusive<'_, G> {
    type Target = Db;
    fn deref(&self) -> &Db {
        self.g.as_deref().expect("held until dropped")
    }
}

impl<G: DerefMut<Target = Db>> DerefMut for Exclusive<'_, G> {
    fn deref_mut(&mut self) -> &mut Db {
        self.g.as_deref_mut().expect("held until dropped")
    }
}

impl<G: DerefMut<Target = Db>> Drop for Exclusive<'_, G> {
    fn drop(&mut self) {
        let Some(g) = self.g.take() else { return };
        let line = self.hold.end(self.watch, self.tree, self.work, &g);
        // The line is written after the lock is let go.
        drop(g);
        if let Some(line) = line {
            eprintln!("{line}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(w: &LockWatch, held_ms: u64, now_ms: u64) -> Option<String> {
        let (before, mut after) = (Stats::default(), Stats::default());
        after.stall_micros = 7000;
        after.flushes = 1;
        w.long_line("state", "commit", held_ms, (&before, &after), "/build/open/crates/oliviadb-memory/src/state.rs:9", now_ms)
    }

    #[test]
    fn long_holds_are_counted_and_logged_at_most_once_in_ten_seconds() {
        let w = LockWatch::default();
        w.set_warn_ms(100);
        assert_eq!(line(&w, 99, 0), None);
        let first = line(&w, 100, 5).unwrap();
        assert_eq!(
            first,
            "{\"long_lock_hold\":{\"tree\":\"state\",\"work\":\"commit\",\"held_ms\":100,\"stalled_ms\":7,\"flushes\":1,\"compactions\":0,\"at\":\"oliviadb-memory/src/state.rs:9\",\"not_logged\":0}}"
        );
        assert_eq!(line(&w, 500, 9_000), None, "too soon after the last line");
        assert!(line(&w, 500, 10_005).unwrap().ends_with("\"not_logged\":1}}"));
        assert_eq!(w.stats().long_holds, 3);
        w.set_warn_ms(0);
        assert_eq!(line(&w, 5000, 40_000), None, "0 switches it off");
    }

    #[test]
    fn a_reader_is_counted_only_when_it_waits() {
        let w = LockWatch::default();
        let l = RwLock::new(1);
        drop(w.read(&l));
        assert_eq!(w.stats(), LockStats::default());
        let writer = l.write().unwrap();
        std::thread::scope(|s| {
            let reader = s.spawn(|| *w.read(&l));
            std::thread::sleep(std::time::Duration::from_millis(30));
            drop(writer);
            assert_eq!(reader.join().unwrap(), 1);
        });
        let st = w.stats();
        assert_eq!(st.waits, 1);
        assert!(st.wait_micros > 0, "{st:?}");
    }
}
