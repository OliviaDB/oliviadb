// SPDX-License-Identifier: Apache-2.0
//! The run of one DL/I program in its region, shared by `oliviadb-dlirun` (a module loaded with
//! `dlopen`) and by an executable of `oliviadb-cobc -x` (the static library
//! `liboliviadb_dli_region`, linked into it): open the store, schedule the PSB, call the program with its PCB list,
//! commit at a normal end and back out at an abnormal one.
//!
//! Normal and abnormal end, from IBM's documentation (IMS 15.2, Application programming, "How
//! IMS protects data integrity: commit points",
//! <https://www.ibm.com/support/knowledgecenter/SSEPH2_15.2.0/com.ibm.ims152.doc.apg/ims_dataintegritycommitpoints.htm>):
//! "Except for a program that accesses Fast Path resources, normal program termination is always
//! a commit point", and when a program ends abnormally IMS backs out "all of the changes the
//! program has made to the database since the last commit point". The page does not mention the
//! return code as a condition, so none is used.
#![cfg(unix)]

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::PathBuf;

pub type OpenFn = unsafe extern "C" fn(*const c_char, c_int) -> *mut c_void;
pub type CloseFn = unsafe extern "C" fn(*mut c_void);
pub type LoadFn = unsafe extern "C" fn(*mut c_void, *const c_char) -> c_int;
pub type ScheduleFn = unsafe extern "C" fn(*mut c_void, *const c_char, c_int) -> *mut c_void;
pub type ScheduleBatchFn = unsafe extern "C" fn(*mut c_void, *const c_char, c_int, c_int, c_int) -> *mut c_void;
pub type SetPcbListFn = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;
pub type PcbCountFn = unsafe extern "C" fn(*const c_void) -> c_int;
pub type PcbAddrFn = unsafe extern "C" fn(*mut c_void, c_int) -> *mut c_void;
pub type TermFn = unsafe extern "C" fn(*mut c_void) -> c_int;
pub type AbortFn = unsafe extern "C" fn(*mut c_void);
pub type SetCurFn = unsafe extern "C" fn(*mut c_void);
pub type SetBmpFn = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;
pub type SetOnlineFn = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;
pub type IsRemoteFn = unsafe extern "C" fn(*const c_void) -> c_int;
pub type ErrFn = unsafe extern "C" fn() -> *const c_char;
pub type ReadVFn = unsafe extern "C" fn(*mut c_void, *const c_char, *mut u8, usize) -> i64;
pub type AbiFn = unsafe extern "C" fn() -> c_int;
pub type Olvhash1Fn = unsafe extern "C" fn(*mut c_void, *const c_char) -> c_int;
/// `oliviadb_randomizer2_fn` of `oliviadb_dli.h`.
pub type RandomizerFn = unsafe extern "C" fn(*mut c_void, *const c_char, *const u8, usize, *const c_void, *mut u32, *mut u32) -> c_int;
pub type RegisterFn = unsafe extern "C" fn(*mut c_void, *const c_char, RandomizerFn, *mut c_void) -> c_int;

/// The environment variable that names randomizing modules.
pub const RANDOMIZERS_ENV: &str = "OLIVIADB_DLI_RANDOMIZERS";

/// What a run needs to know besides the program.
pub struct Settings {
    /// The name messages begin with.
    pub who: String,
    pub store: String,
    /// Whether a store that is not there is created.
    pub create_store: bool,
    pub libs: Vec<PathBuf>,
    pub outs: Vec<(String, PathBuf)>,
    /// 0 EBCDIC, 1 ASCII big-endian, 2 ASCII little-endian (`oliviadb_schedule`).
    pub runtime: c_int,
    pub psb: String,
    pub bmp: bool,
    /// Module name and `OLVHASH1` or a shared library.
    pub randomizers: Vec<(String, String)>,
    /// Appended to the message about a randomizing module that is not registered.
    pub randomizer_hint: String,
}

/// The process status for a program's RETURN-CODE: its low byte, but never 0 for a code that is
/// not 0 (256, 512 would look like success).
pub fn exit_status(who: &str, rc: c_int) -> u8 {
    let low = (rc & 255) as u8;
    if low == 0 && rc != 0 {
        eprintln!("{who}: RETURN-CODE {rc} does not fit an exit status; ending with 255");
        return 255;
    }
    low
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
unsafe extern "C" {
    /// glibc's `on_exit(3)`: unlike `atexit`, the handler is given the status of `exit`.
    fn on_exit(f: extern "C" fn(c_int, *mut c_void), arg: *mut c_void) -> c_int;
}

/// `STOP RUN` with a RETURN-CODE whose low byte is 0 ends with 255, not 0. Registered after
/// [`at_exit`], so it runs first and ends the unit of work itself.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
extern "C" fn at_exit_status(status: c_int, _: *mut c_void) {
    if status == 0 || status & 255 != 0 {
        return;
    }
    let who = match FIN.try_lock() {
        Ok(g) => match g.as_ref() {
            Some(f) => f.who.clone(),
            None => return,
        },
        Err(_) => return,
    };
    at_exit();
    let code = exit_status(&who, status);
    unsafe { libc::_exit(c_int::from(code)) }
}

/// The C functions of `liboliviadb_dli` the run uses: found with `dlsym` by `oliviadb-dlirun`,
/// linked by name into an executable of `oliviadb-cobc -x`.
#[derive(Clone, Copy)]
pub struct Api {
    pub open: OpenFn,
    pub close: CloseFn,
    pub load: LoadFn,
    pub schedule: ScheduleFn,
    pub schedule_batch: ScheduleBatchFn,
    pub pcb_count: PcbCountFn,
    pub pcb_addr: PcbAddrFn,
    pub term: TermFn,
    pub abort: AbortFn,
    pub set_cur: SetCurFn,
    pub set_bmp: SetBmpFn,
    pub set_online: SetOnlineFn,
    pub set_pcb_list: SetPcbListFn,
    pub is_remote: IsRemoteFn,
    pub last_error: ErrFn,
    pub read_v: ReadVFn,
    pub register_olvhash1: Olvhash1Fn,
    pub register_randomizer: RegisterFn,
}

/// The function `name` of the library `h`.
///
/// # Safety
/// `h` is a handle of `dlopen` and `T` is the function pointer type of `name`.
pub unsafe fn sym<T: Copy>(h: *mut c_void, name: &str) -> Result<T, String> {
    let c = CString::new(name).unwrap();
    let p = unsafe { libc::dlsym(h, c.as_ptr()) };
    if p.is_null() {
        return Err(format!("the library has no {name}"));
    }
    Ok(unsafe { std::mem::transmute_copy::<*mut c_void, T>(&p) })
}

pub fn dl_error() -> String {
    let e = unsafe { libc::dlerror() };
    if e.is_null() { "unknown error".into() } else { unsafe { CStr::from_ptr(e) }.to_string_lossy().into_owned() }
}

/// `path` made absolute when it names a file; a bare library name is left to the loader's search.
pub fn absolute(path: PathBuf) -> PathBuf {
    if path.exists() { std::path::absolute(&path).unwrap_or(path) } else { path }
}

/// Whether the PSB source `name` in the library directories says CMPAT=YES.
fn cmpat_yes(libs: &[PathBuf], name: &str) -> Result<bool, String> {
    for d in libs {
        let Ok(rd) = std::fs::read_dir(d) else { continue };
        for e in rd.flatten() {
            if !e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("psb")) {
                continue;
            }
            let Ok(text) = std::fs::read(e.path()) else { continue };
            // Statements, without comment lines, continuation lines joined.
            let text: String = String::from_utf8_lossy(&text)
                .lines()
                .filter(|l| !l.starts_with('*'))
                .map(|l| l.chars().take(71).collect::<String>())
                .collect::<Vec<_>>()
                .join(" ")
                .to_ascii_uppercase()
                .replace(' ', "");
            if text.contains(&format!("PSBNAME={}", name.to_ascii_uppercase())) {
                return Ok(text.contains("CMPAT=YES"));
            }
        }
    }
    Err(format!("PSB {name} is not in the library directories (--lib)"))
}

/// The statements of DBD or PSB sources: comment lines dropped, a line with a character in
/// column 72 continued at column 16 of the next.
fn macro_statements(text: &str) -> Vec<String> {
    let (mut all, mut open, mut continued) = (vec![], String::new(), false);
    for line in text.lines().filter(|l| !l.starts_with('*')) {
        let body: String = line.chars().take(71).collect();
        open.push_str(if continued { body.trim() } else { body.trim_end() });
        continued = line.chars().nth(71).is_some_and(|c| c != ' ');
        if !continued {
            all.push(std::mem::take(&mut open).to_ascii_uppercase());
        }
    }
    all.push(open.to_ascii_uppercase());
    all
}

/// The value of `KEY=value` among a statement's operands.
fn operand<'a>(statement: &'a str, key: &str) -> Option<&'a str> {
    statement.split([' ', ',']).find_map(|w| w.strip_prefix(key)?.strip_prefix('='))
}

/// The GSAM data sets the PSB's PCBs can write: the DD names of their DBDs. `None` when the
/// library directories do not say (a DBD or the PSB is not found there).
fn gsam_data_sets(libs: &[PathBuf], psb: &str) -> Option<Vec<String>> {
    let sources: Vec<Vec<String>> = libs
        .iter()
        .filter_map(|d| std::fs::read_dir(d).ok())
        .flat_map(|rd| rd.flatten())
        .filter_map(|e| std::fs::read(e.path()).ok())
        .map(|b| macro_statements(&String::from_utf8_lossy(&b)))
        .collect();
    let is = |s: &str, verb: &str| s.split_whitespace().take(2).any(|w| w == verb);
    let psb = psb.to_ascii_uppercase();
    let pcbs = sources.iter().find(|s| s.iter().any(|l| is(l, "PSBGEN") && operand(l, "PSBNAME") == Some(psb.as_str())))?;
    let mut names = vec![];
    for pcb in pcbs.iter().filter(|l| is(l, "PCB") && operand(l, "TYPE") == Some("GSAM")) {
        let dbd = operand(pcb, "DBDNAME").or_else(|| operand(pcb, "NAME"))?;
        let source = sources.iter().find(|s| s.iter().any(|l| is(l, "DBD") && operand(l, "NAME") == Some(dbd)))?;
        for l in source.iter().filter(|l| is(l, "DATASET")) {
            names.extend(["DD1", "DD2"].iter().filter_map(|k| operand(l, k)).map(String::from));
        }
    }
    Some(names)
}

/// `--out` is looked at before the program runs: the data sets are written after the commit,
/// when a failure can no longer back anything out (OliviaDB/oliviadb#1118).
fn check_outs(s: &Settings, served: bool) -> Result<(), String> {
    if s.outs.is_empty() {
        return Ok(());
    }
    if served {
        return Err("--out: not available against a server (OLIVIADB_DLI_SERVER): the data sets are in the server's store; a program reads one there with GN on a GSAM PCB".into());
    }
    let known = gsam_data_sets(&s.libs, &s.psb);
    for (ds, file) in &s.outs {
        if let Some(known) = &known
            && !known.iter().any(|k| k.eq_ignore_ascii_case(ds))
        {
            return Err(format!(
                "--out {ds}: PSB {} has no GSAM data set of that name (it has: {})",
                s.psb,
                if known.is_empty() { "none".into() } else { known.join(", ") }
            ));
        }
        // A file that can be opened for writing; one made to find out is removed again.
        let there = file.symlink_metadata().is_ok();
        if there && !std::fs::metadata(file).is_ok_and(|m| m.is_file() || m.is_dir()) {
            continue;
        }
        std::fs::OpenOptions::new().append(true).create(true).open(file).map_err(|e| format!("--out {ds}: {}: {e}", file.display()))?;
        if !there {
            let _ = std::fs::remove_file(file);
        }
    }
    Ok(())
}

/// libcob's `cob_last_runtime_error`.
pub type LastRt = unsafe extern "C" fn() -> *const c_char;

struct Fin {
    api: Api,
    sys: *mut c_void,
    prog: *mut c_void,
    outs: Vec<(String, PathBuf)>,
    last_rt: Option<LastRt>,
    /// The name messages begin with.
    who: String,
}
// The state is used by the thread that runs the program and by the exit and signal handlers.
unsafe impl Send for Fin {}

static FIN: std::sync::Mutex<Option<Fin>> = std::sync::Mutex::new(None);

/// Ends the unit of work once: commit (`abnormal` None) and write the `--out` data sets, or back
/// it out and say why.
fn finish(abnormal: Option<&str>) -> Result<(), String> {
    let f = match FIN.try_lock() {
        Ok(mut g) => g.take(),
        Err(_) => return Ok(()),
    };
    let Some(f) = f else { return Ok(()) };
    unsafe {
        if let Some(why) = abnormal {
            eprintln!("{}: abnormal end ({why}), changes backed out", f.who);
            (f.api.abort)(f.prog);
            (f.api.close)(f.sys);
            return Ok(());
        }
        let fail = |what: &str| -> String {
            let e = (f.api.last_error)();
            format!("{what}: {}", if e.is_null() { "(no message)".into() } else { CStr::from_ptr(e).to_string_lossy().into_owned() })
        };
        if (f.api.term)(f.prog) != 0 {
            return Err(fail("terminate"));
        }
        for (ds, file) in &f.outs {
            let c = CString::new(ds.as_bytes()).unwrap();
            let need = (f.api.read_v)(f.sys, c.as_ptr(), std::ptr::null_mut(), 0);
            if need < 0 {
                return Err(fail(ds));
            }
            let mut buf = vec![0u8; need as usize];
            if (f.api.read_v)(f.sys, c.as_ptr(), buf.as_mut_ptr(), buf.len()) != need {
                return Err(fail(ds));
            }
            // RDW form: each record's 2-byte length counts its 4 RDW bytes.
            let mut out = vec![];
            let mut i = 0;
            while i < buf.len() {
                let len = (usize::from(buf[i]) << 8) | usize::from(buf[i + 1]);
                if len < 4 || i + len > buf.len() {
                    return Err(format!("{ds}: record at byte {i} has length {len}"));
                }
                out.extend_from_slice(&buf[i + 4..i + len]);
                i += len;
            }
            std::fs::write(file, out).map_err(|e| format!("{}: {e} (the unit of work is committed; only this file was not written)", file.display()))?;
        }
        (f.api.close)(f.sys);
    }
    Ok(())
}

/// The process is ending through exit (STOP RUN, a libcob runtime error) while the unit of work is open.
extern "C" fn at_exit() {
    let (who, why) = {
        let g = match FIN.try_lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        let Some(f) = g.as_ref() else { return };
        let e = f.last_rt.map_or(std::ptr::null(), |last| unsafe { last() });
        let why = if e.is_null() { None } else { Some(unsafe { CStr::from_ptr(e) }.to_string_lossy().into_owned()).filter(|m| !m.is_empty()) };
        (f.who.clone(), why)
    };
    // On a fresh thread: the thread that runs exit() has begun to destroy its thread-local storage,
    // which the library's commit uses.
    let why = why.map(|m| format!("runtime error: {m}"));
    let r = std::thread::spawn(move || finish(why.as_deref())).join().unwrap_or_else(|_| Err("the commit at the end of the program failed".into()));
    if let Err(m) = r {
        eprintln!("{who}: {m}");
        unsafe { libc::_exit(1) }
    }
}

/// A fatal signal: back the changes out and die of the signal.
extern "C" fn on_signal(sig: c_int) {
    let _ = finish(Some(&format!("signal {sig}")));
    unsafe {
        libc::signal(sig, libc::SIG_DFL);
        libc::raise(sig);
    }
}

fn call_entry(f: *mut c_void, p: &[*mut c_void]) -> Result<c_int, String> {
    type F0 = unsafe extern "C" fn() -> c_int;
    type F1 = unsafe extern "C" fn(*mut c_void) -> c_int;
    type F2 = unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int;
    type F3 = unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> c_int;
    type F4 = unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *mut c_void) -> c_int;
    type F5 = unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *mut c_void, *mut c_void) -> c_int;
    type F6 = unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *mut c_void, *mut c_void, *mut c_void) -> c_int;
    unsafe {
        Ok(match p.len() {
            0 => std::mem::transmute::<*mut c_void, F0>(f)(),
            1 => std::mem::transmute::<*mut c_void, F1>(f)(p[0]),
            2 => std::mem::transmute::<*mut c_void, F2>(f)(p[0], p[1]),
            3 => std::mem::transmute::<*mut c_void, F3>(f)(p[0], p[1], p[2]),
            4 => std::mem::transmute::<*mut c_void, F4>(f)(p[0], p[1], p[2], p[3]),
            5 => std::mem::transmute::<*mut c_void, F5>(f)(p[0], p[1], p[2], p[3], p[4]),
            6 => std::mem::transmute::<*mut c_void, F6>(f)(p[0], p[1], p[2], p[3], p[4], p[5]),
            n => return Err(format!("the program takes {n} PCBs; up to 6 are passed")),
        })
    }
}

/// `MODULE=OLVHASH1` or `MODULE=LIBRARY`, as `oliviadb serve --randomizer` takes it.
pub fn randomizer(v: &str, from: &str) -> Result<(String, String), String> {
    match v.split_once('=') {
        Some((n, l)) if !n.is_empty() && !l.is_empty() => Ok((n.to_string(), l.to_string())),
        _ => Err(format!("{from} {v}: MODULE=OLVHASH1 or MODULE=LIBRARY")),
    }
}

/// Registers randomizing modules in the order given (a later one of a name wins).
///
/// # Safety
/// `sys` is a system `api` opened.
unsafe fn register(api: &Api, sys: *mut c_void, list: &[(String, String)]) -> Result<(), String> {
    for (name, value) in list {
        let n = CString::new(name.as_str()).map_err(|_| format!("randomizer {name}: a NUL in the name"))?;
        let rc = if value == "OLVHASH1" {
            unsafe { (api.register_olvhash1)(sys, n.as_ptr()) }
        } else {
            let path = absolute(value.into());
            let c = CString::new(path.to_string_lossy().as_bytes()).map_err(|_| format!("{value}: a NUL in the path"))?;
            // Kept loaded until the process ends: the engine calls into it.
            let lib = unsafe { libc::dlopen(c.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
            if lib.is_null() {
                return Err(format!("randomizer {name}: {}: {}", path.display(), dl_error()));
            }
            let routine: RandomizerFn =
                unsafe { sym(lib, "oliviadb_randomizer") }.map_err(|_| format!("{}: exports no function oliviadb_randomizer", path.display()))?;
            unsafe { (api.register_randomizer)(sys, n.as_ptr(), routine, std::ptr::null_mut()) }
        };
        if rc != 0 {
            return Err(format!("randomizer {name}={value}: the library did not register it"));
        }
    }
    Ok(())
}

/// Runs `entry` as the program of a region. `entry` is the program's entry point and takes one
/// pointer per PCB; `last_rt` is libcob's `cob_last_runtime_error` for a GnuCOBOL program, and
/// `None` for a GCC COBOL one, whose abnormal ends are signals. Returns the RETURN-CODE; a
/// program that ends with `STOP RUN` does not return here.
///
/// # Safety
/// `api` is the library's, `entry` a COBOL program's entry, and no other thread runs.
pub unsafe fn run(api: Api, s: &Settings, entry: *mut c_void, last_rt: Option<LastRt>) -> Result<i32, String> {
    let io_pcb = s.bmp || cmpat_yes(&s.libs, &s.psb)?;
    let bmp = s.bmp;
    let psb = s.psb.as_str();
    let served = std::env::var_os("OLIVIADB_DLI_SERVER").is_some_and(|v| !v.is_empty());
    check_outs(s, served)?;
    // A default store that is not there is a wrong working directory, not a new database.
    if !s.create_store && !served && !std::path::Path::new(&s.store).is_dir() {
        return Err(format!("there is no store {}: run where it is, or name it in OLIVIADB_DLI_STORE", s.store));
    }
    unsafe {
        let fail = |what: &str| -> String {
            let e = (api.last_error)();
            format!("{what}: {}", if e.is_null() { "(no message)".into() } else { CStr::from_ptr(e).to_string_lossy().into_owned() })
        };
        let store = CString::new(s.store.as_bytes()).unwrap();
        let sys = (api.open)(store.as_ptr(), 1);
        if sys.is_null() {
            return Err(fail("open"));
        }
        let remote = (api.is_remote)(sys) != 0;
        if remote && !s.randomizers.is_empty() {
            return Err("--randomizer: the server holds the databases (OLIVIADB_DLI_SERVER); give the randomizing module to the server".into());
        }
        // The environment's (`MODULE=VALUE,...`, as the Docker image takes it), then the command
        // line's. In client mode the environment's are the server's business.
        if !remote {
            let env = std::env::var(RANDOMIZERS_ENV).unwrap_or_default();
            let mut list = vec![];
            for v in env.split(',').map(str::trim).filter(|v| !v.is_empty()) {
                list.push(randomizer(v, RANDOMIZERS_ENV)?);
            }
            list.extend(s.randomizers.iter().cloned());
            register(&api, sys, &list)?;
        }
        for d in &s.libs {
            let c = CString::new(d.to_string_lossy().as_bytes()).unwrap();
            if (api.load)(sys, c.as_ptr()) != 0 {
                return Err(fail(&format!("load library {}", d.display())));
            }
        }
        // Through a server a BMP says what it is before it is scheduled: its Q command codes
        // then reserve, as in process.
        if bmp && remote && (api.set_online)(sys, 1) != 0 {
            eprintln!("warning: {}; Q command codes are ignored", fail("BMP"));
        }
        let cp = CString::new(psb).unwrap();
        let prog = if bmp { (api.schedule)(sys, cp.as_ptr(), s.runtime) } else { (api.schedule_batch)(sys, cp.as_ptr(), s.runtime, 0, 0) };
        if prog.is_null() {
            let mut why = fail("schedule");
            // The library's message names its own calls; this tool's way to register one is an option.
            if why.contains("randomizing module") && why.contains("is not registered") {
                why.push_str(&s.randomizer_hint);
            }
            return Err(why);
        }
        if bmp && !remote && (api.set_bmp)(prog, 1) != 0 {
            (api.abort)(prog);
            return Err(fail("set BMP"));
        }
        let first = usize::from(!io_pcb);
        (api.set_pcb_list)(prog, c_int::from(io_pcb));
        let count = (api.pcb_count)(prog) as usize;
        let list: Vec<*mut c_void> = (first..count).map(|i| (api.pcb_addr)(prog, i as c_int)).collect();
        (api.set_cur)(prog);
        *FIN.lock().unwrap() = Some(Fin { api, sys, prog, outs: s.outs.clone(), last_rt, who: s.who.clone() });
        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        on_exit(at_exit_status, std::ptr::null_mut());
        libc::atexit(at_exit);
        for sig in [libc::SIGSEGV, libc::SIGBUS, libc::SIGFPE, libc::SIGILL, libc::SIGABRT, libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            libc::signal(sig, on_signal as extern "C" fn(c_int) as libc::sighandler_t);
        }
        let rc = match call_entry(entry, &list) {
            Ok(rc) => rc,
            Err(m) => {
                let _ = finish(Some(&m));
                return Err(m);
            }
        };
        // CBLTDLI called from COBOL returns 0 for a DL/I status (the status is in the PCB), so
        // rc is the RETURN-CODE the program set. Every return from the program is a normal end.
        finish(None)?;
        Ok(rc)
    }
}
