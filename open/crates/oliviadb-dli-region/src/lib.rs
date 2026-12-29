// SPDX-License-Identifier: Apache-2.0
//! `liboliviadb_dli_region`: the region of a DL/I program that is an executable of its own
//! (`oliviadb-cobc -x`). It is linked into the executable, not into `liboliviadb_dli`, and
//! calls only functions of that library's C ABI. The run is `oliviadb-region`'s, the same as
//! `oliviadb-dlirun`'s; the settings come from the environment, then from what the build put
//! in, because the command line belongs to the program.
//!
//! `oliviadb_region_main` is the contract between `oliviadb-cobc` and the archive of the same
//! release, not a function for applications.
#![cfg(unix)]

use std::ffi::{CStr, c_char, c_int, c_void};

use oliviadb_region::{Api, LastRt, RandomizerFn, Settings, exit_status, run};

/// What the C `main` passes; a null pointer is "not given".
#[repr(C)]
pub struct Defaults {
    pub program: *const c_char,
    pub psb: *const c_char,
    pub store: *const c_char,
    /// DBD and PSB directories, `:` between them.
    pub dbdlib: *const c_char,
    /// 1 for a BMP region, 0 for a DL/I batch region.
    pub bmp: c_int,
    /// libcob's `cob_last_runtime_error`.
    pub last_runtime_error: Option<LastRt>,
}

// The names and signatures of `oliviadb_dli.h`, resolved when the executable is linked. The
// opaque handles are `void *` here.
unsafe extern "C" {
    fn oliviadb_open(dir: *const c_char, create: c_int) -> *mut c_void;
    fn oliviadb_close(sys: *mut c_void);
    fn oliviadb_load_library(sys: *mut c_void, dir: *const c_char) -> c_int;
    fn oliviadb_schedule(sys: *mut c_void, psb: *const c_char, runtime: c_int) -> *mut c_void;
    fn oliviadb_schedule_batch(sys: *mut c_void, psb: *const c_char, runtime: c_int, bko: c_int, log: c_int) -> *mut c_void;
    fn oliviadb_pcb_count(prog: *const c_void) -> c_int;
    fn oliviadb_pcb_address(prog: *mut c_void, i: c_int) -> *mut c_void;
    fn oliviadb_terminate(prog: *mut c_void) -> c_int;
    fn oliviadb_abort(prog: *mut c_void);
    fn oliviadb_set_current(prog: *mut c_void);
    fn oliviadb_set_bmp(prog: *mut c_void, on: c_int) -> c_int;
    fn oliviadb_set_online(sys: *mut c_void, on: c_int) -> c_int;
    fn oliviadb_set_pcb_list(prog: *mut c_void, io: c_int) -> c_int;
    fn oliviadb_register_olvhash1(sys: *mut c_void, name: *const c_char) -> c_int;
    fn oliviadb_register_randomizer2(sys: *mut c_void, name: *const c_char, f: RandomizerFn, arg: *mut c_void) -> c_int;
    fn oliviadb_is_remote(sys: *const c_void) -> c_int;
    fn oliviadb_last_error() -> *const c_char;
    fn oliviadb_dataset_read_v(sys: *mut c_void, name: *const c_char, buf: *mut u8, len: usize) -> i64;
}

fn api() -> Api {
    Api {
        open: oliviadb_open,
        close: oliviadb_close,
        load: oliviadb_load_library,
        schedule: oliviadb_schedule,
        schedule_batch: oliviadb_schedule_batch,
        pcb_count: oliviadb_pcb_count,
        pcb_addr: oliviadb_pcb_address,
        term: oliviadb_terminate,
        abort: oliviadb_abort,
        set_cur: oliviadb_set_current,
        set_bmp: oliviadb_set_bmp,
        set_online: oliviadb_set_online,
        set_pcb_list: oliviadb_set_pcb_list,
        is_remote: oliviadb_is_remote,
        last_error: oliviadb_last_error,
        read_v: oliviadb_dataset_read_v,
        register_olvhash1: oliviadb_register_olvhash1,
        register_randomizer: oliviadb_register_randomizer2,
    }
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

/// # Safety
/// `p` is null or a C string.
unsafe fn given(p: *const c_char) -> Option<String> {
    (!p.is_null()).then(|| unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()).filter(|v| !v.is_empty())
}

/// # Safety
/// `d` points to the defaults the build wrote.
unsafe fn settings(d: &Defaults, who: String) -> Result<Settings, String> {
    let psb = env("OLIVIADB_DLI_PSB").or(unsafe { given(d.psb) }).ok_or("no PSB: set OLIVIADB_DLI_PSB")?;
    let bmp = match env("OLIVIADB_DLI_REGION") {
        None => d.bmp != 0,
        Some(r) if r.eq_ignore_ascii_case("BMP") => true,
        Some(r) if r.eq_ignore_ascii_case("DLI") => false,
        Some(r) => return Err(format!("OLIVIADB_DLI_REGION={r}: DLI or BMP")),
    };
    let named = env("OLIVIADB_DLI_STORE").or(unsafe { given(d.store) });
    let create_store = named.is_some();
    let dbdlib = env("OLIVIADB_DLI_DBDLIB").or(unsafe { given(d.dbdlib) }).unwrap_or_else(|| "lib".into());
    let runtime = match env("OLIVIADB_DLI_RUNTIME").as_deref() {
        None | Some("ascii-be") => 1,
        Some("ebcdic") => 0,
        Some("ascii-le") => 2,
        Some(o) => return Err(format!("OLIVIADB_DLI_RUNTIME={o}: ebcdic, ascii-be or ascii-le")),
    };
    let mut outs = vec![];
    for v in env("OLIVIADB_DLI_OUT").iter().flat_map(|v| v.split(',')).map(str::trim).filter(|v| !v.is_empty()) {
        let (ds, file) = v.split_once('=').ok_or_else(|| format!("OLIVIADB_DLI_OUT: {v} is not DATASET=FILE"))?;
        outs.push((ds.to_string(), file.into()));
    }
    Ok(Settings {
        who,
        store: named.unwrap_or_else(|| "store".into()),
        create_store,
        libs: std::env::split_paths(&dbdlib).filter(|p| !p.as_os_str().is_empty()).collect(),
        outs,
        runtime,
        psb,
        bmp,
        // The environment's OLIVIADB_DLI_RANDOMIZERS is read by the run.
        randomizers: vec![],
        randomizer_hint: "; name it in OLIVIADB_DLI_RANDOMIZERS".into(),
    })
}

/// Runs the program `entry` in its region and returns the process exit status.
///
/// # Safety
/// `defaults` points to a [`Defaults`], `entry` is the entry of a COBOL program whose run time
/// is initialised, and no other thread runs.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_region_main(defaults: *const Defaults, entry: *mut c_void) -> c_int {
    let Some(d) = (unsafe { defaults.as_ref() }) else { return 1 };
    let who = unsafe { given(d.program) }.unwrap_or_else(|| "oliviadb".into());
    let r = unsafe { settings(d, who.clone()).and_then(|s| run(api(), &s, entry, d.last_runtime_error)) };
    match r {
        // As `oliviadb-dlirun` does.
        Ok(rc) => c_int::from(exit_status(&who, rc)),
        Err(m) => {
            eprintln!("{who}: {m}");
            1
        }
    }
}
