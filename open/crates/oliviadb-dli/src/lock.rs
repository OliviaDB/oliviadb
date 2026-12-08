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
use parking_lot::{Mutex, RwLock};
use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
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

/// Shards of the record table: a request locks only the shards of its records, so requests
/// of several programs for different records are decided at once.
const SHARDS: usize = 64;

/// A record's holders and their strongest modes.
type Holders = Vec<(u64, LockMode)>;

/// One shard of the record table: record -> its holders.
type Shard = Mutex<HashMap<Vec<u8>, Holders>>;

fn shard_of(key: &[u8]) -> usize {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in key {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    (h ^ (h >> 29)) as usize % SHARDS
}

/// What one program holds: its PCBs' positional locks and every record it has a lock on.
#[derive(Default)]
struct ProgLocks {
    /// PCB -> keys of its positional share and hold locks.
    shares: HashMap<usize, Vec<Vec<u8>>>,
    held: HashMap<Vec<u8>, ()>,
    /// Its last request waits (the wait-for graph has its edges).
    waiting: bool,
}

/// Everything but the records' holders and the programs' own locks: the wait-for graph,
/// victims, uncommitted inserts, read-aheads. Requests that meet no other holder and find
/// none of these in play do not take it.
#[derive(Default)]
struct Ctl {
    next: u64,
    alive: HashMap<u64, Weak<()>>,
    /// Program -> the programs it waits for.
    waits: HashMap<u64, Vec<u64>>,
    deadlocks: u64,
    waits_seen: u64,
    /// Segments inserted and not yet committed: (store, key) -> inserting program. Other
    /// programs whose calls would reach them wait for the inserter's sync point.
    pending: BTreeMap<(usize, Vec<u8>), u64>,
    /// Programs that issued INIT STATUS GROUPB (they can take a BC).
    groupb: HashSet<u64>,
    /// Programs chosen as deadlock victims by another program's request.
    victims: HashSet<u64>,
    /// The program whose calls run ahead of it now (a DL/I server's read-ahead,
    /// [`crate::Program::speculate`]): its requests never wait and change nothing when they
    /// cannot be granted at once, and the share locks they get are added to its PCB's
    /// positional locks instead of replacing them.
    ahead: Option<u64>,
    /// Ahead: the share locks of the last request granted, the PCB's positional locks had
    /// the program made the calls itself.
    ahead_own: Option<Vec<Vec<u8>>>,
    /// Ahead: where the calls looked for uncommitted inserts (store, from, to), for the
    /// read-ahead's [`AheadBatch::ranges`].
    ahead_ranges: Vec<(usize, Vec<u8>, Option<Vec<u8>>)>,
    /// Read-aheads not yet settled, by program ([`LockManager::begin_batch`]).
    batches: HashMap<u64, AheadBatch>,
    /// Read-aheads another program's request needs taken back: (program, batch). The host
    /// asks the program's client, which stops giving results and says how many it gave
    /// ([`LockManager::revoked`]).
    revokes: Vec<(u64, u32)>,
    /// Records, and keys of inserts, other programs wait to have taken back from a
    /// read-ahead (record or (store, key) -> the requester): no read-ahead takes them again
    /// meanwhile.
    wanted: HashMap<Vec<u8>, u64>,
    wanted_inserts: Vec<(usize, Vec<u8>, u64)>,
    /// Requests that wait, in arrival order: (record, program). A request is granted only
    /// when no other program queued earlier waits for one of its records (first come, first
    /// served), except for a record the program already holds (a promotion goes first).
    queue: Vec<(Vec<u8>, u64)>,
}

impl Ctl {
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

    /// Whether requests must take the whole path: a victim chosen, records wanted back from
    /// a read-ahead, a program running ahead, a request that waits (the queue).
    fn special(&self) -> usize {
        self.victims.len() + self.wanted.len() + self.wanted_inserts.len() + self.ahead.is_some() as usize + self.queue.len()
    }

    /// The programs queued before `prog` for one of `keys` (all queued ones for a record
    /// `prog` has no place in), with the record. Records `prog` holds already are left out.
    fn queued_ahead(&self, held: &HashMap<Vec<u8>, ()>, prog: u64, keys: &[(Vec<u8>, LockMode)]) -> Vec<(u64, Vec<u8>)> {
        let mut out: Vec<(u64, Vec<u8>)> = vec![];
        for (k, _) in keys {
            if held.contains_key(k) {
                continue;
            }
            for (qk, p) in &self.queue {
                if qk != k {
                    continue;
                }
                if *p == prog {
                    break;
                }
                if !out.iter().any(|(o, ok)| o == p && ok == k) {
                    out.push((*p, k.clone()));
                }
            }
        }
        out
    }
}

/// The lock table of one system. It keeps its own locks: the records' holders in shards,
/// each program's own locks apart, and the rest ([`Ctl`]) under one lock taken only when a
/// request meets another program's lock or something else is in play.
pub struct LockManager {
    /// Programs chosen as deadlock victims and not yet told, counted (read without the
    /// lock table).
    pub victims: Victims,
    ctl: Mutex<Ctl>,
    shards: Box<[Shard]>,
    progs: RwLock<HashMap<u64, Arc<Mutex<ProgLocks>>>>,
    /// Bumped by every change that can let a waiting request go on: a lock released or
    /// granted, a victim chosen. A host that sleeps while its requests wait wakes the
    /// sleepers when it moved, also after a request that itself has to wait.
    generation: AtomicU64,
    /// [`Ctl::special`], readable without it.
    special: AtomicUsize,
    /// How many uncommitted inserts there are, readable without the lock table.
    pending_n: Arc<AtomicUsize>,
}

/// The count of deadlock victims not yet told ([`LockManager::victims`]).
#[derive(Default)]
pub struct Victims(AtomicUsize);

impl Victims {
    pub fn len(&self) -> usize {
        self.0.load(Ordering::Acquire)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Default for LockManager {
    fn default() -> LockManager {
        LockManager {
            victims: Victims::default(),
            ctl: Mutex::default(),
            shards: (0..SHARDS).map(|_| Mutex::default()).collect(),
            progs: RwLock::default(),
            generation: AtomicU64::new(0),
            special: AtomicUsize::new(0),
            pending_n: Arc::default(),
        }
    }
}

/// A read-ahead the program's client holds results of: the PCB, the positional locks the
/// program holds once given `c` results (`sets[c]`; `sets[0]` the ones it held before), the
/// ranges its calls looked through, and how many results the client said it gave when the
/// read-ahead was taken back.
///
/// Under program isolation a program holds a lock only on the database record it has
/// reached: "When an application program retrieves a segment ... IMS locks the database
/// record for that application" and "If no updates are performed, the lock is released when
/// the application moves to another database record" (Application Programming, IMS 15.1,
/// "Preventing a program from updating data: processing options",
/// https://www.ibm.com/docs/en/SSEPH2_15.1.0/com.ibm.ims15.doc.apg/ims_processingoptions.htm).
/// The records a read-ahead locked beyond the program's position are therefore not the
/// program's to keep against others: another program that needs one does not wait for the
/// program (nor is a deadlock found over it); its request waits only until the client has
/// stopped giving results and said how many it gave, and then meets exactly the locks the
/// program's own calls would hold.
#[derive(Debug, Clone)]
pub struct AheadBatch {
    pub id: u32,
    pub pcb: usize,
    pub sets: Vec<Vec<Vec<u8>>>,
    pub ranges: Vec<(usize, Vec<u8>, Option<Vec<u8>>)>,
    pub given: Option<usize>,
    asked: bool,
}

impl AheadBatch {
    pub fn new(id: u32, pcb: usize, sets: Vec<Vec<Vec<u8>>>, ranges: Vec<(usize, Vec<u8>, Option<Vec<u8>>)>) -> AheadBatch {
        AheadBatch { id, pcb, sets, ranges, given: None, asked: false }
    }
}

impl LockManager {
    /// A new program: its id and the token that keeps its locks alive.
    pub fn register(&self) -> (u64, Arc<()>) {
        let mut c = self.ctl.lock();
        c.next += 1;
        let t = Arc::new(());
        let id = c.next;
        c.alive.insert(id, Arc::downgrade(&t));
        self.progs.write().insert(id, Arc::default());
        (id, t)
    }

    fn prog(&self, prog: u64) -> Arc<Mutex<ProgLocks>> {
        if let Some(p) = self.progs.read().get(&prog) {
            return p.clone();
        }
        self.progs.write().entry(prog).or_default().clone()
    }

    fn bump(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
    }

    fn mark(&self, c: &Ctl) {
        self.special.store(c.special(), Ordering::Release);
        self.victims.0.store(c.victims.len(), Ordering::Release);
    }

    fn purge_dead(&self, c: &mut Ctl) {
        let dead: Vec<u64> = c.alive.iter().filter(|(_, w)| w.strong_count() == 0).map(|(k, _)| *k).collect();
        for d in dead {
            self.bump();
            self.release_all_in(c, d);
            c.alive.remove(&d);
            c.groupb.remove(&d);
            self.progs.write().remove(&d);
        }
    }

    pub fn acquire(&self, prog: u64, record: &[u8], mode: LockMode, pcb: usize) -> LockOutcome {
        self.acquire_set(prog, &[(record.to_vec(), mode)], pcb)
    }

    /// Acquire several locks at once (all or none): a segment with its ancestors in
    /// segment-level mode. The share locks of the set become the PCB's positional locks
    /// (released when the PCB moves on); exclusive locks stay to the sync point.
    pub fn acquire_set(&self, prog: u64, keys: &[(Vec<u8>, LockMode)], pcb: usize) -> LockOutcome {
        let ps = self.prog(prog);
        if self.special.load(Ordering::Acquire) == 0 && !ps.lock().waiting && self.try_grant(prog, keys) {
            self.bump();
            self.moved(prog, &ps, keys, pcb);
            return LockOutcome::Granted;
        }
        self.acquire_slow(prog, &ps, keys, pcb)
    }

    /// Lock the shards of `keys` and grant them to `prog` when no other program holds one in
    /// a conflicting mode. False (nothing changed) when one does.
    fn try_grant(&self, prog: u64, keys: &[(Vec<u8>, LockMode)]) -> bool {
        let mut ix: Vec<usize> = keys.iter().map(|(k, _)| shard_of(k)).collect();
        ix.sort_unstable();
        ix.dedup();
        let mut guards: Vec<_> = ix.iter().map(|&i| self.shards[i].lock()).collect();
        let at = |k: &[u8]| ix.binary_search(&shard_of(k)).expect("a locked shard");
        for (k, mode) in keys {
            if let Some(h) = guards[at(k)].get(k)
                && h.iter().any(|(p, m)| *p != prog && (*mode != LockMode::Share || *m != LockMode::Share))
            {
                return false;
            }
        }
        for (k, mode) in keys {
            let h = guards[at(k)].entry(k.clone()).or_default();
            match h.iter_mut().find(|(p, _)| *p == prog) {
                Some(e) => {
                    if *mode > e.1 {
                        e.1 = *mode;
                    }
                }
                None => h.push((prog, *mode)),
            }
        }
        true
    }

    /// The programs that hold one of `keys` in a mode that conflicts, with the record and
    /// their mode.
    fn conflicts(&self, prog: u64, keys: &[(Vec<u8>, LockMode)]) -> Vec<(u64, Vec<u8>, LockMode)> {
        let mut out = vec![];
        for (k, mode) in keys {
            let g = self.shards[shard_of(k)].lock();
            if let Some(h) = g.get(k) {
                for (p, m) in h {
                    if *p != prog && (*mode != LockMode::Share || *m != LockMode::Share) {
                        out.push((*p, k.clone(), *m));
                    }
                }
            }
        }
        out
    }

    /// After a grant: the records are the program's, and the PCB's positional share locks
    /// move with it (the ones it leaves go, unless another PCB holds them or they protect an
    /// update).
    fn moved(&self, prog: u64, ps: &Mutex<ProgLocks>, keys: &[(Vec<u8>, LockMode)], pcb: usize) {
        let shares: Vec<Vec<u8>> = keys.iter().filter(|(_, m)| *m != LockMode::Exclusive).map(|(k, _)| k.clone()).collect();
        let old = {
            let mut st = ps.lock();
            for (k, _) in keys {
                if !st.held.contains_key(k) {
                    st.held.insert(k.clone(), ());
                }
            }
            if st.shares.get(&pcb).is_some_and(|o| *o == shares) {
                return;
            }
            if shares.is_empty() { st.shares.remove(&pcb) } else { st.shares.insert(pcb, shares.clone()) }
        };
        for o in old.unwrap_or_default() {
            if !shares.contains(&o) {
                self.drop_share(prog, ps, &o);
            }
        }
    }

    fn acquire_slow(&self, prog: u64, ps: &Mutex<ProgLocks>, keys: &[(Vec<u8>, LockMode)], pcb: usize) -> LockOutcome {
        let mut c = self.ctl.lock();
        let ahead = c.ahead == Some(prog);
        if ahead && c.victims.contains(&prog) {
            return LockOutcome::Wait;
        }
        if c.victims.remove(&prog) {
            self.mark(&c);
            return LockOutcome::Deadlock;
        }
        if ahead && keys.iter().any(|(k, _)| c.wanted.get(k).is_some_and(|&w| w != prog)) {
            // A record another program waits to have taken back from a read-ahead.
            return LockOutcome::Wait;
        }
        let mut purged = false;
        let found = loop {
            let queued = {
                let st = ps.lock();
                c.queued_ahead(&st.held, prog, keys)
            };
            if queued.is_empty() && self.try_grant(prog, keys) {
                break None;
            }
            let found = self.conflicts(prog, keys);
            if found.is_empty() && queued.is_empty() {
                continue;
            }
            let alive = |p: &u64| c.alive.get(p).is_some_and(|w| w.strong_count() > 0);
            if purged || (found.iter().all(|(p, _, _)| alive(p)) && queued.iter().all(|(p, _)| alive(p))) {
                break Some((found, queued));
            }
            self.purge_dead(&mut c);
            purged = true;
        };
        let Some((found, queued)) = found else {
            // Granted.
            self.bump();
            let shares: Vec<Vec<u8>> = keys.iter().filter(|(_, m)| *m != LockMode::Exclusive).map(|(k, _)| k.clone()).collect();
            if ahead {
                // Ahead of the program the PCB's positional locks grow: what it held stays held
                // until the program has been given these results ([`Self::set_positional`]).
                c.ahead_own = Some(shares.clone());
                let mut st = ps.lock();
                for (k, _) in keys {
                    st.held.insert(k.clone(), ());
                }
                let set = st.shares.entry(pcb).or_default();
                for k in shares {
                    if !set.contains(&k) {
                        set.push(k);
                    }
                }
                return LockOutcome::Granted;
            }
            c.waits.remove(&prog);
            ps.lock().waiting = false;
            c.queue.retain(|(_, p)| *p != prog);
            if !c.wanted.is_empty() {
                c.wanted.retain(|_, w| *w != prog);
            }
            self.mark(&c);
            drop(c);
            self.moved(prog, ps, keys, pcb);
            return LockOutcome::Granted;
        };
        if ahead {
            // A call run ahead stops here: no wait, no deadlock check, nothing given up.
            return LockOutcome::Wait;
        }
        // The request waits: it takes its place in the queue of each record it is stopped at
        // (keeping an earlier place), and waits for the programs queued before it too.
        let mut blocked: Vec<Vec<u8>> = found.iter().map(|(_, k, _)| k.clone()).chain(queued.iter().map(|(_, k)| k.clone())).collect();
        blocked.sort();
        blocked.dedup();
        c.queue.retain(|(k, p)| *p != prog || blocked.contains(k));
        for k in blocked {
            if !c.queue.iter().any(|(qk, p)| *p == prog && *qk == k) {
                c.queue.push((k, prog));
            }
        }
        let mut blockers: Vec<u64> = vec![];
        let mut ahead_of: Vec<(u64, Vec<u8>)> = vec![];
        for (p, _) in &queued {
            if !blockers.contains(p) {
                blockers.push(*p);
            }
        }
        for (p, k, m) in found {
            if m == LockMode::Share && self.read_ahead_only(&c, p, &k) {
                ahead_of.push((p, k));
            } else if !blockers.contains(&p) {
                blockers.push(p);
            }
        }
        for (p, k) in &ahead_of {
            c.wanted.insert(k.clone(), prog);
            Self::revoke(&mut c, *p);
        }
        self.mark(&c);
        if blockers.is_empty() {
            // Held only by read-aheads beyond their programs' positions: no lock wait, no
            // wait-for edge; the read-aheads are taken back and the request runs again.
            return LockOutcome::Wait;
        }
        c.waits_seen += 1;
        c.waits.remove(&prog);
        // The PCB has left its previous position: its positional locks there go even while
        // this request waits (another program's get hold of the record this PCB held but did
        // not change is granted at once).
        let old = ps.lock().shares.remove(&pcb);
        if let Some(old) = old {
            let mut kept = vec![];
            for o in old {
                if keys.iter().any(|(k, _)| *k == o) {
                    kept.push(o);
                } else {
                    self.drop_share(prog, ps, &o);
                }
            }
            if !kept.is_empty() {
                ps.lock().shares.insert(pcb, kept);
            }
        }
        let cycle: Vec<u64> = blockers.iter().copied().filter(|&b| c.reaches(b, prog, &mut vec![])).collect();
        if !cycle.is_empty() {
            c.deadlocks += 1;
            // The victim: a waiting program of the cycle prepared for BC; without one, the
            // requester.
            if let Some(&v) = cycle.iter().find(|p| c.groupb.contains(p)) {
                c.victims.insert(v);
                self.bump();
                c.waits.insert(prog, blockers);
                ps.lock().waiting = true;
                self.mark(&c);
                return LockOutcome::Wait;
            }
            ps.lock().waiting = false;
            c.queue.retain(|(_, p)| *p != prog);
            self.mark(&c);
            return LockOutcome::Deadlock;
        }
        c.waits.insert(prog, blockers);
        ps.lock().waiting = true;
        LockOutcome::Wait
    }

    /// Drop the program's lock on `record` unless a PCB of it holds the record as its position
    /// or the lock protects an update.
    fn drop_share(&self, prog: u64, ps: &Mutex<ProgLocks>, record: &[u8]) {
        let mut st = ps.lock();
        if st.shares.values().any(|r| r.iter().any(|x| x == record)) {
            return;
        }
        let mut g = self.shards[shard_of(record)].lock();
        let Some(h) = g.get_mut(record) else { return };
        if let Some(i) = h.iter().position(|(p, m)| *p == prog && *m != LockMode::Exclusive) {
            h.swap_remove(i);
            if h.is_empty() {
                g.remove(record);
            }
            drop(g);
            st.held.remove(record);
            self.bump();
        }
    }

    /// RLSE: the locks PCB `pcb` of the program holds for positions (share and hold) go,
    /// except where the program changed the record (an exclusive lock stays to the sync
    /// point). Application Programming APIs, IMS 15.5, "RLSE call", p.30.
    pub fn release_pcb(&self, prog: u64, pcb: usize) {
        let ps = self.prog(prog);
        let old = ps.lock().shares.remove(&pcb);
        for k in old.unwrap_or_default() {
            self.drop_share(prog, &ps, &k);
        }
    }

    /// The keys of PCB `pcb`'s positional locks (share and hold).
    pub fn positional(&self, prog: u64, pcb: usize) -> Vec<Vec<u8>> {
        self.prog(prog).lock().shares.get(&pcb).cloned().unwrap_or_default()
    }

    /// Put PCB `pcb`'s positional locks back to `keys` (a read-ahead the program was not
    /// given): the ones taken since go, unless another PCB of the program holds them or the
    /// program changed the record.
    pub fn set_positional(&self, prog: u64, pcb: usize, keys: Vec<Vec<u8>>) {
        let ps = self.prog(prog);
        let old = {
            let mut st = ps.lock();
            if keys.is_empty() { st.shares.remove(&pcb) } else { st.shares.insert(pcb, keys.clone()) }
        };
        for o in old.unwrap_or_default() {
            if !keys.contains(&o) {
                self.drop_share(prog, &ps, &o);
            }
        }
    }

    /// Sync point or backout: every lock of the program goes.
    pub fn release_all(&self, prog: u64) {
        let mut c = self.ctl.lock();
        self.release_all_in(&mut c, prog);
    }

    fn release_all_in(&self, c: &mut Ctl, prog: u64) {
        self.bump();
        let ps = self.prog(prog);
        let held = {
            let mut st = ps.lock();
            st.shares.clear();
            st.waiting = false;
            std::mem::take(&mut st.held)
        };
        for (k, ()) in held {
            let mut g = self.shards[shard_of(&k)].lock();
            if let Some(h) = g.get_mut(&k) {
                h.retain(|(p, _)| *p != prog);
                if h.is_empty() {
                    g.remove(&k);
                }
            }
        }
        c.waits.remove(&prog);
        for v in c.waits.values_mut() {
            v.retain(|&p| p != prog);
        }
        if !c.pending.is_empty() {
            c.pending.retain(|_, p| *p != prog);
            self.pending_n.store(c.pending.len(), Ordering::Release);
        }
        c.victims.remove(&prog);
        c.batches.remove(&prog);
        c.revokes.retain(|(p, _)| *p != prog);
        c.wanted.retain(|_, w| *w != prog);
        c.wanted_inserts.retain(|(_, _, w)| *w != prog);
        c.queue.retain(|(_, p)| *p != prog);
        self.mark(c);
    }

    /// Whether `prog` holds `record` only because a read-ahead not yet settled locked it:
    /// not before the read-ahead, not through another PCB, not for update.
    fn read_ahead_only(&self, c: &Ctl, prog: u64, record: &[u8]) -> bool {
        let Some(b) = c.batches.get(&prog) else { return false };
        b.given.is_none()
            && !b.sets.first().is_some_and(|s| s.iter().any(|k| k == record))
            && !self.prog(prog).lock().shares.iter().any(|(pcb, r)| *pcb != b.pcb && r.iter().any(|k| k == record))
    }

    /// Ask (once) for program `prog`'s read-ahead to be taken back.
    fn revoke(c: &mut Ctl, prog: u64) {
        if let Some(b) = c.batches.get_mut(&prog)
            && b.given.is_none()
            && !b.asked
        {
            b.asked = true;
            c.revokes.push((prog, b.id));
        }
    }

    /// A read-ahead of `prog` whose results its client now holds.
    pub fn begin_batch(&self, prog: u64, b: AheadBatch) {
        self.ctl.lock().batches.insert(prog, b);
    }

    /// The client of `prog` stopped giving results of read-ahead `id` after `given`: the
    /// PCB's positional locks become the ones the program's own calls would hold there, the
    /// others go. False when `id` is not the program's read-ahead in flight.
    pub fn revoked(&self, prog: u64, id: u32, given: usize) -> bool {
        let mut c = self.ctl.lock();
        let Some(b) = c.batches.get_mut(&prog) else { return false };
        if b.id != id || b.given.is_some() {
            return false;
        }
        let n = given.min(b.sets.len().saturating_sub(1));
        b.given = Some(n);
        let (pcb, keys) = (b.pcb, b.sets.get(n).cloned().unwrap_or_default());
        self.set_positional(prog, pcb, keys);
        self.bump();
        self.mark(&c);
        true
    }

    /// The read-ahead of `prog` is settled by the program's next request: how many results
    /// the client said it gave when it was taken back, if it was.
    pub fn end_batch(&self, prog: u64) -> Option<usize> {
        self.ctl.lock().batches.remove(&prog).and_then(|b| b.given)
    }

    /// An insert by `prog` at `key` of store `dx`: whether it must first have read-aheads of
    /// other programs taken back whose calls looked past that key (they would not have seen
    /// it; the program's own call made later would). The insert then runs again.
    pub fn insert_waits(&self, prog: u64, dx: usize, key: &[u8]) -> bool {
        let mut c = self.ctl.lock();
        if c.batches.is_empty() && c.wanted_inserts.is_empty() {
            return false;
        }
        let hit: Vec<u64> = c
            .batches
            .iter()
            .filter(|(p, b)| {
                **p != prog
                    && b.given.is_none()
                    && b.ranges.iter().any(|(d, lo, hi)| *d == dx && key >= lo.as_slice() && hi.as_ref().is_none_or(|h| key <= h.as_slice()))
            })
            .map(|(p, _)| *p)
            .collect();
        if hit.is_empty() {
            c.wanted_inserts.retain(|(_, _, w)| *w != prog);
            self.mark(&c);
            return false;
        }
        if !c.wanted_inserts.iter().any(|(d, k, w)| *d == dx && k == key && *w == prog) {
            c.wanted_inserts.push((dx, key.to_vec(), prog));
        }
        for p in hit {
            Self::revoke(&mut c, p);
        }
        self.mark(&c);
        true
    }

    /// A call run ahead of `prog` looks for uncommitted inserts in `lo..=hi` of store `dx`:
    /// false when another program waits to insert there ([`Self::insert_waits`]); the read-ahead
    /// stops.
    pub fn ahead_scan(&self, prog: u64, dx: usize, lo: &[u8], hi: Option<&[u8]>) -> bool {
        let mut c = self.ctl.lock();
        if c.wanted_inserts.iter().any(|(d, k, w)| *w != prog && *d == dx && k.as_slice() >= lo && hi.is_none_or(|h| k.as_slice() <= h)) {
            return false;
        }
        c.ahead_ranges.push((dx, lo.to_vec(), hi.map(|h| h.to_vec())));
        true
    }

    /// An insert of `prog` at `key` of store `dx`, uncommitted until its sync point.
    pub fn add_pending(&self, dx: usize, key: Vec<u8>, prog: u64) {
        let mut c = self.ctl.lock();
        c.pending.insert((dx, key), prog);
        self.pending_n.store(c.pending.len(), Ordering::Release);
    }

    /// The count of uncommitted inserts, shared: read without the lock table.
    pub fn pending_hint(&self) -> Arc<AtomicUsize> {
        self.pending_n.clone()
    }

    /// An uncommitted insert of another program at a key in `lo..hi` of store `dx`.
    pub fn pending_between(&self, prog: u64, dx: usize, lo: &[u8], hi: Option<&[u8]>) -> Option<Vec<u8>> {
        let c = self.ctl.lock();
        c.pending
            .range((dx, lo.to_vec())..)
            .take_while(|((d, k), _)| *d == dx && hi.is_none_or(|h| k.as_slice() <= h))
            .find(|(_, p)| **p != prog)
            .map(|((_, k), _)| k.clone())
    }

    /// Records locked now (for tests and monitoring).
    pub fn locked(&self) -> usize {
        self.shards.iter().map(|s| s.lock().len()).sum()
    }

    /// Changes so far that can let a waiting request go on.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// Requests that had to wait for another program's lock.
    pub fn waits_seen(&self) -> u64 {
        self.ctl.lock().waits_seen
    }

    pub fn deadlocks(&self) -> u64 {
        self.ctl.lock().deadlocks
    }

    /// Record that the program asked for deadlock statuses (Application Programming APIs,
    /// SC19-3647-04, "INIT call", "Enabling deadlock occurrence status codes: INIT STATUS
    /// GROUPB", PDF p.65): it can be given BC as a victim.
    pub fn set_groupb(&self, prog: u64) {
        self.ctl.lock().groupb.insert(prog);
    }

    /// The program whose calls run ahead of it from now on (`None`: no more).
    pub fn set_ahead(&self, prog: Option<u64>) {
        let mut c = self.ctl.lock();
        c.ahead = prog;
        c.ahead_own = None;
        if prog.is_some() {
            c.ahead_ranges.clear();
        }
        self.mark(&c);
    }

    /// Ahead: the PCB's positional locks had the program made the calls so far itself.
    pub fn ahead_own(&self) -> Option<Vec<Vec<u8>>> {
        self.ctl.lock().ahead_own.clone()
    }

    pub fn set_ahead_own(&self, keys: Vec<Vec<u8>>) {
        let mut c = self.ctl.lock();
        if c.ahead.is_some() {
            c.ahead_own = Some(keys);
        }
    }

    /// Ahead: where the calls looked, taken for the read-ahead's batch.
    pub fn take_ahead_ranges(&self) -> Vec<(usize, Vec<u8>, Option<Vec<u8>>)> {
        std::mem::take(&mut self.ctl.lock().ahead_ranges)
    }

    /// Read-aheads to take back, taken.
    pub fn take_revokes(&self) -> Vec<(u64, u32)> {
        let mut c = self.ctl.lock();
        if c.revokes.is_empty() { vec![] } else { std::mem::take(&mut c.revokes) }
    }

    /// The lock table in a fixed order, for tests that compare two sequences of requests:
    /// holders and modes per record, wait-for edges, positional locks per (program, PCB),
    /// chosen victims and pending inserts.
    pub fn snapshot(&self) -> String {
        use std::collections::BTreeSet;
        let locks: BTreeMap<Vec<u8>, BTreeMap<u64, LockMode>> =
            self.shards.iter().flat_map(|s| s.lock().iter().map(|(k, h)| (k.clone(), h.iter().copied().collect())).collect::<Vec<_>>()).collect();
        let progs: Vec<(u64, Arc<Mutex<ProgLocks>>)> = self.progs.read().iter().map(|(p, l)| (*p, l.clone())).collect();
        let shares: BTreeMap<(u64, usize), Vec<Vec<u8>>> =
            progs.iter().flat_map(|(p, l)| l.lock().shares.iter().map(|(pcb, k)| ((*p, *pcb), k.clone())).collect::<Vec<_>>()).collect();
        let c = self.ctl.lock();
        let waits: BTreeMap<u64, BTreeSet<u64>> = c.waits.iter().map(|(p, w)| (*p, w.iter().copied().collect())).collect();
        let edges: usize = c.waits.values().map(|w| w.len()).sum();
        let victims: BTreeSet<u64> = c.victims.iter().copied().collect();
        format!("locks {locks:?}\nwaits {waits:?} ({edges} edges)\nshares {shares:?}\nvictims {victims:?}\npending {:?}\nqueue {:?}", c.pending, c.queue)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A read-ahead's records beyond the program's position: another program's request does
    /// not wait on them as a lock (no wait counted, no wait-for edge) but has the read-ahead
    /// taken back; the program's client answers how many results it gave, and the request
    /// then meets the locks the program's own calls hold. While it waits for that, a new
    /// read-ahead does not take its record again. Rule: Application Programming, IMS 15.1,
    /// "Preventing a program from updating data: processing options" ("If no updates are
    /// performed, the lock is released when the application moves to another database
    /// record").
    #[test]
    fn read_ahead_locks_are_taken_back_not_waited_for() {
        let m = LockManager::default();
        let (r, _tr) = m.register();
        let (w, _tw) = m.register();
        let k = |n: u8| vec![b'K', n];
        // R is on K1; ahead it reads K2, K3, K4.
        assert_eq!(m.acquire(r, &k(1), LockMode::Share, 0), LockOutcome::Granted);
        m.set_ahead(Some(r));
        for n in 2..=4 {
            assert_eq!(m.acquire(r, &k(n), LockMode::Share, 0), LockOutcome::Granted);
        }
        m.set_ahead(None);
        let sets = (1..=4).map(|n| vec![k(n)]).collect();
        m.begin_batch(r, AheadBatch::new(7, 0, sets, vec![]));
        // W wants K3 for update: no lock wait, a take-back of batch 7 asked once.
        let waits = m.waits_seen();
        assert_eq!(m.acquire(w, &k(3), LockMode::Hold, 0), LockOutcome::Wait);
        assert_eq!(m.acquire(w, &k(3), LockMode::Hold, 0), LockOutcome::Wait);
        assert_eq!(m.waits_seen(), waits);
        assert!(m.ctl.lock().waits.get(&w).is_none_or(|v| v.is_empty()));
        assert_eq!(m.take_revokes(), vec![(r, 7)]);
        // Meanwhile a read-ahead of R does not take K3 again.
        m.set_ahead(Some(r));
        assert_eq!(m.acquire(r, &k(3), LockMode::Share, 1), LockOutcome::Wait);
        m.set_ahead(None);
        // A stale answer changes nothing; R's client gave one result (K2): R holds K2 only.
        assert!(!m.revoked(r, 6, 1));
        assert!(m.revoked(r, 7, 1));
        assert_eq!(m.positional(r, 0), vec![k(2)]);
        assert_eq!(m.acquire(w, &k(3), LockMode::Hold, 0), LockOutcome::Granted);
        // The program's next request settles it as one given.
        assert_eq!(m.end_batch(r), Some(1));
        // The record R is on stays R's: W waits for it as a lock.
        assert_eq!(m.acquire(w, &k(2), LockMode::Hold, 0), LockOutcome::Wait);
        assert_eq!(m.waits_seen(), waits + 1);
    }

    /// An insert where a read-ahead of another program looked (beyond its position) has the
    /// read-ahead taken back first; a read-ahead does not look there again meanwhile.
    #[test]
    fn an_insert_where_a_read_ahead_looked_has_it_taken_back() {
        let m = LockManager::default();
        let (r, _tr) = m.register();
        let (w, _tw) = m.register();
        m.begin_batch(r, AheadBatch::new(1, 0, vec![vec![], vec![]], vec![(0, b"A".to_vec(), Some(b"M".to_vec()))]));
        assert!(!m.insert_waits(w, 0, b"Z"));
        assert!(!m.insert_waits(w, 1, b"C"));
        assert!(m.insert_waits(w, 0, b"C"));
        assert_eq!(m.take_revokes(), vec![(r, 1)]);
        assert!(!m.ahead_scan(r, 0, b"B", Some(b"D")));
        assert!(m.ahead_scan(r, 0, b"D", Some(b"E")));
        assert!(m.revoked(r, 1, 0));
        assert!(!m.insert_waits(w, 0, b"C"));
        assert!(m.ahead_scan(r, 0, b"B", Some(b"D")));
    }

    #[test]
    fn share_exclusive_and_deadlock() {
        let m = LockManager::default();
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
        let m = LockManager::default();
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
        let m = LockManager::default();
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
        let m = LockManager::default();
        let (a, ta) = m.register();
        let (b, _tb) = m.register();
        assert_eq!(m.acquire(a, b"R", LockMode::Exclusive, 0), LockOutcome::Granted);
        assert_eq!(m.acquire(b, b"R", LockMode::Share, 0), LockOutcome::Wait);
        drop(ta);
        assert_eq!(m.acquire(b, b"R", LockMode::Share, 0), LockOutcome::Granted);
    }

    #[test]
    fn victims_and_positional_holds() {
        let m = LockManager::default();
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
        m.set_groupb(a);
        assert_eq!(m.acquire(a, b"R1", LockMode::Exclusive, 0), LockOutcome::Granted);
        assert_eq!(m.acquire(b, b"R2", LockMode::Exclusive, 0), LockOutcome::Granted);
        assert_eq!(m.acquire(a, b"R2", LockMode::Exclusive, 0), LockOutcome::Wait);
        assert_eq!(m.acquire(b, b"R1", LockMode::Exclusive, 0), LockOutcome::Wait);
        assert_eq!(m.acquire(a, b"R2", LockMode::Exclusive, 0), LockOutcome::Deadlock);
        m.release_all(a);
        assert_eq!(m.acquire(b, b"R1", LockMode::Exclusive, 0), LockOutcome::Granted);
        m.release_all(b);
        // Nobody prepared: the requester is the victim.
        m.ctl.lock().groupb.clear();
        assert_eq!(m.acquire(a, b"R1", LockMode::Exclusive, 0), LockOutcome::Granted);
        assert_eq!(m.acquire(b, b"R2", LockMode::Exclusive, 0), LockOutcome::Granted);
        assert_eq!(m.acquire(a, b"R2", LockMode::Exclusive, 0), LockOutcome::Wait);
        assert_eq!(m.acquire(b, b"R1", LockMode::Exclusive, 0), LockOutcome::Deadlock);
    }

    /// Waiting requests for a record are granted in the order they arrived. IRLM, which
    /// serializes the record locks of IMS, answers requests "on a first come first served
    /// basis", a lock promotion of a holder excepted (IBM Redbook on DB2 9, "Resource
    /// Serialization and Concurrency Control", 3.3.1 "IRLM principles of operation", p.45).
    /// Three programs; the lock table's queue shows the order. It is the order of arrival,
    /// not the order in which the waiting calls happen to be run again.
    #[test]
    fn waiting_requests_are_granted_in_arrival_order() {
        let m = LockManager::default();
        let (a, _ta) = m.register();
        let (b, _tb) = m.register();
        let (c, _tc) = m.register();
        let q = |m: &LockManager| m.ctl.lock().queue.clone();
        // A changes the record; B, then C, want it for update.
        assert_eq!(m.acquire(a, b"R", LockMode::Exclusive, 0), LockOutcome::Granted);
        assert_eq!(m.acquire(b, b"R", LockMode::Exclusive, 0), LockOutcome::Wait);
        assert_eq!(m.acquire(c, b"R", LockMode::Exclusive, 0), LockOutcome::Wait);
        assert_eq!(q(&m), vec![(b"R".to_vec(), b), (b"R".to_vec(), c)]);
        // C waits for B too (the order is a wait-for edge, so a cycle through it is found).
        assert!(m.snapshot().contains(&format!("{c}: {{{a}, {b}}}")), "{}", m.snapshot());
        m.release_all(a);
        // C asks again first: the record is free, but B was there before it.
        assert_eq!(m.acquire(c, b"R", LockMode::Exclusive, 0), LockOutcome::Wait);
        assert_eq!(m.acquire(b, b"R", LockMode::Exclusive, 0), LockOutcome::Granted);
        assert_eq!(q(&m), vec![(b"R".to_vec(), c)]);
        assert_eq!(m.acquire(c, b"R", LockMode::Exclusive, 0), LockOutcome::Wait);
        m.release_all(b);
        assert_eq!(m.acquire(c, b"R", LockMode::Exclusive, 0), LockOutcome::Granted);
        assert!(q(&m).is_empty());
        assert_eq!(m.special.load(Ordering::Acquire), 0, "the table is back on its fast path");
    }

    /// A share request that is compatible with the holders still queues behind an earlier
    /// request for update (the same first come, first served rule), and goes when that one
    /// has been served and has let go.
    #[test]
    fn a_compatible_request_does_not_pass_an_earlier_waiter() {
        let m = LockManager::default();
        let (a, _ta) = m.register();
        let (b, _tb) = m.register();
        let (c, _tc) = m.register();
        assert_eq!(m.acquire(a, b"R", LockMode::Share, 0), LockOutcome::Granted);
        assert_eq!(m.acquire(b, b"R", LockMode::Exclusive, 0), LockOutcome::Wait);
        // Shared with A would do, but B was first.
        assert_eq!(m.acquire(c, b"R", LockMode::Share, 0), LockOutcome::Wait);
        assert_eq!(m.snapshot().lines().last().unwrap(), &format!("queue [({:?}, {b}), ({:?}, {c})]", b"R".to_vec(), b"R".to_vec()));
        m.release_all(a);
        assert_eq!(m.acquire(c, b"R", LockMode::Share, 0), LockOutcome::Wait);
        assert_eq!(m.acquire(b, b"R", LockMode::Exclusive, 0), LockOutcome::Granted);
        m.release_all(b);
        assert_eq!(m.acquire(c, b"R", LockMode::Share, 0), LockOutcome::Granted);
    }

    /// A holder that asks for a stronger lock on a record it holds (a promotion) is not put
    /// behind the programs that wait; a program that goes away leaves the queue, and
    /// the next one is served.
    #[test]
    fn promotions_go_first_and_a_departed_waiter_leaves_the_queue() {
        let m = LockManager::default();
        let (a, _ta) = m.register();
        let (b, tb) = m.register();
        let (c, _tc) = m.register();
        assert_eq!(m.acquire(a, b"R", LockMode::Share, 0), LockOutcome::Granted);
        assert_eq!(m.acquire(b, b"R", LockMode::Exclusive, 0), LockOutcome::Wait);
        assert_eq!(m.acquire(c, b"R", LockMode::Exclusive, 0), LockOutcome::Wait);
        // A holds R shared and now changes it: B and C wait behind A's lock, not the other way.
        assert_eq!(m.acquire(a, b"R", LockMode::Exclusive, 0), LockOutcome::Granted);
        // B ends (its client is gone): the next request notices it, and C stands first.
        drop(tb);
        m.release_all(a);
        assert_eq!(m.acquire(c, b"R", LockMode::Exclusive, 0), LockOutcome::Granted);
        assert!(m.ctl.lock().queue.is_empty());
    }
}
