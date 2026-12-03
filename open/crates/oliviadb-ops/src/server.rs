// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! The DL/I server process (`oliviadb serve`, docs/operations.md): one DL/I system, programs
//! scheduled by clients over TCP ([`crate::wire`]), one program per connection.
//!
//! What a death costs (docs/operations.md, "When the server process dies"):
//!
//! * A client that goes away: its unit of work is backed out and its locks are released;
//!   the server and the other programs go on.
//! * The server that dies: nothing acknowledged is lost (a sync point is acknowledged after
//!   its commit is synced). Every unit of work in flight is rolled back (its changes were
//!   only in the server's memory). Each sync point that commits records the client
//!   session's sequence number in the same atomic commit, so a client whose sync point
//!   went unanswered asks the restarted server (`outcome`) whether it committed.
//!
//! Test hooks: `OLIVIADB_SERVE_ABORT=before-commit|after-commit` ends the process (abort, as
//! a crash) at the next sync point before its commit, or after it and before the answer.

use crate::wire::{self, obj, s};
use oliviadb_core::json::Json;
use oliviadb_core::vfs::OsVfs;
use oliviadb_dli::enforce::{self, Narrowed};
use oliviadb_dli::{PcbRef, Program, Runtime, Status, System};
use std::io::BufReader;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone)]
pub struct Config {
    /// The system's directory (store 0).
    pub store: PathBuf,
    /// Directories of DBD and PSB sources.
    pub libs: Vec<PathBuf>,
    /// Databases kept in stores of their own: (DBD, directory).
    pub maps: Vec<(String, PathBuf)>,
    pub listen: String,
    pub runtime: Runtime,
    /// How long a call waits for a lock before it is refused (retryable).
    pub lock_wait: Duration,
    /// The file system (default: the operating system's; tests inject faults with the
    /// simulator's).
    pub vfs: Option<Arc<dyn oliviadb_core::vfs::Vfs>>,
    /// Access profiles of programs (`spec/schema.md` 6): a program whose PSB has a
    /// profile runs under the PSB narrowed by it ([`oliviadb_dli::enforce`]).
    pub schema: Option<oliviadb_schema::Schema>,
    /// A staging server: profiles in observe mode are honoured (the program runs under its
    /// whole PSB, what the profile would refuse is recorded) and a program without a
    /// profile is scheduled and recorded. A production server refuses to start with a
    /// profile in observe mode and schedules no program without a profile.
    pub staging: bool,
    /// Where observe records go (JSON lines; standard error without it).
    pub audit: Option<PathBuf>,
    /// The Unix socket of the local call path ([`crate::local`]): programs on this node
    /// attach there and call through shared memory.
    pub local: Option<PathBuf>,
    /// The installation's randomizing routines: (module name as RMNAME= gives it, or `*`
    /// for every module not named; shared library exporting `oliviadb_randomizer`,
    /// [`crate::rmlib`]).
    pub randomizers: Vec<(String, PathBuf)>,
}

impl Config {
    pub fn new(store: PathBuf) -> Config {
        Config {
            store,
            libs: vec![],
            maps: vec![],
            listen: "127.0.0.1:0".into(),
            runtime: Runtime::EBCDIC,
            lock_wait: Duration::from_secs(30),
            vfs: None,
            schema: None,
            staging: false,
            audit: None,
            local: None,
            randomizers: vec![],
        }
    }
}

pub(crate) struct Shared {
    pub(crate) sys: Mutex<System>,
    pub(crate) rt: Runtime,
    pub(crate) lock_wait: Duration,
    /// Identifies this run of the server: a client that sees another one knows the server
    /// restarted (its program, positions and unit of work are gone).
    pub(crate) instance: String,
    /// The run as a number (in the call slots' header).
    pub(crate) epoch: u64,
    started: Instant,
    open_millis: u64,
    announced: AtomicBool,
    pub(crate) sessions: AtomicU64,
    abort: Option<String>,
    /// Programs' PSBs under their profiles, by PSB name (`None`: no profiles).
    profiles: Option<std::collections::HashMap<String, Arc<Narrowed>>>,
    staging: bool,
    audit: Option<Mutex<std::fs::File>>,
}

impl Shared {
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
}

pub struct Server {
    pub addr: SocketAddr,
    pub instance: String,
    /// Milliseconds the system took to open (manifests read, logs replayed, interrupted
    /// multi-store commits finished).
    pub open_millis: u64,
    shared: Arc<Shared>,
}

impl Server {
    /// A view of the system (tests, the embedding process).
    pub fn with_system<T>(&self, f: impl FnOnce(&mut System) -> T) -> T {
        f(&mut self.shared.sys.lock().unwrap())
    }
}

/// Open the system and listen; connections are served on threads of their own.
pub fn start(cfg: &Config) -> Result<Server, String> {
    let t0 = Instant::now();
    let mut sys =
        System::open(cfg.vfs.clone().unwrap_or_else(OsVfs::arc), cfg.store.to_str().ok_or("store path not UTF-8")?, oliviadb_core::Options::default())
            .map_err(|e| e.to_string())?;
    for (name, lib) in &cfg.randomizers {
        let r = crate::rmlib::load(lib).map_err(|e| format!("--randomizer {name}: {e}"))?;
        sys.randomizers.register(name, r);
    }
    for l in &cfg.libs {
        sys.load_library(l).map_err(|e| e.to_string())?;
    }
    for (d, p) in &cfg.maps {
        sys.map_database(d, p.to_str().ok_or("path not UTF-8")?).map_err(|e| e.to_string())?;
    }
    let profiles = match &cfg.schema {
        Some(sc) => Some(program_profiles(&mut sys, sc, cfg.staging)?),
        None => None,
    };
    let audit = match &cfg.audit {
        Some(p) => Some(Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(p).map_err(|e| format!("{}: {e}", p.display()))?)),
        None => None,
    };
    let open_millis = t0.elapsed().as_millis() as u64;
    let listener = TcpListener::bind(&cfg.listen).map_err(|e| format!("{}: {e}", cfg.listen))?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let instance = format!("{nanos:x}-{}", std::process::id());
    let shared = Arc::new(Shared {
        sys: Mutex::new(sys),
        rt: cfg.runtime,
        lock_wait: cfg.lock_wait,
        instance: instance.clone(),
        epoch: nanos as u64,
        started: Instant::now(),
        open_millis,
        announced: AtomicBool::new(false),
        sessions: AtomicU64::new(0),
        abort: std::env::var("OLIVIADB_SERVE_ABORT").ok(),
        profiles,
        staging: cfg.staging,
        audit,
    });
    if let Some(p) = &cfg.local {
        crate::local::start(shared.clone(), p)?;
    }
    let sh = shared.clone();
    std::thread::spawn(move || {
        for c in listener.incoming() {
            let Ok(c) = c else { continue };
            let sh = sh.clone();
            std::thread::spawn(move || {
                sh.sessions.fetch_add(1, Ordering::Relaxed);
                let _ = connection(&sh, c);
                sh.sessions.fetch_sub(1, Ordering::Relaxed);
            });
        }
    });
    Ok(Server { addr, instance, open_millis, shared })
}

/// The PSB of every program profile of `sc`, narrowed by it. Loud about whatever a
/// profile asks that the DL/I call path cannot enforce.
fn program_profiles(sys: &mut System, sc: &oliviadb_schema::Schema, staging: bool) -> Result<std::collections::HashMap<String, Arc<Narrowed>>, String> {
    let mut out = std::collections::HashMap::new();
    for p in sc.profiles.iter().filter(|p| p.kind == oliviadb_schema::ir::PrincipalKind::Program) {
        if p.observe && !staging {
            return Err(format!("profile {} is in observe mode, which a production server refuses (--environment staging)", p.name));
        }
        let psb = sys.need_psb(&p.id).map_err(|e| format!("profile {}: {e}", p.name))?;
        let mut dbds = std::collections::HashMap::new();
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

fn freeze_json(f: Option<oliviadb_core::Freeze>) -> Json {
    match f {
        None => Json::Null,
        Some(f) => {
            obj([("kind", s(f.kind.as_str())), ("detail", s(f.detail)), ("at_millis", s(f.at_millis.to_string())), ("errors", Json::Int(f.count as i64))])
        }
    }
}

pub(crate) fn refused(error: String, retryable: bool, frozen: bool) -> Json {
    obj([("ok", Json::Bool(false)), ("error", s(error)), ("retryable", Json::Bool(retryable)), ("frozen", Json::Bool(frozen))])
}

fn engine_retryable(e: &oliviadb_dli::Error) -> bool {
    matches!(e, oliviadb_dli::Error::Engine(x) if x.is_retryable())
}

/// Say it loudly, once per freeze.
fn announce(sh: &Shared, sys: &System) {
    match sys.frozen() {
        Some(f) if !sh.announced.swap(true, Ordering::AcqRel) => {
            eprintln!(
                "oliviadb serve: WRITES FROZEN after a {} error: {}. Reads go on; writes get a retryable error. Check the storage (oliviadb check), then clear with oliviadb unfreeze.",
                f.kind.as_str(),
                f.detail
            );
        }
        None => sh.announced.store(false, Ordering::Release),
        _ => {}
    }
}

pub(crate) struct Session {
    pub(crate) id: String,
    pub(crate) prog: Option<Program>,
    /// The program's profile when it is in observe mode (its calls are checked after
    /// they ran under the whole PSB).
    pub(crate) observing: Option<Arc<Narrowed>>,
    /// PCB masks: [0] the I/O PCB, then the database PCBs.
    pub(crate) masks: Vec<Vec<u8>>,
}

fn connection(sh: &Shared, c: TcpStream) -> std::io::Result<()> {
    c.set_nodelay(true)?;
    let mut r = BufReader::new(c.try_clone()?);
    let mut w = c;
    let mut ses = Session { id: String::new(), prog: None, observing: None, masks: vec![] };
    while let Some(req) = wire::recv(&mut r)? {
        let resp = handle(sh, &mut ses, &req);
        wire::send(&mut w, &resp)?;
    }
    // The client went away: its unit of work is backed out, its locks released.
    if let Some(p) = ses.prog.take() {
        let mut sys = sh.sys.lock().unwrap();
        let mut p = p;
        p.backout(&mut sys);
    }
    Ok(())
}

fn uow_key(session: &str) -> Vec<u8> {
    [b"uow:".as_slice(), session.as_bytes()].concat()
}

pub(crate) fn handle(sh: &Shared, ses: &mut Session, req: &Json) -> Json {
    let op = req.get("op").and_then(|v| v.as_str()).unwrap_or("");
    let ok = |mut kv: Vec<(&str, Json)>| {
        kv.push(("ok", Json::Bool(true)));
        Json::Obj(kv.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
    };
    let mut sys = sh.sys.lock().unwrap();
    let out = match op {
        "hello" => {
            ses.id = req.get("session").and_then(|v| v.as_str()).unwrap_or("").to_string();
            ok(vec![("instance", s(sh.instance.clone())), ("pid", Json::Int(std::process::id() as i64))])
        }
        "status" => ok(vec![
            ("instance", s(sh.instance.clone())),
            ("frozen", freeze_json(sys.frozen())),
            ("version", s(sys.db.last_ts().to_string())),
            ("uptime_ms", Json::Int(sh.started.elapsed().as_millis() as i64)),
            ("open_ms", Json::Int(sh.open_millis as i64)),
            ("sessions", Json::Int(sh.sessions.load(Ordering::Relaxed) as i64)),
        ]),
        "stats" => {
            let mut j = sys.stats.to_json();
            let (hits, misses) = sys.db.cache_stats();
            if let Json::Obj(m) = &mut j {
                m.insert("block_cache".into(), obj([("hits", Json::Int(hits as i64)), ("misses", Json::Int(misses as i64))]));
                m.insert("frozen".into(), freeze_json(sys.frozen()));
                m.insert("ok".into(), Json::Bool(true));
            }
            if req.get("reset").and_then(|v| v.as_bool()) == Some(true) {
                sys.stats.reset();
            }
            j
        }
        "unfreeze" => match sys.clear_freeze() {
            Ok(f) => {
                sh.announced.store(false, Ordering::Release);
                eprintln!("oliviadb serve: write freeze cleared by the operator");
                ok(vec![("cleared", freeze_json(f))])
            }
            Err(e) => refused(format!("the stores could not be reopened, the freeze stays: {e}"), true, true),
        },
        "outcome" => {
            let id = req.get("session").and_then(|v| v.as_str()).unwrap_or(&ses.id).to_string();
            let k = [&[0u8, 0][..], &uow_key(&id)].concat();
            match sys.db.get(&k, u64::MAX) {
                Ok(v) => {
                    let n = v.filter(|v| v.len() == 8).map_or(0, |v| u64::from_be_bytes(v.try_into().unwrap()));
                    ok(vec![("last_committed", s(n.to_string()))])
                }
                Err(e) => refused(e.to_string(), e.is_retryable(), false),
            }
        }
        "schedule" => {
            let psb = req.get("psb").and_then(|v| v.as_str()).unwrap_or("");
            if let Some(mut p) = ses.prog.take() {
                p.backout(&mut sys);
            }
            ses.observing = None;
            let mut extra = vec![];
            let scheduled = match sh.profiles.as_ref().map(|m| m.get(psb).cloned()) {
                None => sys.schedule(psb, sh.rt),
                Some(Some(n)) if n.observe => {
                    extra = vec![("profile", s(n.profile.clone())), ("mode", s("observe"))];
                    ses.observing = Some(n);
                    sys.schedule(psb, sh.rt)
                }
                Some(Some(n)) => {
                    extra = vec![("profile", s(n.profile.clone())), ("mode", s("enforce"))];
                    sys.schedule_psb(Arc::new(n.psb.clone()), sh.rt)
                }
                Some(None) if sh.staging => {
                    sh.record(obj([
                        ("observe", Json::Bool(true)),
                        ("profile", Json::Null),
                        ("principal", s(psb)),
                        ("reason", s(format!("program {psb} has no profile"))),
                    ]));
                    sys.schedule(psb, sh.rt)
                }
                Some(None) => {
                    return refused(format!("program {psb} has no access profile; a production server schedules only programs with one"), false, false);
                }
            };
            match scheduled {
                Ok(p) => {
                    let mut masks = vec![vec![0u8; p.mask_len(PcbRef::Io).max(1)]];
                    p.init_mask(PcbRef::Io, &mut masks[0]);
                    let mut pcbs = vec![];
                    for i in 0..p.pcb_count() {
                        let mut m = vec![0u8; p.mask_len(PcbRef::Db(i))];
                        p.init_mask(PcbRef::Db(i), &mut m);
                        masks.push(m);
                        let d = p.pcb_def(i).map_or(String::new(), |d| d.dbd.clone());
                        pcbs.push(obj([("number", Json::Int(i as i64 + 1)), ("dbd", s(d))]));
                    }
                    ses.prog = Some(p);
                    extra.push(("pcbs", Json::Arr(pcbs)));
                    // The masks as the program starts ([0] the I/O PCB), for clients that keep
                    // them in their own storage (the C ABI's local client).
                    extra.push(("masks", Json::Arr(masks.iter().map(|m| s(wire::hex(m))).collect())));
                    ses.masks = masks;
                    ok(extra)
                }
                Err(e) => refused(e.to_string(), false, false),
            }
        }
        "call" => {
            drop(sys);
            return call(sh, ses, req);
        }
        "sync" | "term" => {
            let Some(p) = ses.prog.as_mut() else { return refused("no program scheduled".into(), false, false) };
            let seq: u64 = req.get("seq").and_then(|v| v.as_str()).and_then(|v| v.parse().ok()).unwrap_or(0);
            if seq > 0 && !ses.id.is_empty() {
                p.tag_next_commit(&uow_key(&ses.id), &seq.to_be_bytes());
            }
            if sh.abort.as_deref() == Some("before-commit") {
                std::process::abort();
            }
            let r = if op == "sync" { p.sync_point(&mut sys) } else { ses.prog.take().unwrap().terminate(&mut sys) };
            if sh.abort.as_deref() == Some("after-commit") && r.is_ok() {
                std::process::abort();
            }
            match r {
                Ok(()) => ok(vec![("committed", s(seq.to_string()))]),
                Err(e) => {
                    let frozen = sys.frozen().is_some();
                    refused(format!("the unit of work was not committed (it is backed out): {e}"), engine_retryable(&e) || frozen, frozen)
                }
            }
        }
        "rollback" => match ses.prog.as_mut() {
            Some(p) => {
                p.backout(&mut sys);
                ok(vec![])
            }
            None => refused("no program scheduled".into(), false, false),
        },
        _ => refused(format!("unknown request {op:?}"), false, false),
    };
    announce(sh, &sys);
    out
}

fn call(sh: &Shared, ses: &mut Session, req: &Json) -> Json {
    let func = req.get("func").and_then(|v| v.as_str()).unwrap_or("");
    let pcb_no = req.get("pcb").and_then(|v| v.as_int()).unwrap_or(-1);
    if pcb_no < 0 {
        return refused(format!("no PCB {pcb_no}"), false, false);
    }
    let Some(mut io) = req.get("io").and_then(|v| v.as_str()).and_then(wire::unhex) else { return refused("io is not hexadecimal".into(), false, false) };
    let mut ssas: Vec<Vec<u8>> = vec![];
    for x in req.get("ssas").and_then(|v| v.as_arr()).unwrap_or(&[]) {
        match x.as_str().and_then(wire::unhex) {
            Some(b) => ssas.push(b),
            None => return refused("an SSA is not hexadecimal".into(), false, false),
        }
    }
    let refs: Vec<&[u8]> = ssas.iter().map(|v| v.as_slice()).collect();
    let t0 = Instant::now();
    loop {
        match call_once(sh, ses, func, pcb_no as usize, &mut io, &refs) {
            Err(j) => return j,
            Ok(None) => {
                if t0.elapsed() > sh.lock_wait {
                    return refused(format!("a lock was not granted within {} ms", sh.lock_wait.as_millis()), true, false);
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            Ok(Some(c)) => {
                let mut kv = vec![
                    ("ok", Json::Bool(true)),
                    ("status", s(c.status.as_str())),
                    ("io", s(wire::hex(&io))),
                    ("mask", s(wire::hex(&ses.masks[pcb_no as usize]))),
                    ("frozen", Json::Bool(c.frozen)),
                ];
                if let Some(e) = c.error {
                    kv.push(("error", s(e)));
                }
                if let Some(o) = c.observed {
                    kv.push(("observed", s(o)));
                }
                return Json::Obj(kv.into_iter().map(|(k, v)| (k.to_string(), v)).collect());
            }
        }
    }
}

/// What a call gave (its I/O area and PCB mask are where the caller keeps them).
pub(crate) struct Called {
    pub(crate) status: Status,
    pub(crate) frozen: bool,
    pub(crate) error: Option<String>,
    pub(crate) observed: Option<String>,
}

/// One attempt of a DL/I call of the session's program on PCB `pcb_no` (0: the I/O PCB):
/// `Ok(None)` when it has to wait for a lock (nothing changed; try again), `Err` a refusal.
pub(crate) fn call_once(sh: &Shared, ses: &mut Session, func: &str, pcb_no: usize, io: &mut [u8], ssas: &[&[u8]]) -> Result<Option<Called>, Json> {
    let Some(p) = ses.prog.as_mut() else { return Err(refused("no program scheduled".into(), false, false)) };
    let mut fbytes: Vec<u8> = func.bytes().collect();
    fbytes.resize(4, b' ');
    let fbytes = sh.rt.charset.encode(&fbytes);
    if pcb_no >= ses.masks.len() {
        return Err(refused(format!("no PCB {pcb_no}"), false, false));
    }
    let pcb = if pcb_no == 0 { PcbRef::Io } else { PcbRef::Db(pcb_no - 1) };
    let mut sys = sh.sys.lock().unwrap();
    let st = p.call(&mut sys, &fbytes, pcb, &mut ses.masks[pcb_no], io, ssas);
    if st == Status::WAIT {
        return Ok(None);
    }
    // INIT DBQUERY sets the status of every DB PCB (the session keeps the masks).
    for u in p.take_mask_updates() {
        if let Some(m) = ses.masks.get_mut(u.pcb) {
            p.write_status(u.pcb, m, u.status, u.segname);
        }
    }
    let frozen = sys.frozen().is_some();
    announce(sh, &sys);
    drop(sys);
    let mut out = Called { status: st, frozen, error: p.last_error().map(|e| e.to_string()), observed: None };
    if let (Some(n), PcbRef::Db(i)) = (&ses.observing, pcb) {
        let name = |b: &[u8]| String::from_utf8_lossy(&sh.rt.charset.decode(b)).trim_end().to_string();
        let segs: Vec<String> = ssas.iter().filter(|b| b.len() >= 8).map(|b| name(&b[..8])).collect();
        let m = &ses.masks[pcb_no];
        // The segment a call found (a status that reports no segment leaves the mask's
        // name as it was).
        let found = matches!(st, Status::OK | Status::GA | Status::GK);
        let returned = m.get(20..28).map(name).filter(|x| found && !x.is_empty());
        if let Some(why) = n.observe(i, func, &segs, returned.as_deref()) {
            let dbd = p.pcb_def(i).map_or(String::new(), |d| d.dbd.clone());
            sh.record(obj([
                ("observe", Json::Bool(true)),
                ("profile", s(n.profile.clone())),
                ("purpose", n.purpose.clone().map_or(Json::Null, s)),
                ("principal", s(n.psb.name.clone())),
                ("path", s(std::iter::once(dbd).chain(segs.iter().cloned()).collect::<Vec<_>>().join("/"))),
                ("reason", s(why.clone())),
            ]));
            out.observed = Some(why);
        }
    }
    Ok(Some(out))
}
