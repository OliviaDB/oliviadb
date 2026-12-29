// SPDX-License-Identifier: Apache-2.0
//! `oliviadb-dlirun`: the region controller of a DL/I program built with GnuCOBOL.
//!
//! ```text
//! oliviadb-dlirun [--store DIR] [--lib DIR]... [--module DIR]... [--out DATASET=FILE]...
//!                 [--library PATH] [--randomizer MODULE=OLVHASH1|LIBRARY]... [--runtime ascii-be|ascii-le|ebcdic]
//!                 REGION,PROGRAM,PSB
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
//! <https://www.ibm.com/support/knowledgecenter/SSEPH2_15.2.0/com.ibm.ims152.doc.apg/ims_dataintegritycommitpoints.htm>):
//! "Except for a program that accesses Fast Path resources, normal program termination is always
//! a commit point", and when a program ends abnormally IMS backs out "all of the changes the
//! program has made to the database since the last commit point". The page does not mention the
//! return code as a condition, so none is used. Under GnuCOBOL a normal end is GOBACK or STOP RUN
//! (also with a nonzero RETURN-CODE); an abnormal end is a runtime error of libcob
//! (`cob_last_runtime_error` is set when the process exits) or a fatal signal (SIGSEGV, SIGBUS,
//! SIGFPE, SIGILL, SIGABRT, SIGTERM, SIGINT, SIGHUP). Then the runner backs the changes out,
//! prints `oliviadb-dlirun: abnormal end (...)`, and the exit code is nonzero (libcob's own, or
//! the signal's). GnuCOBOL 3.2 or later is needed (`cob_last_runtime_error`); an older libcob is refused.
//! A module built by GCC COBOL (`gcobol -shared`) runs too: its entry is the PROGRAM-ID in
//! lowercase, and its abnormal ends are signals. Its `exit` on a SORT work file that cannot be
//! opened (gcc/cobol/genapi.cc) cannot be told from STOP RUN and commits.
//!
//! The PCB list: a BMP is always given the I/O PCB first; a DL/I batch program only when its
//! PSBGEN says `CMPAT=YES` (IMS System Utilities, PSBGEN statement, CMPAT=), else the list
//! starts with the first database PCB.

use oliviadb_region::{Api, LastRt, Settings, absolute, dl_error, exit_status, randomizer, run as run_region, sym};
use std::ffi::{CString, c_char, c_int};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

type AbiFn = unsafe extern "C" fn() -> c_int;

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

/// Why the library was not found. A musl build is a static program and its archive holds no
/// libraries (OliviaDB/oliviadb#1018).
fn no_library(musl: bool) -> String {
    if musl {
        "cannot find liboliviadb_dli: the musl release archives carry no libraries; use the glibc (unknown-linux-gnu) archive".into()
    } else {
        "cannot find liboliviadb_dli: use --library, OLIVIADB_DLI_LIB or OLIVIADB_HOME".into()
    }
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
    Err(no_library(cfg!(target_env = "musl")))
}

struct Args {
    store: String,
    libs: Vec<PathBuf>,
    modules: Vec<PathBuf>,
    outs: Vec<(String, PathBuf)>,
    library: Option<PathBuf>,
    runtime: c_int,
    parm: String,
    /// `--randomizer`: module name and `OLVHASH1` or a shared library.
    randomizers: Vec<(String, String)>,
}

fn parse_args() -> Result<Args, String> {
    let mut a =
        Args { store: "store".into(), libs: vec![], modules: vec![], outs: vec![], library: None, runtime: 1, parm: String::new(), randomizers: vec![] };
    let mut it = std::env::args().skip(1);
    let mut seen = std::collections::BTreeSet::new();
    while let Some(x) = it.next() {
        if matches!(x.as_str(), "--store" | "--library" | "--runtime") && !seen.insert(x.clone()) {
            return Err(format!("{x} was given twice"));
        }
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
            "--randomizer" => a.randomizers.push(randomizer(&val("--randomizer")?, "--randomizer")?),
            "--out" => {
                let v = val("--out")?;
                let (d, f) = v.split_once('=').ok_or("--out DATASET=FILE")?;
                a.outs.push((d.to_string(), f.into()));
            }
            "-h" | "--help" => return Err(String::new()),
            "--version" | "-V" => {
                println!("oliviadb-dlirun {}", oliviadb_core::build_info::LINE);
                std::process::exit(0);
            }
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

pub fn main() -> ExitCode {
    let a = match parse_args() {
        Ok(a) => a,
        Err(m) => {
            if !m.is_empty() {
                eprintln!("oliviadb-dlirun: {m}");
            }
            eprintln!(
                "usage: oliviadb-dlirun [--store DIR] [--lib DIR]... [--module DIR]... [--out DATASET=FILE]... [--library PATH] [--randomizer MODULE=OLVHASH1|LIBRARY]... [--runtime ascii-be|ascii-le|ebcdic] DLI|BMP,PROGRAM,PSB"
            );
            return ExitCode::from(2);
        }
    };
    match run(&a) {
        Ok(rc) => ExitCode::from(exit_status("oliviadb-dlirun", rc)),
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
            set_online: sym(h, "oliviadb_set_online")?,
            set_pcb_list: sym(h, "oliviadb_set_pcb_list")?,
            is_remote: sym(h, "oliviadb_is_remote")?,
            last_error: sym(h, "oliviadb_last_error")?,
            read_v: sym(h, "oliviadb_dataset_read_v")?,
            register_olvhash1: sym(h, "oliviadb_register_olvhash1")?,
            register_randomizer: sym(h, "oliviadb_register_randomizer2")?,
        };
        // The module and libcob: its own dependencies bring libcob in.
        let mp = CString::new(module_path.to_string_lossy().as_bytes()).unwrap();
        let mh = libc::dlopen(mp.as_ptr(), libc::RTLD_NOW | libc::RTLD_GLOBAL);
        if mh.is_null() {
            return Err(format!("{}: {}", module_path.display(), dl_error()));
        }
        // GnuCOBOL (cobc -m) brings libcob, GCC COBOL (gcobol -shared) brings libgcobol.
        let cob_init = sym::<unsafe extern "C" fn(c_int, *mut *mut c_char)>(libc::RTLD_DEFAULT, "cob_init").ok();
        match cob_init {
            Some(init) => init(0, std::ptr::null_mut()),
            None if sym::<*const c_int>(libc::RTLD_DEFAULT, "__gg__call_parameter_count").is_ok() => {}
            None => {
                return Err("neither libcob nor libgcobol is loaded by the module (cobc -m, or gcobol -shared, builds a module that needs its run time)".into());
            }
        }
        let mut entry = std::ptr::null_mut();
        // cobc encodes a hyphen of the PROGRAM-ID as two underscores (GnuCOBOL 3.2, cobc/tree.c,
        // cb_encode_program_id).
        let encoded = program.replace('-', "__");
        let names = [program, encoded.as_str()].into_iter().flat_map(|n| [n.to_string(), n.to_ascii_uppercase(), n.to_ascii_lowercase()]);
        for n in names {
            let c = CString::new(n).unwrap();
            entry = libc::dlsym(mh, c.as_ptr());
            if !entry.is_null() {
                break;
            }
        }
        if entry.is_null() {
            return Err(format!("{} has no entry {program}", module_path.display()));
        }

        // libgcobol has no such function and needs none: an error it cannot go on from ends in
        // abort() (libgcobol.cc, __gg__abort and the default exception handler), a signal.
        let last_rt: Option<LastRt> = match cob_init {
            Some(_) => Some(
                sym(libc::RTLD_DEFAULT, "cob_last_runtime_error")
                    .map_err(|_| "libcob has no cob_last_runtime_error: GnuCOBOL 3.2 or later is needed to tell an abnormal end from STOP RUN".to_string())?,
            ),
            None => None,
        };
        let settings = Settings {
            who: "oliviadb-dlirun".into(),
            store: a.store.clone(),
            create_store: true,
            libs: a.libs.clone(),
            outs: a.outs.clone(),
            runtime: a.runtime,
            psb: psb.to_string(),
            bmp,
            randomizers: a.randomizers.clone(),
            randomizer_hint: "; give it to oliviadb-dlirun with --randomizer MODULE=OLVHASH1|LIBRARY or OLIVIADB_DLI_RANDOMIZERS".into(),
        };
        run_region(api, &settings, entry, last_rt)
    }
}

#[cfg(test)]
mod no_library_tests {
    use super::no_library;

    #[test]
    fn a_musl_build_names_the_glibc_archive() {
        assert!(no_library(true).contains("musl release archives carry no libraries") && no_library(true).contains("glibc"));
        assert!(!no_library(false).contains("musl"));
    }
}
