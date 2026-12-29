// SPDX-License-Identifier: Apache-2.0
//! Optimistic transactions for the native and agent APIs (not DL/I: DL/I programs keep
//! program isolation with their lock manager).
//!
//! [`TxDb::transact`] takes the transaction's body as a function, because it may run it
//! more than once: the body must be repeatable and free of effects outside the
//! transaction. An attempt reads without locks at a snapshot (the newest committed
//! version when it starts) through [`OTx`], which records what it read (keys and their
//! values, scanned ranges and what they held) and buffers its writes. At commit, under
//! the tree's lock, every read is checked against the newest committed state: if anything
//! the attempt read has changed (a value, a key appeared or vanished in a scanned range),
//! or a key it read or writes is locked by another transaction, the attempt is thrown
//! away and the body runs again on a fresh snapshot. Otherwise its writes commit as one
//! batch: the transaction is serializable (the reads hold at the commit version).
//!
//! After [`TxPolicy::optimistic`] failed attempts (3 by default) the next attempts are
//! pessimistic: before running the body the transaction locks every key and range the
//! previous attempt read or wrote, so other transactions cannot change them and it
//! completes unless the body reads something new (then it locks that too and goes
//! again). Locks are exclusive and taken all at once (no partial holdings, so pessimistic
//! transactions do not deadlock one another). A lock not granted within
//! [`TxPolicy::lock_timeout`] ends the transaction with [`Error::Busy`] (retryable), as
//! does a transaction that has not completed after [`TxPolicy::max_attempts`].
//!
//! Plain writes through [`TxDb::write`] respect the locks too: they wait for keys that a
//! pessimistic transaction holds (up to the lock timeout).

use crate::db::Db;
use crate::error::{Error, Result};
use crate::lockwatch::{Exclusive, LockWatch};
use crate::txn::Txn;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;
use std::sync::{Condvar, Mutex, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::{Duration, Instant};

/// How a transaction runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TxPolicy {
    /// Optimistic attempts before the pessimistic ones.
    pub optimistic: u32,
    /// All attempts together.
    pub max_attempts: u32,
    /// How long a lock may be waited for.
    pub lock_timeout: Duration,
}

impl Default for TxPolicy {
    fn default() -> TxPolicy {
        TxPolicy { optimistic: 3, max_attempts: 10, lock_timeout: Duration::from_secs(5) }
    }
}

/// How a transaction went.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TxReport {
    /// Attempts made (the last one committed).
    pub attempts: u32,
    /// Attempts that ran with locks.
    pub pessimistic: u32,
    /// The commit version (0: nothing was written).
    pub version: u64,
}

/// A range read: `[start, end)` (`end` `None`: to the end of the tree).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Span {
    pub start: Vec<u8>,
    pub end: Option<Vec<u8>>,
}

impl Span {
    fn contains(&self, k: &[u8]) -> bool {
        k >= self.start.as_slice() && self.end.as_ref().is_none_or(|e| k < e.as_slice())
    }
    fn overlaps(&self, o: &Span) -> bool {
        self.end.as_ref().is_none_or(|e| o.start.as_slice() < e.as_slice()) && o.end.as_ref().is_none_or(|e| self.start.as_slice() < e.as_slice())
    }
}

/// What a transaction locks: keys and ranges.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LockSet {
    pub keys: BTreeSet<Vec<u8>>,
    pub spans: BTreeSet<Span>,
}

impl LockSet {
    fn conflicts(&self, o: &LockSet) -> bool {
        self.keys.iter().any(|k| o.keys.contains(k) || o.spans.iter().any(|s| s.contains(k)))
            || self.spans.iter().any(|s| o.keys.iter().any(|k| s.contains(k)) || o.spans.iter().any(|x| x.overlaps(s)))
    }
    fn extend(&mut self, o: &LockSet) {
        self.keys.extend(o.keys.iter().cloned());
        self.spans.extend(o.spans.iter().cloned());
    }
}

/// Exclusive locks of pessimistic transactions: (owner, what it holds).
#[derive(Default)]
struct Locks {
    held: Vec<(u64, LockSet)>,
    /// Pessimistic attempts waiting for their locks, in the order they came: one that
    /// conflicts with an earlier waiter waits for it too, so a hot key is passed on in
    /// turn and no transaction is overtaken again and again (the tail of a hot key).
    queue: std::collections::VecDeque<(u64, LockSet)>,
    next_owner: u64,
}

impl Locks {
    /// Blocked by a holder, or by a waiter that came before `owner` and wants the same.
    fn must_wait(&self, owner: u64, want: &LockSet) -> bool {
        self.blocked(owner, want) || self.queue.iter().take_while(|(o, _)| *o != owner).any(|(_, s)| s.conflicts(want))
    }

    fn blocked(&self, owner: u64, want: &LockSet) -> bool {
        self.held.iter().any(|(o, s)| *o != owner && s.conflicts(want))
    }
}

/// What the transactions of a tree have done since it was opened: `attempts` over
/// `transactions` is the retry factor of contention, `pessimistic_attempts` the attempts that
/// ran with locks after the optimistic ones were beaten, `gave_up` the transactions that ended
/// `Busy` (docs/limits.md, hot keys).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TxStats {
    /// Transactions that committed (or read only).
    pub transactions: u64,
    /// Attempts of all transactions, the last of each committed one included.
    pub attempts: u64,
    pub pessimistic_attempts: u64,
    /// Transactions that failed (no attempt committed, a lock timeout, an error of the body).
    pub failed: u64,
}

#[derive(Default)]
struct TxCounters {
    transactions: std::sync::atomic::AtomicU64,
    attempts: std::sync::atomic::AtomicU64,
    pessimistic: std::sync::atomic::AtomicU64,
    failed: std::sync::atomic::AtomicU64,
}

/// A tree shared by threads, with optimistic transactions and plain writes.
pub struct TxDb {
    db: RwLock<Db>,
    watch: LockWatch,
    /// The tree's name in the lines about long holds.
    name: &'static str,
    locks: Mutex<Locks>,
    freed: Condvar,
    counters: TxCounters,
}

/// A range read and what it held.
type Scan = (Span, Vec<(Vec<u8>, Vec<u8>)>);

/// One attempt of a transaction: reads at its snapshot (recorded), buffered writes.
pub struct OTx<'a> {
    db: &'a TxDb,
    read_ts: u64,
    txn: Txn,
    reads: BTreeMap<Vec<u8>, Option<Vec<u8>>>,
    scans: Vec<Scan>,
}

impl OTx<'_> {
    /// The snapshot version this attempt reads at.
    pub fn read_ts(&self) -> u64 {
        self.read_ts
    }

    /// A value (this attempt's own writes first).
    pub fn get(&mut self, key: &[u8]) -> Result<Option<Vec<u8>>> {
        if let Some(w) = self.txn.writes().get(key) {
            return Ok(w.clone());
        }
        let v = self.db.read().get(key, self.read_ts)?;
        self.reads.entry(key.to_vec()).or_insert_with(|| v.clone());
        Ok(v)
    }

    /// A value as of an earlier version `ts` (not recorded: it cannot conflict). With
    /// [`OTx::get`] of the same key it tells whether the key changed since `ts`. `None`
    /// when `ts` is older than the versions kept (garbage collected).
    pub fn get_at(&self, key: &[u8], ts: u64) -> Result<Option<Option<Vec<u8>>>> {
        let g = self.db.read();
        if ts < g.gc_watermark() {
            return Ok(None);
        }
        g.get(key, ts).map(Some)
    }

    /// The entries of `[start, end)` as of an earlier version `ts` (not recorded: it cannot conflict),
    /// at most `limit` of them; `Err` past `limit` is the caller's to turn into a refusal, so the
    /// answer is `Ok(Some(None))`. `Ok(None)` when `ts` is older than the versions kept.
    #[allow(clippy::type_complexity)]
    pub fn scan_at(&self, start: &[u8], end: Option<&[u8]>, ts: u64, limit: usize) -> Result<Option<Option<Vec<(Vec<u8>, Vec<u8>)>>>> {
        let g = self.db.read();
        if ts < g.gc_watermark() {
            return Ok(None);
        }
        let mut it = g.iter(ts);
        it.seek(start)?;
        let mut out = vec![];
        while it.valid() && end.is_none_or(|e| it.key() < e) {
            if out.len() == limit {
                return Ok(Some(None));
            }
            out.push((it.key().to_vec(), it.value().to_vec()));
            it.next()?;
        }
        Ok(Some(Some(out)))
    }

    /// The committed entries of `[start, end)` at this attempt's snapshot, each with the version
    /// that wrote it; this attempt's own writes are left out. Recorded as read, so a concurrent
    /// write of the range conflicts. `Ok(None)` when there are more than `limit`.
    #[allow(clippy::type_complexity)]
    pub fn committed(&mut self, start: &[u8], end: Option<&[u8]>, limit: usize) -> Result<Option<Vec<(Vec<u8>, Vec<u8>, u64)>>> {
        let g = self.db.read();
        let mut it = g.iter(self.read_ts);
        it.seek(start)?;
        let mut out = vec![];
        while it.valid() && end.is_none_or(|e| it.key() < e) {
            if out.len() == limit {
                return Ok(None);
            }
            out.push((it.key().to_vec(), it.value().to_vec(), it.version()));
            it.next()?;
        }
        drop(it);
        drop(g);
        let span = Span { start: start.to_vec(), end: end.map(<[u8]>::to_vec) };
        self.scans.push((span, out.iter().map(|(k, v, _)| (k.clone(), v.clone())).collect()));
        Ok(Some(out))
    }

    /// Up to `limit` entries of `[start, end)` in key order, this attempt's writes
    /// merged in. The range read is recorded up to where it stopped (a key that later
    /// appears in it is a conflict).
    pub fn scan(&mut self, start: &[u8], end: Option<&[u8]>, limit: usize) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
        self.scan_portion(start, end, limit, usize::MAX)
    }

    /// Like scan, but stop the base read after at least this many bytes.
    /// Staged writes in the observed span are still merged. Used before
    /// staging a maintenance page so one large row cannot multiply its budget.
    #[allow(clippy::type_complexity)]
    pub fn scan_portion(&mut self, start: &[u8], end: Option<&[u8]>, limit: usize, bytes: usize) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
        let mut size = 0usize;
        let mut base = vec![];
        let g = self.db.read();
        let mut it = g.iter(self.read_ts);
        it.seek(start)?;
        let mut stop: Option<Vec<u8>> = end.map(|e| e.to_vec());
        while it.valid() && end.is_none_or(|e| it.key() < e) {
            if base.len() == limit || size >= bytes {
                // The range read ends at the first key not returned.
                stop = Some(it.key().to_vec());
                break;
            }
            size = size.saturating_add(it.key().len() + it.value().len());
            base.push((it.key().to_vec(), it.value().to_vec()));
            it.next()?;
        }
        drop(it);
        drop(g);
        let span = Span { start: start.to_vec(), end: stop };
        self.scans.push((span.clone(), base.clone()));
        let range = (Bound::Included(start), end.map_or(Bound::Unbounded, Bound::Excluded));
        if self.txn.writes().range::<[u8], _>(range).next().is_none() {
            // No write of this attempt in the range (a read of a subtree): the entries as read.
            return Ok(base.into_iter().take(limit).collect());
        }
        let mut merged: BTreeMap<Vec<u8>, Vec<u8>> = base.into_iter().collect();
        for (k, w) in self.txn.writes().range::<[u8], _>((Bound::Included(start), end.map_or(Bound::Unbounded, Bound::Excluded))) {
            if !span.contains(k) {
                continue;
            }
            match w {
                Some(v) => merged.insert(k.clone(), v.clone()),
                None => merged.remove(k),
            };
        }
        Ok(merged.into_iter().take(limit).collect())
    }

    pub fn put(&mut self, key: &[u8], value: &[u8]) {
        self.txn.put(key, value);
    }

    pub fn delete(&mut self, key: &[u8]) {
        self.txn.delete(key);
    }

    /// The bytes of all the writes this attempt made, also those a later one replaced.
    pub fn buffered_bytes(&self) -> usize {
        self.txn.buffered_bytes()
    }

    /// Whether `[start, end)` as this attempt sees it has at most `max_n` entries and
    /// `max_bytes` of keys and values (of keys only with `keys_only`), found without holding
    /// them. It records no read: a caller that goes on reads the range with `scan`.
    pub fn fits(&self, start: &[u8], end: Option<&[u8]>, max_n: usize, max_bytes: usize, keys_only: bool) -> Result<bool> {
        let g = self.db.read();
        let mut it = self.txn.iter_at(&g, self.read_ts);
        it.set_upper_bound(end.map(<[u8]>::to_vec));
        it.seek(start)?;
        let (mut n, mut bytes) = (0usize, 0usize);
        while it.valid() && end.is_none_or(|e| it.key() < e) {
            n += 1;
            bytes = bytes.saturating_add(it.key().len() + if keys_only { 0 } else { it.value().len() });
            if n > max_n || bytes > max_bytes {
                return Ok(false);
            }
            it.next()?;
        }
        Ok(true)
    }

    /// The bytes this attempt writes: every key and value buffered (a delete counts its
    /// key), as the commit's log record will hold them.
    pub fn write_bytes(&self) -> usize {
        self.txn.write_bytes()
    }

    /// What this attempt read or writes, as locks.
    fn footprint(&self) -> LockSet {
        let mut s = LockSet::default();
        s.keys.extend(self.reads.keys().cloned());
        s.keys.extend(self.txn.writes().keys().cloned());
        s.spans.extend(self.scans.iter().map(|(sp, _)| sp.clone()));
        s
    }
}

/// Whether every read still holds at the newest committed version.
///
/// `read_ts` is the version the attempt read at. The caller holds the tree's write lock, and
/// every commit takes a version newer than all before it (`Db::commit`, `apply_replicated`), so
/// when the newest version is still `read_ts` nothing was committed since the attempt began
/// and every read holds without being repeated; only then is the comparison skipped.
fn still_valid(db: &Db, read_ts: u64, reads: &BTreeMap<Vec<u8>, Option<Vec<u8>>>, scans: &[Scan]) -> Result<bool> {
    if db.last_ts() == read_ts {
        return Ok(true);
    }
    {
        for (k, v) in reads {
            if db.get(k, u64::MAX)? != *v {
                return Ok(false);
            }
        }
        for (span, seen) in scans {
            let mut it = db.iter(u64::MAX);
            it.seek(&span.start)?;
            let mut now = vec![];
            while it.valid() && span.end.as_ref().is_none_or(|e| it.key() < e.as_slice()) {
                now.push((it.key().to_vec(), it.value().to_vec()));
                if now.len() > seen.len() {
                    return Ok(false);
                }
                it.next()?;
            }
            if now != *seen {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

enum Attempt<R> {
    Done(R, u64),
    Conflict(LockSet),
}

impl TxDb {
    pub fn new(db: Db) -> TxDb {
        TxDb::named(db, "tree")
    }

    /// [`TxDb::new`] with the name the tree has in the lines about long holds.
    pub fn named(db: Db, name: &'static str) -> TxDb {
        TxDb {
            db: RwLock::new(db),
            watch: LockWatch::default(),
            name,
            locks: Mutex::new(Locks::default()),
            freed: Condvar::new(),
            counters: TxCounters::default(),
        }
    }

    /// What readers waited for the tree's lock, and its long exclusive holds.
    pub fn lock_watch(&self) -> &LockWatch {
        &self.watch
    }

    /// How the transactions have gone since the tree was opened.
    pub fn tx_stats(&self) -> TxStats {
        use std::sync::atomic::Ordering::Relaxed;
        let c = &self.counters;
        TxStats {
            transactions: c.transactions.load(Relaxed),
            attempts: c.attempts.load(Relaxed),
            pessimistic_attempts: c.pessimistic.load(Relaxed),
            failed: c.failed.load(Relaxed),
        }
    }

    /// The tree for reads.
    pub fn read(&self) -> RwLockReadGuard<'_, Db> {
        let _phase = oliviadb_observe::phase(oliviadb_observe::Phase::LockWait);
        self.watch.read(&self.db)
    }

    /// The tree for reads, or `None` while a writer holds it (a probe must not wait).
    pub fn try_read(&self) -> Option<RwLockReadGuard<'_, Db>> {
        match self.db.try_read() {
            Ok(g) => Some(g),
            Err(std::sync::TryLockError::Poisoned(e)) => Some(e.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => None,
        }
    }

    /// The tree alone, for work outside transactions that changes it: nothing else reads or
    /// writes meanwhile; what only reads takes [`TxDb::read`]. Writes made through it bypass
    /// the locks of pessimistic transactions: write with [`TxDb::write`] or
    /// [`TxDb::lock_for_write`].
    #[track_caller]
    pub fn lock_exclusive(&self) -> Exclusive<'_, RwLockWriteGuard<'_, Db>> {
        self.watch.write(&self.db, self.name, "exclusive")
    }

    pub fn into_inner(self) -> Db {
        self.db.into_inner().unwrap_or_else(|e| e.into_inner())
    }

    /// The tree, once no pessimistic transaction holds any of `keys` (waiting up to
    /// `timeout`): for writers outside transactions. The guard must be used for those keys
    /// only.
    #[track_caller]
    pub fn lock_for_write(&self, keys: &[&[u8]], timeout: Duration) -> Result<Exclusive<'_, RwLockWriteGuard<'_, Db>>> {
        let _phase = oliviadb_observe::phase(oliviadb_observe::Phase::LockWait);
        let want = LockSet { keys: keys.iter().map(|k| k.to_vec()).collect(), spans: BTreeSet::new() };
        let end = Instant::now() + timeout;
        let mut l = self.locks.lock().unwrap();
        while l.blocked(u64::MAX, &want) {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(Error::Busy(format!("a lock on the written keys was not granted within {} ms", timeout.as_millis())));
            }
            l = self.freed.wait_timeout(l, left).unwrap().0;
        }
        // The tree's lock is taken while the lock table is held: no transaction can lock
        // these keys in between (it takes the table first, the tree after).
        let g = self.watch.write(&self.db, self.name, "commit");
        drop(l);
        Ok(g)
    }

    /// A plain write of one batch, after the locks on its keys are free.
    #[track_caller]
    pub fn write(&self, ops: &[(Vec<u8>, Option<Vec<u8>>)], timeout: Duration) -> Result<u64> {
        let keys: Vec<&[u8]> = ops.iter().map(|(k, _)| k.as_slice()).collect();
        let mut g = self.lock_for_write(&keys, timeout)?;
        // The hold of the tree's write lock, which a queued writer waits behind (`profile=stats`).
        let _hold = oliviadb_observe::timed(oliviadb_observe::Phase::LockHold);
        g.commit(ops)
    }

    /// Run `body` as a transaction (see the module documentation); its result and how it
    /// went. An error the body returns ends the transaction (nothing is written).
    #[track_caller]
    pub fn transact<R>(&self, policy: TxPolicy, body: impl FnMut(&mut OTx) -> Result<R>) -> Result<(R, TxReport)> {
        self.transact_checked(policy, body, |_| Ok(()))
    }

    /// [`TxDb::transact`] with a last look at the body's result under the lock the commit is made
    /// with: what `last` sees is so when the transaction becomes visible, however long it was
    /// open. An error of it ends the transaction as one of the body does. It must be short and
    /// must not use this tree.
    #[track_caller]
    pub fn transact_checked<R>(&self, policy: TxPolicy, mut body: impl FnMut(&mut OTx) -> Result<R>, last: impl Fn(&R) -> Result<()>) -> Result<(R, TxReport)> {
        let mut rep = TxReport::default();
        let mut want = LockSet::default();
        let owner = {
            let mut l = self.locks.lock().unwrap();
            l.next_owner += 1;
            l.next_owner
        };
        // Releases the key locks however the loop is left: a panic of the body unwinds through here.
        let locks = LockGuard { db: self, owner };
        // The hold of the key locks of a pessimistic attempt: from the grant to the release.
        let mut key_hold = None;
        let r = loop {
            if rep.attempts >= policy.max_attempts.max(1) {
                break Err(Error::Busy(format!("the transaction did not complete in {} attempts", rep.attempts)));
            }
            rep.attempts += 1;
            let pessimistic = rep.attempts > policy.optimistic;
            if pessimistic {
                rep.pessimistic += 1;
                if let Err(e) = self.acquire(owner, &want, policy.lock_timeout) {
                    break Err(e);
                }
                key_hold = Some(oliviadb_observe::timed(oliviadb_observe::Phase::LockHold));
            }
            match self.attempt(owner, &mut body, &last) {
                Ok(Attempt::Done(r, v)) => {
                    rep.version = v;
                    break Ok(r);
                }
                Ok(Attempt::Conflict(fp)) => want.extend(&fp),
                Err(e) => break Err(e),
            }
        };
        drop(locks);
        drop(key_hold);
        {
            use std::sync::atomic::Ordering::Relaxed;
            let c = &self.counters;
            c.attempts.fetch_add(u64::from(rep.attempts), Relaxed);
            c.pessimistic.fetch_add(u64::from(rep.pessimistic), Relaxed);
            if r.is_ok() {
                c.transactions.fetch_add(1, Relaxed)
            } else {
                c.failed.fetch_add(1, Relaxed)
            };
        }
        r.map(|r| (r, rep))
    }

    #[track_caller]
    fn attempt<R>(&self, owner: u64, body: &mut impl FnMut(&mut OTx) -> Result<R>, last: &impl Fn(&R) -> Result<()>) -> Result<Attempt<R>> {
        // Reads take the tree's read lock call by call, at a fixed snapshot: other
        // attempts run and commit meanwhile.
        let read_ts = self.read().last_ts();
        let mut tx = OTx { db: self, read_ts, txn: Txn::new(read_ts), reads: BTreeMap::new(), scans: vec![] };
        let r = body(&mut tx)?;
        let fp = tx.footprint();
        let writes: Vec<(Vec<u8>, Option<Vec<u8>>)> = tx.txn.writes().iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        // Commit: the lock table first (no lock may be taken between the check and the
        // commit), then the tree.
        let l = self.locks.lock().unwrap();
        if l.blocked(owner, &fp) {
            return Ok(Attempt::Conflict(fp));
        }
        let mut db = self.watch.write(&self.db, self.name, "commit");
        let _hold = oliviadb_observe::timed(oliviadb_observe::Phase::LockHold);
        drop(l);
        if !still_valid(&db, read_ts, &tx.reads, &tx.scans)? {
            return Ok(Attempt::Conflict(fp));
        }
        last(&r)?;
        let v = if writes.is_empty() { 0 } else { db.commit(&writes)? };
        Ok(Attempt::Done(r, v))
    }

    fn acquire(&self, owner: u64, want: &LockSet, timeout: Duration) -> Result<()> {
        let _phase = oliviadb_observe::phase(oliviadb_observe::Phase::LockWait);
        let end = Instant::now() + timeout;
        let mut l = self.locks.lock().unwrap();
        // What it already holds stays held; the whole set is taken at once.
        l.held.retain(|(o, _)| *o != owner);
        l.queue.push_back((owner, want.clone()));
        while l.must_wait(owner, want) {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                l.queue.retain(|(o, _)| *o != owner);
                self.freed.notify_all();
                return Err(Error::Busy(format!("transaction locks not granted within {} ms", timeout.as_millis())));
            }
            l = self.freed.wait_timeout(l, left).unwrap().0;
        }
        l.queue.retain(|(o, _)| *o != owner);
        l.held.push((owner, want.clone()));
        self.freed.notify_all();
        Ok(())
    }

    fn release(&self, owner: u64) {
        let mut l = self.locks.lock().unwrap();
        let before = l.held.len();
        l.held.retain(|(o, _)| *o != owner);
        if l.held.len() != before {
            self.freed.notify_all();
        }
    }

    /// Hold the locks of `set` until the returned guard is dropped (as a pessimistic
    /// transaction would): for tests and tools that must keep writers out for a while.
    pub fn hold(&self, set: LockSet, timeout: Duration) -> Result<LockGuard<'_>> {
        let owner = {
            let mut l = self.locks.lock().unwrap();
            l.next_owner += 1;
            l.next_owner
        };
        self.acquire(owner, &set, timeout)?;
        Ok(LockGuard { db: self, owner })
    }
}

/// Locks held through [`TxDb::hold`].
pub struct LockGuard<'a> {
    db: &'a TxDb,
    owner: u64,
}

impl Drop for LockGuard<'_> {
    fn drop(&mut self) {
        self.db.release(self.owner);
    }
}
