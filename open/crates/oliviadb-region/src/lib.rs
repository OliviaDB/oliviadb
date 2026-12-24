// SPDX-License-Identifier: Apache-2.0
//! The run of one DL/I program in its region, shared by `oliviadb-dlirun` (a module loaded with
//! `dlopen`) and by an executable of `oliviadb-cobc -x` (the static library
//! `liboliviadb_dli_region`, linked into it): open the store, schedule the PSB, call the program with its PCB list,
//! commit at a normal end and back out at an abnormal one.
//!
//! Normal and abnormal end, from IBM's documentation (IMS 15.2, Application programming, "How
//! IMS protects data integrity: commit points",
//! https://www.ibm.com/support/knowledgecenter/SSEPH2_15.2.0/com.ibm.ims152.doc.apg/ims_dataintegritycommitpoints.htm):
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
pub type PcbCountFn = unsafe extern "C" fn(*const c_void) -> c_int;
pub type PcbAddrFn = unsafe extern "C" fn(*mut c_void, c_int) -> *mut c_void;
pub type TermFn = unsafe extern "C" fn(*mut c_void) -> c_int;
pub type AbortFn = unsafe extern "C" fn(*mut c_void);
pub type SetCurFn = unsafe extern "C" fn(*mut c_void);
pub type SetBmpFn = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;
pub type IsRemoteFn = unsafe extern "C" fn(*const c_void) -> c_int;
pub type ErrFn = unsafe extern "C" fn() -> *const c_char;
pub type ReadVFn = unsafe extern "C" fn(*mut c_void, *const c_char, *mut u8, usize) -> i64;
pub type AbiFn = unsafe extern "C" fn() -> c_int;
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
    pub is_remote: IsRemoteFn,
    pub last_error: ErrFn,
    pub read_v: ReadVFn,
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
            std::fs::write(file, out).map_err(|e| format!("{}: {e}", file.display()))?;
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

/// Runs `entry` as the program of a region. `entry` is the program's entry point and takes one
/// pointer per PCB; `last_rt` is libcob's `cob_last_runtime_error`. Returns the RETURN-CODE; a
/// program that ends with `STOP RUN` does not return here.
///
/// # Safety
/// `api` is the library's, `entry` a COBOL program's entry, and no other thread runs.
pub unsafe fn run(api: Api, s: &Settings, entry: *mut c_void, last_rt: Option<LastRt>) -> Result<i32, String> {
    let io_pcb = s.bmp || cmpat_yes(&s.libs, &s.psb)?;
    let bmp = s.bmp;
    let psb = s.psb.as_str();
    // A default store that is not there is a wrong working directory, not a new database.
    let served = std::env::var_os("OLIVIADB_DLI_SERVER").is_some_and(|v| !v.is_empty());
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
        for d in &s.libs {
            let c = CString::new(d.to_string_lossy().as_bytes()).unwrap();
            if (api.load)(sys, c.as_ptr()) != 0 {
                return Err(fail(&format!("load library {}", d.display())));
            }
        }
        let remote = (api.is_remote)(sys) != 0;
        let cp = CString::new(psb).unwrap();
        let prog = if bmp { (api.schedule)(sys, cp.as_ptr(), s.runtime) } else { (api.schedule_batch)(sys, cp.as_ptr(), s.runtime, 0, 0) };
        if prog.is_null() {
            return Err(fail("schedule"));
        }
        if bmp && !remote && (api.set_bmp)(prog, 1) != 0 {
            (api.abort)(prog);
            return Err(fail("set BMP"));
        }
        let first = usize::from(!io_pcb);
        let count = (api.pcb_count)(prog) as usize;
        let list: Vec<*mut c_void> = (first..count).map(|i| (api.pcb_addr)(prog, i as c_int)).collect();
        (api.set_cur)(prog);
        *FIN.lock().unwrap() = Some(Fin { api, sys, prog, outs: s.outs.clone(), last_rt, who: s.who.clone() });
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
