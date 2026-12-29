// SPDX-License-Identifier: Apache-2.0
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
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Weak};

/// What a request asks of the Q command code's reservations besides its record locks. A
/// reservation is a share lock of one segment in a lock class, kept until a DEQ of the class
/// or the sync point, apart from the program's position (Database Administration, IMS 15.5,
/// "Locking for Q command codes": "a Q command code lock at share level is obtained for the
/// segment. This lock is not released until a DEQ call with the same class is issued, or
/// until commit time").
#[derive(Debug, Clone, Default)]
pub struct QLocks {
    /// Segments no other program may have reserved; true: nor any segment below (DLET).
    pub tests: Vec<(Vec<u8>, bool)>,
    /// Segments to reserve with the grant: (name, lock classes, bit 0 for A).
    pub reserve: Vec<(Vec<u8>, u16)>,
}

impl QLocks {
    pub fn is_empty(&self) -> bool {
        self.tests.is_empty() && self.reserve.is_empty()
    }
}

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
    /// 1 for the first program of this lock table, and so on ([`LockManager::snapshot_by_order`]).
    order: u64,
    /// PCB -> keys of its positional share and hold locks.
    shares: HashMap<usize, Vec<Vec<u8>>>,
    held: HashMap<Vec<u8>, ()>,
    /// Its last request waits (the wait-for graph has its edges).
    waiting: bool,
    /// While it waits, the locks it asked for ([`LockManager::blockers`]).
    wanted: Vec<(Vec<u8>, LockMode)>,
    /// While it waits, the reservations that stop it ([`QLocks::tests`]).
    wanted_tests: Vec<(Vec<u8>, bool)>,
    /// Calls with Q command codes since its last sync point (System Utilities, IMS 15.5,
    /// "Program Specification Block (PSB) Generation utility", MAXQ=).
    q_calls: u32,
    /// Its calls run ahead of it now ([`LockManager::set_ahead`]; also in `Ctl::ahead`).
    ahead: bool,
    /// Ahead: the PCB's positional locks had the program made the calls so far itself.
    ahead_own: Option<Vec<Vec<u8>>>,
    /// A read-ahead kept across an update call ([`LockManager::park_ahead`]): the records
    /// it locked beyond the program's position, still held, not in any PCB's positional locks
    /// while the call runs (the call's own move of the PCB would release them).
    parked: Vec<Vec<u8>>,
    /// The read-ahead whose results the program holds, for [`LockManager::park_ahead`].
    win: Option<Win>,
}

/// A read-ahead's lock sets as the parking of its locks across the program's REPLs needs
/// them. One REPL after each result would take time in the number of results still ahead if
/// every park were worked out from the whole read-ahead; the window keeps how many times each
/// record is still ahead, so a park costs only the results the program has passed since the
/// last one.
struct Win {
    id: u32,
    pcb: usize,
    /// The locks the PCB holds once given each number of results (the batch's `sets`).
    sets: Arc<Vec<Vec<Vec<u8>>>>,
    /// The results given at the last park.
    pos: Option<usize>,
    /// Record -> the number of sets after `pos` that hold it.
    remaining: HashMap<Vec<u8>, u32>,
    /// The PCB's positional locks are the position's locks (when the call left them) and the
    /// parked records, nothing else: the next park may go on from them.
    clean: bool,
    /// A lock request moved the PCB's positional locks since the last park.
    touched: bool,
}

/// Everything but the records' holders and the programs' own locks: the wait-for graph,
/// victims, uncommitted inserts, read-aheads. Requests that meet no other holder and find
/// none of these in play do not take it.
/// Where a call run ahead looked for uncommitted inserts: store, from, to.
type AheadRange = (usize, Vec<u8>, Option<Vec<u8>>);

/// Program ids are not reused within a process, also across systems: a host that kept an id
/// never finds another program under it.
static NEXT_ID: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
struct Ctl {
    /// How many programs have registered.
    registered: u64,
    alive: HashMap<u64, Weak<()>>,
    /// Program -> the programs it waits for.
    waits: HashMap<u64, Vec<u64>>,
    deadlocks: u64,
    waits_seen: u64,
    /// Segments inserted and not yet committed: (store, key) -> inserting program. Other
    /// programs whose calls would reach them wait for the inserter's sync point.
    /// Kept per inserting program, so that a program's own entries (a long unit of work holds
    /// many) are never walked when looking for another program's.
    pending: HashMap<u64, BTreeSet<(usize, Vec<u8>)>>,
    /// Programs that issued INIT STATUS GROUPB (they can take a BC).
    groupb: HashSet<u64>,
    /// Programs chosen as deadlock victims by another program's request.
    victims: HashSet<u64>,
    /// The programs whose calls run ahead of them now (a DL/I server's read-ahead,
    /// [`crate::Program::speculate`]; several at once, each on its own thread): their
    /// requests never wait and change nothing when they cannot be granted at once, and the
    /// share locks they get are added to their PCBs' positional locks instead of replacing
    /// them.
    ahead: HashSet<u64>,
    /// Ahead, by program: where the calls looked for uncommitted inserts (store, from, to),
    /// for the read-ahead's [`AheadBatch::ranges`].
    ahead_ranges: HashMap<u64, Vec<AheadRange>>,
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
    /// Reservations of the Q command code: segment -> (program, lock classes) (Database
    /// Administration, IMS 15.5, "Locking for Q command codes").
    reserved: BTreeMap<Vec<u8>, Vec<(u64, u16)>>,
    /// Program -> the segments it has reservations of.
    reserved_by: HashMap<u64, Vec<Vec<u8>>>,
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
    /// a read-ahead, a request that waits (the queue). A program running ahead is counted
    /// apart ([`LockManager::ahead_n`]): its own requests take the short path below.
    fn special(&self) -> usize {
        self.victims.len() + self.wanted.len() + self.wanted_inserts.len() + self.queue.len()
    }

    /// The other programs that have reserved one of the segments `tests` names.
    fn reservers(&self, prog: u64, tests: &[(Vec<u8>, bool)]) -> Vec<u64> {
        let mut out: Vec<u64> = vec![];
        for (name, below) in tests {
            let from = self.reserved.range::<[u8], _>((std::ops::Bound::Included(name.as_slice()), std::ops::Bound::Unbounded));
            for (_, h) in from.take_while(|(k, _)| if *below { k.starts_with(name) } else { *k == name }) {
                for (p, _) in h {
                    if *p != prog && !out.contains(p) {
                        out.push(*p);
                    }
                }
            }
        }
        out
    }

    /// The programs queued before `prog` for one of `keys` (all queued ones for a record
    /// `prog` has no place in), with the record. Records `prog` holds already are left out.
    fn queued_ahead(&self, held: &HashMap<Vec<u8>, ()>, prog: u64, keys: &[(Vec<u8>, LockMode)]) -> Vec<(u64, Vec<u8>)> {
        let mut out: Vec<(u64, Vec<u8>)> = vec![];
        for (k, _) in keys {
            // A record it holds, or has reserved a segment of by that name, it may go back to
            // ahead of the queue (those queued may be waiting for that reservation).
            if held.contains_key(k) || self.reserved.get(k).is_some_and(|h| h.iter().any(|(p, _)| *p == prog)) {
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
/// each program's own locks apart, and the rest (`Ctl`) under one lock taken only when a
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
    /// How many programs run ahead now (`Ctl::ahead`), readable without the lock table.
    ahead_n: AtomicUsize,
    /// Read-aheads to take back (`Ctl::revokes`), readable without the lock table.
    revokes_n: AtomicUsize,
    /// How many uncommitted inserts there are, readable without the lock table.
    pending_n: Arc<AtomicUsize>,
    /// How many segments are reserved (`Ctl::reserved`), readable without the lock table:
    /// while none is, no request is tested against them.
    reserved_n: AtomicUsize,
    /// Entries of the pending-insert table that `pending_between` examined (tests).
    pending_examined: AtomicU64,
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
            ahead_n: AtomicUsize::new(0),
            revokes_n: AtomicUsize::new(0),
            pending_n: Arc::default(),
            reserved_n: AtomicUsize::new(0),
            pending_examined: AtomicU64::new(0),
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
/// <https://www.ibm.com/docs/en/SSEPH2_15.1.0/com.ibm.ims15.doc.apg/ims_processingoptions.htm>).
/// The records a read-ahead locked beyond the program's position are therefore not the
/// program's to keep against others: another program that needs one does not wait for the
/// program (nor is a deadlock found over it); its request waits only until the client has
/// stopped giving results and said how many it gave, and then meets exactly the locks the
/// program's own calls would hold.
#[derive(Debug, Clone)]
pub struct AheadBatch {
    pub id: u32,
    pub pcb: usize,
    pub sets: Arc<Vec<Vec<Vec<u8>>>>,
    pub ranges: Vec<(usize, Vec<u8>, Option<Vec<u8>>)>,
    pub given: Option<usize>,
    asked: bool,
}

impl AheadBatch {
    pub fn new(id: u32, pcb: usize, sets: Vec<Vec<Vec<u8>>>, ranges: Vec<(usize, Vec<u8>, Option<Vec<u8>>)>) -> AheadBatch {
        AheadBatch { id, pcb, sets: Arc::new(sets), ranges, given: None, asked: false }
    }
}

impl LockManager {
    /// A new program: its id and the token that keeps its locks alive.
    pub fn register(&self) -> (u64, Arc<()>) {
        let mut c = self.ctl.lock();
        let t = Arc::new(());
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed) + 1;
        c.alive.insert(id, Arc::downgrade(&t));
        c.registered += 1;
        let locks = ProgLocks { order: c.registered, ..ProgLocks::default() };
        self.progs.write().insert(id, Arc::new(Mutex::new(locks)));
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
        self.ahead_n.store(c.ahead.len(), Ordering::Release);
        self.revokes_n.store(c.revokes.len(), Ordering::Release);
        self.victims.0.store(c.victims.len(), Ordering::Release);
        self.reserved_n.store(c.reserved.len(), Ordering::Release);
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
        if self.special.load(Ordering::Acquire) == 0 {
            let (waiting, ahead) = {
                let st = ps.lock();
                (st.waiting, st.ahead)
            };
            if !waiting && self.ahead_n.load(Ordering::Acquire) == 0 {
                if self.try_grant(prog, keys) {
                    self.bump();
                    self.moved(prog, &ps, keys, pcb);
                    return LockOutcome::Granted;
                }
            } else if !waiting && ahead && self.try_grant(prog, keys) {
                // A call run ahead, nothing else in play: granted without the lock table's
                // lock. What it holds is added to the PCB's positional locks, and kept as
                // what the program would hold had it made the calls itself.
                self.bump();
                let shares: Vec<Vec<u8>> = keys.iter().filter(|(_, m)| *m != LockMode::Exclusive).map(|(k, _)| k.clone()).collect();
                self.grow_ahead(&ps, keys, shares, pcb);
                return LockOutcome::Granted;
            }
        }
        self.acquire_slow(prog, &ps, keys, pcb, None)
    }

    /// Whether any segment is reserved by a Q command code (Database Administration, IMS 15.5,
    /// "Locking for Q command codes": without one no test lock is required).
    pub(crate) fn any_reserved(&self) -> bool {
        self.reserved_n.load(Ordering::Acquire) != 0
    }

    /// [`Self::acquire_set`] for a request that reservations bear on: granted only when no
    /// other program has reserved what `q` tests, and with the grant `q`'s segments are
    /// reserved. A reservation share-locks: it never waits for another reservation.
    pub(crate) fn acquire_q(&self, prog: u64, keys: &[(Vec<u8>, LockMode)], pcb: usize, q: &QLocks) -> LockOutcome {
        if q.is_empty() {
            return self.acquire_set(prog, keys, pcb);
        }
        let ps = self.prog(prog);
        self.acquire_slow(prog, &ps, keys, pcb, Some(q))
    }

    /// How many calls with Q command codes the program has made since its last sync point
    /// (System Utilities, IMS 15.5, "Program Specification Block (PSB) Generation utility").
    pub(crate) fn q_calls(&self, prog: u64) -> u32 {
        self.prog(prog).lock().q_calls
    }

    pub(crate) fn count_q_call(&self, prog: u64) {
        let ps = self.prog(prog);
        let mut st = ps.lock();
        st.q_calls = st.q_calls.saturating_add(1);
    }

    /// DEQ: the program gives up its reservations of the classes in `classes` (bit 0 for A).
    /// A segment reserved in another class as well stays reserved.
    pub(crate) fn dequeue(&self, prog: u64, classes: u16) {
        self.dequeue_where(prog, |_, held| held & !classes);
    }

    /// The DEDB DEQ call: the program's reservations in database `dx` go.
    pub(crate) fn dequeue_database(&self, prog: u64, dx: usize) {
        self.dequeue_where(prog, |name, held| if name.first() == Some(&(dx as u8)) { 0 } else { held });
    }

    fn dequeue_where(&self, prog: u64, keep: impl Fn(&[u8], u16) -> u16) {
        let mut c = self.ctl.lock();
        let c = &mut *c;
        let Some(names) = c.reserved_by.get_mut(&prog) else { return };
        let reserved = &mut c.reserved;
        names.retain(|name| {
            let Some(h) = reserved.get_mut(name) else { return false };
            let Some(at) = h.iter().position(|(p, _)| *p == prog) else { return false };
            h[at].1 = keep(name, h[at].1);
            let stays = h[at].1 != 0;
            if !stays {
                h.swap_remove(at);
                if h.is_empty() {
                    reserved.remove(name);
                }
            }
            stays
        });
        self.mark(c);
        self.bump();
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
            if let Some(w) = st.win.as_mut() {
                w.clean = false;
                w.touched = true;
            }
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

    /// Ahead, after a grant: the PCB's positional locks grow by `shares`, `keys` are the
    /// program's, and `shares` are what the last request got ([`Self::ahead_own`]).
    fn grow_ahead(&self, ps: &Mutex<ProgLocks>, keys: &[(Vec<u8>, LockMode)], shares: Vec<Vec<u8>>, pcb: usize) {
        let mut st = ps.lock();
        for (k, _) in keys {
            if !st.held.contains_key(k) {
                st.held.insert(k.clone(), ());
            }
        }
        let set = st.shares.entry(pcb).or_default();
        for k in &shares {
            if !set.contains(k) {
                set.push(k.clone());
            }
        }
        st.ahead_own = Some(shares);
    }

    fn reserve(c: &mut Ctl, prog: u64, q: &QLocks) {
        for (name, classes) in &q.reserve {
            let h = c.reserved.entry(name.clone()).or_default();
            match h.iter_mut().find(|(p, _)| *p == prog) {
                Some(e) => e.1 |= classes,
                None => {
                    h.push((prog, *classes));
                    c.reserved_by.entry(prog).or_default().push(name.clone());
                }
            }
        }
    }

    fn acquire_slow(&self, prog: u64, ps: &Mutex<ProgLocks>, keys: &[(Vec<u8>, LockMode)], pcb: usize, q: Option<&QLocks>) -> LockOutcome {
        let mut c = self.ctl.lock();
        let ahead = c.ahead.contains(&prog);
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
        let tests: &[(Vec<u8>, bool)] = q.map_or(&[], |q| &q.tests);
        let reserving = q.is_some_and(|q| !q.reserve.is_empty());
        let found = loop {
            let queued = {
                let st = ps.lock();
                c.queued_ahead(&st.held, prog, keys)
            };
            let reservers = c.reservers(prog, tests);
            // A new reservation also has other programs' read-aheads of its record taken
            // back: what they were given ahead was not tested against it.
            let read_ahead: Vec<(u64, Vec<u8>)> = if reserving && !c.batches.is_empty() {
                let exclusive: Vec<(Vec<u8>, LockMode)> = keys.iter().map(|(k, _)| (k.clone(), LockMode::Exclusive)).collect();
                self.conflicts(prog, &exclusive).into_iter().filter(|(p, k, _)| self.read_ahead_only(&c, *p, k)).map(|(p, k, _)| (p, k)).collect()
            } else {
                vec![]
            };
            if queued.is_empty() && reservers.is_empty() && read_ahead.is_empty() && self.try_grant(prog, keys) {
                break None;
            }
            let found = self.conflicts(prog, keys);
            if found.is_empty() && queued.is_empty() && reservers.is_empty() && read_ahead.is_empty() {
                continue;
            }
            let alive = |p: &u64| c.alive.get(p).is_some_and(|w| w.strong_count() > 0);
            if purged || (found.iter().all(|(p, _, _)| alive(p)) && queued.iter().all(|(p, _)| alive(p)) && reservers.iter().all(alive)) {
                break Some((found, queued, reservers, read_ahead));
            }
            self.purge_dead(&mut c);
            purged = true;
        };
        let Some((found, queued, reservers, read_ahead)) = found else {
            // Granted.
            if let Some(q) = q {
                Self::reserve(&mut c, prog, q);
                self.mark(&c);
            }
            self.bump();
            let shares: Vec<Vec<u8>> = keys.iter().filter(|(_, m)| *m != LockMode::Exclusive).map(|(k, _)| k.clone()).collect();
            if ahead {
                // Ahead of the program the PCB's positional locks grow: what it held stays held
                // until the program has been given these results ([`Self::set_positional`]).
                self.grow_ahead(ps, keys, shares, pcb);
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
        let mut blockers: Vec<u64> = reservers;
        let mut ahead_of: Vec<(u64, Vec<u8>)> = read_ahead;
        for (p, _) in &queued {
            if !blockers.contains(p) {
                blockers.push(*p);
            }
        }
        for (p, k, m) in found {
            if m != LockMode::Exclusive && self.read_ahead_only(&c, p, &k) {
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
                Self::set_waiting(ps, keys, tests);
                self.mark(&c);
                return LockOutcome::Wait;
            }
            ps.lock().waiting = false;
            c.queue.retain(|(_, p)| *p != prog);
            self.mark(&c);
            return LockOutcome::Deadlock;
        }
        c.waits.insert(prog, blockers);
        Self::set_waiting(ps, keys, tests);
        LockOutcome::Wait
    }

    fn set_waiting(ps: &Mutex<ProgLocks>, keys: &[(Vec<u8>, LockMode)], tests: &[(Vec<u8>, bool)]) {
        let mut st = ps.lock();
        st.waiting = true;
        st.wanted.clear();
        st.wanted.extend_from_slice(keys);
        st.wanted_tests.clear();
        st.wanted_tests.extend_from_slice(tests);
    }

    /// The programs that stand between `prog` and the locks its waiting request asked for,
    /// now: those that hold one in a conflicting mode and those queued before it (as
    /// PostgreSQL's `pg_blocking_pids` names both). Empty when it does not wait or nothing
    /// blocks it any more: the request is made again. Computed from the lock table under its
    /// lock, never from the wait-for graph, whose edges are as old as the last request: a
    /// program that has released is not named.
    pub fn blockers(&self, prog: u64) -> Vec<u64> {
        let c = self.ctl.lock();
        let Some(ps) = self.progs.read().get(&prog).cloned() else { return vec![] };
        let (keys, queued, reservers) = {
            let st = ps.lock();
            if !st.waiting {
                return vec![];
            }
            (st.wanted.clone(), c.queued_ahead(&st.held, prog, &st.wanted), c.reservers(prog, &st.wanted_tests))
        };
        // The shards of all the keys at once, so that the answer is of one moment.
        let holders = {
            let mut ix: Vec<usize> = keys.iter().map(|(k, _)| shard_of(k)).collect();
            ix.sort_unstable();
            ix.dedup();
            let guards: Vec<_> = ix.iter().map(|&i| self.shards[i].lock()).collect();
            let mut out: Vec<(u64, &[u8], LockMode)> = vec![];
            for (k, mode) in &keys {
                let at = ix.binary_search(&shard_of(k)).expect("a locked shard");
                for (p, m) in guards[at].get(k).into_iter().flatten() {
                    if *p != prog && (*mode != LockMode::Share || *m != LockMode::Share) {
                        out.push((*p, k, *m));
                    }
                }
            }
            out
        };
        // A lock a read-ahead holds beyond its program's position is not waited for: it is
        // taken back.
        let held = holders.into_iter().filter(|(p, k, m)| *m == LockMode::Exclusive || !self.read_ahead_only(&c, *p, k)).map(|(p, _, _)| p);
        let mut out: Vec<u64> =
            held.chain(queued.into_iter().map(|(p, _)| p)).chain(reservers).filter(|p| c.alive.get(p).is_some_and(|w| w.strong_count() > 0)).collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    /// The program's host made another call instead of repeating the one that waits: the
    /// request is given up, and with it the place in the queue, which would otherwise keep
    /// later requests waiting behind a program that no longer asks. The locks it holds stay.
    pub fn give_up(&self, prog: u64) {
        let ps = self.prog(prog);
        let mut c = self.ctl.lock();
        {
            let mut st = ps.lock();
            st.waiting = false;
            st.wanted.clear();
        }
        c.queue.retain(|(_, p)| *p != prog);
        c.waits.remove(&prog);
        c.wanted.retain(|_, w| *w != prog);
        c.wanted_inserts.retain(|(_, _, w)| *w != prog);
        self.mark(&c);
        self.bump();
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
        let old = {
            let mut st = ps.lock();
            st.win = None;
            st.shares.remove(&pcb)
        };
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
            st.win = None;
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
            st.q_calls = 0;
            st.wanted_tests.clear();
            st.parked.clear();
            st.win = None;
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
        for name in c.reserved_by.remove(&prog).unwrap_or_default() {
            if let Some(h) = c.reserved.get_mut(&name) {
                h.retain(|(p, _)| *p != prog);
                if h.is_empty() {
                    c.reserved.remove(&name);
                }
            }
        }
        c.waits.remove(&prog);
        for v in c.waits.values_mut() {
            v.retain(|&p| p != prog);
        }
        if c.pending.remove(&prog).is_some() {
            let n = c.pending.values().map(BTreeSet::len).sum();
            self.pending_n.store(n, Ordering::Release);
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

    /// A read-ahead of `prog` (batch `id`, [`LockManager::begin_batch`]) is kept across an
    /// update call of the program (a REPL of the segment its `n`th result gave): the PCB's
    /// positional locks become the ones the program holds at its position, and the records
    /// the read-ahead holds beyond it, that the program holds, go aside, still held, so the
    /// call's move of the PCB does not release them ([`LockManager::unpark_ahead`]). The
    /// records of results the program has moved past are released as its own moves would.
    /// False (nothing changed) when `id` is not the program's read-ahead.
    pub fn park_ahead(&self, prog: u64, pcb: usize, id: u32, n: usize) -> bool {
        let ps = self.prog(prog);
        let passed = {
            let mut guard = ps.lock();
            let st = &mut *guard;
            let Some(w) = st.win.as_mut().filter(|w| w.id == id && w.pcb == pcb) else { return false };
            let n = n.min(w.sets.len().saturating_sub(1));
            let keep = w.sets.get(n).cloned().unwrap_or_default();
            let fast = w.clean && w.pos.is_some_and(|m| m <= n) && st.parked.is_empty();
            let passed = if fast {
                let m = w.pos.unwrap_or(0);
                let mut old = st.shares.remove(&pcb).unwrap_or_default();
                let mut passed = vec![];
                // The results the program has passed leave the read-ahead's records ahead.
                for set in &w.sets[(m + 1).min(n + 1)..=n] {
                    for k in set {
                        if let Some(c) = w.remaining.get_mut(k) {
                            *c -= 1;
                            if *c == 0 {
                                w.remaining.remove(k);
                                if let Some(at) = old.iter().position(|x| x == k) {
                                    passed.push(old.remove(at));
                                }
                            }
                        }
                    }
                }
                // The last position's records are the PCB's (or went with the call's move of
                // it); they are parked when still ahead, released when not, once it is left.
                for x in &w.sets[m] {
                    if let Some(at) = old.iter().position(|y| y == x) {
                        old.remove(at);
                    }
                    if keep.contains(x) {
                        continue;
                    }
                    if w.remaining.contains_key(x) {
                        if st.held.contains_key(x) && !old.contains(x) {
                            old.insert(0, x.clone());
                        }
                    } else {
                        passed.push(x.clone());
                    }
                }
                for k in &keep {
                    if let Some(at) = old.iter().position(|x| x == k) {
                        old.remove(at);
                    }
                }
                passed.retain(|k| !keep.contains(k));
                st.parked = old;
                if keep.is_empty() {
                    st.shares.remove(&pcb)
                } else {
                    st.shares.insert(pcb, keep)
                };
                passed
            } else {
                w.remaining.clear();
                let ahead = &w.sets[(n + 1).min(w.sets.len())..];
                let mut parked: Vec<Vec<u8>> = vec![];
                let mut seen: HashSet<&Vec<u8>> = HashSet::new();
                for k in ahead.iter().flatten() {
                    *w.remaining.entry(k.clone()).or_insert(0) += 1;
                    if !keep.contains(k) && st.held.contains_key(k) && seen.insert(k) {
                        parked.push(k.clone());
                    }
                }
                let old = if keep.is_empty() { st.shares.remove(&pcb) } else { st.shares.insert(pcb, keep.clone()) };
                let passed: Vec<Vec<u8>> = old.unwrap_or_default().into_iter().filter(|k| !keep.contains(k) && !seen.contains(k)).collect();
                st.parked = parked;
                passed
            };
            w.pos = Some(n);
            w.clean = false;
            w.touched = false;
            passed
        };
        for k in passed {
            self.drop_share(prog, &ps, &k);
        }
        true
    }

    /// The call ended: the parked records are the PCB's positional locks again, beside the
    /// ones the call left.
    pub fn unpark_ahead(&self, prog: u64, pcb: usize) {
        let ps = self.prog(prog);
        let mut guard = ps.lock();
        let st = &mut *guard;
        let parked = std::mem::take(&mut st.parked);
        let set = st.shares.entry(pcb).or_default();
        if set.is_empty() || st.win.as_ref().is_some_and(|w| !w.touched) {
            if set.is_empty() {
                *set = parked;
            } else {
                set.extend(parked);
            }
            if let Some(w) = st.win.as_mut() {
                w.clean = true;
            }
            return;
        }
        for k in parked {
            if !set.contains(&k) {
                set.push(k);
            }
        }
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
        self.prog(prog).lock().win =
            Some(Win { id: b.id, pcb: b.pcb, sets: b.sets.clone(), pos: None, remaining: HashMap::default(), clean: false, touched: false });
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

    /// The state of `prog`'s read-ahead: `None` when it has none, `Some(None)` while its
    /// client gives results, `Some(Some(n))` once it was taken back after `n` results.
    pub fn batch_state(&self, prog: u64) -> Option<Option<usize>> {
        self.ctl.lock().batches.get(&prog).map(|b| b.given)
    }

    /// The read-ahead of `prog` is settled by the program's next request: how many results
    /// the client said it gave when it was taken back, if it was.
    pub fn end_batch(&self, prog: u64) -> Option<usize> {
        self.prog(prog).lock().win = None;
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
        c.ahead_ranges.entry(prog).or_default().push((dx, lo.to_vec(), hi.map(|h| h.to_vec())));
        true
    }

    /// An insert of `prog` at `key` of store `dx`, uncommitted until its sync point.
    pub fn add_pending(&self, dx: usize, key: Vec<u8>, prog: u64) {
        let mut c = self.ctl.lock();
        if c.pending.entry(prog).or_default().insert((dx, key)) {
            self.pending_n.fetch_add(1, Ordering::AcqRel);
        }
    }

    /// The count of uncommitted inserts, shared: read without the lock table.
    pub fn pending_hint(&self) -> Arc<AtomicUsize> {
        self.pending_n.clone()
    }

    /// An uncommitted insert of another program at a key in `lo..hi` of store `dx`.
    pub fn pending_between(&self, prog: u64, dx: usize, lo: &[u8], hi: Option<&[u8]>) -> Option<Vec<u8>> {
        let c = self.ctl.lock();
        c.pending
            .iter()
            .filter(|(p, _)| **p != prog)
            .filter_map(|(_, set)| {
                self.pending_examined.fetch_add(1, Ordering::Relaxed);
                set.range((dx, lo.to_vec())..).take_while(|(d, k)| *d == dx && hi.is_none_or(|h| k.as_slice() <= h)).next().map(|(_, k)| k.clone())
            })
            .min()
    }

    /// How many programs' pending-insert sets `pending_between` has looked into.
    #[doc(hidden)]
    pub fn pending_examined(&self) -> u64 {
        self.pending_examined.load(Ordering::Relaxed)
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

    /// Program `prog`'s calls run ahead of it from now on (`on`) or as its own (not `on`).
    pub fn set_ahead(&self, prog: u64, on: bool) {
        let mut c = self.ctl.lock();
        self.prog(prog).lock().ahead_own = None;
        if on {
            c.ahead.insert(prog);
            c.ahead_ranges.remove(&prog);
        } else {
            c.ahead.remove(&prog);
        }
        self.prog(prog).lock().ahead = on;
        self.mark(&c);
    }

    /// Ahead: the PCB's positional locks of `prog` had it made the calls so far itself.
    pub fn ahead_own(&self, prog: u64) -> Option<Vec<Vec<u8>>> {
        self.prog(prog).lock().ahead_own.clone()
    }

    pub fn set_ahead_own(&self, prog: u64, keys: Vec<Vec<u8>>) {
        let ps = self.prog(prog);
        let mut st = ps.lock();
        if st.ahead {
            st.ahead_own = Some(keys);
        }
    }

    /// Ahead: where `prog`'s calls looked, taken for the read-ahead's batch.
    pub fn take_ahead_ranges(&self, prog: u64) -> Vec<AheadRange> {
        self.ctl.lock().ahead_ranges.remove(&prog).unwrap_or_default()
    }

    /// Read-aheads to take back, taken.
    pub fn take_revokes(&self) -> Vec<(u64, u32)> {
        if self.revokes_n.load(Ordering::Acquire) == 0 {
            return vec![];
        }
        let mut c = self.ctl.lock();
        self.revokes_n.store(0, Ordering::Release);
        if c.revokes.is_empty() { vec![] } else { std::mem::take(&mut c.revokes) }
    }

    /// The lock table in a fixed order, for tests that compare two sequences of requests:
    /// holders and modes per record, wait-for edges, positional locks per (program, PCB),
    /// chosen victims and pending inserts.
    pub fn snapshot(&self) -> String {
        self.snapshot_as(|p| p)
    }

    /// [`LockManager::snapshot`] with each program named by the order of its registration in
    /// this table, to compare two tables: the ids themselves differ, being the process's.
    pub fn snapshot_by_order(&self) -> String {
        let order: HashMap<u64, u64> = self.progs.read().iter().map(|(p, l)| (*p, l.lock().order)).collect();
        self.snapshot_as(|p| order.get(&p).copied().unwrap_or(0))
    }

    fn snapshot_as(&self, name: impl Fn(u64) -> u64) -> String {
        use std::collections::BTreeSet;
        let locks: BTreeMap<Vec<u8>, BTreeMap<u64, LockMode>> = self
            .shards
            .iter()
            .flat_map(|s| s.lock().iter().map(|(k, h)| (k.clone(), h.iter().map(|&(p, m)| (name(p), m)).collect())).collect::<Vec<_>>())
            .collect();
        let progs: Vec<(u64, Arc<Mutex<ProgLocks>>)> = self.progs.read().iter().map(|(p, l)| (*p, l.clone())).collect();
        let shares: BTreeMap<(u64, usize), Vec<Vec<u8>>> =
            progs.iter().flat_map(|(p, l)| l.lock().shares.iter().map(|(pcb, k)| ((name(*p), *pcb), k.clone())).collect::<Vec<_>>()).collect();
        let c = self.ctl.lock();
        let waits: BTreeMap<u64, BTreeSet<u64>> = c.waits.iter().map(|(p, w)| (name(*p), w.iter().map(|&x| name(x)).collect())).collect();
        let edges: usize = c.waits.values().map(|w| w.len()).sum();
        let victims: BTreeSet<u64> = c.victims.iter().map(|&p| name(p)).collect();
        let pending: std::collections::BTreeMap<u64, &BTreeSet<(usize, Vec<u8>)>> = c.pending.iter().map(|(p, s)| (name(*p), s)).collect();
        let queue: Vec<(&Vec<u8>, u64)> = c.queue.iter().map(|(k, p)| (k, name(*p))).collect();
        format!("locks {locks:?}\nwaits {waits:?} ({edges} edges)\nshares {shares:?}\nvictims {victims:?}\npending {pending:?}\nqueue {queue:?}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Issue #490: a program's own uncommitted inserts are not walked when it asks whether
    /// another program has an insert in a range; the work does not depend on how many it holds.
    #[test]
    fn pending_between_does_not_walk_the_callers_own_inserts() {
        let m = LockManager::default();
        let (p, _tp) = m.register();
        let (q, _tq) = m.register();
        for n in 0..20_000u32 {
            m.add_pending(0, n.to_be_bytes().to_vec(), p);
        }
        let before = m.pending_examined();
        for _ in 0..100 {
            assert_eq!(m.pending_between(p, 0, &[0], None), None);
        }
        assert_eq!(m.pending_examined(), before, "the caller's own entries are never looked into");
        // Another program's entry in the range is found, and one outside it is not.
        m.add_pending(0, 7u32.to_be_bytes().to_vec(), q);
        m.add_pending(1, vec![0], q);
        assert_eq!(m.pending_between(p, 0, &[0], None), Some(7u32.to_be_bytes().to_vec()));
        assert_eq!(m.pending_between(p, 0, &8u32.to_be_bytes(), Some(&9u32.to_be_bytes())), None);
        assert_eq!(m.pending_hint().load(Ordering::Acquire), 20_002);
        m.release_all(q);
        assert_eq!(m.pending_hint().load(Ordering::Acquire), 20_000);
    }

    /// Programs read ahead at the same time (a DL/I server runs their read-aheads on several
    /// threads beside each other): each one's read-ahead state is its own. P's calls going
    /// ahead take their share locks into P's PCB, Q's into Q's; one program's read-ahead
    /// ending does not end the other's, and the share locks last granted
    /// ([`LockManager::ahead_own`]) are each program's. Another program's request for a
    /// record only one of them reads ahead has that one's read-ahead taken back.
    #[test]
    fn two_programs_read_ahead_at_once_each_with_its_own_state() {
        let m = LockManager::default();
        let (p, _tp) = m.register();
        let (q, _tq) = m.register();
        let (w, _tw) = m.register();
        let k = |n: u8| vec![b'K', n];
        assert_eq!(m.acquire(p, &k(1), LockMode::Share, 0), LockOutcome::Granted);
        assert_eq!(m.acquire(q, &k(11), LockMode::Share, 0), LockOutcome::Granted);
        m.set_ahead(p, true);
        m.set_ahead(q, true);
        assert_eq!(m.acquire(p, &k(2), LockMode::Share, 0), LockOutcome::Granted);
        assert_eq!(m.acquire(q, &k(12), LockMode::Share, 0), LockOutcome::Granted);
        assert_eq!(m.ahead_own(p), Some(vec![k(2)]));
        assert_eq!(m.ahead_own(q), Some(vec![k(12)]));
        // Where each looked for uncommitted inserts is kept apart too.
        assert!(m.ahead_scan(p, 0, b"A", Some(b"B")));
        assert!(m.ahead_scan(q, 0, b"X", Some(b"Y")));
        assert_eq!(m.take_ahead_ranges(p), vec![(0, b"A".to_vec(), Some(b"B".to_vec()))]);
        assert_eq!(m.take_ahead_ranges(q), vec![(0, b"X".to_vec(), Some(b"Y".to_vec()))]);
        // P stops running ahead: Q still does (its request that cannot be granted does not
        // wait; P's does, as its own).
        m.set_ahead(p, false);
        assert_eq!(m.ahead_own(p), None);
        assert_eq!(m.ahead_own(q), Some(vec![k(12)]));
        assert_eq!(m.acquire(w, &k(13), LockMode::Hold, 0), LockOutcome::Granted);
        assert_eq!(m.acquire(q, &k(13), LockMode::Share, 0), LockOutcome::Wait, "Q's read-ahead waits for no one");
        let waits = m.waits_seen();
        assert_eq!(m.acquire(p, &k(13), LockMode::Share, 0), LockOutcome::Wait);
        assert_eq!(m.waits_seen(), waits + 1, "P's own request is a lock wait");
        m.set_ahead(q, false);
        assert_eq!(m.ahead_own(q), None);
    }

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
        m.set_ahead(r, true);
        for n in 2..=4 {
            assert_eq!(m.acquire(r, &k(n), LockMode::Share, 0), LockOutcome::Granted);
        }
        m.set_ahead(r, false);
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
        m.set_ahead(r, true);
        assert_eq!(m.acquire(r, &k(3), LockMode::Share, 1), LockOutcome::Wait);
        m.set_ahead(r, false);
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

    /// Parking a read-ahead's locks across REPLs one result after another (the work of a
    /// park is the results passed since the last) gives what working each one out from the
    /// whole read-ahead gives: the same positional locks, the same parked records, the same
    /// records released, with records that come back later in the sequence (a secondary
    /// index walk) and records the program does not hold.
    #[test]
    fn parking_step_by_step_equals_parking_from_scratch() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut rnd = move |m: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % m
        };
        for round in 0..300 {
            let len = 3 + rnd(40) as usize;
            let keys = 1 + rnd(12);
            let sets: Vec<Vec<Vec<u8>>> = (0..=len)
                .map(|_| {
                    let mut v = vec![vec![b'K', rnd(keys) as u8]];
                    if rnd(5) == 0 {
                        v.push(vec![b'K', rnd(keys) as u8]);
                    }
                    if rnd(7) == 0 {
                        v.clear();
                    }
                    v
                })
                .collect();
            let mut ns = vec![];
            let mut at = 0;
            while at <= len {
                ns.push((at, rnd(3) == 0));
                at += 1 + rnd(3) as usize * (round % 2) as usize;
            }
            let run = |scratch: bool| {
                let m = LockManager::default();
                let (p, _t) = m.register();
                let ps = m.prog(p);
                {
                    let mut st = ps.lock();
                    let mut all: Vec<Vec<u8>> = vec![];
                    for k in sets.iter().flatten() {
                        if !all.contains(k) {
                            all.push(k.clone());
                        }
                    }
                    // The program holds all but one record of the walk.
                    all.retain(|k| k[1] as u64 != keys - 1 || keys == 1);
                    for k in &all {
                        st.held.insert(k.clone(), ());
                    }
                    st.shares.insert(0, all);
                }
                m.begin_batch(p, AheadBatch::new(1, 0, sets.clone(), vec![]));
                let mut trace = vec![];
                for &(n, untouched) in &ns {
                    if scratch && let Some(w) = ps.lock().win.as_mut() {
                        w.clean = false;
                    }
                    assert!(m.park_ahead(p, 0, 1, n));
                    let snap = |ps: &Mutex<ProgLocks>| {
                        let st = ps.lock();
                        let mut a = st.shares.get(&0).cloned().unwrap_or_default();
                        let mut b = st.parked.clone();
                        let mut h: Vec<Vec<u8>> = st.held.keys().cloned().collect();
                        a.sort();
                        b.sort();
                        h.sort();
                        (a, b, h)
                    };
                    trace.push(snap(&ps));
                    // The REPL: its record is the position's, locked for update; the PCB's
                    // positional locks are replaced.
                    if let Some(k) = sets[n].first().filter(|_| !untouched) {
                        m.moved(p, &ps, &[(k.clone(), LockMode::Exclusive)], 0);
                    }
                    m.unpark_ahead(p, 0);
                    trace.push(snap(&ps));
                }
                trace
            };
            let (a, b) = (run(false), run(true));
            assert_eq!(a.len(), b.len(), "round {round}");
            for (i, (x, y)) in a.iter().zip(&b).enumerate() {
                assert_eq!(x, y, "round {round} step {i}");
            }
        }
    }
}
