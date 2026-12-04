// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Program isolation between programs scheduled on one system (IMS "Database
//! Administration" and "Application Programming" manuals, program isolation and
//! locking): database records are locked
//!
//! * shared, at the PCB's position, by retrieval calls (released when that PCB moves to
//!   another record; PROCOPT=GO takes none);
//! * for update, at the PCB's position, by get-hold calls (released when the PCB moves to
//!   another record without having changed it);
//! * exclusively, by updates that change data, until the program's sync point (CHKP,
//!   SYNC, normal end) or backout.
//!
//! A request that conflicts waits: the call returns [`crate::Status::WAIT`] without doing
//! anything and the host retries it. A wait that would close a cycle in the wait-for
//! graph is a deadlock. The victim (backed out; status BC after INIT STATUS GROUPB,
//! otherwise abnormal end U0777) is, by OliviaDB's rule: the one program of the
//! cycle that issued INIT STATUS GROUPB; when both did, the program already waiting; when
//! neither did, the requester. A victim other than the requester learns it at its next
//! request. Locks of a program that was dropped are released when next looked at.

use oliviadb_core::fxhash::FxHashMap as HashMap;
use std::collections::BTreeMap;
use std::sync::{Arc, Weak};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LockMode {
    Share,
    /// A get-hold call's lock: conflicts like an exclusive lock, but positional.
    Hold,
    Exclusive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockOutcome {
    Granted,
    Wait,
    Deadlock,
}

#[derive(Default)]
pub struct LockManager {
    next: u64,
    alive: HashMap<u64, Weak<()>>,
    /// Record key -> holders and their strongest mode.
    locks: HashMap<Vec<u8>, BTreeMap<u64, LockMode>>,
    /// Program -> the programs it waits for.
    waits: HashMap<u64, Vec<u64>>,
    /// (program, PCB) -> keys of its positional share locks.
    shares: HashMap<(u64, usize), Vec<Vec<u8>>>,
    pub deadlocks: u64,
    pub waits_seen: u64,
    /// Segments inserted and not yet committed: (store, key) -> inserting program. Other
    /// programs whose calls would reach them wait for the inserter's sync point.
    pub pending: BTreeMap<(usize, Vec<u8>), u64>,
    /// Programs that issued INIT STATUS GROUPB (they can take a BC).
    pub groupb: std::collections::HashSet<u64>,
    /// Programs chosen as deadlock victims by another program's request.
    pub victims: std::collections::HashSet<u64>,
    /// Bumped by every change that can let a waiting request go on: a lock released or
    /// granted, a victim chosen. A host that sleeps while its requests wait wakes the
    /// sleepers when it moved, also after a request that itself has to wait.
    pub generation: u64,
}

impl LockManager {
    /// A new program: its id and the token that keeps its locks alive.
    pub fn register(&mut self) -> (u64, Arc<()>) {
        self.next += 1;
        let t = Arc::new(());
        self.alive.insert(self.next, Arc::downgrade(&t));
        (self.next, t)
    }

    fn purge_dead(&mut self) {
        let dead: Vec<u64> = self.alive.iter().filter(|(_, w)| w.strong_count() == 0).map(|(k, _)| *k).collect();
        for d in dead {
            self.generation += 1;
            self.release_all(d);
            self.alive.remove(&d);
            self.groupb.remove(&d);
        }
    }

    fn reaches(&self, from: u64, to: u64, seen: &mut Vec<u64>) -> bool {
        if from == to {
            return true;
        }
        if seen.contains(&from) {
            return false;
        }
        seen.push(from);
        self.waits.get(&from).is_some_and(|v| v.iter().any(|&n| self.reaches(n, to, seen)))
    }

    pub fn acquire(&mut self, prog: u64, record: &[u8], mode: LockMode, pcb: usize) -> LockOutcome {
        self.acquire_set(prog, &[(record.to_vec(), mode)], pcb)
    }

    /// Acquire several locks at once (all or none): a segment with its ancestors in
    /// segment-level mode. The share locks of the set become the PCB's positional locks
    /// (released when the PCB moves on); exclusive locks stay to the sync point.
    pub fn acquire_set(&mut self, prog: u64, keys: &[(Vec<u8>, LockMode)], pcb: usize) -> LockOutcome {
        // Fast path: every lock already held strongly enough, alone, and the positional
        // set unchanged.
        if self.victims.remove(&prog) {
            return LockOutcome::Deadlock;
        }
        let shares: Vec<Vec<u8>> = keys.iter().filter(|(_, m)| *m != LockMode::Exclusive).map(|(k, _)| k.clone()).collect();
        if keys.iter().all(|(k, m)| self.locks.get(k).is_some_and(|h| h.len() == 1 && h.get(&prog).is_some_and(|x| x >= m)))
            && (shares.is_empty() || self.shares.get(&(prog, pcb)).is_some_and(|r| *r == shares))
        {
            return LockOutcome::Granted;
        }
        let contended = keys.iter().any(|(k, _)| self.locks.get(k).is_some_and(|h| h.keys().any(|&p| p != prog)));
        if contended {
            self.purge_dead();
        }
        let mut blockers: Vec<u64> = vec![];
        for (k, mode) in keys {
            if let Some(h) = self.locks.get(k) {
                for (p, m) in h {
                    if *p != prog && (*mode != LockMode::Share || *m != LockMode::Share) && !blockers.contains(p) {
                        blockers.push(*p);
                    }
                }
            }
        }
        if !blockers.is_empty() {
            self.waits_seen += 1;
            self.waits.remove(&prog);
            // The PCB has left its previous position: its positional locks there go even
            // while this request waits (another program's get hold
            // of the record this PCB held but did not change is granted at once).
            if let Some(old) = self.shares.remove(&(prog, pcb)) {
                for o in old {
                    if !keys.iter().any(|(k, _)| *k == o) {
                        self.drop_share(prog, &o);
                    } else {
                        self.shares.entry((prog, pcb)).or_default().push(o);
                    }
                }
            }
            let cycle: Vec<u64> = blockers.iter().copied().filter(|&b| self.reaches(b, prog, &mut vec![])).collect();
            if !cycle.is_empty() {
                self.deadlocks += 1;
                // The victim: a waiting program of the cycle prepared for BC; without
                // one, the requester.
                if let Some(&v) = cycle.iter().find(|p| self.groupb.contains(p)) {
                    self.victims.insert(v);
                    self.generation += 1;
                    self.waits.insert(prog, blockers);
                    return LockOutcome::Wait;
                }
                return LockOutcome::Deadlock;
            }
            self.waits.insert(prog, blockers);
            return LockOutcome::Wait;
        }
        self.waits.remove(&prog);
        self.generation += 1;
        for (k, mode) in keys {
            let e = self.locks.entry(k.clone()).or_default().entry(prog).or_insert(*mode);
            if *mode > *e {
                *e = *mode;
            }
        }
        // The PCB's positional share locks move with it.
        let old = if shares.is_empty() { self.shares.remove(&(prog, pcb)) } else { self.shares.insert((prog, pcb), shares.clone()) };
        for o in old.unwrap_or_default() {
            if !shares.contains(&o) {
                self.drop_share(prog, &o);
            }
        }
        LockOutcome::Granted
    }

    fn drop_share(&mut self, prog: u64, record: &[u8]) {
        if self.shares.iter().any(|((p, _), r)| *p == prog && r.iter().any(|x| x == record)) {
            return;
        }
        if let Some(h) = self.locks.get_mut(record) {
            if h.get(&prog).is_some_and(|m| *m != LockMode::Exclusive) {
                h.remove(&prog);
                self.generation += 1;
            }
            if h.is_empty() {
                self.locks.remove(record);
            }
        }
    }

    /// RLSE: the locks PCB `pcb` of the program holds for positions (share and hold) go,
    /// except where the program changed the record (an exclusive lock stays to the sync
    /// point). Application Programming APIs, IMS 15.5, "RLSE call", p.30.
    pub fn release_pcb(&mut self, prog: u64, pcb: usize) {
        for k in self.shares.remove(&(prog, pcb)).unwrap_or_default() {
            self.drop_share(prog, &k);
        }
    }

    /// Sync point or backout: every lock of the program goes.
    pub fn release_all(&mut self, prog: u64) {
        self.generation += 1;
        self.locks.retain(|_, h| {
            h.remove(&prog);
            !h.is_empty()
        });
        self.waits.remove(&prog);
        for v in self.waits.values_mut() {
            v.retain(|&p| p != prog);
        }
        self.shares.retain(|(p, _), _| *p != prog);
        self.pending.retain(|_, p| *p != prog);
        self.victims.remove(&prog);
    }

    /// An uncommitted insert of another program at a key in `lo..hi` of store `dx`.
    pub fn pending_between(&self, prog: u64, dx: usize, lo: &[u8], hi: Option<&[u8]>) -> Option<Vec<u8>> {
        self.pending
            .range((dx, lo.to_vec())..)
            .take_while(|((d, k), _)| *d == dx && hi.is_none_or(|h| k.as_slice() <= h))
            .find(|(_, p)| **p != prog)
            .map(|((_, k), _)| k.clone())
    }

    /// Records locked now (for tests and monitoring).
    pub fn locked(&self) -> usize {
        self.locks.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn share_exclusive_and_deadlock() {
        let mut m = LockManager::default();
        let (a, _ta) = m.register();
        let (b, _tb) = m.register();
        assert_eq!(m.acquire(a, b"R1", LockMode::Share, 0), LockOutcome::Granted);
        assert_eq!(m.acquire(b, b"R1", LockMode::Share, 0), LockOutcome::Granted);
        assert_eq!(m.acquire(b, b"R1", LockMode::Exclusive, 0), LockOutcome::Wait);
        // a moves on: its positional share on R1 goes.
        assert_eq!(m.acquire(a, b"R2", LockMode::Exclusive, 0), LockOutcome::Granted);
        assert_eq!(m.acquire(b, b"R1", LockMode::Exclusive, 0), LockOutcome::Granted);
        // a waits for b (R1); b asking for R2 would wait for a: deadlock, b is the victim.
        assert_eq!(m.acquire(a, b"R1", LockMode::Exclusive, 1), LockOutcome::Wait);
        assert_eq!(m.acquire(b, b"R2", LockMode::Exclusive, 0), LockOutcome::Deadlock);
        m.release_all(b);
        assert_eq!(m.acquire(a, b"R1", LockMode::Exclusive, 1), LockOutcome::Granted);
        m.release_all(a);
        assert_eq!(m.locked(), 0);
    }

    /// RLSE (Application Programming APIs, IMS 15.5, "RLSE call", p.30): the PCB's locks on
    /// unmodified data go, a lock protecting an update stays, another PCB's locks stay.
    #[test]
    fn rlse_releases_a_pcbs_locks_on_unmodified_data() {
        let mut m = LockManager::default();
        let (a, _ta) = m.register();
        let (b, _tb) = m.register();
        assert_eq!(m.acquire(a, b"R1", LockMode::Hold, 0), LockOutcome::Granted);
        assert_eq!(m.acquire(a, b"R3", LockMode::Share, 1), LockOutcome::Granted);
        assert_eq!(m.acquire(a, b"R2", LockMode::Exclusive, 2), LockOutcome::Granted);
        assert_eq!(m.acquire(b, b"R1", LockMode::Exclusive, 0), LockOutcome::Wait);
        m.release_pcb(a, 0);
        assert_eq!(m.acquire(b, b"R1", LockMode::Exclusive, 0), LockOutcome::Granted);
        // PCB 1's share and the update's exclusive lock stay.
        m.release_pcb(a, 2);
        assert_eq!(m.acquire(b, b"R3", LockMode::Exclusive, 0), LockOutcome::Wait);
        assert_eq!(m.acquire(b, b"R2", LockMode::Exclusive, 1), LockOutcome::Wait);
    }

    #[test]
    fn segment_sets() {
        let mut m = LockManager::default();
        let (a, _ta) = m.register();
        let (b, _tb) = m.register();
        let s = |k: &[u8]| (k.to_vec(), LockMode::Share);
        let x = |k: &[u8]| (k.to_vec(), LockMode::Exclusive);
        // a reads R/C1 (share on R and R/C1); b updates R/C2: no conflict.
        assert_eq!(m.acquire_set(a, &[s(b"R"), s(b"R/C1")], 0), LockOutcome::Granted);
        assert_eq!(m.acquire_set(b, &[s(b"R"), x(b"R/C2")], 0), LockOutcome::Granted);
        // b deleting R waits for a's share on R.
        assert_eq!(m.acquire_set(b, &[x(b"R")], 0), LockOutcome::Wait);
        // a moves to another record: its positional shares go, b proceeds.
        assert_eq!(m.acquire_set(a, &[s(b"S")], 0), LockOutcome::Granted);
        assert_eq!(m.acquire_set(b, &[x(b"R")], 0), LockOutcome::Granted);
    }

    #[test]
    fn dropped_programs_release() {
        let mut m = LockManager::default();
        let (a, ta) = m.register();
        let (b, _tb) = m.register();
        assert_eq!(m.acquire(a, b"R", LockMode::Exclusive, 0), LockOutcome::Granted);
        assert_eq!(m.acquire(b, b"R", LockMode::Share, 0), LockOutcome::Wait);
        drop(ta);
        assert_eq!(m.acquire(b, b"R", LockMode::Share, 0), LockOutcome::Granted);
    }

    #[test]
    fn victims_and_positional_holds() {
        let mut m = LockManager::default();
        let (a, _ta) = m.register();
        let (b, _tb) = m.register();
        // A get hold alone is positional: a request elsewhere drops it even while waiting.
        assert_eq!(m.acquire(a, b"R1", LockMode::Hold, 0), LockOutcome::Granted);
        assert_eq!(m.acquire(b, b"R2", LockMode::Exclusive, 0), LockOutcome::Granted);
        assert_eq!(m.acquire(a, b"R2", LockMode::Hold, 0), LockOutcome::Wait);
        assert_eq!(m.acquire(b, b"R1", LockMode::Hold, 1), LockOutcome::Granted);
        m.release_all(a);
        m.release_all(b);
        // Both changed a record and wait for each other: the waiting program prepared for
        // BC is the victim, told at its next request; the requester waits.
        m.groupb.insert(a);
        assert_eq!(m.acquire(a, b"R1", LockMode::Exclusive, 0), LockOutcome::Granted);
        assert_eq!(m.acquire(b, b"R2", LockMode::Exclusive, 0), LockOutcome::Granted);
        assert_eq!(m.acquire(a, b"R2", LockMode::Exclusive, 0), LockOutcome::Wait);
        assert_eq!(m.acquire(b, b"R1", LockMode::Exclusive, 0), LockOutcome::Wait);
        assert_eq!(m.acquire(a, b"R2", LockMode::Exclusive, 0), LockOutcome::Deadlock);
        m.release_all(a);
        assert_eq!(m.acquire(b, b"R1", LockMode::Exclusive, 0), LockOutcome::Granted);
        m.release_all(b);
        // Nobody prepared: the requester is the victim.
        m.groupb.clear();
        assert_eq!(m.acquire(a, b"R1", LockMode::Exclusive, 0), LockOutcome::Granted);
        assert_eq!(m.acquire(b, b"R2", LockMode::Exclusive, 0), LockOutcome::Granted);
        assert_eq!(m.acquire(a, b"R2", LockMode::Exclusive, 0), LockOutcome::Wait);
        assert_eq!(m.acquire(b, b"R1", LockMode::Exclusive, 0), LockOutcome::Deadlock);
    }
}
