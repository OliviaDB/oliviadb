// SPDX-License-Identifier: Apache-2.0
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
use oliviadb_dli::{Runtime, System};
use oliviadb_dli_serve::{Called, Engine, Refusal, Scheduled};
use std::io::{BufReader, Read};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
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
    /// Listen on an address other hosts can reach. The protocol has no authentication, so
    /// [`start`] refuses such an address without this.
    pub allow_remote_unauthenticated: bool,
    /// Take `unfreeze`, `pitr_begin` and a reset of the statistics over TCP too, where nothing
    /// says who asks. Without it they are taken from the server's own user on [`Config::local`]
    /// only. Goes away in 0.8.0.
    pub tcp_admin: bool,
    /// The one directory `pitr_begin` may make a baseline in; `None`: `pitr_begin` is refused.
    pub pitr_dir: Option<PathBuf>,
    /// Whether to listen on TCP at all. `oliviadb serve --local` without `--listen` does not:
    /// the TCP protocol has no authentication, and the socket's peer check would be passed by.
    pub tcp: bool,
    /// Open TCP connections at most; one more is told so and closed.
    pub max_connections: usize,
    /// How long a new TCP connection has to send its first request.
    pub first_request_timeout: Duration,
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
    /// The Unix socket of the local call path (`crate::local`): programs on this node
    /// attach there and call through shared memory.
    pub local: Option<PathBuf>,
    /// Who may attach on the local socket besides the server's own user: user ids, and a
    /// group whose members may attach (the socket, the slot directory and the slots are then
    /// given to that group, else they are the server user's alone).
    pub local_allow: Vec<u32>,
    pub local_group: Option<u32>,
    /// The installation's randomizing routines: (module name as RMNAME= gives it, or `*`
    /// for every module not named; shared library exporting `oliviadb_randomizer`,
    /// [`crate::rmlib`], or `OLVHASH1` for OliviaDB's own). A DBD whose module is in neither
    /// is refused when its database is first used.
    pub randomizers: Vec<(String, PathBuf)>,
    /// The block cache of the stores, in bytes (`--cache-mb`); `None`: the engine's default.
    pub cache_bytes: Option<usize>,
}

impl Config {
    pub fn new(store: PathBuf) -> Config {
        Config {
            store,
            libs: vec![],
            maps: vec![],
            listen: "127.0.0.1:0".into(),
            tcp: true,
            allow_remote_unauthenticated: false,
            tcp_admin: false,
            pitr_dir: None,
            max_connections: 1024,
            first_request_timeout: Duration::from_secs(60),
            runtime: Runtime::EBCDIC,
            lock_wait: Duration::from_secs(30),
            vfs: None,
            schema: None,
            staging: false,
            audit: None,
            local: None,
            local_allow: vec![],
            local_group: None,
            randomizers: vec![],
            cache_bytes: None,
        }
    }
}

pub(crate) struct Shared {
    /// The DL/I engine (the system, its programs and locks).
    pub(crate) engine: Arc<Engine>,
    pub(crate) rt: Runtime,
    pub(crate) lock_wait: Duration,
    pub(crate) tcp_admin: bool,
    pub(crate) pitr_dir: Option<PathBuf>,
    /// Identifies this run of the server: a client that sees another one knows the server
    /// restarted (its program, positions and unit of work are gone).
    pub(crate) instance: String,
    /// The run as a number (in the call slots' header; no slots off Unix).
    #[cfg_attr(not(unix), allow(dead_code))]
    pub(crate) epoch: u64,
    started: Instant,
    open_millis: u64,
    pub(crate) sessions: AtomicU64,
}

pub struct Server {
    /// Where TCP is served; port 0 when it is not ([`Config::tcp`]).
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
        self.shared.engine.with_system(f)
    }
}

/// Open the system and listen; connections are served on threads of their own.
pub fn start(cfg: &Config) -> Result<Server, String> {
    let t0 = Instant::now();
    // Before anything is opened; the addresses checked here are the ones bound below.
    let tcp = cfg.tcp.then(|| listen_addresses(cfg)).transpose()?;
    if cfg.vfs.is_none() {
        for tree in std::iter::once(&cfg.store).chain(cfg.maps.iter().map(|(_, p)| p)) {
            crate::backup::refuse_loss_of_tree(tree)?;
        }
    }
    let mut sys = System::open(
        cfg.vfs.clone().unwrap_or_else(OsVfs::arc),
        cfg.store.to_str().ok_or("store path not UTF-8")?,
        oliviadb_dli::store_options(cfg.cache_bytes),
    )
    .map_err(|e| e.to_string())?;
    for (name, lib) in &cfg.randomizers {
        // OLVHASH1 names OliviaDB's own module (`--randomizer '*=OLVHASH1'`: the installation
        // accepts OliviaDB's order for every module it has not registered).
        crate::rmlib::register(&mut sys, name, lib).map_err(|e| format!("--randomizer {name}: {e}"))?;
    }
    let opts = oliviadb_dli_serve::Options {
        libraries: cfg.libs.clone(),
        lock_timeout: None,
        schema: cfg.schema.clone(),
        staging: cfg.staging,
        audit: cfg.audit.clone(),
        abort_at: std::env::var("OLIVIADB_SERVE_ABORT").ok(),
        record_prefetch_bytes: None,
        pattern_bytes: None,
    };
    let engine = Engine::new(sys, opts)?;
    for (d, p) in &cfg.maps {
        let p = p.to_str().ok_or("path not UTF-8")?;
        engine.with_system(|sys| sys.map_database(d, p)).map_err(|e| e.to_string())?;
    }
    if engine.with_system(|sys| sys.damage_noted()) {
        eprintln!("oliviadb serve: warning: {}", oliviadb_dli::check::DAMAGE_WARNING);
    }
    for line in engine.with_system(oliviadb_dli::check::stale_unit_warnings) {
        eprintln!("oliviadb serve: warning: {line}");
    }
    let open_millis = t0.elapsed().as_millis() as u64;
    let mut addr = SocketAddr::from(([127, 0, 0, 1], 0));
    let mut listener = None;
    let mut remote = false;
    if let Some((addrs, r)) = tcp {
        let l = TcpListener::bind(&addrs[..]).map_err(|e| format!("{}: {e}", cfg.listen))?;
        addr = l.local_addr().map_err(|e| e.to_string())?;
        (listener, remote) = (Some(l), r);
    }
    if remote {
        eprintln!(
            "oliviadb serve WARNING: listening on {addr} without authentication: whoever reaches this address can read and change every database (--allow-remote-unauthenticated)"
        );
    }
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let instance = format!("{nanos:x}-{}", std::process::id());
    let shared = Arc::new(Shared {
        engine,
        rt: cfg.runtime,
        lock_wait: cfg.lock_wait,
        tcp_admin: cfg.tcp_admin,
        pitr_dir: match &cfg.pitr_dir {
            Some(d) => Some(std::fs::canonicalize(d).map_err(|e| format!("--pitr-dir {}: {e}", d.display()))?),
            None => None,
        },
        instance: instance.clone(),
        epoch: nanos as u64,
        started: Instant::now(),
        open_millis,
        sessions: AtomicU64::new(0),
    });
    if let Some(p) = &cfg.local {
        crate::local::start(shared.clone(), p, crate::local::Access { allow: cfg.local_allow.clone(), group: cfg.local_group })?;
    }
    let sh = shared.clone();
    let (max, first) = (cfg.max_connections, cfg.first_request_timeout);
    let open = Arc::new(AtomicUsize::new(0));
    let accept = move |listener: TcpListener| {
        for c in listener.incoming() {
            let Ok(mut c) = c else { continue };
            if open.load(Ordering::Relaxed) >= max {
                // Short enough to fit the socket's buffer: the accept loop does not wait.
                let _ = wire::send(&mut c, &refused(format!("the server has {max} connections open (--max-connections)"), true, false));
                let _ = c.shutdown(Shutdown::Write);
                continue;
            }
            open.fetch_add(1, Ordering::Relaxed);
            let held = Held(open.clone());
            let sh = sh.clone();
            // A thread that cannot be started drops the connection; the server goes on.
            let _ = std::thread::Builder::new().spawn(move || {
                let _held = held;
                sh.sessions.fetch_add(1, Ordering::Relaxed);
                let _ = connection(&sh, c, first);
                sh.sessions.fetch_sub(1, Ordering::Relaxed);
            });
        }
    };
    if let Some(l) = listener {
        std::thread::spawn(move || accept(l));
    }
    Ok(Server { addr, instance, open_millis, shared })
}

/// The freeze as an answer says it; the file names of its detail only to the operator.
fn freeze_json(f: Option<oliviadb_core::Freeze>, operator: bool) -> Json {
    match f {
        None => Json::Null,
        Some(f) => {
            let detail = match oliviadb_core::error::without_files(&f.detail) {
                Some(said) if !operator => said,
                _ => f.detail,
            };
            obj([("kind", s(f.kind.as_str())), ("detail", s(detail)), ("at_millis", s(f.at_millis.to_string())), ("errors", Json::Int(f.count as i64))])
        }
    }
}

pub(crate) fn refused(error: String, retryable: bool, frozen: bool) -> Json {
    obj([("ok", Json::Bool(false)), ("error", s(error)), ("retryable", Json::Bool(retryable)), ("frozen", Json::Bool(frozen))])
}

pub(crate) struct Session {
    pub(crate) id: String,
    pub(crate) prog: Option<Scheduled>,
    /// The session may make the operator's requests.
    pub(crate) admin: bool,
}

impl Session {
    pub(crate) fn new(id: String) -> Session {
        Session { id, prog: None, admin: false }
    }
}

/// The addresses `listen` names, and whether another host can reach one of them; refused
/// then unless the configuration allows it.
fn listen_addresses(cfg: &Config) -> Result<(Vec<SocketAddr>, bool), String> {
    let addrs: Vec<SocketAddr> = cfg.listen.to_socket_addrs().map_err(|e| format!("{}: {e}", cfg.listen))?.collect();
    let remote = addrs.iter().map(|a| a.ip()).find(|a| !a.to_canonical().is_loopback());
    if let Some(a) = remote
        && !cfg.allow_remote_unauthenticated
    {
        return Err(format!(
            "--listen {}: {} is not a loopback address, and the protocol of `oliviadb serve` has no authentication; programs on other machines connect to oliviadb-server (its dli.programs, with keys and TLS), or give --allow-remote-unauthenticated to listen there anyway",
            cfg.listen, a
        ));
    }
    Ok((addrs, remote.is_some()))
}

/// A connection's place among [`Config::max_connections`].
struct Held(Arc<AtomicUsize>);

impl Drop for Held {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// The socket as the requests are read from it: until the first one has arrived, reading ends
/// at `deadline`, however the bytes trickle in.
struct Deadline {
    c: TcpStream,
    deadline: Option<Instant>,
}

impl Read for Deadline {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if let Some(d) = self.deadline {
            let left = d.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(std::io::ErrorKind::TimedOut.into());
            }
            self.c.set_read_timeout(Some(left))?;
        }
        self.c.read(buf)
    }
}

/// Tell the client why its connection ends. What it is still sending is read and dropped for
/// a moment: closing with unread input would reset the connection and lose the answer.
fn close_with(w: &mut TcpStream, error: String) {
    if wire::send(w, &refused(error, false, false)).is_err() || w.shutdown(Shutdown::Write).is_err() {
        return;
    }
    let until = Instant::now() + Duration::from_secs(1);
    let mut buf = [0; 64 * 1024];
    let _ = w.set_read_timeout(Some(Duration::from_millis(100)));
    while Instant::now() < until && matches!(w.read(&mut buf), Ok(n) if n > 0) {}
}

fn connection(sh: &Shared, c: TcpStream, first_request_timeout: Duration) -> std::io::Result<()> {
    c.set_nodelay(true)?;
    let mut r = BufReader::new(Deadline { c: c.try_clone()?, deadline: Instant::now().checked_add(first_request_timeout) });
    let mut w = c;
    let mut ses = Session::new(String::new());
    ses.admin = sh.tcp_admin;
    loop {
        let req = match wire::recv_request(&mut r) {
            Ok(Some(req)) => req,
            Ok(None) => break,
            Err(e) => {
                if matches!(e.kind(), std::io::ErrorKind::FileTooLarge | std::io::ErrorKind::InvalidData) {
                    // The unit of work is backed out and its locks released before the wait.
                    ses.prog = None;
                    let said = if e.kind() == std::io::ErrorKind::InvalidData { format!("the request line is not valid JSON: {e}") } else { e.to_string() };
                    close_with(&mut w, said);
                }
                return Err(e);
            }
        };
        if r.get_mut().deadline.take().is_some() {
            r.get_ref().c.set_read_timeout(None)?;
        }
        let resp = handle(sh, &mut ses, &req);
        wire::send(&mut w, &resp)?;
    }
    // The client went away: dropping its program backs its unit of work out and releases
    // its locks.
    Ok(())
}

/// How an operator's request is made, told to whoever makes it another way.
#[cfg(unix)]
const OPERATOR_PATH: &str = "it is taken from the server's own user on the local socket (`--server unix:SOCKET`, the server started with `--local SOCKET`), or over TCP, which has no authentication, from a server started with --tcp-admin (until 0.8.0)";
#[cfg(not(unix))]
const OPERATOR_PATH: &str = "there is no Unix socket here: it is taken from a server started with --tcp-admin (until 0.8.0); without it, restart the server to lift a freeze and take a baseline with `pitr begin --store` while it is stopped";

/// Whether a baseline may be made at `out`: a new directory below `root` (`--pitr-dir`,
/// canonical), reached without `..` or a link that leads out of it.
fn baseline_place(root: Option<&Path>, out: &Path) -> Result<(), String> {
    let Some(root) = root else {
        return Err("this server takes no baseline: start it with --pitr-dir DIR, the directory baselines may be made in".into());
    };
    let outside = || format!("{}: a baseline is made only below --pitr-dir {}", out.display(), root.display());
    if !out.is_absolute() || out.components().any(|c| c == Component::ParentDir) {
        return Err(outside());
    }
    // The directory itself is new (the baseline refuses an existing one, a link included).
    let parent = out.parent().and_then(|p| std::fs::canonicalize(p).ok()).ok_or_else(outside)?;
    if out.file_name().is_none() || !parent.starts_with(root) {
        return Err(outside());
    }
    Ok(())
}

pub(crate) fn refusal(r: Refusal) -> Json {
    refused(r.error, r.retryable, r.frozen)
}

pub(crate) fn handle(sh: &Shared, ses: &mut Session, req: &Json) -> Json {
    let op = req.get("op").and_then(|v| v.as_str()).unwrap_or("");
    let ok = |mut kv: Vec<(&str, Json)>| {
        kv.push(("ok", Json::Bool(true)));
        Json::Obj(kv.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
    };
    let reset = op == "stats" && req.get("reset").and_then(|v| v.as_bool()) == Some(true);
    if (reset || matches!(op, "unfreeze" | "pitr_begin")) && !ses.admin {
        let what = if reset { "a reset of the statistics" } else { op };
        return refused(format!("{what} is an operator's request: {OPERATOR_PATH}"), false, false);
    }
    match op {
        "hello" => {
            ses.id = req.get("session").and_then(|v| v.as_str()).unwrap_or("").to_string();
            ok(vec![("instance", s(sh.instance.clone())), ("pid", Json::Int(std::process::id() as i64))])
        }
        "status" => {
            let (frozen, version) = sh.engine.with_system(|sys| (freeze_json(sys.frozen(), ses.admin), sys.db.last_ts().to_string()));
            ok(vec![
                ("instance", s(sh.instance.clone())),
                ("frozen", frozen),
                ("version", s(version)),
                ("uptime_ms", Json::Int(sh.started.elapsed().as_millis() as i64)),
                ("open_ms", Json::Int(sh.open_millis as i64)),
                ("sessions", Json::Int(sh.sessions.load(Ordering::Relaxed) as i64)),
            ])
        }
        "stats" => sh.engine.with_system(|sys| {
            let mut j = sys.stats.snapshot().to_json();
            let (hits, misses) = sys.db.cache_stats();
            if let Json::Obj(m) = &mut j {
                m.insert("block_cache".into(), obj([("hits", Json::Int(hits as i64)), ("misses", Json::Int(misses as i64))]));
                m.insert("frozen".into(), freeze_json(sys.frozen(), ses.admin));
                m.insert("ok".into(), Json::Bool(true));
            }
            if reset {
                sys.stats.reset();
            }
            j
        }),
        "unfreeze" => match sh.engine.with_system(|sys| sys.clear_freeze()) {
            Ok(f) => {
                sh.engine.freeze_cleared();
                eprintln!("oliviadb serve: write freeze cleared by the operator");
                ok(vec![("cleared", freeze_json(f, true))])
            }
            Err(e) => refused(format!("the stores could not be reopened, the freeze stays: {e}"), true, true),
        },
        // A baseline of point-in-time recovery of the running system (`oliviadb pitr begin
        // --server ADDR --out DIR`, issue 293): the directory is on the server's host.
        "pitr_begin" => {
            let out = req.get("out").and_then(|v| v.as_str()).unwrap_or("").to_string();
            if let Err(e) = baseline_place(sh.pitr_dir.as_deref(), Path::new(&out)) {
                return refused(e, false, false);
            }
            let r = sh.engine.with_system(|sys| {
                if sys.frozen().is_some() {
                    return Err("writes are frozen; clear the freeze first".to_string());
                }
                let (dirs, maps, trees) = sys.pitr_trees().map_err(|e| e.to_string())?;
                let count = trees.len();
                crate::pitr::begin_online_dli(&dirs, maps, trees, Path::new(&out)).map(|v| (v, count))
            });
            match r {
                Ok((v, n)) => ok(vec![("version", s(v.to_string())), ("trees", Json::Int(n as i64))]),
                Err(e) => refused(e, false, false),
            }
        }
        "outcome" => {
            let id = req.get("session").and_then(|v| v.as_str()).unwrap_or(&ses.id).to_string();
            match sh.engine.outcome(&id, Some(&id)) {
                Ok(n) => ok(vec![("last_committed", s(n.to_string()))]),
                Err(r) => refusal(r),
            }
        }
        "schedule" => {
            let psb = req.get("psb").and_then(|v| v.as_str()).unwrap_or("");
            // A program scheduled before on this session is backed out (dropped).
            ses.prog = None;
            match sh.engine.schedule(psb, sh.rt, oliviadb_dli_serve::Batch::default()) {
                Ok(p) => {
                    let mut extra = vec![];
                    if let Some((name, mode)) = &p.profile {
                        extra.push(("profile", s(name.clone())));
                        extra.push(("mode", s(*mode)));
                    }
                    let prog = p.program().expect("scheduled");
                    let pcbs = (0..prog.pcb_count())
                        .map(|i| obj([("number", Json::Int(i as i64 + 1)), ("dbd", s(prog.pcb_def(i).map_or(String::new(), |d| d.dbd.clone())))]))
                        .collect();
                    extra.push(("pcbs", Json::Arr(pcbs)));
                    // The masks as the program starts ([0] the I/O PCB), for clients that keep
                    // them in their own storage (the C ABI's local client).
                    extra.push(("masks", Json::Arr(p.masks.iter().map(|m| s(wire::hex(m))).collect())));
                    ses.prog = Some(p);
                    ok(extra)
                }
                Err(r) => refusal(r),
            }
        }
        "call" => call(sh, ses, req),
        "sync" | "term" => {
            let Some(p) = ses.prog.as_mut() else { return refused("no program scheduled".into(), false, false) };
            let seq: u64 = req.get("seq").and_then(|v| v.as_str()).and_then(|v| v.parse().ok()).unwrap_or(0);
            let r = sh.engine.commit(p, op == "term", Some((&ses.id, seq)));
            if op == "term" {
                ses.prog = None;
            }
            match r {
                Ok(()) => ok(vec![("committed", s(seq.to_string()))]),
                Err(r) => refusal(r),
            }
        }
        "rollback" => match ses.prog.as_mut() {
            Some(p) => match sh.engine.backout(p) {
                Ok(()) => ok(vec![]),
                Err(r) => refusal(r),
            },
            None => refused("no program scheduled".into(), false, false),
        },
        _ => refused(format!("unknown request {op:?}"), false, false),
    }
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
                    ("mask", s(wire::hex(&ses.prog.as_ref().expect("scheduled").masks[pcb_no as usize]))),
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

/// One attempt of a DL/I call of the session's program on PCB `pcb_no` (0: the I/O PCB),
/// the function code as text: `Ok(None)` when it has to wait for a lock (nothing changed;
/// try again), `Err` a refusal.
pub(crate) fn call_once(sh: &Shared, ses: &mut Session, func: &str, pcb_no: usize, io: &mut [u8], ssas: &[&[u8]]) -> Result<Option<Called>, Json> {
    let Some(p) = ses.prog.as_mut() else { return Err(refused("no program scheduled".into(), false, false)) };
    let mut fbytes: Vec<u8> = func.bytes().collect();
    fbytes.resize(4, b' ');
    let fbytes = sh.rt.charset.encode(&fbytes);
    sh.engine.try_call(p, &fbytes, pcb_no, io, ssas).map_err(refusal)
}
