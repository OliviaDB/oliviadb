// SPDX-License-Identifier: Apache-2.0
//! `oliviadb-dlirun`: the region controller of a DL/I program built with GnuCOBOL.
//!
//! ```text
//! oliviadb-dlirun [--store DIR] [--lib DIR]... [--module DIR]... [--out DATASET=FILE]...
//!                 [--library PATH] [--runtime ascii-be|ascii-le|ebcdic] REGION,PROGRAM,PSB
//! ```
//!
//! `REGION,PROGRAM,PSB` is the PARM of the IMS region controller (IMS System Definition /
//! Application Programming, "DL/I batch" and "BMP" regions): REGION is `DLI` (a DL/I batch
//! region) or `BMP`; PROGRAM is the COBOL module (`cobc -m PROGRAM.cbl` gives `PROGRAM.so` or
//! `PROGRAM.dylib`); PSB names the PSB in the library. The runner opens the store (or, with
//! `OLIVIADB_DLI_SERVER` set, connects to the server that holds it), imports the DBDs and PSBs
//! of `--lib`, schedules the PSB, calls the module with the PCB list, commits when the program
//! ends normally (whatever its RETURN-CODE: the return code is the step's condition code and
//! does not decide the commit), backs out when it ends abnormally, and returns the program's
//! return code.
//!
//! Normal and abnormal end, from IBM's documentation (IMS 15.2, Application programming, "How
//! IMS protects data integrity: commit points",
//! https://www.ibm.com/support/knowledgecenter/SSEPH2_15.2.0/com.ibm.ims152.doc.apg/ims_dataintegritycommitpoints.htm):
//! "Except for a program that accesses Fast Path resources, normal program termination is always
//! a commit point", and when a program ends abnormally IMS backs out "all of the changes the
//! program has made to the database since the last commit point". The page does not mention the
//! return code as a condition, so none is used. Under GnuCOBOL a normal end is GOBACK or STOP RUN
//! (also with a nonzero RETURN-CODE); an abnormal end is a runtime error of libcob
//! (`cob_last_runtime_error` is set when the process exits) or a fatal signal (SIGSEGV, SIGBUS,
//! SIGFPE, SIGILL, SIGABRT, SIGTERM, SIGINT, SIGHUP). Then the runner backs the changes out,
//! prints `oliviadb-dlirun: abnormal end (...)`, and the exit code is nonzero (libcob's own, or
//! the signal's). GnuCOBOL 3.2 or later is needed (`cob_last_runtime_error`); an older libcob is refused.
//!
//! The PCB list: a BMP is always given the I/O PCB first; a DL/I batch program only when its
//! PSBGEN says `CMPAT=YES` (IMS System Utilities, PSBGEN statement, CMPAT=), else the list
//! starts with the first database PCB.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

type OpenFn = unsafe extern "C" fn(*const c_char, c_int) -> *mut c_void;
type CloseFn = unsafe extern "C" fn(*mut c_void);
type LoadFn = unsafe extern "C" fn(*mut c_void, *const c_char) -> c_int;
type ScheduleFn = unsafe extern "C" fn(*mut c_void, *const c_char, c_int) -> *mut c_void;
type ScheduleBatchFn = unsafe extern "C" fn(*mut c_void, *const c_char, c_int, c_int, c_int) -> *mut c_void;
type PcbCountFn = unsafe extern "C" fn(*const c_void) -> c_int;
type PcbAddrFn = unsafe extern "C" fn(*mut c_void, c_int) -> *mut c_void;
type TermFn = unsafe extern "C" fn(*mut c_void) -> c_int;
type AbortFn = unsafe extern "C" fn(*mut c_void);
type SetCurFn = unsafe extern "C" fn(*mut c_void);
type SetBmpFn = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;
type IsRemoteFn = unsafe extern "C" fn(*const c_void) -> c_int;
type ErrFn = unsafe extern "C" fn() -> *const c_char;
type ReadVFn = unsafe extern "C" fn(*mut c_void, *const c_char, *mut u8, usize) -> i64;
type AbiFn = unsafe extern "C" fn() -> c_int;

#[derive(Clone, Copy)]
struct Api {
    open: OpenFn,
    close: CloseFn,
    load: LoadFn,
    schedule: ScheduleFn,
    schedule_batch: ScheduleBatchFn,
    pcb_count: PcbCountFn,
    pcb_addr: PcbAddrFn,
    term: TermFn,
    abort: AbortFn,
    set_cur: SetCurFn,
    set_bmp: SetBmpFn,
    is_remote: IsRemoteFn,
    last_error: ErrFn,
    read_v: ReadVFn,
}

unsafe fn sym<T: Copy>(h: *mut c_void, name: &str) -> Result<T, String> {
    let c = CString::new(name).unwrap();
    let p = unsafe { libc::dlsym(h, c.as_ptr()) };
    if p.is_null() {
        return Err(format!("the library has no {name}"));
    }
    Ok(unsafe { std::mem::transmute_copy::<*mut c_void, T>(&p) })
}

fn dl_error() -> String {
    let e = unsafe { libc::dlerror() };
    if e.is_null() { "unknown error".into() } else { unsafe { CStr::from_ptr(e) }.to_string_lossy().into_owned() }
}

/// `path` made absolute when it names a file; a bare library name is left to the loader's search.
fn absolute(path: PathBuf) -> PathBuf {
    if path.exists() { std::path::absolute(&path).unwrap_or(path) } else { path }
}

/// COB_LIBRARY_PATH for macOS, where the released runner has the hardened runtime and dyld
/// refuses a relative path: every directory absolute, so that a CALL by name loads by one
/// (OliviaDB/oliviadb#869). libcob searches "." before the COB_LIBRARY_PATH directories and
/// stops at a module it cannot load there, unless the value has a "." entry of its own, which
/// then keeps its place (GnuCOBOL 3.2, libcob/call.c, cob_set_library_path; COB_LIBRARY_PATH:
/// config/runtime.cfg). So the order is libcob's: the working directory, the user's entries
/// (a "." of theirs is the working directory, where they put it), then the --module
/// directories, then "." last.
#[cfg(target_os = "macos")]
fn cob_library_path(user: Option<std::ffi::OsString>, modules: &[PathBuf]) -> Option<std::ffi::OsString> {
    let cwd = std::env::current_dir().ok()?;
    let absolute = |p: &std::path::Path| if p == std::path::Path::new(".") { cwd.clone() } else { cwd.join(p) };
    let mut dirs: Vec<PathBuf> = user.iter().flat_map(std::env::split_paths).filter(|p| !p.as_os_str().is_empty()).collect();
    if !dirs.iter().any(|p| p == std::path::Path::new(".")) {
        dirs.insert(0, cwd.clone());
    }
    let mut dirs: Vec<PathBuf> = dirs.iter().chain(modules).map(|p| absolute(p)).collect();
    dirs.push(PathBuf::from("."));
    std::env::join_paths(dirs).ok()
}

fn library_path(explicit: Option<PathBuf>) -> Result<PathBuf, String> {
    if let Some(p) = explicit {
        return Ok(p);
    }
    if let Ok(p) = std::env::var("OLIVIADB_DLI_LIB") {
        return Ok(p.into());
    }
    let mut dirs: Vec<PathBuf> = vec![];
    if let Ok(h) = std::env::var("OLIVIADB_HOME") {
        dirs.push(h.into());
    }
    if let Some(d) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
        dirs.push(d);
    }
    for d in &dirs {
        for n in ["liboliviadb_dli.so", "liboliviadb_dli.dylib"] {
            if d.join(n).exists() {
                return Ok(d.join(n));
            }
        }
    }
    Err("cannot find liboliviadb_dli: use --library, OLIVIADB_DLI_LIB or OLIVIADB_HOME".into())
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

struct Fin {
    api: Api,
    sys: *mut c_void,
    prog: *mut c_void,
    outs: Vec<(String, PathBuf)>,
    last_rt: unsafe extern "C" fn() -> *const c_char,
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
            eprintln!("oliviadb-dlirun: abnormal end ({why}), changes backed out");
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
    let why = {
        let g = match FIN.try_lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        let Some(f) = g.as_ref() else { return };
        let e = unsafe { (f.last_rt)() };
        if e.is_null() { None } else { Some(unsafe { CStr::from_ptr(e) }.to_string_lossy().into_owned()).filter(|m| !m.is_empty()) }
    };
    // On a fresh thread: the thread that runs exit() has begun to destroy its thread-local storage,
    // which the library's commit uses.
    let why = why.map(|m| format!("runtime error: {m}"));
    let r = std::thread::spawn(move || finish(why.as_deref())).join().unwrap_or_else(|_| Err("the commit at the end of the program failed".into()));
    match r {
        Ok(()) => {}
        Err(m) => {
            eprintln!("oliviadb-dlirun: {m}");
            unsafe { libc::_exit(1) }
        }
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

fn find_module(dirs: &[PathBuf], name: &str) -> Result<PathBuf, String> {
    for d in dirs {
        for ext in ["so", "dylib"] {
            for n in [name.to_string(), name.to_ascii_uppercase(), name.to_ascii_lowercase()] {
                let p = d.join(format!("{n}.{ext}"));
                if p.exists() {
                    return Ok(p);
                }
            }
        }
    }
    Err(format!("module {name} (cobc -m) is not in {}", dirs.iter().map(|d| d.display().to_string()).collect::<Vec<_>>().join(", ")))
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
            n => return Err(format!("the program takes {n} PCBs; this runner passes up to 6")),
        })
    }
}

struct Args {
    store: String,
    libs: Vec<PathBuf>,
    modules: Vec<PathBuf>,
    outs: Vec<(String, PathBuf)>,
    library: Option<PathBuf>,
    runtime: c_int,
    parm: String,
}

fn parse_args() -> Result<Args, String> {
    let mut a = Args { store: "store".into(), libs: vec![], modules: vec![], outs: vec![], library: None, runtime: 1, parm: String::new() };
    let mut it = std::env::args().skip(1);
    while let Some(x) = it.next() {
        let mut val = |what: &str| it.next().ok_or_else(|| format!("{what} needs a value"));
        match x.as_str() {
            "--store" => a.store = val("--store")?,
            "--lib" => a.libs.push(val("--lib")?.into()),
            "--module" => a.modules.push(val("--module")?.into()),
            "--library" => a.library = Some(val("--library")?.into()),
            "--runtime" => {
                a.runtime = match val("--runtime")?.as_str() {
                    "ebcdic" => 0,
                    "ascii-be" => 1,
                    "ascii-le" => 2,
                    o => return Err(format!("--runtime {o}: ebcdic, ascii-be or ascii-le")),
                }
            }
            "--out" => {
                let v = val("--out")?;
                let (d, f) = v.split_once('=').ok_or("--out DATASET=FILE")?;
                a.outs.push((d.to_string(), f.into()));
            }
            "-h" | "--help" => return Err(String::new()),
            s if s.starts_with("--") => return Err(format!("unknown option {s}")),
            _ if a.parm.is_empty() => a.parm = x,
            _ => return Err("more than one PARM".into()),
        }
    }
    if a.parm.is_empty() {
        return Err(String::new());
    }
    if a.modules.is_empty() {
        a.modules.push(".".into());
    }
    if a.libs.is_empty() {
        a.libs.push("lib".into());
    }
    Ok(a)
}

pub fn main() -> ExitCode {
    let a = match parse_args() {
        Ok(a) => a,
        Err(m) => {
            if !m.is_empty() {
                eprintln!("oliviadb-dlirun: {m}");
            }
            eprintln!(
                "usage: oliviadb-dlirun [--store DIR] [--lib DIR]... [--module DIR]... [--out DATASET=FILE]... [--library PATH] [--runtime ascii-be|ascii-le|ebcdic] DLI|BMP,PROGRAM,PSB"
            );
            return ExitCode::from(2);
        }
    };
    match run(&a) {
        Ok(rc) => ExitCode::from((rc & 255) as u8),
        Err(m) => {
            eprintln!("oliviadb-dlirun: {m}");
            ExitCode::from(1)
        }
    }
}

fn run(a: &Args) -> Result<i32, String> {
    let parts: Vec<&str> = a.parm.split(',').map(str::trim).collect();
    let [region, program, psb] = parts[..] else {
        return Err(format!("PARM {} is not REGION,PROGRAM,PSB", a.parm));
    };
    let bmp = match region.to_ascii_uppercase().as_str() {
        "BMP" => true,
        "DLI" => false,
        o => return Err(format!("region {o}: DLI or BMP (a DL/I batch or a BMP region)")),
    };
    // Absolute paths: dyld refuses a relative one in a program with the hardened runtime, which
    // the released macOS binaries have (OliviaDB/oliviadb#869).
    let lib_path = absolute(library_path(a.library.clone())?);
    let module_path = absolute(find_module(&a.modules, program)?);
    #[cfg(target_os = "macos")]
    if let Some(path) = cob_library_path(std::env::var_os("COB_LIBRARY_PATH"), &a.modules) {
        // SAFETY: no other thread exists yet: the library and libcob are loaded below.
        unsafe { std::env::set_var("COB_LIBRARY_PATH", path) };
    }
    let io_pcb = bmp || cmpat_yes(&a.libs, psb)?;
    unsafe {
        let cl = CString::new(lib_path.to_string_lossy().as_bytes()).unwrap();
        let h = libc::dlopen(cl.as_ptr(), libc::RTLD_NOW | libc::RTLD_GLOBAL);
        if h.is_null() {
            return Err(format!("{}: {}", lib_path.display(), dl_error()));
        }
        let abi: AbiFn = sym(h, "oliviadb_abi_version")?;
        if abi() < 7 {
            return Err(format!("{}: C ABI {} is older than 7", lib_path.display(), abi()));
        }
        let api = Api {
            open: sym(h, "oliviadb_open")?,
            close: sym(h, "oliviadb_close")?,
            load: sym(h, "oliviadb_load_library")?,
            schedule: sym(h, "oliviadb_schedule")?,
            schedule_batch: sym(h, "oliviadb_schedule_batch")?,
            pcb_count: sym(h, "oliviadb_pcb_count")?,
            pcb_addr: sym(h, "oliviadb_pcb_address")?,
            term: sym(h, "oliviadb_terminate")?,
            abort: sym(h, "oliviadb_abort")?,
            set_cur: sym(h, "oliviadb_set_current")?,
            set_bmp: sym(h, "oliviadb_set_bmp")?,
            is_remote: sym(h, "oliviadb_is_remote")?,
            last_error: sym(h, "oliviadb_last_error")?,
            read_v: sym(h, "oliviadb_dataset_read_v")?,
        };
        let fail = |what: &str| -> String {
            let e = (api.last_error)();
            format!("{what}: {}", if e.is_null() { "(no message)".into() } else { CStr::from_ptr(e).to_string_lossy().into_owned() })
        };
        // The module and libcob: its own dependencies bring libcob in.
        let mp = CString::new(module_path.to_string_lossy().as_bytes()).unwrap();
        let mh = libc::dlopen(mp.as_ptr(), libc::RTLD_NOW | libc::RTLD_GLOBAL);
        if mh.is_null() {
            return Err(format!("{}: {}", module_path.display(), dl_error()));
        }
        let cob_init: unsafe extern "C" fn(c_int, *mut *mut c_char) =
            sym(libc::RTLD_DEFAULT, "cob_init").map_err(|_| "libcob is not loaded by the module (cobc -m builds a module that needs libcob)".to_string())?;
        cob_init(0, std::ptr::null_mut());
        let mut entry = std::ptr::null_mut();
        for n in [program.to_string(), program.to_ascii_uppercase(), program.to_ascii_lowercase()] {
            let c = CString::new(n).unwrap();
            entry = libc::dlsym(mh, c.as_ptr());
            if !entry.is_null() {
                break;
            }
        }
        if entry.is_null() {
            return Err(format!("{} has no entry {program}", module_path.display()));
        }

        let store = CString::new(a.store.as_bytes()).unwrap();
        let sys = (api.open)(store.as_ptr(), 1);
        if sys.is_null() {
            return Err(fail("open"));
        }
        for d in &a.libs {
            let c = CString::new(d.to_string_lossy().as_bytes()).unwrap();
            if (api.load)(sys, c.as_ptr()) != 0 {
                return Err(fail(&format!("load library {}", d.display())));
            }
        }
        let remote = (api.is_remote)(sys) != 0;
        let cp = CString::new(psb).unwrap();
        let prog = if bmp { (api.schedule)(sys, cp.as_ptr(), a.runtime) } else { (api.schedule_batch)(sys, cp.as_ptr(), a.runtime, 0, 0) };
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
        let last_rt: unsafe extern "C" fn() -> *const c_char = sym(libc::RTLD_DEFAULT, "cob_last_runtime_error")
            .map_err(|_| "libcob has no cob_last_runtime_error: GnuCOBOL 3.2 or later is needed to tell an abnormal end from STOP RUN".to_string())?;
        *FIN.lock().unwrap() = Some(Fin { api, sys, prog, outs: a.outs.clone(), last_rt });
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
