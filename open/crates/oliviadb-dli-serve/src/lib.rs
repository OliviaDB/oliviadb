// SPDX-License-Identifier: Apache-2.0
//! Internal crate of OliviaDB; no stability guarantee. Use `oliviadb-embedded` (Rust) or a client library.
//!
//! The DL/I engine of a server (spec dli-programs.md, section 1): one DL/I system, the
//! programs of many clients scheduled on it at once, each in its own unit of work.
//!
//! * **Program isolation.** The locks are the system's ([`oliviadb_dli::lock`]): a call that
//!   needs a lock another program holds waits in [`Engine::call`] until the lock is granted,
//!   as under IMS's program isolation (IMS 15 Database Administration, SC27-6784-00,
//!   chapter 15, "Locking to provide program isolation", PDF p.191). The waiting call holds
//!   nothing: it sleeps on a condition every change of the lock table wakes, and is run
//!   again. No retryable refusal reaches the program.
//! * **Deadlocks** end one program of the cycle (the rule is [`oliviadb_dli::lock`]'s): BC
//!   after INIT STATUS GROUPB, otherwise abnormal end U0777 (Application Programming APIs,
//!   SC27-6779-00, INIT call, "Enabling deadlock occurrence status codes: INIT STATUS
//!   GROUPB", PDF p.57; Messages and Codes Volume 3, GC27-6791-00, abend 0777, PDF p.361),
//!   its unit of work backed out.
//! * **Lock wait limit** (optional, [`Options::lock_timeout`]): a call that waited that long
//!   ends the program abnormally with U3310 ([`oliviadb_dli::Program::lock_wait_expired`]).
//! * **Units of work** are committed at the program's commit points; a commit point asked
//!   for with a sequence number of the client's session records that number in the same
//!   atomic commit ([`Engine::outcome`] reads it back after the client lost its answer).
//! * A [`Scheduled`] program that is dropped (its client went away) is backed out and its
//!   locks released.
//!
//! [`Engine::call_now`] is the call without waiting, for front ends that keep their own
//! wait (the line protocol and the local call path of `oliviadb serve`).

pub mod rmlib;

mod changed;
use changed::Changed;
use oliviadb_core::json::Json;
use oliviadb_dli::enforce::{self, Narrowed};
use oliviadb_dli::lock::AheadBatch;
use oliviadb_dli::pattern::{Outcome, Pattern};
use oliviadb_dli::{PcbRef, Program, ReadAheadMark, Runtime, SharedSystem, Status, System};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLockReadGuard, RwLockWriteGuard};
use std::time::{Duration, Instant};

/// How the engine runs its programs.
#[derive(Clone, Default)]
pub struct Options {
    /// Directories of DBD and PSB sources, loaded at the start ([`Engine::members`]).
    pub libraries: Vec<std::path::PathBuf>,
    /// The lock wait limit: a call that waited this long for a lock ends its program
    /// abnormally (U3310). `None` (the default): a call waits until it is granted or a
    /// deadlock is found.
    pub lock_timeout: Option<Duration>,
    /// Access profiles of programs (`spec/schema.md` 6): a program whose PSB has a profile
    /// runs under the PSB narrowed by it ([`oliviadb_dli::enforce`]).
    pub schema: Option<oliviadb_schema::Schema>,
    /// A staging server: profiles in observe mode are honoured (the program runs under its
    /// whole PSB, what the profile would refuse is recorded) and a program without a
    /// profile is scheduled and recorded. A production server refuses to start with a
    /// profile in observe mode and schedules no program without a profile.
    pub staging: bool,
    /// Where observe records go (JSON lines; standard error without it).
    pub audit: Option<std::path::PathBuf>,
    /// Test hook: `before-commit` or `after-commit` ends the process (abort, as a crash) at
    /// the next commit point asked for with a sequence number, before its commit or after
    /// it and before the answer.
    pub abort_at: Option<String>,
    /// The most bytes the results run ahead of a GU may carry (the database record a program
    /// is expected to walk, [`Engine::read_ahead`]); `None`: [`RECORD_PREFETCH_BYTES`]; 0 turns
    /// the prefetch of the record off (spec/dli-programs.md 3.6).
    pub record_prefetch_bytes: Option<usize>,
    /// The most bytes the results run ahead by a call pattern a client sent carry
    /// ([`Engine::read_ahead_pattern`]); `None`: [`PATTERN_BYTES`]; 0 runs no pattern.
    pub pattern_bytes: Option<usize>,
}

/// A request the engine refuses (nothing was done).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub error: String,
    /// The same request may succeed later (a write freeze, a storage error).
    pub retryable: bool,
    /// Writes are frozen (docs/operations.md, "Write freeze").
    pub frozen: bool,
}

impl Refusal {
    pub fn new(error: impl Into<String>) -> Refusal {
        Refusal { error: error.into(), retryable: false, frozen: false }
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.error)
    }
}

/// A status a call wrote into another PCB's mask (INIT and INQY DBQUERY set every DB PCB's).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaskUpdate {
    /// 0 the I/O PCB, `i + 1` PCB `i` of the PSB.
    pub pcb: usize,
    pub status: Status,
    pub segname: Option<String>,
}

/// What a call gave. Its I/O area, other areas and PCB mask are where the caller passed them.
#[derive(Debug, Clone)]
pub struct Called {
    pub status: Status,
    /// The program ended abnormally in this call (U0777, U3310, U3303, ...): it is backed
    /// out, its later calls get AD.
    pub abend: Option<String>,
    pub frozen: bool,
    pub error: Option<String>,
    /// What an access profile in observe mode would have refused.
    pub observed: Option<String>,
    /// Bytes of the I/O area the call returned data in.
    pub io_used: usize,
    pub updates: Vec<MaskUpdate>,
}

/// A library member as the engine loaded it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub psb: bool,
    pub name: String,
    pub source: String,
    /// The definition's source hash ([`oliviadb_dli::dbd::Dbd::source_hash`]).
    pub hash: u64,
}

pub struct Engine {
    /// Retrieval calls hold the system shared, every other request alone.
    sys: Arc<SharedSystem>,
    /// Woken after every change of the lock table (a call, a commit point, a backout, an end).
    changed: Changed,
    lock_timeout: Option<Duration>,
    /// Programs' PSBs under their profiles, by PSB name (`None`: no profiles).
    profiles: Option<HashMap<String, Arc<Narrowed>>>,
    staging: bool,
    audit: Option<Mutex<std::fs::File>>,
    abort_at: Option<String>,
    announced: AtomicBool,
    members: Mutex<Vec<Member>>,
    /// How to ask a program's client to take back its read-ahead, by the program's number
    /// in the lock table ([`Engine::set_revoker`]).
    revokers: Mutex<HashMap<u64, Revoker>>,
    /// The most bytes the results run ahead of a GU carry (0: none are run ahead).
    record_bytes: usize,
    /// The most bytes the results run ahead by a client's call pattern carry (0: none).
    pattern_bytes: usize,
}

/// A read-ahead to take back: the program's number in the lock table and the read-ahead's
/// number among the program's (1 for its first that gave results).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Revocation {
    pub prog: u64,
    pub batch: u32,
}

/// Asks a program's client to stop giving results of a read-ahead; the client's answer comes
/// back through [`Engine::revoked`]. Called with the system locked: it must not block.
pub type Revoker = Arc<dyn Fn(Revocation) + Send + Sync>;

/// A program scheduled on the engine. Dropping it backs its unit of work out and releases
/// its locks (a client that went away).
pub struct Scheduled {
    engine: Arc<Engine>,
    prog: Option<Program>,
    /// The program's profile when it is in observe mode (its calls are checked after they
    /// ran under the whole PSB).
    observing: Option<Arc<Narrowed>>,
    /// The profile and its mode (`enforce`, `observe`), when the PSB has one.
    pub profile: Option<(String, &'static str)>,
    /// PCB masks: `[0]` the I/O PCB, then the database PCBs.
    pub masks: Vec<Vec<u8>>,
    /// Set when the program's client went away: a call waiting for a lock gives up
    /// ([`Engine::cancel`]).
    cancelled: Arc<AtomicBool>,
    /// The layouts the program's call sites registered ([`Engine::call_layout`]).
    layouts: Vec<u32>,
    /// The calls run ahead of the program and not yet settled ([`Engine::read_ahead`]).
    ahead: Option<Ahead>,
    /// How to reach the program's client while it holds results of a read-ahead; without
    /// one nothing is run ahead ([`Engine::set_revoker`]).
    revoker: bool,
    /// Read-aheads that gave results so far (the last one's number).
    batches: u32,
    /// The read-ahead kept across an update call that is running now ([`Engine::pause_ahead`]).
    paused: Option<(Ahead, usize)>,
}

/// Calls run ahead of a program: `marks[k]` is where the program was before result `k`,
/// `took[k]` that call's status and time (counted when the program is given it).
struct Ahead {
    pcb: usize,
    func: Vec<u8>,
    marks: Vec<(ReadAheadMark, Vec<u8>)>,
    /// Where the program is after the last result (its positional locks as its own calls
    /// would have left them).
    end: ReadAheadMark,
    /// The PCB's mask after the last result.
    end_mask: Vec<u8>,
    took: Vec<(Status, Duration)>,
    /// The function of each result's call (a pattern runs different calls; else all `func`).
    funcs: Vec<Vec<u8>>,
    /// Run for a client's call pattern: settled as a pattern hit or miss.
    pattern: bool,
    /// Results whose calls were counted already (a read-ahead kept across an update call
    /// counts the ones the program was given before it).
    recorded: usize,
    /// The calls the program made while the read-ahead was kept (the update calls).
    extra_calls: u64,
}

/// A call run ahead of the program ([`Engine::read_ahead`]): what the same call would give
/// next, with the PCB mask it leaves and the bytes it returns in the I/O area (the first
/// `called.io_used`; the call writes no others).
#[derive(Debug, Clone)]
pub struct AheadResult {
    pub called: Called,
    pub mask: Vec<u8>,
    pub io: Vec<u8>,
}

/// What a call run ahead finds in its I/O area beyond the bytes it returns.
const FILLER: u8 = 0xA5;

/// The most calls one read-ahead runs ([`Engine::read_ahead`]; spec/dli-programs.md 3.6).
pub const MAX_READ_AHEAD: usize = 1024;

/// The most bytes the results run ahead of a GU carry unless [`Options::record_prefetch_bytes`]
/// says otherwise (spec/dli-programs.md 3.6): the database record the program walks next.
pub const RECORD_PREFETCH_BYTES: usize = 256 * 1024;

/// The most bytes the results run ahead by a client's call pattern carry unless
/// [`Options::pattern_bytes`] says otherwise (spec/dli-programs.md 3.6, "Patterns").
pub const PATTERN_BYTES: usize = 256 * 1024;

/// The different layouts one scheduled program may register through its call sites
/// (`spec/dli-programs.md` 3.5).
pub const MAX_CALL_LAYOUTS: usize = 256;

/// Schedule options of a DL/I batch step (as `oliviadb_schedule_batch` takes them).
#[derive(Debug, Clone, Copy, Default)]
pub struct Batch {
    pub bko: bool,
    pub disk_log: bool,
}

impl Engine {
    /// The engine over an opened system (randomizers registered, databases mapped).
    pub fn new(mut sys: System, opts: Options) -> Result<Arc<Engine>, String> {
        let mut members = vec![];
        for l in &opts.libraries {
            load_library(&mut sys, l, &mut members)?;
        }
        let profiles = match &opts.schema {
            Some(sc) => Some(program_profiles(&mut sys, sc, opts.staging)?),
            None => None,
        };
        let audit = match &opts.audit {
            Some(p) => {
                let mut o = std::fs::OpenOptions::new();
                o.create(true).append(true);
                // Made for the server's user alone; one that is there keeps its mode.
                #[cfg(unix)]
                std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
                Some(Mutex::new(o.open(p).map_err(|e| format!("{}: {e}", p.display()))?))
            }
            None => None,
        };
        Ok(Arc::new(Engine {
            sys: Arc::new(SharedSystem::new(sys)),
            changed: Changed::default(),
            lock_timeout: opts.lock_timeout,
            profiles,
            staging: opts.staging,
            audit,
            abort_at: opts.abort_at,
            announced: AtomicBool::new(false),
            members: Mutex::new(members),
            revokers: Mutex::default(),
            record_bytes: opts.record_prefetch_bytes.unwrap_or(RECORD_PREFETCH_BYTES),
            pattern_bytes: opts.pattern_bytes.unwrap_or(PATTERN_BYTES),
        }))
    }

    /// The system, shared with readers at committed versions (the read-only DL/I view).
    pub fn system(&self) -> &Arc<SharedSystem> {
        &self.sys
    }

    /// Run `f` on the system (statistics, freezes, tests).
    pub fn with_system<T>(&self, f: impl FnOnce(&mut System) -> T) -> T {
        let r = f(&mut self.sys.lock().unwrap());
        self.changed.notify_all();
        r
    }

    /// Look at the system without changing it (no waiting call is woken).
    pub fn read_system<T>(&self, f: impl FnOnce(&System) -> T) -> T {
        f(&self.sys.read().unwrap())
    }

    /// Import every `*.dbd` and `*.psb` file of `dir` (as [`System::load_library`]) and keep
    /// their sources ([`Engine::members`]). Access profiles are those of the definitions at
    /// [`Engine::new`].
    pub fn load_library(&self, dir: &Path) -> Result<(), String> {
        let mut sys = self.sys.lock().unwrap();
        load_library(&mut sys, dir, &mut self.members.lock().unwrap())
    }

    /// The library members loaded at the start and with [`Engine::load_library`].
    pub fn members(&self) -> Vec<Member> {
        self.members.lock().unwrap().clone()
    }

    fn record(&self, v: Json) {
        let line = v.canonical();
        match &self.audit {
            Some(f) => {
                use std::io::Write;
                let mut f = f.lock().unwrap();
                let _ = writeln!(f, "{line}");
                let _ = f.flush();
            }
            None => eprintln!("{line}"),
        }
    }

    /// Say a write freeze loudly, once per freeze.
    fn announce(&self, sys: &System) {
        match sys.frozen() {
            Some(f) if !self.announced.swap(true, Ordering::AcqRel) => {
                eprintln!(
                    "oliviadb DL/I server: WRITES FROZEN after a {} error: {}. Reads go on; writes get a retryable error. Check the storage (oliviadb check), then clear the freeze.",
                    f.kind.as_str(),
                    f.detail
                );
            }
            None => self.announced.store(false, Ordering::Release),
            _ => {}
        }
    }

    /// The operator cleared the freeze: the next one is announced again.
    pub fn freeze_cleared(&self) {
        self.announced.store(false, Ordering::Release);
    }

    /// Schedule PSB `psb` for a program whose storage has runtime `rt`. The access profile
    /// rules of the server apply ([`Options::schema`]).
    pub fn schedule(self: &Arc<Self>, psb: &str, rt: Runtime, batch: Batch) -> Result<Scheduled, Refusal> {
        let mut sys = self.sys.lock().unwrap();
        let mut observing = None;
        let mut profile = None;
        let scheduled = match self.profiles.as_ref().map(|m| m.get(psb).cloned()) {
            None => sys.schedule(psb, rt),
            Some(Some(n)) if n.observe => {
                profile = Some((n.profile.clone(), "observe"));
                observing = Some(n);
                sys.schedule(psb, rt)
            }
            Some(Some(n)) => {
                profile = Some((n.profile.clone(), "enforce"));
                sys.schedule_psb(Arc::new(n.psb.clone()), rt)
            }
            Some(None) if self.staging => {
                self.record(obj([
                    ("observe", Json::Bool(true)),
                    ("profile", Json::Null),
                    ("principal", Json::Str(psb.into())),
                    ("reason", Json::Str(format!("program {psb} has no profile"))),
                ]));
                sys.schedule(psb, rt)
            }
            Some(None) => {
                // The next step, naming nothing of the schema but the caller's own PSB
                // (OliviaDB/oliviadb#1146).
                return Err(Refusal::new(format!(
                    "program {psb} has no access profile; a production server schedules only programs with one: the operator adds `profile NAME for program \"{psb}\"` to the schema (`oliviadb schema export --lib DIR` writes one that reproduces the PSB), or starts the server with \"environment\": \"staging\" to see what would be refused"
                )));
            }
        };
        let mut p = scheduled.map_err(|e| Refusal::new(e.to_string()))?;
        p.set_dynamic_backout(batch.bko && batch.disk_log);
        let mut masks = vec![vec![0u8; p.mask_len(PcbRef::Io).max(1)]];
        p.init_mask(PcbRef::Io, &mut masks[0]);
        for i in 0..p.pcb_count() {
            let mut m = vec![0u8; p.mask_len(PcbRef::Db(i)).max(oliviadb_dli::pcb::DB_MASK_FIXED)];
            p.init_mask(PcbRef::Db(i), &mut m);
            masks.push(m);
        }
        drop(sys);
        // Sync points share log syncs with other programs' (group commit): `settle`.
        let mut p = p;
        p.set_group_commit(true);
        Ok(Scheduled {
            engine: self.clone(),
            prog: Some(p),
            observing,
            profile,
            masks,
            cancelled: Arc::default(),
            layouts: vec![],
            ahead: None,
            revoker: false,
            batches: 0,
            paused: None,
        })
    }

    /// Schedule a PSB that is not a member of the library (the SQL projection's profile PSB,
    /// docs/sql.md "Writes as DL/I calls"): its calls run under program isolation as any
    /// program's do. The server's access profiles name library PSBs and do not apply. Its
    /// commit points are durable when [`Engine::commit`] returns (no group commit).
    pub fn schedule_psb(self: &Arc<Self>, psb: Arc<oliviadb_dli::psb::Psb>, rt: Runtime) -> Result<Scheduled, Refusal> {
        let mut sys = self.sys.lock().unwrap();
        let p = sys.schedule_psb(psb, rt).map_err(|e| Refusal::new(e.to_string()))?;
        let mut masks = vec![vec![0u8; p.mask_len(PcbRef::Io).max(1)]];
        p.init_mask(PcbRef::Io, &mut masks[0]);
        for i in 0..p.pcb_count() {
            let mut m = vec![0u8; p.mask_len(PcbRef::Db(i)).max(oliviadb_dli::pcb::DB_MASK_FIXED)];
            p.init_mask(PcbRef::Db(i), &mut m);
            masks.push(m);
        }
        drop(sys);
        Ok(Scheduled {
            engine: self.clone(),
            prog: Some(p),
            observing: None,
            profile: None,
            masks,
            cancelled: Arc::default(),
            layouts: vec![],
            ahead: None,
            revoker: false,
            batches: 0,
            paused: None,
        })
    }

    /// One attempt of a DL/I call of `s` on PCB `pcb_no` (0: the I/O PCB) with the mask kept
    /// in `s.masks`: `Ok(None)` when it has to wait for a lock (nothing changed; try again).
    /// `func` is the function code as the program has it (its runtime's character set).
    pub fn try_call(&self, s: &mut Scheduled, func: &[u8], pcb_no: usize, io: &mut [u8], ssas: &[&[u8]]) -> Result<Option<Called>, Refusal> {
        self.settle_ahead(s, None);
        let mut sys = self.sys.lock().unwrap();
        let r = self.attempt(&mut sys, s, func, pcb_no, &mut |p, sys, mask| p.call(sys, func, pcb_ref(pcb_no), mask, io, ssas), ssas, None);
        drop(sys);
        self.changed.notify_all();
        self.settle(s)?;
        r
    }

    /// A commit point the last call wrote without syncing (group commit): wait until it is
    /// durable, without the system's lock, then release the program's locks. The call is
    /// answered only after this, so an answered commit point is durable.
    fn settle(&self, s: &mut Scheduled) -> Result<(), Refusal> {
        let Some(p) = s.prog.as_mut() else { return Ok(()) };
        let Some(pending) = p.take_pending_sync() else { return Ok(()) };
        let r = pending.wait(&*self.sys);
        p.after_durable(&mut self.sys.lock().unwrap());
        self.changed.notify_all();
        r.map_err(|e| {
            let unknown = oliviadb_dli::system::OUTCOME_UNKNOWN;
            Refusal {
                error: format!("{unknown}: the commit point was written but its log sync failed, read before you send it again: {e}"),
                retryable: false,
                frozen: true,
            }
        })
    }

    /// A DL/I call of `s` on PCB `pcb_no` (0: the I/O PCB), waiting for the locks it needs.
    /// `mask` replaces the PCB's mask before the call (the client's copy) when given.
    /// `areas`: for a database PCB the I/O area then the SSAs; for the I/O PCB the system
    /// service call's areas, every one of which the call may write (XRST, INQY, ...).
    /// `tag` (session, nonzero sequence number): the call is a commit point of the client's
    /// session with that number, recorded with its commit ([`Engine::outcome`]).
    pub fn call(
        &self,
        s: &mut Scheduled,
        func: &[u8],
        pcb_no: usize,
        mask: Option<&[u8]>,
        areas: &mut [Vec<u8>],
        tag: Option<(&str, u64)>,
    ) -> Result<Called, Refusal> {
        self.run_call(s, func, pcb_no, mask, areas, tag, false).map(|c| c.expect("a call that waits answers"))
    }

    /// Whether [`Engine::call_now`] may run a call on the caller's thread: a retrieval (GU,
    /// GN, GNP and their hold forms) or an ISRT, REPL or DLET through a full-function database PCB of a program that
    /// is not in observe mode (whose findings are written to the record). Never the I/O PCB
    /// (sync points, CHKP, the end of the program), never a GSAM PCB (its records are a file), never a commit point.
    pub fn may_try(&self, s: &Scheduled, func: &[u8], pcb_no: usize) -> bool {
        let Some(p) = s.prog.as_ref() else { return false };
        // The function code in the program's character set.
        let f = p.rt.charset.decode(&func[..func.len().min(4)]);
        let f = std::str::from_utf8(&f).unwrap_or("").trim_end();
        // Writes too: ISRT, REPL and DLET change the program's unit of work in memory (the
        // log is written at its sync point, which never runs here).
        let retrieval = matches!(f, "GU" | "GN" | "GNP" | "GHU" | "GHN" | "GHNP" | "ISRT" | "REPL" | "DLET");
        let full_function = match pcb_ref(pcb_no) {
            PcbRef::Db(i) => p.pcb_def(i).is_some_and(|d| d.kind == oliviadb_dli::psb::PcbKind::Db),
            PcbRef::Io => false,
        };
        retrieval && full_function && s.observing.is_none() && pcb_no < s.masks.len()
    }

    /// The first attempt of [`Engine::call`] without waiting, for a caller that must not
    /// block (the network server runs it on the task that received the call): `Ok(None)`
    /// when the call is not one [`Engine::may_try`] accepts, when the system's lock is held
    /// by another call, or when the call needs a lock another program holds. The caller then
    /// runs [`Engine::call`] with the same `areas` and no `mask` (this attempt applied it),
    /// on a thread that may wait.
    ///
    /// The `None` of a lock wait leaves exactly the state of the first attempt of
    /// [`Engine::call`] that goes on to wait, not "no state": that attempt registers its
    /// wait-for edge, may choose a deadlock victim and may give up its PCB's positional locks
    /// (`Program::call` and the lock manager). [`Engine::call`] then attempts again at once,
    /// as after a wake-up of its condition variable (which may come without a change of the
    /// lock table); an attempt that finds the same lock table refused finds it so again,
    /// registers no second edge and chooses no other victim. So try then call is the
    /// sequence of attempts one `call` makes, with one more attempt that changes nothing,
    /// and the order in which waiters get locks is the lock manager's, as for a call that
    /// arrives on the pool (tests/try_call.rs).
    ///
    /// What runs here is CPU work on the system's in-memory state, and a pread of a block
    /// the block cache does not hold: the network server already runs its native reads so
    /// (oliviadb-server `native::small_read`, `native::inline`), by the rule of thumb of
    /// "no more than 10 to 100 microseconds" between two awaits (Alice Ryhl, "Async: What
    /// is blocking?", <https://ryhl.io/blog/async-what-is-blocking/>). No sync, no group
    /// commit wait, no condition variable.
    pub fn call_now(&self, s: &mut Scheduled, func: &[u8], pcb_no: usize, mask: Option<&[u8]>, areas: &mut [Vec<u8>]) -> Result<Option<Called>, Refusal> {
        if !self.may_try(s, func, pcb_no) {
            return Ok(None);
        }
        self.run_call(s, func, pcb_no, mask, areas, None, true)
    }

    #[allow(clippy::too_many_arguments)]
    fn run_call(
        &self,
        s: &mut Scheduled,
        func: &[u8],
        pcb_no: usize,
        mask: Option<&[u8]>,
        areas: &mut [Vec<u8>],
        tag: Option<(&str, u64)>,
        no_wait: bool,
    ) -> Result<Option<Called>, Refusal> {
        use oliviadb_core::srvcount as sc;
        let t0 = Instant::now();
        let r = self.run_call_timed(s, func, pcb_no, mask, areas, tag, no_wait);
        // A call that did not run (it must wait, `Ok(None)`) is counted when it does.
        if !matches!(r, Ok(None)) {
            sc::add(&sc::CALLS, 1);
            sc::since(&sc::ENGINE_NS, t0);
        }
        r
    }

    #[allow(clippy::too_many_arguments)]
    fn run_call_timed(
        &self,
        s: &mut Scheduled,
        func: &[u8],
        pcb_no: usize,
        mask: Option<&[u8]>,
        areas: &mut [Vec<u8>],
        tag: Option<(&str, u64)>,
        no_wait: bool,
    ) -> Result<Option<Called>, Refusal> {
        if pcb_no >= s.masks.len() {
            return Err(Refusal::new(format!("no PCB {pcb_no}")));
        }
        self.settle_ahead(s, None);
        if let Some(m) = mask {
            let own = &mut s.masks[pcb_no];
            let n = m.len().min(own.len());
            own[..n].copy_from_slice(&m[..n]);
        }
        let tagged = tag.is_some_and(|(session, seq)| seq > 0 && !session.is_empty());
        if let (true, Some((session, seq))) = (tagged, tag) {
            if let Some(p) = s.prog.as_mut() {
                p.tag_next_commit(&uow_key(session), &seq.to_be_bytes());
            }
            if self.abort_at.as_deref() == Some("before-commit") {
                std::process::abort();
            }
        }
        let deadline = self.lock_timeout.map(|t| Instant::now() + t);
        // A retrieval holds the system shared: calls of several programs run at once.
        if !tagged && self.may_try(s, func, pcb_no) {
            let r = match areas.split_first_mut() {
                Some((io, rest)) => {
                    let ssas: Vec<&[u8]> = rest.iter().map(|a| a.as_slice()).collect();
                    self.run_shared(s, func, pcb_no, io.as_mut_slice(), &ssas, deadline, no_wait)
                }
                None => self.run_shared(s, func, pcb_no, &mut [], &[], deadline, no_wait),
            };
            if let Some(r) = r {
                self.changed.notify_all();
                self.settle(s)?;
                return r;
            }
        }
        let mut sys = if no_wait {
            match self.sys.try_lock() {
                Ok(g) => g,
                Err(_) => return Ok(None),
            }
        } else {
            let _lock = oliviadb_observe::phase(oliviadb_observe::Phase::LockWait);
            let t0 = Instant::now();
            let g = self.sys.lock().unwrap();
            oliviadb_core::srvcount::since(&oliviadb_core::srvcount::SYSTEM_WAIT_NS, t0);
            g
        };
        let ssa_copy: Vec<Vec<u8>> = if pcb_no == 0 { vec![] } else { areas.iter().skip(1).cloned().collect() };
        let ssa_refs: Vec<&[u8]> = ssa_copy.iter().map(|v| v.as_slice()).collect();
        let result = loop {
            let t = self.changed.ticket();
            // The hold of the system lock while the call runs (`profile=stats`, `storage.lock_hold`).
            let hold = oliviadb_observe::timed(oliviadb_observe::Phase::LockHold);
            let r = self.attempt(
                &mut sys,
                s,
                func,
                pcb_no,
                &mut |p, sys, mask| {
                    if pcb_no == 0 {
                        let mut args: Vec<&mut [u8]> = areas.iter_mut().map(|a| a.as_mut_slice()).collect();
                        p.call_io(sys, func, mask, &mut args)
                    } else {
                        let mut empty: Vec<u8> = vec![];
                        let io = areas.first_mut().unwrap_or(&mut empty);
                        p.call(sys, func, pcb_ref(pcb_no), mask, io, &ssa_refs)
                    }
                },
                &ssa_refs,
                Some(&t),
            );
            drop(hold);
            match r {
                Ok(None) if s.cancelled.load(Ordering::Acquire) => break Err(Refusal::new("the program's client went away while its call waited for a lock")),
                // The caller waits elsewhere ([`Engine::call_now`]): the attempt's lock-table
                // changes stand, as before a wait here.
                Ok(None) if no_wait => return Ok(None),
                Ok(None) => {
                    // Wait for a change of the lock table since the ticket was taken (see
                    // `changed`), then run the call again.
                    let _lock = oliviadb_observe::phase(oliviadb_observe::Phase::LockWait);
                    match deadline {
                        None => {
                            drop(sys);
                            let t0 = Instant::now();
                            t.wait(None);
                            oliviadb_core::srvcount::since(&oliviadb_core::srvcount::LOCK_WAIT_NS, t0);
                            drop(t);
                            sys = self.sys.lock().unwrap();
                        }
                        Some(d) => {
                            let now = Instant::now();
                            if now >= d {
                                let limit = self.lock_timeout.unwrap_or_default();
                                let p = s.prog.as_mut().expect("a scheduled program");
                                p.lock_wait_expired(&mut sys);
                                break Ok(Some(Called {
                                    status: Status::OK,
                                    abend: p.abend_code().map(String::from),
                                    frozen: sys.frozen().is_some(),
                                    error: Some(format!("a lock was not granted within the lock wait limit ({} ms): abnormal end U3310", limit.as_millis())),
                                    observed: None,
                                    io_used: 0,
                                    updates: vec![],
                                }));
                            }
                            drop(sys);
                            let t0 = Instant::now();
                            t.wait(Some(d));
                            oliviadb_core::srvcount::since(&oliviadb_core::srvcount::LOCK_WAIT_NS, t0);
                            drop(t);
                            sys = self.sys.lock().unwrap();
                        }
                    }
                }
                other => break other.map(|c| Some(c.expect("a call that did not wait"))),
            }
        };
        if tagged && let Some(p) = s.prog.as_mut() {
            p.clear_commit_tag();
        }
        drop(sys);
        self.changed.notify_all();
        self.settle(s)?;
        if tagged && self.abort_at.as_deref() == Some("after-commit") && result.as_ref().is_ok_and(|c| c.as_ref().is_some_and(|c| c.abend.is_none())) {
            std::process::abort();
        }
        result
    }

    /// [`Engine::run_call`] for a retrieval with the system shared ([`Program::call_shared`]):
    /// `None` when the program cannot make the call so (the caller makes it alone); else the
    /// call's answer as [`Engine::run_call`] gives it, with `Ok(None)` for a call that must
    /// wait when `no_wait` (its attempt's lock-table changes stand, as there). A call that
    /// waits for a lock sleeps until the lock table changes, holding nothing; one still
    /// refused at the lock wait limit is left to the caller to end (`None`).
    #[allow(clippy::too_many_arguments)]
    fn run_shared(
        &self,
        s: &mut Scheduled,
        func: &[u8],
        pcb_no: usize,
        io: &mut [u8],
        ssas: &[&[u8]],
        deadline: Option<Instant>,
        no_wait: bool,
    ) -> Option<Result<Option<Called>, Refusal>> {
        loop {
            let sys = if no_wait {
                match self.sys.try_read() {
                    Ok(g) => g,
                    Err(_) => return Some(Ok(None)),
                }
            } else {
                self.sys.read().unwrap()
            };
            let t = self.changed.ticket();
            let r = self.attempt_shared(&sys, s, func, pcb_no, io, ssas, Some(&t));
            match r {
                None => return None,
                Some(Ok(Some(c))) => return Some(Ok(Some(c))),
                Some(Err(e)) => return Some(Err(e)),
                Some(Ok(None)) => {}
            }
            if s.cancelled.load(Ordering::Acquire) {
                return Some(Err(Refusal::new("the program's client went away while its call waited for a lock")));
            }
            if no_wait {
                return Some(Ok(None));
            }
            if deadline.is_some_and(|d| Instant::now() >= d) {
                return None;
            }
            // What changed since the ticket was taken (see `changed`) ends the sleep at once.
            drop(sys);
            let t0 = Instant::now();
            t.wait(deadline);
            oliviadb_core::srvcount::since(&oliviadb_core::srvcount::LOCK_WAIT_NS, t0);
        }
    }

    /// One attempt of a retrieval call with the system shared: [`Engine::attempt`] for the
    /// calls [`Program::call_shared`] makes (`None`: not one of them, nothing done).
    #[allow(clippy::too_many_arguments)]
    fn attempt_shared(
        &self,
        sys: &System,
        s: &mut Scheduled,
        func: &[u8],
        pcb_no: usize,
        io: &mut [u8],
        ssas: &[&[u8]],
        own: Option<&changed::Ticket<'_>>,
    ) -> Option<Result<Option<Called>, Refusal>> {
        let Some(p) = s.prog.as_mut() else { return Some(Err(Refusal::new("no program scheduled"))) };
        if pcb_no >= s.masks.len() {
            return Some(Err(Refusal::new(format!("no PCB {pcb_no}"))));
        }
        let generation = sys.locks().generation();
        let st = p.call_shared(sys, func, pcb_ref(pcb_no), &mut s.masks[pcb_no], io, ssas)?;
        self.ask_revokes(sys);
        if st == Status::WAIT {
            if sys.locks().generation() != generation {
                self.changed.notify_others(own);
            }
            return Some(Ok(None));
        }
        self.announce(sys);
        Some(Ok(Some(Called {
            status: st,
            abend: p.abend_code().map(String::from),
            frozen: sys.frozen().is_some(),
            error: p.last_error().map(|e| e.to_string()),
            observed: None,
            io_used: p.io_used(),
            updates: vec![],
        })))
    }

    #[allow(clippy::type_complexity, clippy::too_many_arguments)]
    fn attempt(
        &self,
        sys: &mut RwLockWriteGuard<'_, System>,
        s: &mut Scheduled,
        func: &[u8],
        pcb_no: usize,
        run: &mut dyn FnMut(&mut Program, &mut System, &mut [u8]) -> Status,
        ssas: &[&[u8]],
        own: Option<&changed::Ticket<'_>>,
    ) -> Result<Option<Called>, Refusal> {
        let Some(p) = s.prog.as_mut() else { return Err(Refusal::new("no program scheduled")) };
        if pcb_no >= s.masks.len() {
            return Err(Refusal::new(format!("no PCB {pcb_no}")));
        }
        let generation = sys.locks().generation();
        let st = run(p, sys, &mut s.masks[pcb_no]);
        self.ask_revokes(sys);
        if st == Status::WAIT {
            // A request that waits may still have changed the lock table (a deadlock victim
            // chosen, its PCB's positional locks given up): wake the waiting calls then.
            if sys.locks().generation() != generation {
                self.changed.notify_others(own);
            }
            return Ok(None);
        }
        // INIT and INQY DBQUERY set the status of every DB PCB: the masks kept here, and the
        // caller's copies through `updates`.
        let mut updates = vec![];
        for u in p.take_mask_updates() {
            if let Some(m) = s.masks.get_mut(u.pcb) {
                p.write_status(u.pcb, m, u.status, u.segname);
            }
            updates.push(MaskUpdate { pcb: u.pcb, status: u.status, segname: u.segname.map(String::from) });
        }
        let frozen = sys.frozen().is_some();
        self.announce(sys);
        let mut out = Called {
            status: st,
            abend: p.abend_code().map(String::from),
            frozen,
            error: p.last_error().map(|e| e.to_string()),
            observed: None,
            io_used: p.io_used(),
            updates,
        };
        if let (Some(n), PcbRef::Db(i)) = (&s.observing, pcb_ref(pcb_no)) {
            let rt = p.rt;
            let name = |b: &[u8]| String::from_utf8_lossy(&rt.charset.decode(b)).trim_end().to_string();
            let segs: Vec<String> = ssas.iter().filter(|b| b.len() >= 8).map(|b| name(&b[..8])).collect();
            let m = &s.masks[pcb_no];
            // The segment a call found (a status that reports no segment leaves the mask's
            // name as it was).
            let found = matches!(st, Status::OK | Status::GA | Status::GK);
            let returned = m.get(20..28).map(name).filter(|x| found && !x.is_empty());
            let fname = name(&func[..func.len().min(4)]);
            if let Some(why) = n.observe(i, &fname, &segs, returned.as_deref()) {
                let dbd = p.pcb_def(i).map_or(String::new(), |d| d.dbd.clone());
                self.record(obj([
                    ("observe", Json::Bool(true)),
                    ("profile", Json::Str(n.profile.clone())),
                    ("purpose", n.purpose.clone().map_or(Json::Null, Json::Str)),
                    ("principal", Json::Str(n.psb.name.clone())),
                    ("path", Json::Str(std::iter::once(dbd).chain(segs.iter().cloned()).collect::<Vec<_>>().join("/"))),
                    ("reason", Json::Str(why.clone())),
                ]));
                out.observed = Some(why);
            }
        }
        Ok(Some(out))
    }

    /// INQY through the AIB ([`Program::inquire_aib`]): `aib` the AIB's 128-byte fixed
    /// part, written as the call writes it; `io` the I/O area of AIBOALEN bytes, if the call
    /// list has one. Returns the C ABI's return value (-1: no call), the error text, and the
    /// statuses written into PCB masks (kept in `s.masks` too).
    pub fn inquire_aib(&self, s: &mut Scheduled, aib: &mut [u8], io: Option<&mut [u8]>) -> Result<(i32, Option<String>, Vec<MaskUpdate>), Refusal> {
        self.settle_ahead(s, None);
        let Some(p) = s.prog.as_mut() else { return Err(Refusal::new("no program scheduled")) };
        let mut sys = self.sys.lock().unwrap();
        let (rc, error) = p.inquire_aib(&mut sys, aib, io);
        let mut updates = vec![];
        for u in p.take_mask_updates() {
            if let Some(m) = s.masks.get_mut(u.pcb) {
                p.write_status(u.pcb, m, u.status, u.segname);
            }
            updates.push(MaskUpdate { pcb: u.pcb, status: u.status, segname: u.segname.map(String::from) });
        }
        drop(sys);
        self.changed.notify_all();
        Ok((rc, error, updates))
    }

    /// A commit point of `s` outside its calls: a sync point (`end` false: the program goes
    /// on, positions reset) or its normal end (`end` true). `tag` (session, nonzero
    /// sequence number) is recorded with the commit ([`Engine::outcome`]). A commit that fails
    /// is backed out.
    pub fn commit(&self, s: &mut Scheduled, end: bool, tag: Option<(&str, u64)>) -> Result<(), Refusal> {
        let _span = oliviadb_core::srvcount::Span::new(&oliviadb_core::srvcount::COMMIT_NS);
        oliviadb_core::srvcount::add(&oliviadb_core::srvcount::COMMITS, 1);
        let t_settle = std::time::Instant::now();
        self.settle_ahead(s, None);
        oliviadb_core::srvcount::since(&oliviadb_core::srvcount::COMMIT_SETTLE_NS, t_settle);
        let Some(p) = s.prog.as_mut() else { return Err(Refusal::new("no program scheduled")) };
        if let Some((session, seq)) = tag
            && seq > 0
            && !session.is_empty()
        {
            p.tag_next_commit(&uow_key(session), &seq.to_be_bytes());
        }
        if self.abort_at.as_deref() == Some("before-commit") {
            std::process::abort();
        }
        let t_lock = std::time::Instant::now();
        let mut sys = self.sys.lock().unwrap();
        oliviadb_core::srvcount::since(&oliviadb_core::srvcount::COMMIT_LOCK_NS, t_lock);
        let _log = oliviadb_core::srvcount::Span::new(&oliviadb_core::srvcount::COMMIT_LOG_NS);
        let r = if end {
            let p = s.prog.take().unwrap();
            self.revokers.lock().unwrap().remove(&p.lock_id());
            p.terminate(&mut sys)
        } else {
            p.sync_point(&mut sys)
        };
        drop(_log);
        if self.abort_at.as_deref() == Some("after-commit") && r.is_ok() {
            std::process::abort();
        }
        let out = r.map_err(|e| {
            let frozen = sys.frozen().is_some();
            let text = e.to_string();
            if text.contains(oliviadb_dli::system::OUTCOME_UNKNOWN) {
                return Refusal { error: text, retryable: false, frozen };
            }
            let retryable = matches!(&e, oliviadb_dli::Error::Engine(x) if x.is_retryable()) || frozen;
            Refusal { error: format!("the unit of work was not committed (it is backed out): {text}"), retryable, frozen }
        });
        self.announce(&sys);
        drop(sys);
        self.changed.notify_all();
        let _wait = oliviadb_core::srvcount::Span::new(&oliviadb_core::srvcount::COMMIT_WAIT_NS);
        self.settle(s)?;
        drop(_wait);
        out
    }

    /// A call site's layout for the next call of `s` through PCB `pcb_no` (1: the PSB's first
    /// database PCB, as DLI_CALL numbers them): registered in the PCB's database, recorded by
    /// the next call's writes of its node type ([`oliviadb_dli::Program::call_layout`]). Its
    /// local number. A program registers at most [`MAX_CALL_LAYOUTS`] different layouts.
    /// `writes`: the caller may change data. A layout only says what ISRT and REPL record, so
    /// for a caller or a PCB that cannot change data nothing is read or stored and the number is
    /// 0: a reading program that sends its call sites' layouts goes on.
    pub fn call_layout(&self, s: &mut Scheduled, pcb_no: usize, json: &str, variant: Option<u32>, writes: bool) -> Result<u32, Refusal> {
        if pcb_no == 0 || pcb_no >= s.masks.len() {
            return Err(Refusal::new(format!("no database PCB {pcb_no}")));
        }
        self.settle_ahead(s, None);
        let Some(p) = s.prog.as_mut() else { return Err(Refusal::new("no program scheduled")) };
        if let Some(may) = p.pcb_may_update(pcb_no - 1)
            && !(may && writes)
        {
            return Ok(0);
        }
        let mut sys = self.sys.lock().unwrap();
        let n = p.call_layout(&mut sys, pcb_no - 1, json, variant).map_err(|e| {
            // The client says "invalid" itself, and a layout error names itself.
            Refusal::new(match e {
                oliviadb_dli::Error::Invalid(m) if m.starts_with("layout") => m,
                oliviadb_dli::Error::Invalid(m) => format!("layout: {m}"),
                e => format!("layout: {e}"),
            })
        })?;
        if !s.layouts.contains(&n) {
            if s.layouts.len() >= MAX_CALL_LAYOUTS {
                return Err(Refusal::new(format!("layout: a program registers at most {MAX_CALL_LAYOUTS} different layouts")));
            }
            s.layouts.push(n);
        }
        Ok(n)
    }

    /// Back `s` out to its last commit point; it stays scheduled.
    pub fn backout(&self, s: &mut Scheduled) -> Result<(), Refusal> {
        self.settle_ahead(s, None);
        let Some(p) = s.prog.as_mut() else { return Err(Refusal::new("no program scheduled")) };
        p.backout(&mut self.sys.lock().unwrap());
        self.changed.notify_all();
        Ok(())
    }

    /// Run the program's last call, GN or GNP on database PCB `pcb_no`, again up to `max`
    /// times ahead of the program ([`MAX_READ_AHEAD`] at most), each with the PCB mask the
    /// one before left, while the results fit in `budget` bytes: the results the program's
    /// next identical calls get, unless it does anything else first. `io` is the program's
    /// I/O area (its length is what counts: a retrieval call only writes it), `ssas` the
    /// call's SSAs.
    ///
    /// Isolation: program isolation gives a retrieval call a lock on the database record of
    /// the segment it returns, held while the PCB is positioned there ("If no updates are
    /// performed, the lock is released when the application moves to another database
    /// record": Application Programming, IMS 13, "Preventing a program from updating data:
    /// processing options",
    /// <https://www.ibm.com/docs/SSEPH2_13.1.0/com.ibm.ims13.doc.apg/ims_processingoptions.htm>;
    /// IMS 15 Database Administration, SC27-6784-00, chapter 15, "Locking to provide program
    /// isolation", PDF p.191; module comment of `oliviadb_dli::lock`), and makes a call wait while another program
    /// holds the record for update or has an uncommitted insert where the call looks. A call
    /// run ahead takes the same locks, keeps the ones the PCB held before (so every record a
    /// result came from stays locked until the program has moved past it) and stops at the
    /// first lock it cannot get at once, never waiting. So no result held for the program
    /// can be changed by another program before the program is given it: it is what the call
    /// would return then. Runs nothing for PROCOPT=GO PCBs, Fast Path, GSAM, POS=M and other
    /// PCBs [`oliviadb_dli::Program::read_ahead_ok`] refuses, nor for a program in observe
    /// mode. It stops after a status other than blank, GA and GK (GB and GE are the last
    /// result given; anything else is not given and leaves no trace).
    ///
    /// The program's next call settles the read-ahead ([`Engine::settle_ahead`]).
    #[allow(clippy::too_many_arguments)]
    pub fn read_ahead(&self, s: &mut Scheduled, func: &[u8], pcb_no: usize, io: &[u8], ssas: &[Vec<u8>], max: usize, budget: usize) -> Vec<AheadResult> {
        self.read_ahead_with(s, func, pcb_no, io, ssas, max, budget, false, None)
    }

    /// [`Engine::read_ahead`] for a caller that must not block (the network server runs it on
    /// the task that received the call, [`Engine::call_now`]'s way): no results, and nothing
    /// changed, when another call holds the system's lock. A read-ahead takes no record lock
    /// it would have to wait for, so this is CPU work on in-memory state and cached blocks.
    #[allow(clippy::too_many_arguments)]
    pub fn try_read_ahead(&self, s: &mut Scheduled, func: &[u8], pcb_no: usize, io: &[u8], ssas: &[Vec<u8>], max: usize, budget: usize) -> Vec<AheadResult> {
        self.read_ahead_with(s, func, pcb_no, io, ssas, max, budget, true, None)
    }

    /// [`Engine::read_ahead`] for the calls of a call pattern a client learned (spec/dli-programs.md
    /// 3.6, "Patterns"): after the program's call `func` (the pattern's first step), run the
    /// steps that follow it ([`Pattern::advance`]) up to `max` calls and `budget` bytes
    /// ([`Options::pattern_bytes`] at most). Only GU, GN and GNP steps are run (never a call that
    /// holds or changes), under the same isolation and the same stopping rules as
    /// [`Engine::read_ahead`]; a GE result does not end it, the next step goes on. A program
    /// is put back by [`Engine::settle_ahead`] as for every read-ahead.
    #[allow(clippy::too_many_arguments)]
    pub fn read_ahead_pattern(&self, s: &mut Scheduled, pcb_no: usize, pattern: &Pattern, max: usize, budget: usize) -> Vec<AheadResult> {
        self.read_ahead_with(s, &[], pcb_no, &[], &[], max, budget, false, Some(pattern))
    }

    /// [`Engine::read_ahead_pattern`] for a caller that must not block ([`Engine::try_read_ahead`]).
    #[allow(clippy::too_many_arguments)]
    pub fn try_read_ahead_pattern(&self, s: &mut Scheduled, pcb_no: usize, pattern: &Pattern, max: usize, budget: usize) -> Vec<AheadResult> {
        self.read_ahead_with(s, &[], pcb_no, &[], &[], max, budget, true, Some(pattern))
    }

    #[allow(clippy::too_many_arguments)]
    fn read_ahead_with(
        &self,
        s: &mut Scheduled,
        func: &[u8],
        pcb_no: usize,
        io: &[u8],
        ssas: &[Vec<u8>],
        max: usize,
        budget: usize,
        no_wait: bool,
        pattern: Option<&Pattern>,
    ) -> Vec<AheadResult> {
        let _span = oliviadb_core::srvcount::Span::new(&oliviadb_core::srvcount::AHEAD_NS);
        if no_wait {
            if !self.try_settle_ahead(s, None) {
                return vec![];
            }
        } else {
            self.settle_ahead(s, None);
        }
        let max = max.min(MAX_READ_AHEAD);
        let full_budget = budget;
        if max == 0 || pcb_no == 0 || pcb_no >= s.masks.len() || s.observing.is_some() || !s.revoker {
            return vec![];
        }
        let Some(p) = s.prog.as_mut() else { return vec![] };
        let f = p.rt.charset.decode(&func[..func.len().min(4)]);
        let mut cursor = None;
        let (budget, func, ssas): (usize, Vec<u8>, &[Vec<u8>]) = if let Some(pt) = pattern {
            // A client's call pattern: only calls that read without holding are run, on a PCB
            // read-ahead is allowed on, and with the switch on.
            let reads = |st: &oliviadb_dli::pattern::Step| matches!(&p.rt.charset.decode(&st.call.func)[..], b"GU  " | b"GN  " | b"GNP ");
            if self.pattern_bytes == 0 || !p.read_ahead_ok(pcb_no - 1) || !pt.steps.iter().all(reads) {
                return vec![];
            }
            cursor = pt.advance(pt.first(), Outcome::Found);
            if cursor.is_none() {
                return vec![];
            }
            (budget.min(self.pattern_bytes), vec![], &[])
        } else {
            // After a GU the calls run ahead are the unqualified GNPs under the segment it found
            // (a program that reads a parent's dependents: a dossier): the client gives their
            // results only while its next calls are those calls, and the server puts the program
            // back where it was for the rest.
            let after_gu = matches!(&f[..], b"GU  " | b"GU");
            if !(after_gu || matches!(&f[..], b"GN  " | b"GNP " | b"GN" | b"GNP" | b"GHN " | b"GHNP" | b"GHN")) || !p.read_ahead_ok(pcb_no - 1) {
                return vec![];
            }
            // The record of a GU is walked with GNPs only where the PCB is sensitive to a segment
            // below the one the GU found, and the switch is on: else nothing is run ahead.
            if after_gu && (self.record_bytes == 0 || p.sensitive_types(pcb_no - 1) < 2) {
                return vec![];
            }
            let budget = if after_gu { budget.min(self.record_bytes) } else { budget };
            if after_gu { (budget, p.rt.charset.encode(b"GNP "), &[]) } else { (budget, func.to_vec(), ssas) }
        };
        let ssa_refs: Vec<&[u8]> = ssas.iter().map(|v| v.as_slice()).collect();
        let sys = if no_wait {
            match self.sys.try_read() {
                Ok(g) => g,
                Err(_) => return vec![],
            }
        } else {
            self.sys.read().unwrap()
        };
        if sys.frozen().is_some() {
            return vec![];
        }
        let mut io = vec![0u8; io.len()];
        let mut out = vec![];
        let mut marks = vec![];
        let mut took = vec![];
        let mut funcs: Vec<Vec<u8>> = vec![];
        let mut bytes = 0usize;
        // The run ended on the pattern's byte cap (`pattern_bytes`) while the frame had room and
        // the pattern had steps left.
        let pattern_cap = if pattern.is_some() { self.pattern_bytes } else { usize::MAX };
        let mut cut_by_pattern_cap = false;
        s.prog.as_mut().unwrap().speculate(&sys, true);
        while out.len() < max && bytes < budget {
            // A pattern's next step is the call to run (its own I/O area length and SSAs).
            let (call_func, call_ssas): (&[u8], Vec<&[u8]>) = match (pattern, cursor) {
                (Some(pt), Some(j)) => {
                    let st = &pt.steps[j.step].call;
                    io.resize(st.io_len as usize, 0);
                    (&st.func, st.ssas.iter().map(|v| v.as_slice()).collect())
                }
                (Some(_), None) => break,
                (None, _) => (&func, ssa_refs.clone()),
            };
            let p = s.prog.as_mut().unwrap();
            let mark = (p.read_ahead_mark(&sys, pcb_no - 1), s.masks[pcb_no].clone());
            // The I/O area is the call's output: a result carries the bytes the call returned
            // (its first `io_used`), and the program's other bytes stay its own. A call that
            // wrote beyond those (seen against this filler) is not given.
            io.fill(FILLER);
            let t0 = Instant::now();
            let r = self.attempt_shared(&sys, s, call_func, pcb_no, &mut io, &call_ssas, None).unwrap_or(Ok(None));
            let elapsed = t0.elapsed();
            let given = match r {
                Ok(Some(c))
                    if c.abend.is_none()
                        && c.updates.is_empty()
                        && matches!(c.status, Status::OK | Status::GA | Status::GK | Status::GB | Status::GE)
                        && io[c.io_used.min(io.len())..].iter().all(|&b| b == FILLER) =>
                {
                    Some(c)
                }
                _ => None,
            };
            let Some(c) = given else {
                // Not given: the program and the lock table as they were.
                let p = s.prog.as_mut().unwrap();
                p.read_ahead_restore(&sys, &mark.0);
                s.masks[pcb_no] = mark.1;
                break;
            };
            let mut last = matches!(c.status, Status::GB | Status::GE);
            if let (Some(pt), Some(j)) = (pattern, cursor) {
                // A pattern goes on past GE, to its next step; GB and the end of its steps end it.
                cursor = pt.advance(j, Outcome::of(c.status.0));
                last = cursor.is_none();
            }
            bytes += c.io_used.min(io.len()) + s.masks[pcb_no].len() + 64;
            funcs.push(call_func.to_vec());
            took.push((c.status, elapsed));
            marks.push(mark);
            let used = c.io_used.min(io.len());
            out.push(AheadResult { mask: s.masks[pcb_no].clone(), io: io[..used].to_vec(), called: c });
            if last {
                break;
            }
            if pattern.is_some() && bytes >= budget && budget == pattern_cap && out.len() < max {
                cut_by_pattern_cap = true;
            }
        }
        let p = s.prog.as_mut().unwrap();
        // Only where the ordinary read-ahead of the first step runs the pattern's own calls: the
        // same call again (GN, GNP) for every step. A GU first step runs unqualified GNPs
        // instead, and the client gives results to the step they belong to: those would be
        // given to the qualified calls of the next steps (OliviaDB/oliviadb#610).
        let ordinary_is_the_pattern = |pt: &Pattern| {
            let first = &pt.steps[0].call;
            !matches!(&p.rt.charset.decode(&first.func)[..4], b"GU  ") && pt.steps.iter().all(|st| st.call == *first)
        };
        if let Some(pat) = pattern.filter(|pt| cut_by_pattern_cap && !out.is_empty() && ordinary_is_the_pattern(pt)) {
            // The pattern's own byte cap ended a run that had steps left: what it carries is
            // less than the ordinary read-ahead of the same call would, and answering it costs
            // the program a second request for the rest (OliviaDB/oliviadb#288). It is taken
            // back as a call that was not given; the caller runs the ordinary read-ahead.
            p.read_ahead_restore(&sys, &marks[0].0);
            s.masks[pcb_no] = marks[0].1.clone();
            p.speculate(&sys, false);
            drop(sys);
            self.changed.notify_all();
            let first = &pat.steps[0].call;
            let io = vec![0u8; first.io_len as usize];
            return self.read_ahead_with(s, &first.func, pcb_no, &io, &first.ssas, max, full_budget, no_wait, None);
        }
        let end = p.read_ahead_mark(&sys, pcb_no - 1);
        p.speculate(&sys, false);
        if !out.is_empty() {
            // The locks the program holds once given each number of results, for taking the
            // read-ahead back when another program needs a record beyond its position.
            s.batches += 1;
            let sets = marks.iter().map(|(m, _)| m.locks().to_vec()).chain(std::iter::once(end.locks().to_vec())).collect();
            let ranges = sys.locks().take_ahead_ranges(p.lock_id());
            sys.locks().begin_batch(p.lock_id(), AheadBatch::new(s.batches, pcb_no - 1, sets, ranges));
            s.ahead = Some(Ahead {
                pcb: pcb_no,
                func: func.to_vec(),
                marks,
                end,
                end_mask: s.masks[pcb_no].clone(),
                took,
                funcs,
                pattern: pattern.is_some(),
                recorded: 0,
                extra_calls: 0,
            });
        }
        drop(sys);
        self.changed.notify_all();
        oliviadb_core::srvcount::add(&oliviadb_core::srvcount::AHEAD_RESULTS, out.len() as u64);
        if !out.is_empty() {
            oliviadb_core::srvcount::add(&oliviadb_core::srvcount::READ_AHEADS, 1);
            if pattern.is_some() {
                oliviadb_core::srvcount::add(&oliviadb_core::srvcount::PATTERN_AHEADS, 1);
            }
        }
        out
    }

    /// The program was given the first `served` results of its read-ahead (`None`: all):
    /// those are counted as its calls, and the program is put back to where it was after the
    /// last of them (the locks the others took go). Every other call of the program settles
    /// a read-ahead as all given first.
    pub fn settle_ahead(&self, s: &mut Scheduled, served: Option<usize>) {
        if s.ahead.is_none() || s.prog.is_none() {
            return;
        }
        let sys = self.sys.read().unwrap();
        self.settle_ahead_with(sys, s, served);
    }

    /// [`Engine::settle_ahead`] for a caller that must not block ([`Engine::call_now`]'s):
    /// false, with nothing changed, when there is a read-ahead to settle and another call
    /// holds the system's lock.
    pub fn try_settle_ahead(&self, s: &mut Scheduled, served: Option<usize>) -> bool {
        if s.ahead.is_none() || s.prog.is_none() {
            return true;
        }
        let Ok(sys) = self.sys.try_read() else { return false };
        self.settle_ahead_with(sys, s, served);
        true
    }

    fn settle_ahead_with(&self, sys: RwLockReadGuard<'_, System>, s: &mut Scheduled, served: Option<usize>) {
        let Some(a) = s.ahead.take() else { return };
        let Some(p) = s.prog.as_mut() else { return };
        // Taken back before: the client gave what it said then, and no more.
        let taken = sys.locks().end_batch(p.lock_id());
        let n = taken.or(served).unwrap_or(a.marks.len()).min(a.marks.len());
        oliviadb_core::srvcount::add(&oliviadb_core::srvcount::AHEAD_UNUSED, (a.marks.len() - n) as u64);
        if a.pattern {
            use oliviadb_core::srvcount as c;
            c::add(if n == a.marks.len() { &c::PATTERN_HITS } else { &c::PATTERN_MISSES }, 1);
            c::add(&c::PATTERN_UNUSED, (a.marks.len() - n) as u64);
        }
        for (k, (st, t)) in a.took.iter().enumerate().take(n).skip(a.recorded) {
            p.record_call(&sys, &a.funcs[k], pcb_ref(a.pcb), *st, *t);
        }
        if n < a.marks.len() {
            let (mark, mask) = &a.marks[n];
            p.read_ahead_restore(&sys, mark);
            s.masks[a.pcb] = mask.clone();
        } else {
            p.read_ahead_restore(&sys, &a.end);
        }
        p.set_call_count(p.call_count() + a.extra_calls);
        drop(sys);
        self.changed.notify_all();
    }

    /// An update call (a REPL on the segment the program's last result gave) is about to run
    /// while the program holds results of a read-ahead of a hold walk (GHN, GHNP): instead of
    /// settling the read-ahead, put the program where the `served` results it was given leave
    /// it and set the read-ahead aside, with the locks it took beyond that position still
    /// held ([`Engine::resume_ahead`] takes it up again after the call). `Some(true)`: set
    /// aside; `Some(false)`: not possible here, the read-ahead was settled as
    /// [`Engine::settle_ahead`] does; `None` (only with `no_wait`): the system's lock is busy,
    /// nothing changed.
    ///
    /// A REPL changes the data of the segment it replaces and nothing else the walk reads: the
    /// segments after it in the hierarchic sequence, and the locks held on them, are as they
    /// were (IMS 15 Application Programming APIs, "REPL call": the segment must have been
    /// retrieved with a get hold call and its sequence field is not changed). A DLET or an ISRT
    /// is not kept across: they change what comes after.
    pub fn pause_ahead(&self, s: &mut Scheduled, func: &[u8], pcb_no: usize, served: Option<usize>, no_wait: bool) -> Option<bool> {
        let keep_ok = s.ahead.as_ref().is_some_and(|a| a.pcb == pcb_no)
            && s.prog.as_ref().is_some_and(|p| {
                let walk = s.ahead.as_ref().is_some_and(|a| matches!(&p.rt.charset.decode(&a.func[..a.func.len().min(4)])[..], b"GHN " | b"GHNP" | b"GHN"));
                walk && p.read_ahead_repl_ok(pcb_no - 1) && matches!(&p.rt.charset.decode(&func[..func.len().min(4)])[..], b"REPL")
            });
        let sys = if no_wait {
            match self.sys.try_read() {
                Ok(g) => g,
                Err(_) => return None,
            }
        } else {
            self.sys.read().unwrap()
        };
        let live = s.prog.as_ref().is_some_and(|p| sys.locks().batch_state(p.lock_id()) == Some(None));
        if !keep_ok || !live {
            self.settle_ahead_with(sys, s, served);
            return Some(false);
        }
        let mut a = s.ahead.take().expect("a read-ahead");
        let p = s.prog.as_mut().expect("a program");
        let n = served.unwrap_or(a.marks.len()).min(a.marks.len());
        for (k, (st, t)) in a.took.iter().enumerate().take(n).skip(a.recorded) {
            p.record_call(&sys, &a.funcs[k], pcb_ref(a.pcb), *st, *t);
        }
        a.recorded = a.recorded.max(n);
        let (mark, mask) = if n < a.marks.len() { (&a.marks[n].0, Some(a.marks[n].1.clone())) } else { (&a.end, None) };
        p.read_ahead_move(mark);
        p.set_call_count(mark.calls() + a.extra_calls);
        sys.locks().park_ahead(p.lock_id(), a.pcb - 1, s.batches, n);
        if let Some(m) = mask {
            s.masks[a.pcb] = m;
        }
        s.paused = Some((a, n));
        Some(true)
    }

    /// The update call of [`Engine::pause_ahead`] ended: the read-ahead goes on from where it
    /// was (its results are still the program's next ones, its locks still held), unless it was
    /// taken back meanwhile, or the call backed the program out: then it is settled as the
    /// client's count says. `false` (only with `no_wait`): the system's lock is busy; call
    /// again.
    pub fn resume_ahead(&self, s: &mut Scheduled, no_wait: bool) -> bool {
        if s.paused.is_none() {
            return true;
        }
        let sys = if no_wait {
            match self.sys.try_read() {
                Ok(g) => g,
                Err(_) => return false,
            }
        } else {
            self.sys.read().unwrap()
        };
        let (mut a, n) = s.paused.take().expect("a paused read-ahead");
        let Some(p) = s.prog.as_mut() else { return true };
        let id = p.lock_id();
        let base = if n < a.marks.len() { a.marks[n].0.calls() } else { a.end.calls() };
        a.extra_calls += p.call_count().saturating_sub(base + a.extra_calls);
        sys.locks().unpark_ahead(id, a.pcb - 1);
        match sys.locks().batch_state(id) {
            Some(None) => {
                p.read_ahead_move(&a.end);
                p.set_call_count(a.end.calls() + a.extra_calls);
                s.masks[a.pcb] = a.end_mask.clone();
                s.ahead = Some(a);
            }
            Some(Some(given)) => {
                // Taken back while the call ran: the program holds what its own calls would.
                a.recorded = a.recorded.min(n);
                s.ahead = Some(a);
                self.settle_ahead_with(sys, s, Some(given.max(n)));
                self.changed.notify_all();
                return true;
            }
            None => {
                // The call ended the program's locks (a backout): nothing to put back.
                let _ = a;
            }
        }
        drop(sys);
        self.changed.notify_all();
        true
    }

    /// How to reach the client of `s` to take back a read-ahead (the server's control
    /// connection of the client's session, spec dli-programs.md 3.6). Only a program with one
    /// is run ahead of.
    pub fn set_revoker(&self, s: &mut Scheduled, r: Revoker) {
        let Some(p) = s.prog.as_ref() else { return };
        self.revokers.lock().unwrap().insert(p.lock_id(), r);
        s.revoker = true;
    }

    /// The client stopped giving results of read-ahead `r` after `given`: the program now
    /// holds the locks its own calls would hold there; requests waiting for the read-ahead's
    /// records run again. An answer for a read-ahead already settled changes nothing.
    pub fn revoked(&self, r: Revocation, given: usize) {
        let sys = self.sys.read().unwrap();
        sys.locks().revoked(r.prog, r.batch, given);
        drop(sys);
        self.changed.notify_all();
    }

    /// Ask the clients of read-aheads other programs' requests need taken back.
    fn ask_revokes(&self, sys: &System) {
        let revokes = sys.locks().take_revokes();
        if revokes.is_empty() {
            return;
        }
        let rs = self.revokers.lock().unwrap();
        for (prog, batch) in revokes {
            if let Some(f) = rs.get(&prog) {
                f(Revocation { prog, batch });
            }
        }
    }

    /// The client of a program went away while one of its calls may be waiting for a lock:
    /// the call gives up (refused) and the program is backed out when it is dropped.
    pub fn cancel(&self, token: &Arc<AtomicBool>) {
        token.store(true, Ordering::Release);
        self.changed.notify_all();
    }

    /// The last sequence number of session `session` that committed (0: none). `earlier` is the
    /// name an earlier release recorded the same session under, read when `session` has nothing.
    pub fn outcome(&self, session: &str, earlier: Option<&str>) -> Result<u64, Refusal> {
        let k = [&oliviadb_dli::system::CATALOG_NS[..], &uow_key(session)].concat();
        let sys = self.sys.read().unwrap();
        if sys.outcome_in_doubt() {
            let error = "the outcome is not known until the write freeze is lifted or the server restarted".to_string();
            return Err(Refusal { error, retryable: true, frozen: true });
        }
        let mut found = sys.db.get(&k, u64::MAX);
        if let (Ok(None), Some(name)) = (&found, earlier) {
            let k = [&oliviadb_dli::system::CATALOG_NS[..], b"uow:", name.as_bytes()].concat();
            found = sys.db.get(&k, u64::MAX);
        }
        match found {
            Ok(v) => Ok(v.filter(|v| v.len() == 8).map_or(0, |v| u64::from_be_bytes(v.try_into().unwrap()))),
            Err(e) => Err(Refusal { error: e.to_string(), retryable: e.is_retryable(), frozen: false }),
        }
    }
}

impl Scheduled {
    /// The client's program is an online one as far as the Q command code goes
    /// ([`Program::set_honour_q`]).
    pub fn set_honour_q(&mut self, on: bool) {
        if let Some(p) = self.prog.as_mut() {
            p.set_honour_q(on);
        }
    }

    /// Decode a database function in the program's runtime, without running it.
    pub fn db_function(&self, func: &[u8]) -> Option<oliviadb_dli::program::Func> {
        let p = self.prog.as_ref()?;
        oliviadb_dli::program::Func::parse(&p.rt.charset.decode(&func[..func.len().min(4)]))
    }

    /// The program (its PCBs, runtime, abend code).
    pub fn program(&self) -> Option<&Program> {
        self.prog.as_ref()
    }

    /// What [`Engine::cancel`] takes to stop a waiting call of this program.
    pub fn cancel_token(&self) -> Arc<AtomicBool> {
        self.cancelled.clone()
    }

    /// Whether the program's client can be asked to take back a read-ahead
    /// ([`Engine::set_revoker`]).
    pub fn has_revoker(&self) -> bool {
        self.revoker
    }

    /// Whether the program is still scheduled (a normal end takes it).
    pub fn is_scheduled(&self) -> bool {
        self.prog.is_some()
    }
}

impl Drop for Scheduled {
    fn drop(&mut self) {
        if let Some(mut p) = self.prog.take() {
            self.engine.revokers.lock().unwrap().remove(&p.lock_id());
            p.backout(&mut self.engine.sys.lock().unwrap());
            self.engine.changed.notify_all();
        }
    }
}

/// Import every `*.dbd` and `*.psb` file of `dir` into `sys`, keeping each member's source.
fn load_library(sys: &mut System, dir: &Path, members: &mut Vec<Member>) -> Result<(), String> {
    let mut names: Vec<std::path::PathBuf> =
        std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?.filter_map(|e| e.ok().map(|e| e.path())).collect();
    names.sort();
    for p in names {
        let ext = p.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase());
        let psb = match ext.as_deref() {
            Some("dbd") => false,
            Some("psb") => true,
            _ => continue,
        };
        let source = std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?;
        let (name, hash) = if psb {
            let d = sys.define_psb(&source).map_err(|e| format!("{}: {e}", p.display()))?;
            (d.name.clone(), d.source_hash)
        } else {
            let d = sys.define_dbd(&source).map_err(|e| format!("{}: {e}", p.display()))?;
            (d.name.clone(), d.source_hash)
        };
        // A later definition of the same name replaces an earlier one.
        members.retain(|m| !(m.psb == psb && m.name == name));
        members.push(Member { psb, name, source, hash });
    }
    Ok(())
}

fn pcb_ref(i: usize) -> PcbRef {
    if i == 0 { PcbRef::Io } else { PcbRef::Db(i - 1) }
}

/// The catalog key of a session's last committed sequence number.
fn uow_key(session: &str) -> Vec<u8> {
    [b"uow2:".as_slice(), session.as_bytes()].concat()
}

fn obj<const N: usize>(kv: [(&str, Json); N]) -> Json {
    Json::Obj(kv.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

/// The PSB of every program profile of `sc`, narrowed by it. Loud about whatever a profile
/// asks that the DL/I call path cannot enforce.
fn program_profiles(sys: &mut System, sc: &oliviadb_schema::Schema, staging: bool) -> Result<HashMap<String, Arc<Narrowed>>, String> {
    let mut out = HashMap::new();
    for p in sc.profiles.iter().filter(|p| p.kind == oliviadb_schema::ir::PrincipalKind::Program) {
        if p.observe && !staging {
            return Err(format!("profile {} is in observe mode, which a production server refuses (--environment staging)", p.name));
        }
        let psb = sys.need_psb(&p.id).map_err(|e| format!("profile {}: {e}", p.name))?;
        let mut dbds = HashMap::new();
        for c in &psb.pcbs {
            if let Ok(d) = sys.need_dbd(&c.dbd) {
                dbds.insert(c.dbd.clone(), d);
            }
        }
        let n = enforce::narrow(&psb, p, sc, &|d: &str| dbds.get(d).cloned())?;
        if out.insert(p.id.clone(), Arc::new(n)).is_some() {
            return Err(format!("two profiles for program {}", p.id));
        }
    }
    Ok(out)
}
