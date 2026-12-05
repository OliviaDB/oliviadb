// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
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
//! [`Engine::try_call`] is the call without waiting, for front ends that keep their own
//! wait (the line protocol and the local call path of `oliviadb serve`).

pub mod rmlib;

use oliviadb_core::json::Json;
use oliviadb_dli::enforce::{self, Narrowed};
use oliviadb_dli::{PcbRef, Program, Runtime, Status, System};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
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
    sys: Arc<Mutex<System>>,
    /// Woken after every change of the lock table (a call, a commit point, a backout, an end).
    changed: Condvar,
    lock_timeout: Option<Duration>,
    /// Programs' PSBs under their profiles, by PSB name (`None`: no profiles).
    profiles: Option<HashMap<String, Arc<Narrowed>>>,
    staging: bool,
    audit: Option<Mutex<std::fs::File>>,
    abort_at: Option<String>,
    announced: AtomicBool,
    members: Mutex<Vec<Member>>,
}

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
    /// PCB masks: [0] the I/O PCB, then the database PCBs.
    pub masks: Vec<Vec<u8>>,
    /// Set when the program's client went away: a call waiting for a lock gives up
    /// ([`Engine::cancel`]).
    cancelled: Arc<AtomicBool>,
    /// The layouts the program's call sites registered ([`Engine::call_layout`]).
    layouts: Vec<u32>,
}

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
            Some(p) => Some(Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(p).map_err(|e| format!("{}: {e}", p.display()))?)),
            None => None,
        };
        Ok(Arc::new(Engine {
            sys: Arc::new(Mutex::new(sys)),
            changed: Condvar::new(),
            lock_timeout: opts.lock_timeout,
            profiles,
            staging: opts.staging,
            audit,
            abort_at: opts.abort_at,
            announced: AtomicBool::new(false),
            members: Mutex::new(members),
        }))
    }

    /// The system, shared with readers at committed versions (the read-only DL/I view).
    pub fn system(&self) -> &Arc<Mutex<System>> {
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
        f(&self.sys.lock().unwrap())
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
                return Err(Refusal::new(format!("program {psb} has no access profile; a production server schedules only programs with one")));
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
        Ok(Scheduled { engine: self.clone(), prog: Some(p), observing, profile, masks, cancelled: Arc::default(), layouts: vec![] })
    }

    /// One attempt of a DL/I call of `s` on PCB `pcb_no` (0: the I/O PCB) with the mask kept
    /// in `s.masks`: `Ok(None)` when it has to wait for a lock (nothing changed; try again).
    /// `func` is the function code as the program has it (its runtime's character set).
    pub fn try_call(&self, s: &mut Scheduled, func: &[u8], pcb_no: usize, io: &mut [u8], ssas: &[&[u8]]) -> Result<Option<Called>, Refusal> {
        let mut sys = self.sys.lock().unwrap();
        let r = self.attempt(&mut sys, s, func, pcb_no, &mut |p, sys, mask| p.call(sys, func, pcb_ref(pcb_no), mask, io, ssas), ssas);
        drop(sys);
        self.changed.notify_all();
        r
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
        if pcb_no >= s.masks.len() {
            return Err(Refusal::new(format!("no PCB {pcb_no}")));
        }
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
        let mut sys = self.sys.lock().unwrap();
        let ssa_copy: Vec<Vec<u8>> = if pcb_no == 0 { vec![] } else { areas.iter().skip(1).cloned().collect() };
        let ssa_refs: Vec<&[u8]> = ssa_copy.iter().map(|v| v.as_slice()).collect();
        let result = loop {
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
            );
            match r {
                Ok(None) if s.cancelled.load(Ordering::Acquire) => break Err(Refusal::new("the program's client went away while its call waited for a lock")),
                Ok(None) => {
                    // Wait for a change of the lock table, then run the call again.
                    match deadline {
                        None => sys = self.changed.wait(sys).unwrap(),
                        Some(d) => {
                            let now = Instant::now();
                            if now >= d {
                                let limit = self.lock_timeout.unwrap_or_default();
                                let p = s.prog.as_mut().expect("a scheduled program");
                                p.lock_wait_expired(&mut sys);
                                break Ok(Called {
                                    status: Status::OK,
                                    abend: p.abend_code().map(String::from),
                                    frozen: sys.frozen().is_some(),
                                    error: Some(format!("a lock was not granted within the lock wait limit ({} ms): abnormal end U3310", limit.as_millis())),
                                    observed: None,
                                    io_used: 0,
                                    updates: vec![],
                                });
                            }
                            sys = self.changed.wait_timeout(sys, d - now).unwrap().0;
                        }
                    }
                }
                other => break other.map(|c| c.expect("a call that did not wait")),
            }
        };
        if tagged && let Some(p) = s.prog.as_mut() {
            p.clear_commit_tag();
        }
        drop(sys);
        self.changed.notify_all();
        if tagged && self.abort_at.as_deref() == Some("after-commit") && result.as_ref().is_ok_and(|c| c.abend.is_none()) {
            std::process::abort();
        }
        result
    }

    #[allow(clippy::type_complexity)]
    fn attempt(
        &self,
        sys: &mut MutexGuard<'_, System>,
        s: &mut Scheduled,
        func: &[u8],
        pcb_no: usize,
        run: &mut dyn FnMut(&mut Program, &mut System, &mut [u8]) -> Status,
        ssas: &[&[u8]],
    ) -> Result<Option<Called>, Refusal> {
        let Some(p) = s.prog.as_mut() else { return Err(Refusal::new("no program scheduled")) };
        if pcb_no >= s.masks.len() {
            return Err(Refusal::new(format!("no PCB {pcb_no}")));
        }
        let generation = sys.locks.generation;
        let st = run(p, sys, &mut s.masks[pcb_no]);
        if st == Status::WAIT {
            // A request that waits may still have changed the lock table (a deadlock victim
            // chosen, its PCB's positional locks given up): wake the waiting calls then.
            if sys.locks.generation != generation {
                self.changed.notify_all();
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
        let mut sys = self.sys.lock().unwrap();
        let r = if end { s.prog.take().unwrap().terminate(&mut sys) } else { p.sync_point(&mut sys) };
        if self.abort_at.as_deref() == Some("after-commit") && r.is_ok() {
            std::process::abort();
        }
        let out = r.map_err(|e| {
            let frozen = sys.frozen().is_some();
            let retryable = matches!(&e, oliviadb_dli::Error::Engine(x) if x.is_retryable()) || frozen;
            Refusal { error: format!("the unit of work was not committed (it is backed out): {e}"), retryable, frozen }
        });
        self.announce(&sys);
        drop(sys);
        self.changed.notify_all();
        out
    }

    /// A call site's layout for the next call of `s` through PCB `pcb_no` (1: the PSB's first
    /// database PCB, as DLI_CALL numbers them): registered in the PCB's database, recorded by
    /// the next call's writes of its node type ([`oliviadb_dli::Program::call_layout`]). Its
    /// local number. A program registers at most [`MAX_CALL_LAYOUTS`] different layouts.
    pub fn call_layout(&self, s: &mut Scheduled, pcb_no: usize, json: &str, variant: Option<u32>) -> Result<u32, Refusal> {
        if pcb_no == 0 || pcb_no >= s.masks.len() {
            return Err(Refusal::new(format!("no database PCB {pcb_no}")));
        }
        let Some(p) = s.prog.as_mut() else { return Err(Refusal::new("no program scheduled")) };
        let mut sys = self.sys.lock().unwrap();
        let n = p.call_layout(&mut sys, pcb_no - 1, json, variant).map_err(|e| Refusal::new(format!("layout: {e}")))?;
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
        let Some(p) = s.prog.as_mut() else { return Err(Refusal::new("no program scheduled")) };
        p.backout(&mut self.sys.lock().unwrap());
        self.changed.notify_all();
        Ok(())
    }

    /// The client of a program went away while one of its calls may be waiting for a lock:
    /// the call gives up (refused) and the program is backed out when it is dropped.
    pub fn cancel(&self, token: &Arc<AtomicBool>) {
        token.store(true, Ordering::Release);
        let _guard = self.sys.lock().unwrap();
        self.changed.notify_all();
    }

    /// The last sequence number of session `session` that committed (0: none).
    pub fn outcome(&self, session: &str) -> Result<u64, Refusal> {
        let k = [&oliviadb_dli::system::CATALOG_NS[..], &uow_key(session)].concat();
        let sys = self.sys.lock().unwrap();
        match sys.db.get(&k, u64::MAX) {
            Ok(v) => Ok(v.filter(|v| v.len() == 8).map_or(0, |v| u64::from_be_bytes(v.try_into().unwrap()))),
            Err(e) => Err(Refusal { error: e.to_string(), retryable: e.is_retryable(), frozen: false }),
        }
    }
}

impl Scheduled {
    /// The program (its PCBs, runtime, abend code).
    pub fn program(&self) -> Option<&Program> {
        self.prog.as_ref()
    }

    /// What [`Engine::cancel`] takes to stop a waiting call of this program.
    pub fn cancel_token(&self) -> Arc<AtomicBool> {
        self.cancelled.clone()
    }

    /// Whether the program is still scheduled (a normal end takes it).
    pub fn is_scheduled(&self) -> bool {
        self.prog.is_some()
    }
}

impl Drop for Scheduled {
    fn drop(&mut self) {
        if let Some(mut p) = self.prog.take() {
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
    [b"uow:".as_slice(), session.as_bytes()].concat()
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
