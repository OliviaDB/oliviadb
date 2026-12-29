// SPDX-License-Identifier: Apache-2.0
//! DL/I entry points with a C ABI (see `include/oliviadb_dli.h` for the contract).
//!
//! The Rust API of `oliviadb-dli` (`System`, `Program::call`) is the primary interface for
//! in-process hosts written in Rust; this crate wraps it for hosts that call through C:
//! `CBLTDLI`, `CEETDLI`, `ASMTDLI`, `PLITDLI` and `AIBTDLI`, plus explicit
//! `oliviadb_dli_call`. A system and its programs are not thread-safe: a host that calls from
//! several threads serializes its calls. The entry point names are IMS's call interfaces
//! (CEETDLI, the language-specific xxxTDLI, AIBTDLI: Application Programming,
//! SC19-3646-04, "Formatting DL/I calls for language interfaces", PDF p.229).
//!
//! Manuals cited (IMS 13, public):
//! SC19-3647-04 <https://public.dhe.ibm.com/software/IMS/documentation/ims13pdfs/IMS_13_Application_Programming_APIs.pdf>
//! SC19-3646-04 <https://public.dhe.ibm.com/software/IMS/documentation/ims13pdfs/IMS_13_Application_Programming.pdf>
//! SC19-3662-04 <https://public.dhe.ibm.com/software/IMS/documentation/ims13pdfs/IMS_13_System_Utilities.pdf>

#![allow(clippy::missing_safety_doc)]

use oliviadb_core::Options;
use oliviadb_core::vfs::OsVfs;
use oliviadb_dli::dbd::Rmname;
use oliviadb_dli::ebcdic::{from_ebcdic, to_ebcdic};
use oliviadb_dli::pcb::DB_MASK_FIXED;
use oliviadb_dli::randomizer::FnRandomizer;
use oliviadb_dli::{PcbRef, Program, Runtime, Status, System};

pub mod ext;
#[cfg(unix)]
pub mod local;
#[cfg(not(unix))]
#[path = "local_none.rs"]
pub mod local;
pub mod remote;
pub mod window;

/// The directory of this crate's sources (its header `include/oliviadb_dli.h` and the C test
/// programs in `tests/c`), for the tests of libraries built on it.
pub const SOURCE_DIR: &str = env!("CARGO_MANIFEST_DIR");
use std::cell::{Cell, RefCell};
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::sync::Arc;

/// A system shared by host threads: every call holds its lock for the call's duration
/// (a call never waits inside: lock conflicts return -3 and the host retries).
pub struct OliviaDbSystem {
    /// The DL/I system; in client mode a copy of the server's library in memory (the
    /// shadow: definitions only, no data).
    /// Shared by retrieval calls ([`oliviadb_dli::Program::call_shared`]), held alone by
    /// every other call and service.
    sys: std::sync::RwLock<System>,
    /// Client mode (C ABI 14): the server the calls go to.
    remote: Option<remote::Hub>,
    /// Client mode: `oliviadb_set_online` was said; programs are scheduled with `online=Y`.
    online: std::sync::atomic::AtomicBool,
}

impl OliviaDbSystem {
    fn local(sys: System) -> OliviaDbSystem {
        OliviaDbSystem { sys: std::sync::RwLock::new(sys), remote: None, online: Default::default() }
    }
}

pub struct OliviaDbProgram {
    /// The system the program was scheduled in, shared: a handle `oliviadb_close`d while the
    /// program still runs leaves the system alive until the program ends (`Arc::into_raw` made
    /// the handle; the program holds a clone), so no program reads a freed system.
    sys: Arc<OliviaDbSystem>,
    prog: Program,
    /// PCB storage: [0] the I/O PCB, [1..] the PSB's PCBs. Boxes keep addresses stable.
    pcbs: Vec<Box<[u8]>>,
    /// Index in `pcbs` of number 1 of the program's PCB list ([`oliviadb_set_pcb_list`]).
    list_from: usize,
    /// Host-owned masks registered for the entry points: (address, length) per PCB.
    host_masks: Vec<Option<(usize, usize)>>,
    /// Client mode: the program's connection and its number there, and what its last
    /// call answered (an abnormal end, the bytes of the I/O area returned, the statuses set
    /// in other PCBs).
    remote: Option<(remote::Link, u32)>,
    r_abend: Option<String>,
    r_used: usize,
    r_updates: Vec<(usize, Status, Option<String>)>,
    /// Client mode: the call-site layouts the server registered for this program, by
    /// (PCB, variant, JSON), and the one given for the next call when it was registered
    /// already ([`oliviadb_call_layout`]: sent again only before a call that writes).
    r_layouts: std::collections::HashMap<(u16, i32, String), u32>,
    r_pending: Option<(u16, i32, String)>,
    /// Client mode: results the server ran ahead of the program's last GN or GNP
    /// (spec/dli-programs.md 3.6), given while its calls stay the same.
    r_ahead: Option<Ahead>,
    /// Client mode: GHN/GHNP calls since the last call that was neither a GHN nor a REPL (the
    /// program's last sync point or keyed GU), and the same count of the cycle before it: the
    /// read-ahead of a hold walk is not run past the length the last cycle had.
    r_cyc_cur: u32,
    r_cyc_prev: u32,
    /// Client mode: how many calls to ask the server to run ahead next, by PCB and kind of
    /// walk ([`window`]): it grows while the program takes every result and shrinks to what it
    /// took when it leaves some.
    r_win: window::Windows,
    /// Client mode: read-aheads that gave results so far (the server numbers them the same).
    r_batches: u32,
    /// Client mode: the PCB of the last call when it was a GU (no read-ahead given for it).
    r_last_gu: Option<usize>,
    /// Client mode: the PCB and function of the last call when it was a GN, GNP, GHN or GHNP
    /// (the walk the next such call goes on with).
    r_last_walk: Option<(usize, Vec<u8>)>,
    /// Client mode: the call patterns learned, by PCB, and the occurrence being observed
    /// (spec/dli-programs.md 3.6, "Patterns").
    r_pat: PatState,
    /// Client mode, `defer_repl` on: a REPL the program made whose request is not sent yet
    /// (it answered blank), and the PCB of the last call when it was a successful GHU, GHN or
    /// GHNP (a REPL after it is deferred).
    r_defer: Option<Deferred>,
    r_hold: Option<usize>,
}

/// A REPL held back by `defer_repl` ([`flush_deferred`]).
struct Deferred {
    pcb: usize,
    func: Vec<u8>,
    io: Vec<u8>,
    mask: Vec<u8>,
}

/// The call patterns a program's client learned.
#[derive(Default)]
struct PatState {
    /// Patterns are not used on this connection (the switch is off or the server does not
    /// take them): nothing is learned.
    off: Cell<bool>,
    /// The PCB the occurrence in progress is on.
    pcb: usize,
    learner: oliviadb_dli::pattern::Learner,
    /// The pattern learned for each PCB.
    learned: std::collections::HashMap<usize, Learned>,
}

/// A pattern learned for a PCB, with the window of calls asked for it.
struct Learned {
    pattern: std::sync::Arc<oliviadb_dli::pattern::Pattern>,
    bytes: Vec<u8>,
    win: window::Window,
    /// The most calls a read-ahead of the pattern asks for: a few occurrences, so a walk that
    /// ends leaves little behind (a walk of unknown length is not run far ahead).
    cap: u16,
    /// Sent to the server already (it counts a pattern when it first arrives).
    announced: bool,
    /// Read-aheads of the pattern in a row that the program was given none of.
    misses: u8,
}

/// The pattern a read-ahead was run for, and where its next result belongs in it.
struct PatAhead {
    pattern: std::sync::Arc<oliviadb_dli::pattern::Pattern>,
    cursor: Option<oliviadb_dli::pattern::Pos>,
    /// The calls asked for.
    asked: u16,
}

/// Results run ahead of a program by the server, and the call they are results of.
struct Ahead {
    /// Run for a call pattern: each result belongs to the call the pattern says.
    pat: Option<PatAhead>,
    /// Run ahead of a GU: the results are those of the unqualified GNPs that follow it.
    after_gu: bool,
    /// How many results the server ran ahead, and whether the last one ended the data (GB or
    /// GE, Messages and Codes, Volume 4, GC19-4243-03, "GB" and "GE"): the window grows only
    /// for a read-ahead the server stopped by its own limits.
    got: u16,
    natural_end: bool,
    pcb: usize,
    func: Vec<u8>,
    ssas: Vec<Vec<u8>>,
    /// The mask the program was left with and the length of its I/O area (the server ran
    /// each next call with them): a call is served from here only while the program's are
    /// the same. A result carries the bytes its call returned in the I/O area; the others
    /// stay as the program has them, as after the call itself.
    mask: Vec<u8>,
    io_len: usize,
    items: std::collections::VecDeque<remote::Result_>,
    /// Shared with the control connection's thread: closed when the server asks for the
    /// read-ahead back; counts the results given.
    state: remote::AheadState,
}

thread_local! {
    static CURRENT: Cell<*mut OliviaDbProgram> = const { Cell::new(std::ptr::null_mut()) };
    static ARGC: Cell<i32> = const { Cell::new(-1) };
    static LAST_ERROR: RefCell<CString> = RefCell::new(CString::default());
    static ABEND: RefCell<CString> = RefCell::new(CString::default());
}

fn set_error(msg: impl Into<String>) {
    let s = msg.into().replace('\0', " ");
    LAST_ERROR.with(|e| *e.borrow_mut() = CString::new(s).unwrap_or_default());
}

/// Sets the message `oliviadb_last_error` gives on this thread (for bindings that refuse a call
/// before it reaches this ABI, such as the JNI binding's handle checks).
#[doc(hidden)]
pub fn set_last_error(msg: &str) {
    set_error(msg);
}

/// A caller's length, or a product of lengths, as a slice may have it: at most `isize::MAX`
/// bytes (`std::slice::from_raw_parts`, "Safety"), without overflow.
fn slice_len(a: usize, b: usize) -> Option<usize> {
    a.checked_mul(b).filter(|&n| n <= isize::MAX as usize)
}

fn status_code(s: Status) -> c_int {
    if s.is_ok() { 0 } else { ((s.0[0] as c_int) << 8) | s.0[1] as c_int }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_last_error() -> *const c_char {
    LAST_ERROR.with(|e| e.borrow().as_ptr())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_open(dir: *const c_char, sync: c_int) -> *mut OliviaDbSystem {
    if dir.is_null() {
        set_error("oliviadb_open: no directory");
        return std::ptr::null_mut();
    }
    if let Some(set) = remote::Settings::from_env() {
        return connect_remote(set);
    }
    let dir = unsafe { CStr::from_ptr(dir) }.to_string_lossy().into_owned();
    let opts = Options { sync: sync != 0, ..oliviadb_dli::store_options(None) };
    match System::open(OsVfs::arc(), &dir, opts) {
        Ok(mut sys) => {
            if let Some(x) = ext::get() {
                x.on_open(&mut sys);
            }
            Arc::into_raw(Arc::new(OliviaDbSystem::local(sys))) as *mut OliviaDbSystem
        }
        Err(e) => {
            set_error(e.to_string());
            std::ptr::null_mut()
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_close(sys: *mut OliviaDbSystem) {
    if !sys.is_null() {
        // The handle's reference; programs still scheduled hold their own (OliviaDbProgram::sys).
        drop(unsafe { Arc::from_raw(sys as *const OliviaDbSystem) });
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_define(sys: *mut OliviaDbSystem, src: *const c_char, len: usize) -> c_int {
    let Some(s) = (unsafe { sys.as_ref() }) else {
        return -1;
    };
    if src.is_null() {
        return -1;
    }
    if slice_len(len, 1).is_none() {
        set_error("length over isize::MAX");
        return -1;
    }
    let bytes = unsafe { std::slice::from_raw_parts(src as *const u8, len) };
    let text = String::from_utf8_lossy(bytes);
    let is_psb = text.lines().any(|l| l.split_whitespace().any(|w| w == "PSBGEN"));
    if let Some(r) = &s.remote {
        return match same_as_server(r, &text, is_psb) {
            Ok(()) => 0,
            Err(e) => {
                set_error(format!("oliviadb_define: {e}"));
                -1
            }
        };
    }
    let r = if is_psb { s.sys.write().unwrap().define_psb(&text).map(|_| ()) } else { s.sys.write().unwrap().define_dbd(&text).map(|_| ()) };
    match r {
        Ok(()) => 0,
        Err(e) => {
            set_error(e.to_string());
            -1
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_load_library(sys: *mut OliviaDbSystem, dir: *const c_char) -> c_int {
    let Some(s) = (unsafe { sys.as_ref() }) else {
        return -1;
    };
    if dir.is_null() {
        return -1;
    }
    let dir = unsafe { CStr::from_ptr(dir) }.to_string_lossy().into_owned();
    if let Some(r) = &s.remote {
        return match library_same_as_server(r, std::path::Path::new(&dir)) {
            Ok(()) => 0,
            Err(e) => {
                set_error(format!("oliviadb_load_library: {e}"));
                -1
            }
        };
    }
    match s.sys.write().unwrap().load_library(std::path::Path::new(&dir)) {
        Ok(()) => 0,
        Err(e) => {
            set_error(e.to_string());
            -1
        }
    }
}

fn runtime(code: c_int) -> Option<Runtime> {
    match code {
        0 => Some(Runtime::EBCDIC),
        1 => Some(Runtime::ASCII_BE),
        2 => Some(Runtime::ASCII_LE),
        _ => None,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_schedule(sys: *mut OliviaDbSystem, psb: *const c_char, rt: c_int) -> *mut OliviaDbProgram {
    unsafe { schedule_with(sys, psb, rt, "oliviadb_schedule", &[], |s, name, rt| s.schedule(name, rt)) }
}

/// ABI version 7: schedule a program of a DL/I batch step, saying whether the step has
/// BKO=Y (`bko` nonzero) and its log on disk (`disk_log` nonzero). Dynamic backout needs
/// both (System Definition, GC19-3660-04, "BKO= parameter for procedures", PDF p.548: "The
/// default is N", "Y applies only if the log data set is assigned to DASD"): then a ROLB
/// without an I/O area, SETS and ROLS back out; otherwise they get AL (Messages and Codes,
/// Volume 4, GC19-4243-03, "AL", PDF p.134). `oliviadb_schedule` schedules as BKO=N.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_schedule_batch(sys: *mut OliviaDbSystem, psb: *const c_char, rt: c_int, bko: c_int, disk_log: c_int) -> *mut OliviaDbProgram {
    unsafe {
        let y = |b: c_int| if b != 0 { "Y" } else { "N" };
        schedule_with(sys, psb, rt, "oliviadb_schedule_batch", &[("bko", y(bko)), ("disk_log", y(disk_log))], |s, name, rt| {
            let mut p = s.schedule(name, rt)?;
            p.set_dynamic_backout(bko != 0 && disk_log != 0);
            Ok(p)
        })
    }
}

unsafe fn schedule_with(
    sys: *mut OliviaDbSystem,
    psb: *const c_char,
    rt: c_int,
    what: &str,
    opts: &[(&str, &str)],
    make: impl FnOnce(&mut oliviadb_dli::System, &str, Runtime) -> Result<oliviadb_dli::Program, oliviadb_dli::Error>,
) -> *mut OliviaDbProgram {
    let Some(s) = (unsafe { sys.as_ref() }) else {
        return std::ptr::null_mut();
    };
    let Some(rt) = runtime(rt) else {
        set_error(format!("{what}: unknown runtime"));
        return std::ptr::null_mut();
    };
    if psb.is_null() {
        return std::ptr::null_mut();
    }
    let name = unsafe { CStr::from_ptr(psb) }.to_string_lossy().into_owned();
    // Client mode: the server lists the PSBs granted to this user, so one it did not list is not scheduled, with
    // the server's own text for it.
    if let Some(r) = &s.remote
        && !r.members.iter().any(|m| m.psb && m.name.eq_ignore_ascii_case(&name))
    {
        set_error(format!("{what}: PSB {name} is not on the server or not granted to this user"));
        return std::ptr::null_mut();
    }
    let prog = match make(&mut s.sys.write().unwrap(), &name, rt) {
        Ok(p) => p,
        Err(e) => {
            set_error(e.to_string());
            return std::ptr::null_mut();
        }
    };
    let mut pcbs: Vec<Box<[u8]>> = vec![];
    let mut io = vec![0u8; prog.mask_len(PcbRef::Io)].into_boxed_slice();
    prog.init_mask(PcbRef::Io, &mut io);
    pcbs.push(io);
    for i in 0..prog.pcb_count() {
        let mut m = vec![0u8; prog.mask_len(PcbRef::Db(i)).max(DB_MASK_FIXED)].into_boxed_slice();
        prog.init_mask(PcbRef::Db(i), &mut m);
        pcbs.push(m);
    }
    // Client mode: the program is scheduled in the server; the masks are the server's.
    let mut number = None;
    if let Some(r) = &s.remote {
        let mut opts = opts.to_vec();
        if s.online.load(std::sync::atomic::Ordering::Acquire) {
            opts.push(("online", "Y"));
        }
        loop {
            let (link, kept) = match r.take(prog.id()) {
                Ok(x) => x,
                Err(e) => {
                    set_error(format!("{what}: {e}"));
                    return std::ptr::null_mut();
                }
            };
            let answer = r.lock(&link, prog.id()).schedule(&name, rt_code(rt), &opts);
            match answer {
                Ok((n, masks)) => {
                    for (own, m) in pcbs.iter_mut().zip(masks) {
                        let k = own.len().min(m.len());
                        own[..k].copy_from_slice(&m[..k]);
                    }
                    r.scheduled(prog.id(), &link);
                    number = Some((link, n));
                    break;
                }
                // A connection kept from an earlier program may have ended since (a server's
                // idle limit, a restart): the server ends what it scheduled on one, so a new
                // connection is tried.
                Err(remote::Fail::Lost(_)) if kept => r.release(prog.id(), false),
                Err(f) => {
                    set_error(format!("{what}: {}", f.text()));
                    r.release(prog.id(), matches!(f, remote::Fail::Refused(_)));
                    return std::ptr::null_mut();
                }
            }
        }
    }
    let n = pcbs.len();
    // A reference of the program's own to the handle's system (made by Arc::into_raw).
    let sys = unsafe {
        Arc::increment_strong_count(sys as *const OliviaDbSystem);
        Arc::from_raw(sys as *const OliviaDbSystem)
    };
    // In process, sync points share log syncs with other programs' (group commit: `settle`).
    let mut prog = prog;
    prog.set_group_commit(true);
    Box::into_raw(Box::new(OliviaDbProgram {
        sys,
        prog,
        pcbs,
        host_masks: vec![None; n],
        remote: number,
        r_abend: None,
        r_used: 0,
        r_updates: vec![],
        r_layouts: Default::default(),
        r_pending: None,
        r_ahead: None,
        r_cyc_cur: 0,
        r_cyc_prev: 0,
        r_win: Default::default(),
        r_batches: 0,
        r_last_gu: None,
        r_last_walk: None,
        r_pat: Default::default(),
        r_defer: None,
        r_hold: None,
        list_from: 0,
    }))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_pcb_count(prog: *const OliviaDbProgram) -> c_int {
    unsafe { prog.as_ref() }.map_or(0, |p| p.pcbs.len() as c_int)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_pcb_address(prog: *mut OliviaDbProgram, i: c_int) -> *mut c_void {
    let Some(p) = (unsafe { prog.as_mut() }) else {
        return std::ptr::null_mut();
    };
    match p.pcbs.get_mut(i.max(0) as usize) {
        Some(b) => b.as_mut_ptr() as *mut c_void,
        None => std::ptr::null_mut(),
    }
}

fn pcb_ref(i: usize) -> PcbRef {
    if i == 0 { PcbRef::Io } else { PcbRef::Db(i - 1) }
}

/// ABI version 22. Whether the PCB list of this program starts with the I/O PCB (`io_pcb`
/// non-zero, the default: a BMP, or a batch program of a PSB with `CMPAT=YES`) or with the
/// first database PCB (IMS System Utilities, PSBGEN statement, `CMPAT=`). The host that passes
/// the list says so; it only changes the numbering of [`oliviadb_program_pcb`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_set_pcb_list(prog: *mut OliviaDbProgram, io_pcb: c_int) -> c_int {
    let Some(p) = (unsafe { prog.as_mut() }) else { return -1 };
    p.list_from = usize::from(io_pcb == 0);
    0
}

/// ABI version 22. The address of PCB `n` (from 1) of the current program's PCB list, for a
/// COBOL program that has no list of its own: `number` is a binary fullword in the program's
/// byte order, `address` receives the pointer (null when `n` is outside the list). 0, or -1
/// with `oliviadb_last_error()`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_program_pcb(number: *const c_void, address: *mut *mut c_void) -> c_int {
    if number.is_null() || address.is_null() {
        set_error("oliviadb_program_pcb: the number and the address are needed");
        return -1;
    }
    let Some(p) = current() else {
        set_error("oliviadb_program_pcb: no current program (oliviadb_set_current)");
        return -1;
    };
    let n = p.prog.rt.read_fullword(unsafe { std::slice::from_raw_parts(number as *const u8, 4) });
    let found = usize::try_from(n).ok().and_then(|n| n.checked_sub(1)).and_then(|i| p.pcbs.get_mut(p.list_from + i));
    let found = found.map(|b| b.as_mut_ptr() as *mut c_void);
    // The pointer item of a COBOL record may stand at any offset.
    unsafe { address.write_unaligned(found.unwrap_or(std::ptr::null_mut())) };
    if found.is_none() {
        set_error(format!("oliviadb_program_pcb: PCB {n} is not in the program's PCB list"));
        return -1;
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_io_size(prog: *const OliviaDbProgram, i: c_int) -> usize {
    unsafe { prog.as_ref() }.map_or(0, |p| p.prog.io_size(pcb_ref(i.max(0) as usize)))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_terminate(prog: *mut OliviaDbProgram) -> c_int {
    if prog.is_null() {
        return -1;
    }
    let p = unsafe { Box::from_raw(prog) };
    CURRENT.with(|c| {
        if c.get() == prog {
            c.set(std::ptr::null_mut())
        }
    });
    let mut p = p;
    ahead_end(&mut p);
    if let Err(c) = flush_deferred(&mut p, None) {
        // The REPL the program was told went well did not: the program ends backed out.
        if let Some((r, n)) = remote_of(&p) {
            let ended = r.lock().end(n, 1).is_ok();
            release(r, ended);
        }
        return c;
    }
    if let Some((r, n)) = remote_of(&p) {
        let ended = r.lock().end(n, 0);
        let ok = ended.is_ok();
        release(r, ok);
        return match ended {
            Ok(()) => 0,
            Err(f) => {
                set_error(format!("oliviadb_terminate: {}", f.text()));
                f.code()
            }
        };
    }
    // A BMP (oliviadb_set_bmp) that made Fast Path calls, reads too, since its last sync point ends as
    // the Fast Path extension says (U1008, backed out): -1 with the abend code in the error
    // (Application Programming, "Checkpoints in batch-oriented BMPs").
    match p.prog.end(&mut p.sys.sys.write().unwrap()) {
        Ok(None) => 0,
        Ok(Some(code)) => {
            set_error(format!(
                "oliviadb_terminate: the BMP ends abnormally ({code}): Fast Path calls after its last sync point; what it changed since that point is backed out"
            ));
            -1
        }
        Err(e) => {
            set_error(e.to_string());
            -1
        }
    }
}

/// ABI version 15. The program runs as a BMP of an online system (`on` non-zero): it may use
/// DEDBs and MSDBs, which a DB batch program cannot (their calls then get AO, IMS
/// Application Programming, "DB batch processing"), and one that ends with Fast Path calls
/// after its last sync point ends abnormally (`oliviadb_terminate`). Not in client mode.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_set_bmp(prog: *mut OliviaDbProgram, on: c_int) -> c_int {
    let Some(p) = (unsafe { prog.as_mut() }) else { return -1 };
    if remote_of(p).is_some() {
        set_error("oliviadb_set_bmp: not available in client mode (the server's program runs as the server schedules it)");
        return -1;
    }
    p.prog.set_bmp(on != 0);
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_abort(prog: *mut OliviaDbProgram) {
    if prog.is_null() {
        return;
    }
    CURRENT.with(|c| {
        if c.get() == prog {
            c.set(std::ptr::null_mut())
        }
    });
    let p = unsafe { Box::from_raw(prog) };
    if let Some((r, n)) = remote_of(&p) {
        // The server backs the program out (and does so too if the connection is gone).
        let ended = r.lock().end(n, 1).is_ok();
        release(r, ended);
        return;
    }
    p.prog.abort();
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_set_current(prog: *mut OliviaDbProgram) {
    CURRENT.with(|c| c.set(prog));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_set_argc(n: c_int) {
    ARGC.with(|a| a.set(n));
}

/// Execute a call given as an argument list (function, PCB, I/O area, SSAs...).
unsafe fn dispatch(p: &mut OliviaDbProgram, args: &[*mut c_void]) -> c_int {
    // oliviadb_last_error is this call's: an earlier call's reason does not stay with its status.
    set_error("");
    if args.is_empty() {
        set_error("DL/I call without a function code: no argument count (CALL without USING)");
        return -1;
    }
    if args[0].is_null() {
        set_error("DL/I call without a function code");
        return -1;
    }
    let func = unsafe { std::slice::from_raw_parts(args[0] as *const u8, 4) };
    // The PCB, by address.
    let (pi, mut scratch) = match args.get(1) {
        None => (0usize, Some(vec![0u8; 64])),
        Some(&a) => match p.pcbs.iter().position(|b| std::ptr::eq(b.as_ptr() as *const c_void, a as *const c_void)) {
            Some(i) => (i, None),
            None => match p.host_masks.iter().position(|m| m.is_some_and(|(ptr, _)| ptr == a as usize)) {
                // A host-owned mask: run the call on it.
                Some(i) => {
                    let (ptr, len) = p.host_masks[i].unwrap();
                    let mem = unsafe { std::slice::from_raw_parts_mut(ptr as *mut u8, len) };
                    let mut v: Vec<OliviaDbArg> = vec![];
                    for &x in args.iter().skip(2) {
                        if x.is_null() {
                            break;
                        }
                        v.push(OliviaDbArg { ptr: x, len: 0 });
                    }
                    return unsafe { call_on(p, i, func, mem, &v, true) };
                }
                None => {
                    set_error("DL/I call names an address that is not one of the program's PCBs");
                    return -1;
                }
            },
        },
    };
    let pcb = pcb_ref(pi);
    if pi == 0 && scratch.is_none() {
        return unsafe { dispatch_io(p, func, &args[2..]) };
    }
    let special = unsafe { stat_snap_lens(p, func, args.get(2).copied(), args.get(3).copied()) };
    let io_len = special.map_or(p.prog.io_size(pcb), |x| x.0);
    let mut empty: [u8; 0] = [];
    let io: &mut [u8] = match args.get(2) {
        Some(&a) if !a.is_null() && io_len > 0 => unsafe { std::slice::from_raw_parts_mut(a as *mut u8, io_len) },
        _ => &mut empty,
    };
    let mut ssas: Vec<&[u8]> = Vec::with_capacity(args.len().saturating_sub(3));
    for &a in args.iter().skip(3) {
        if a.is_null() {
            break;
        }
        let base = a as *const u8;
        let n = match special {
            Some((_, f)) if f > 0 => f,
            _ => p.prog.ssa_extent(pcb, 4096, |i| unsafe { *base.add(i) }),
        };
        ssas.push(unsafe { std::slice::from_raw_parts(base, n) });
    }
    let st = if p.remote.is_some() {
        let r = match scratch.as_mut() {
            Some(s) => {
                let mut args: Vec<&mut [u8]> = vec![io];
                let mut own: Vec<Vec<u8>> = ssas.iter().map(|x| x.to_vec()).collect();
                args.extend(own.iter_mut().map(|x| x.as_mut_slice()));
                remote_call(p, 0, func, s, &mut args)
            }
            None => {
                let mut mem = std::mem::take(&mut p.pcbs[pi]);
                let mut own: Vec<Vec<u8>> = ssas.iter().map(|x| x.to_vec()).collect();
                let mut args: Vec<&mut [u8]> = vec![io];
                args.extend(own.iter_mut().map(|x| x.as_mut_slice()));
                let r = remote_call(p, pi, func, &mut mem, &mut args);
                p.pcbs[pi] = mem;
                r
            }
        };
        match r {
            Ok(st) => st,
            Err(code) => return code,
        }
    } else {
        match scratch.as_mut() {
            Some(s) => p.prog.call(&mut p.sys.sys.write().unwrap(), func, PcbRef::Io, s, io, &ssas),
            None => {
                let mem: &mut [u8] = &mut p.pcbs[pi];
                local_call(&p.sys, &mut p.prog, func, pcb, mem, io, &ssas)
            }
        }
    };
    if let Err(e) = settle(p) {
        set_error(e.to_string());
        return -1;
    }
    if let Some(a) = abend_of(p) {
        set_error(abend_message(&p.prog, &a));
        return -2;
    }
    if st == Status::WAIT {
        return -3;
    }
    if st == Status::AO
        && let Some(e) = p.prog.last_error()
    {
        set_error(e.to_string());
    }
    status_code(st)
}

/// The text of an abnormal end: with the reason where the abend code alone does not say it
/// (XRST that cannot reposition GSAM).
fn abend_message(prog: &Program, code: &str) -> String {
    match prog.last_error() {
        Some(why) if code == "U0273" => format!("program ended abnormally: {code}: {why}"),
        _ => format!("program ended abnormally: {code}"),
    }
}

/// A commit point the last call wrote without syncing (group commit): wait until it is
/// durable without the system's lock, then release the program's locks. The call returns
/// only after this, so a returned commit point is durable.
fn settle(p: &mut OliviaDbProgram) -> Result<(), oliviadb_dli::Error> {
    let Some(pending) = p.prog.take_pending_sync() else { return Ok(()) };
    let r = pending.wait(&p.sys.sys);
    p.prog.after_durable(&mut p.sys.sys.write().unwrap());
    r.map_err(oliviadb_dli::Error::from)
}

/// STAT and SNAP given by address only: the I/O area's length (STAT: the stat function's
/// minimum, `oliviadb_dli::program::stat_io_len`; SNAP: the LL of its parameters, at most 22)
/// and the stat function's (9 bytes). `None` for other calls.
unsafe fn stat_snap_lens(p: &OliviaDbProgram, func: &[u8], io: Option<*mut c_void>, arg: Option<*mut c_void>) -> Option<(usize, usize)> {
    let rt = p.prog.rt;
    match &rt.charset.decode(func)[..] {
        b"STAT" => {
            let f = arg.filter(|a| !a.is_null())?;
            let f = unsafe { std::slice::from_raw_parts(f as *const u8, 9) };
            Some((oliviadb_dli::program::stat_io_len(rt, f), 9))
        }
        b"SNAP" => {
            let n = match io.filter(|a| !a.is_null()) {
                Some(a) => {
                    let b = unsafe { std::slice::from_raw_parts(a as *const u8, 2) };
                    (if rt.big_endian { u16::from_be_bytes([b[0], b[1]]) } else { u16::from_le_bytes([b[0], b[1]]) } as usize).clamp(2, 22)
                }
                None => 0,
            };
            Some((n, 0))
        }
        _ => None,
    }
}

/// A system service call on the I/O PCB: the argument sizes come from the call's own
/// length fields (symbolic CHKP/XRST: fullword lengths before each area; SETS, SETU,
/// ROLS, LOG, INIT: the LL of the I/O area).
unsafe fn dispatch_io(p: &mut OliviaDbProgram, func: &[u8], rest: &[*mut c_void]) -> c_int {
    let args = unsafe { io_args(p.prog.rt, func, rest) };
    let mut mem = std::mem::take(&mut p.pcbs[0]);
    let r = unsafe { call_on(p, 0, func, &mut mem, &args, false) };
    p.pcbs[0] = mem;
    r
}

/// Argument areas of a system service call whose caller gave no lengths: from the
/// call's own length fields (symbolic CHKP/XRST: fullword lengths before each area;
/// SETS, SETU, ROLS, LOG, INIT: the LL of the I/O area). The I/O area of CHKP is its 8-byte
/// ID and that of XRST has 14 bytes; the "i/o area length" of their symbolic forms is "no
/// longer used by IMS" and may be the address of any area (Application Programming APIs,
/// IMS 15.5, "CHKP (basic) call", "CHKP (symbolic) call", "XRST call"), so it is never a length
/// here: a program may pass an 8-byte literal with nothing after it.
unsafe fn io_args(rt: Runtime, func: &[u8], rest: &[*mut c_void]) -> Vec<OliviaDbArg> {
    let f = String::from_utf8_lossy(&rt.charset.decode(func)).trim_end().to_string();
    let word = |a: *mut c_void| -> usize {
        let b = unsafe { std::slice::from_raw_parts(a as *const u8, 4) };
        rt.read_fullword(b).clamp(0, 1 << 20) as usize
    };
    let ll = |a: *mut c_void| -> usize {
        let b = unsafe { std::slice::from_raw_parts(a as *const u8, 2) };
        (if rt.big_endian { u16::from_be_bytes([b[0], b[1]]) } else { u16::from_le_bytes([b[0], b[1]]) }) as usize
    };
    let rest: Vec<*mut c_void> = rest.iter().copied().take_while(|a| !a.is_null()).collect();
    let mut sizes: Vec<usize> = vec![];
    let id = if f == "XRST" { 14 } else { 8 };
    match f.as_str() {
        "CHKP" | "XRST" if rest.len() >= 2 => {
            sizes.push(0);
            sizes.push(id);
            let mut k = 2;
            while k + 1 < rest.len() {
                sizes.push(4);
                sizes.push(word(rest[k]));
                k += 2;
            }
        }
        "CHKP" | "XRST" => sizes.extend(rest.iter().take(1).map(|_| id)),
        "SETS" | "SETU" | "ROLS" | "LOG" | "INIT" => {
            if let Some(&a) = rest.first() {
                sizes.push(ll(a).clamp(2, 32767));
            }
            if rest.len() > 1 {
                sizes.push(4);
            }
        }
        "DEQ" => sizes.extend(rest.iter().take(1).map(|_| 1)),
        _ => {}
    }
    sizes.iter().zip(rest.iter()).map(|(&n, &a)| OliviaDbArg { ptr: a, len: n }).collect()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_dli_call(prog: *mut OliviaDbProgram, argc: c_int, argv: *const *mut c_void) -> c_int {
    let Some(p) = (unsafe { prog.as_mut() }) else {
        return -1;
    };
    if argv.is_null() || argc <= 0 {
        return -1;
    }
    let args = unsafe { std::slice::from_raw_parts(argv, argc as usize) };
    unsafe { dispatch(p, args) }
}

const MAX_ARGS: usize = 19;

fn current() -> Option<&'static mut OliviaDbProgram> {
    let p = CURRENT.with(|c| c.get());
    unsafe { p.as_mut() }
}

/// Whether `arg0` points at a parmcount (a fullword 1..=18) rather than a function code.
unsafe fn parmcount(arg0: *mut c_void, rt: Runtime) -> Option<usize> {
    if arg0.is_null() {
        return None;
    }
    let b = unsafe { std::slice::from_raw_parts(arg0 as *const u8, 4) };
    let v = rt.read_fullword(b);
    (1..=18).contains(&v).then_some(v as usize)
}

#[cfg(unix)]
unsafe extern "C" {
    fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
}

/// [`host_cobol_argc`] in a gcobol process that has no usable count (no gcobol `CALL` yet): a
/// C caller's parmcount or oliviadb_set_argc still applies, a list ended by NULL is not read.
const NO_COUNT: c_int = -1;
/// The gcobol `CALL` that is running passed nothing: not even the first argument may be read.
const NO_ARGUMENTS: c_int = -2;

/// The number of arguments of the COBOL `CALL` that is running, from the COBOL run time of the
/// process, or 0 when the process has none (or none that tells). GnuCOBOL 3.x sets the count
/// before every `CALL` (`cob_glob_ptr->cob_call_params`, the generated code's own store) and
/// gives it to C as `int cob_get_num_params(void)`, declared in libcob/common.h under "Functions
/// in move.c for C access to COBOL data - GnuCOBOL COBOL-C-API" and implemented in
/// libcob/call.c of GnuCOBOL 3.2: "the parameters of the most recent COBOL CALL statement"
/// (https://gnucobol.sourceforge.io/doxygen/gnucobol-2/common_8c.html; the GnuCOBOL
/// Programmer's Guide does not document the function). It is looked up with `dlsym` in the
/// symbols the process has, so the library has no link dependency on libcob; a lookup that
/// finds nothing is retried on the next call (libcob may be loaded later).
///
/// GCC COBOL (gcobol) keeps it in `int __gg__call_parameter_count` of libgcobol, which its
/// generated code sets before every CALL ("Let the called program know how many parameters we
/// are passing", gcc/cobol/genapi.cc; defined in libgcobol/libgcobol.cc, where it holds a very
/// large number while no count is set). It is looked up the same way, after GnuCOBOL's.
///
/// Either count is only
/// what the last COBOL CALL passed: a C caller in a process that also runs COBOL must give its
/// own count (a parmcount, `oliviadb_set_argc`), which comes first.
fn host_cobol_argc() -> i32 {
    #[cfg(unix)]
    {
        use std::sync::atomic::{AtomicUsize, Ordering};
        // The address of a symbol of the process, 0 while there is none.
        fn lookup(cache: &AtomicUsize, name: &std::ffi::CStr) -> usize {
            let mut a = cache.load(Ordering::Relaxed);
            if a == 0 {
                // RTLD_DEFAULT: the global symbols of the process (null on Linux, -2 on macOS).
                let default: *mut c_void = if cfg!(target_vendor = "apple") { -2isize as *mut c_void } else { std::ptr::null_mut() };
                a = unsafe { dlsym(default, name.as_ptr()) } as usize;
                cache.store(a, Ordering::Relaxed);
            }
            a
        }
        static F: AtomicUsize = AtomicUsize::new(0);
        let f = lookup(&F, c"cob_get_num_params");
        if f != 0 {
            let get: unsafe extern "C" fn() -> c_int = unsafe { std::mem::transmute(f) };
            return unsafe { get() };
        }
        static G: AtomicUsize = AtomicUsize::new(0);
        let g = lookup(&G, c"__gg__call_parameter_count");
        if g != 0 {
            // SAFETY: the symbol is libgcobol's `int`, written by the thread that makes the call.
            let n = unsafe { std::ptr::read(g as *const c_int) };
            return match n {
                0 => NO_ARGUMENTS,
                _ if (1..=MAX_ARGS as c_int).contains(&n) => n,
                _ => NO_COUNT,
            };
        }
    }
    0
}

/// The arguments of a DL/I entry by the rules of the header: `arg0`, then as many more as the
/// parmcount, the count set with oliviadb_set_argc, the count of the running COBOL `CALL`
/// ([`host_cobol_argc`]), or the first NULL says, each taken from
/// `next`. Only slots below that count are ever taken: an argument slot past what a caller
/// passed is never read, not even copied (a variadic caller with few arguments pushed nothing
/// there).
unsafe fn gather(arg0: *mut c_void, rt: Runtime, next: &mut dyn FnMut() -> *mut c_void) -> Vec<*mut c_void> {
    unsafe { gather_from(arg0, rt, next) }.0
}

/// [`gather`], and whether the call is a COBOL `CALL` of the process's COBOL run time: no count
/// was set with `oliviadb_set_argc` and the run time's count of the last `CALL` is the one of
/// this call (the count came from it, or equals the parmcount plus the parmcount itself).
unsafe fn gather_from(arg0: *mut c_void, rt: Runtime, next: &mut dyn FnMut() -> *mut c_void) -> (Vec<*mut c_void>, bool) {
    let mut v: Vec<*mut c_void> = vec![];
    let explicit = ARGC.with(|a| a.replace(-1));
    let mut cobol = false;
    if explicit <= 0 && host_cobol_argc() == NO_ARGUMENTS {
        return (v, cobol);
    }
    match unsafe { parmcount(arg0, rt) } {
        Some(n) => {
            cobol = explicit <= 0 && host_cobol_argc() == (n + 1) as i32;
            for _ in 0..n.min(MAX_ARGS) {
                v.push(next());
            }
        }
        None => {
            v.push(arg0);
            let hosted = if explicit > 0 { 0 } else { host_cobol_argc() };
            if hosted == NO_COUNT {
                return (vec![], false);
            }
            if explicit > 0 {
                for _ in 1..(explicit as usize).min(MAX_ARGS) {
                    v.push(next());
                }
            } else if hosted > 0 {
                cobol = true;
                for _ in 1..(hosted as usize).min(MAX_ARGS) {
                    v.push(next());
                }
            } else {
                for _ in 1..MAX_ARGS {
                    let p = next();
                    if p.is_null() {
                        break;
                    }
                    v.push(p);
                }
            }
        }
    }
    (v, cobol)
}

/// What a COBOL `CALL 'CBLTDLI'` gets back. IMS's COBOL interface routine does not return the
/// status code as its result: of the C routine ctdli the manual says "Unlike the COBOL, PL/I, and
/// Pascal interface routines, ctdli also returns the status code as its result" (IMS 15.1,
/// Application Programming, chapter 11 "Writing your application programs for IMS DB", the
/// C language example, note 8; https://www.ibm.com/docs/en/SSEPH2_15.1.0/pdf/IMS_15_Application_Programming.pdf).
/// The manual does not say what else the COBOL routine returns, so a status (the two characters
/// as a number, which GnuCOBOL would store in RETURN-CODE) is returned as 0 to a COBOL caller;
/// the failures that are not statuses (-1, -2, -3) are returned as they are. A C caller gets the
/// result unchanged.
fn cobol_result(cobol: bool, r: c_int) -> c_int {
    if cobol && r > 0 { 0 } else { r }
}

/// The DL/I entry points (C ABI 13). Each has two forms:
///
/// * `NAME`, for callers of any kind. On Linux and on x86-64 a variadic function: there a
///   caller that does not use the variadic convention (a GnuCOBOL `CALL`) passes its
///   arguments where variadic ones go anyway. On Apple arm64, where variadic arguments go on
///   the stack while fixed ones use x0-x7 first, `NAME` takes eight fixed (register)
///   parameters and the rest variadically, which is where a fixed-arity caller puts them;
///   registers past the count are not memory, and stack slots are taken one by one only
///   below the count ([`gather`]).
/// * `oliviadb_NAME_va`, plainly variadic everywhere: what a variadic C caller on Apple arm64
///   must call. oliviadb_dli.h maps `NAME` to it there (`#define CBLTDLI oliviadb_CBLTDLI_va`),
///   so C sources call `NAME` on every platform.
macro_rules! dli_entry {
    ($name:ident, $va:ident, $body:ident, $lower:ident) => {
        /// The name GCC COBOL (gcobol) gives `CALL 'NAME'`: its default CALL-CONVENTION COBOL
        /// renders the target in lowercase (the gcobol manual, ">>CALL-CONVENTION"), and it
        /// declares the call variadic on every target.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $lower(arg0: *mut c_void, mut args: ...) -> c_int {
            let mut next = || unsafe { args.next_arg::<*mut c_void>() };
            unsafe { $body(arg0, &mut next) }
        }

        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $va(arg0: *mut c_void, mut args: ...) -> c_int {
            let mut next = || unsafe { args.next_arg::<*mut c_void>() };
            unsafe { $body(arg0, &mut next) }
        }

        #[cfg(not(all(target_vendor = "apple", target_arch = "aarch64")))]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(arg0: *mut c_void, mut args: ...) -> c_int {
            let mut next = || unsafe { args.next_arg::<*mut c_void>() };
            unsafe { $body(arg0, &mut next) }
        }

        #[cfg(all(target_vendor = "apple", target_arch = "aarch64"))]
        #[unsafe(no_mangle)]
        #[allow(clippy::too_many_arguments)]
        pub unsafe extern "C" fn $name(
            a0: *mut c_void,
            a1: *mut c_void,
            a2: *mut c_void,
            a3: *mut c_void,
            a4: *mut c_void,
            a5: *mut c_void,
            a6: *mut c_void,
            a7: *mut c_void,
            mut args: ...
        ) -> c_int {
            let regs = [a1, a2, a3, a4, a5, a6, a7];
            let mut i = 0;
            let mut next = || {
                i += 1;
                if i <= regs.len() { regs[i - 1] } else { unsafe { args.next_arg::<*mut c_void>() } }
            };
            unsafe { $body(a0, &mut next) }
        }
    };
}

unsafe fn cbltdli_body(arg0: *mut c_void, next: &mut dyn FnMut() -> *mut c_void) -> c_int {
    let Some(p) = current() else {
        set_error("CBLTDLI: no current program (oliviadb_set_current)");
        return -1;
    };
    let (v, cobol) = unsafe { gather_from(arg0, p.prog.rt, next) };
    cobol_result(cobol, unsafe { dispatch(p, &v) })
}
dli_entry!(CBLTDLI, oliviadb_CBLTDLI_va, cbltdli_body, cbltdli);

unsafe fn ceetdli_body(arg0: *mut c_void, next: &mut dyn FnMut() -> *mut c_void) -> c_int {
    let Some(p) = current() else {
        set_error("CEETDLI: no current program (oliviadb_set_current)");
        return -1;
    };
    let v = unsafe { gather(arg0, p.prog.rt, next) };
    unsafe { dispatch(p, &v) }
}
dli_entry!(CEETDLI, oliviadb_CEETDLI_va, ceetdli_body, ceetdli);

unsafe fn asmtdli_body(arg0: *mut c_void, next: &mut dyn FnMut() -> *mut c_void) -> c_int {
    let Some(p) = current() else {
        set_error("ASMTDLI: no current program (oliviadb_set_current)");
        return -1;
    };
    let v = unsafe { gather(arg0, p.prog.rt, next) };
    unsafe { dispatch(p, &v) }
}
dli_entry!(ASMTDLI, oliviadb_ASMTDLI_va, asmtdli_body, asmtdli);

/// PL/I: parmcount first (always: Application Programming APIs, SC19-3647-04, "Database
/// management call summary", PDF p.15), then function, the address of a PCB pointer, the
/// I/O area and SSAs. The PL/I db pcb argument is the PCB based on a pointer variable
/// (Application Programming, SC19-3646-04, "Application programming for PL/I", PDF
/// p.240-241); that a C host passes the address of that pointer, and the other arguments
/// directly, is OliviaDB's interface.
unsafe fn plitdli_body(parm: *mut c_void, next: &mut dyn FnMut() -> *mut c_void) -> c_int {
    let Some(p) = current() else {
        set_error("PLITDLI: no current program (oliviadb_set_current)");
        return -1;
    };
    let Some(n) = (unsafe { parmcount(parm, p.prog.rt) }) else {
        set_error("PLITDLI: the first argument must be the parmcount");
        return -1;
    };
    let mut v: Vec<*mut c_void> = vec![];
    for _ in 0..n.min(MAX_ARGS) {
        v.push(next());
    }
    if v.len() >= 2 && !v[1].is_null() {
        v[1] = unsafe { *(v[1] as *const *mut c_void) };
    }
    unsafe { dispatch(p, &v) }
}
dli_entry!(PLITDLI, oliviadb_PLITDLI_va, plitdli_body, plitdli);

// AIB fields (application interface block), offsets as documented for the AIB in the
// IMS "Application Programming APIs" manual.
const AIB_ID: usize = 0;
const AIB_LEN: usize = 8;
const AIB_SFUNC: usize = 12;
const AIB_RSNM1: usize = 20;
const AIB_OALEN: usize = 44;
const AIB_OAUSE: usize = 48;
const AIB_RSA1: usize = 76;
const AIB_RETRN: usize = 64;
const AIB_REASN: usize = 68;
const AIB_MIN_LEN: usize = 128;

/// AIBTDLI: function, AIB, I/O area, SSAs. The PCB is found by the name in AIBRSNM1
/// (`IOPCB` names the I/O PCB). AIBRETRN/AIBREASN: 0/0 when the status code is blank;
/// X'900' when it is not (look at the PCB), the reason code left as it was (Messages and
/// Codes, Volume 4, GC19-4243-03, "AIB return and reason codes", 0900, PDF p.288);
/// X'104'/X'208' when no PCB has the name (same section, 0104/0208, PDF p.273).
/// AIBOAUSE and the resource address fields are not set in phase 0 (a 64-bit host
/// address does not fit the AIB's fullword).
unsafe fn aibtdli_body(arg0: *mut c_void, next: &mut dyn FnMut() -> *mut c_void) -> c_int {
    let Some(p) = current() else {
        set_error("AIBTDLI: no current program (oliviadb_set_current)");
        return -1;
    };
    let rt = p.prog.rt;
    let mut v = unsafe { gather(arg0, rt, next) };
    if v.len() < 2 || v[1].is_null() || v[0].is_null() {
        set_error("AIBTDLI: no function or no AIB");
        return -1;
    }
    let aib_ptr = v[1] as *mut u8;
    let put = move |off: usize, val: i32| unsafe { std::ptr::copy_nonoverlapping(rt.fullword(val).as_ptr(), aib_ptr.add(off), 4) };
    let func = rt.charset.decode(unsafe { std::slice::from_raw_parts(v[0] as *const u8, 4) });
    // The calls that return data in the I/O area (AIBOALEN must give its length).
    let returns_data = matches!(&func[..], b"GU  " | b"GHU " | b"GN  " | b"GHN " | b"GNP " | b"GHNP");
    let (pi, oalen) = {
        // The AIB mask's fixed part is 128 bytes (Application Programming, IMS 15.5,
        // "Specifying the AIB mask", Table 36); AIBLEN below it: AIBRETRN X'104', AIBREASN
        // X'228', no call (Messages and Codes, Volume 4, IMS 15.5, chapter 19, PDF p.324).
        let head = unsafe { std::slice::from_raw_parts(aib_ptr as *const u8, AIB_LEN + 4) };
        let eye = rt.charset.decode(&head[AIB_ID..AIB_ID + 8]);
        if &eye[..6] != b"DFSAIB" {
            set_error("AIBTDLI: AIB eye-catcher missing");
            return -1;
        }
        if (rt.read_fullword(&head[AIB_LEN..AIB_LEN + 4]) as usize) < AIB_MIN_LEN {
            put(AIB_RETRN, 0x104);
            put(AIB_REASN, 0x228);
            set_error("AIBTDLI: AIBLEN below the AIB's 128 bytes");
            return -1;
        }
        let aib = unsafe { std::slice::from_raw_parts(aib_ptr as *const u8, AIB_MIN_LEN) };
        if &func[..] == b"INQY" {
            return unsafe { aib_inqy(p, aib_ptr, &v) };
        }
        // GUR through the AIB: X'104'/X'248', "the correct PCB name specified to access the IMS
        // catalog was not found" (Application Programming APIs, IMS 15.5, "GUR call", p.21-22):
        // OliviaDB has no IMS catalog database.
        if &func[..] == b"GUR " {
            put(AIB_RETRN, 0x104);
            put(AIB_REASN, 0x248);
            set_error("AIBTDLI GUR: OliviaDB has no IMS catalog database");
            return -1;
        }
        // A subfunction on a call that takes none: X'104'/X'218', no call (PDF p.323). Of the
        // calls OliviaDB serves only INQY takes one (above).
        if rt.charset.decode(&aib[AIB_SFUNC..AIB_SFUNC + 8]).iter().any(|&b| b != b' ' && b != 0) {
            put(AIB_RETRN, 0x104);
            put(AIB_REASN, 0x218);
            set_error("AIBTDLI: AIBSFUNC given on a call without subfunctions");
            return -1;
        }
        let name = String::from_utf8_lossy(&rt.charset.decode(&aib[AIB_RSNM1..AIB_RSNM1 + 8])).trim_end().to_string();
        // IOPCB names the I/O PCB, other names are PCBNAME= of the PSB (Application
        // Programming, SC19-3646-04, "AIB mask", Resource Name (AIBRSNM1), PDF p.250).
        let pi = if name == "IOPCB" { Some(0) } else { p.prog.pcb_by_name(&name).map(|i| i + 1) };
        (pi, rt.read_fullword(&aib[AIB_OALEN..AIB_OALEN + 4]))
    };
    let Some(pi) = pi else {
        put(AIB_RETRN, 0x104);
        put(AIB_REASN, 0x208);
        set_error("AIBTDLI: no PCB has the resource name");
        return -1;
    };
    // No I/O area length on a call that returns data: X'104'/X'210', no data (PDF p.323).
    if returns_data && oalen <= 0 {
        put(AIB_RETRN, 0x104);
        put(AIB_REASN, 0x210);
        set_error("AIBTDLI: AIBOALEN is not positive on a call that returns data");
        return -1;
    }
    v[1] = p.pcbs[pi].as_mut_ptr() as *mut c_void;
    let st = unsafe { dispatch(p, &v) };
    // AIBRSA1: which PCB the call used, as a token (its number in the PSB's list plus 1; a
    // 64-bit address does not fit the fullword: docs/integration.md, "C ABI version 12").
    put(AIB_RSA1, pi as i32 + 1);
    put(AIB_OAUSE, if returns_data && st == 0 { io_used_of(p).min(oalen.max(0) as usize) as i32 } else { 0 });
    if st == 0 {
        put(AIB_RETRN, 0);
        put(AIB_REASN, 0);
    } else if st > 0 {
        // A status code: X'900', the status in the PCB (Messages and Codes, Volume 4, IMS
        // 15.5, "AIB return and reason codes", 0900, PDF p.338).
        put(AIB_RETRN, 0x900);
    }
    st
}
dli_entry!(AIBTDLI, oliviadb_AIBTDLI_va, aibtdli_body, aibtdli);

/// INQY through AIBTDLI ([`Program::inquire`]): the PCB AIBRSNM1 names, the I/O area of
/// AIBOALEN bytes; then the status, AIBRETRN/AIBREASN, AIBOALEN/AIBOAUSE, AIBRSA1/AIBRSA2
/// and, after DBQUERY, the DB PCBs' statuses (docs/integration.md, "INQY").
unsafe fn aib_inqy(p: &mut OliviaDbProgram, aib_ptr: *mut u8, v: &[*mut c_void]) -> c_int {
    let rt = p.prog.rt;
    let aib = unsafe { std::slice::from_raw_parts_mut(aib_ptr, AIB_MIN_LEN) };
    let oalen = rt.read_fullword(&aib[AIB_OALEN..AIB_OALEN + 4]);
    let mut empty: [u8; 0] = [];
    let mut io: Option<&mut [u8]> = match v.get(2) {
        Some(&a) if !a.is_null() => Some(if oalen > 0 { unsafe { std::slice::from_raw_parts_mut(a as *mut u8, oalen as usize) } } else { &mut empty }),
        _ => None,
    };
    ahead_end(p);
    if let Err(c) = flush_deferred(p, None) {
        return c;
    }
    let (rc, error) = if let Some((r, n)) = remote_of(p) {
        let mut areas: Vec<&[u8]> = vec![&aib[..]];
        if let Some(i) = &io {
            areas.push(i);
        }
        let res = r.lock().call(n, remote::AIB_INQY, b"INQY", 0, &[], &areas);
        match res {
            Ok(x) => {
                for (i, d) in x.areas {
                    let to: Option<&mut [u8]> = if i == 0 { Some(&mut *aib) } else { io.as_deref_mut() };
                    if let Some(to) = to {
                        unsafe { store_area(to.as_mut_ptr(), to.len(), &d) };
                    }
                }
                p.r_updates = x.updates.into_iter().map(|(pcb, st, seg)| (pcb, Status(st), (!seg.is_empty()).then_some(seg))).collect();
                (x.rc, (!x.error.is_empty()).then_some(x.error))
            }
            Err(f) => {
                set_error(format!("AIBTDLI INQY: {}", f.text()));
                return f.code();
            }
        }
    } else {
        p.prog.inquire_aib(&mut p.sys.sys.write().unwrap(), aib, io)
    };
    if let Some(e) = error {
        set_error(e);
    }
    apply_mask_updates(p);
    rc
}

/// Write the statuses a call set in other PCBs' masks (INIT and INQY DBQUERY) into the
/// masks: the host's mask where one is registered (`oliviadb_register_mask`), else the
/// library's own.
fn apply_mask_updates(p: &mut OliviaDbProgram) {
    let mut ups: Vec<(usize, Status, Option<String>)> = std::mem::take(&mut p.r_updates);
    ups.extend(p.prog.take_mask_updates().into_iter().map(|u| (u.pcb, u.status, u.segname.map(String::from))));
    for (pcb, status, segname) in ups {
        let Some(own) = p.pcbs.get_mut(pcb) else { continue };
        match p.host_masks.get(pcb).copied().flatten() {
            Some((ptr, len)) => {
                let mem = unsafe { std::slice::from_raw_parts_mut(ptr as *mut u8, len) };
                p.prog.write_status(pcb, mem, status, segname.as_deref());
            }
            None => p.prog.write_status(pcb, own, status, segname.as_deref()),
        }
    }
}

// ---- Client mode (C ABI 14) ---------------------------------------------------------------

/// Functions that act on the local engine fail in client mode: the server's configuration
/// holds what they set (spec/dli-programs.md, section 2).
fn refused_in_client_mode(s: &OliviaDbSystem, what: &str) -> bool {
    if s.remote.is_some() {
        set_error(format!("{what}: not available in client mode (the DL/I server's configuration holds it)"));
        return true;
    }
    false
}

/// The data set calls in client mode: a server has no DD setting, so a data set is the one of
/// the DD name in its store, and programs load and read it.
fn refused_data_set_in_client_mode(s: &OliviaDbSystem, what: &str) -> bool {
    if s.remote.is_some() {
        set_error(format!(
            "{what}: not available in client mode: the data sets are in the DL/I server's store, named by the DBD's DD1= and DD2=; a program loads one with ISRT on a GSAM PCB and reads it with GN"
        ));
        return true;
    }
    false
}

fn rt_code(rt: Runtime) -> u8 {
    if rt.charset == oliviadb_dli::ebcdic::Charset::Ebcdic {
        0
    } else if rt.big_endian {
        1
    } else {
        2
    }
}

/// A system bound to the server `set` names: the server's library defined in a system in
/// memory (definitions only). NULL with `oliviadb_last_error` when the server cannot be
/// reached or refuses; the store is never opened locally instead.
fn connect_remote(set: remote::Settings) -> *mut OliviaDbSystem {
    let address = set.address.clone();
    let r = match remote::Hub::connect(set) {
        Ok(r) => r,
        Err(e) => {
            set_error(format!("DL/I server {address}: {e}"));
            return std::ptr::null_mut();
        }
    };
    let mut shadow = match System::open(oliviadb_core::sim::SimVfs::new(1), "shadow", Options::default()) {
        Ok(s) => s,
        Err(e) => {
            set_error(e.to_string());
            return std::ptr::null_mut();
        }
    };
    // The copy gives the PCB shapes only; it places no roots (the server's registered modules
    // do). An HDAM or PHDAM database whose module only the server registers would otherwise
    // be refused here when the program is scheduled.
    shadow.randomizers.register("*", Arc::new(oliviadb_dli::randomizer::OlvHash1));
    for m in r.members.iter().filter(|m| !m.psb).chain(r.members.iter().filter(|m| m.psb)) {
        let d = if m.psb { shadow.define_psb(&m.source).map(|_| ()) } else { shadow.define_dbd(&m.source).map(|_| ()) };
        if let Err(e) = d {
            set_error(format!("DL/I server {address}: its member {}: {e}", m.name));
            return std::ptr::null_mut();
        }
    }
    Arc::into_raw(Arc::new(OliviaDbSystem { sys: std::sync::RwLock::new(shadow), remote: Some(r), online: Default::default() })) as *mut OliviaDbSystem
}

/// A definition's source against the server's member of the same name: the same source hash.
fn same_as_server(r: &remote::Hub, text: &str, is_psb: bool) -> Result<(), String> {
    let (name, hash) = if is_psb {
        let p = oliviadb_dli::psb::Psb::parse(text).map_err(|e| e.to_string())?;
        (p.name.clone(), p.source_hash)
    } else {
        let d = oliviadb_dli::dbd::Dbd::parse(text).map_err(|e| e.to_string())?;
        (d.name.clone(), d.source_hash)
    };
    let kind = if is_psb { "PSB" } else { "DBD" };
    match r.members.iter().find(|m| m.psb == is_psb && m.name == name) {
        None => Err(format!("{kind} {name} is not on the server or not granted to this user")),
        Some(m) if m.hash != hash => Err(format!("{kind} {name} differs from the DL/I server's (source hash {hash:016x}, the server's {:016x})", m.hash)),
        Some(_) => Ok(()),
    }
}

/// Whether the server listed a member of this definition's name.
fn listed(r: &remote::Hub, text: &str, is_psb: bool) -> Result<bool, String> {
    let name = if is_psb {
        oliviadb_dli::psb::Psb::parse(text).map_err(|e| e.to_string())?.name.clone()
    } else {
        oliviadb_dli::dbd::Dbd::parse(text).map_err(|e| e.to_string())?.name.clone()
    };
    Ok(r.members.iter().any(|m| m.psb == is_psb && m.name == name))
}

fn library_same_as_server(r: &remote::Hub, dir: &std::path::Path) -> Result<(), String> {
    let mut names: Vec<std::path::PathBuf> =
        std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?.filter_map(|e| e.ok().map(|e| e.path())).collect();
    names.sort();
    for p in names {
        let ext = p.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase());
        let is_psb = match ext.as_deref() {
            Some("dbd") => false,
            Some("psb") => true,
            _ => continue,
        };
        let text = std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?;
        // A directory shared by several users holds members this one is not given: only a listed member is
        // compared. Scheduling an unlisted PSB fails.
        if listed(r, &text, is_psb).map_err(|e| format!("{}: {e}", p.display()))? {
            same_as_server(r, &text, is_psb).map_err(|e| format!("{}: {e}", p.display()))?;
        }
    }
    Ok(())
}

/// A database call of a program in process: a retrieval call with the system shared, so the
/// calls of several programs run at once; any other with the system held alone.
fn local_call(sys: &OliviaDbSystem, prog: &mut Program, func: &[u8], pcb: PcbRef, mem: &mut [u8], io: &mut [u8], ssas: &[&[u8]]) -> Status {
    if let Some(st) = prog.call_shared(&sys.sys.read().unwrap_or_else(|e| e.into_inner()), func, pcb, mem, io, ssas) {
        return st;
    }
    prog.call(&mut sys.sys.write().unwrap_or_else(|e| e.into_inner()), func, pcb, mem, io, ssas)
}

/// The program gives its connection up; `ended` when it ended on the server.
fn release(c: Client, ended: bool) {
    if let Some(h) = &c.sys.remote {
        h.release(c.program, ended);
    }
}

/// A program's connection, not borrowing the program.
struct Client {
    sys: Arc<OliviaDbSystem>,
    link: remote::Link,
    /// The program's id (`oliviadb_program_id`).
    program: u64,
}

impl Client {
    fn lock(&self) -> remote::Locked<'_> {
        self.sys.remote.as_ref().expect("a system in client mode").lock(&self.link, self.program)
    }
}

fn remote_of(p: &OliviaDbProgram) -> Option<(Client, u32)> {
    let (link, n) = p.remote.as_ref()?;
    Some((Client { sys: p.sys.clone(), link: link.clone(), program: p.prog.id() }, *n))
}

fn abend_of(p: &OliviaDbProgram) -> Option<String> {
    p.r_abend.clone().or_else(|| p.prog.abend_code().map(String::from))
}

fn io_used_of(p: &OliviaDbProgram) -> usize {
    if p.remote.is_some() { p.r_used } else { p.prog.io_used() }
}

/// A call of the program in client mode: `args` are the I/O area and SSAs of a database
/// call, or a system service call's areas; each is copied back as far as the server wrote
/// it; the mask comes back into `mem`. `Err` is the entry's return value (-1, LOST), the
/// reason in `oliviadb_last_error`.
fn remote_call(p: &mut OliviaDbProgram, pi: usize, func: &[u8], mem: &mut [u8], args: &mut [&mut [u8]]) -> Result<Status, c_int> {
    if !p.sys.remote.as_ref().is_some_and(|h| h.set.defer_repl) {
        return remote_call_now(p, pi, func, mem, args);
    }
    let fd = p.prog.rt.charset.decode(&func[..func.len().min(4)]);
    // A REPL right after a successful hold call answers blank at once and goes with the
    // program's next call (`defer_repl`: docs/integration.md); a second REPL, or any other
    // call, sends it first.
    if p.r_defer.is_none()
        && matches!(&fd[..], b"REPL")
        && pi > 0
        && func.len() >= 4
        && args.len() == 1
        && p.r_hold == Some(pi)
        && p.r_pending.is_none()
        && mem.len() >= 12
    {
        ahead_end(p);
        let blank = p.prog.rt.charset.encode(b"  ");
        mem[10..12].copy_from_slice(&blank);
        p.r_defer = Some(Deferred { pcb: pi, func: func[..4].to_vec(), io: args[0].to_vec(), mask: mem.to_vec() });
        p.r_hold = None;
        p.r_used = 0;
        p.r_updates.clear();
        return Ok(Status::OK);
    }
    let st = match flush_deferred(p, Some((pi, func, &mut *mem, &mut *args)))? {
        Some(st) => st,
        None => remote_call_now(p, pi, func, mem, args)?,
    };
    let fd = p.prog.rt.charset.decode(&func[..func.len().min(4)]);
    p.r_hold = (pi > 0 && matches!(&fd[..], b"GHU " | b"GHN " | b"GHNP") && matches!(&st.0, b"  " | b"GA" | b"GK")).then_some(pi);
    Ok(st)
}

/// Send the REPL `defer_repl` held back. With `next`, a GHU, GHN or GHNP on the same PCB goes in
/// the same request as a group (spec/dli-programs.md 3.7: a REPL followed by a hold call); the
/// call's status is then the group's: when the REPL did not answer blank, the REPL's status is
/// the call's and the call did not run. Without `next`, or for any other call, the REPL goes
/// alone and the call runs after it. `Ok(Some(status))`: the call is answered; `Ok(None)`: the
/// REPL went and answered blank, the call is still to make.
type NextCall<'a, 'b> = (usize, &'a [u8], &'a mut [u8], &'a mut [&'b mut [u8]]);

fn flush_deferred(p: &mut OliviaDbProgram, next: Option<NextCall<'_, '_>>) -> Result<Option<Status>, c_int> {
    let Some(d) = p.r_defer.take() else { return Ok(None) };
    let Some((r, n)) = remote_of(p) else { return Ok(None) };
    let hold_call = |f: &[u8]| matches!(&p.prog.rt.charset.decode(&f[..f.len().min(4)])[..], b"GHU " | b"GHN " | b"GHNP");
    if let Some((pi, func, mem, args)) = next
        && pi == d.pcb
        && func.len() >= 4
        && !args.is_empty()
        && hold_call(func)
        && p.r_pending.is_none()
    {
        let calls = vec![
            GroupCall { func: d.func[..4].try_into().expect("4 bytes"), areas: vec![d.io.clone()] },
            GroupCall { func: func[..4].try_into().expect("4 bytes"), areas: args.iter().map(|a| a.to_vec()).collect() },
        ];
        let results = r.lock().call_group(n, pi as u16, mem, &calls).map_err(|e| {
            set_error(format!("deferred REPL: {}", e.text()));
            e.code()
        })?;
        let mut it = results.into_iter();
        let first = it.next().expect("a group answers its first member");
        if first.rc != 0 || it.len() == 0 {
            if first.rc < 0 {
                set_error(first.error);
                return Err(first.rc);
            }
            return Ok(Some(remote_apply(p, first, mem, &mut [])));
        }
        let second = it.next().expect("the second member");
        if second.rc == -1 {
            set_error(second.error);
            return Err(-1);
        }
        return Ok(Some(remote_apply(p, second, mem, args)));
    }
    let x = r.lock().call(n, d.pcb as u16, &d.func, 0, &d.mask, &[&d.io]).map_err(|e| {
        set_error(format!("deferred REPL: {}", e.text()));
        e.code()
    })?;
    if x.rc != 0 {
        let st = if x.rc > 0 { String::from_utf8_lossy(&[(x.rc >> 8) as u8, x.rc as u8]).to_string() } else { x.error.clone() };
        set_error(format!("the deferred REPL (defer_repl) ended with status {st:?}; its call answered blank"));
        return Err(if x.rc < 0 { x.rc } else { -1 });
    }
    let mut empty: [&mut [u8]; 0] = [];
    let mut scratch = d.mask.clone();
    remote_apply(p, x, &mut scratch, &mut empty);
    Ok(None)
}

fn remote_call_now(p: &mut OliviaDbProgram, pi: usize, func: &[u8], mem: &mut [u8], args: &mut [&mut [u8]]) -> Result<Status, c_int> {
    // The next result run ahead, when this call is the same call again with the mask and
    // I/O area the last result left (spec/dli-programs.md 3.6); any other call ends the
    // read-ahead, and the server is told how many results the program was given.
    // A REPL of the segment the last result gave, while the read-ahead is of a hold walk: the
    // server carries the read-ahead on across it (spec/dli-programs.md 3.6).
    if let Some(a) = p.r_ahead.as_ref()
        && pi > 0
        && a.pcb == pi
        && !a.after_gu
        && args.len() == 1
        && p.r_pending.is_none()
        && matches!(&p.prog.rt.charset.decode(&func[..func.len().min(4)])[..], b"REPL")
        && matches!(&p.prog.rt.charset.decode(&a.func[..a.func.len().min(4)])[..], b"GHN " | b"GHNP")
        && !remote::ahead_closed(&a.state)
        && let Some((r, n)) = remote_of(p)
    {
        let given = remote::ahead_given(&a.state);
        let got = r.lock().call_keep(n, pi as u16, func, mem, &[&args[0][..]], given);
        let (x, kept) = match got {
            Ok(x) => x,
            Err(e) => {
                set_error(format!("REPL: {}", e.text()));
                return Err(e.code());
            }
        };
        let st = remote_apply(p, x, mem, args);
        let blank = &st.0 == b"  ";
        if kept && blank && p.r_ahead.as_ref().is_some_and(|a| !remote::ahead_closed(&a.state)) {
            if let Some(a) = p.r_ahead.as_mut() {
                a.mask = mem.to_vec();
            }
        } else {
            ahead_end(p);
        }
        return Ok(st);
    }
    let is_ghn = matches!(&p.prog.rt.charset.decode(&func[..func.len().min(4)])[..], b"GHN " | b"GHNP");
    if let Some(a) = p.r_ahead.as_mut() {
        // The call the next result is the result of: the same call again (a walk), or the next
        // step of the call pattern the read-ahead was run for.
        let same = a.pcb == pi
            && mem[..] == a.mask[..]
            && match &a.pat {
                None => {
                    a.func[..] == func[..func.len().min(4)]
                        && args.len() == a.ssas.len() + 1
                        && args[1..].iter().zip(&a.ssas).all(|(x, y)| x[..] == y[..])
                        && args[0].len() == a.io_len
                }
                Some(pa) => pa.cursor.is_some_and(|j| {
                    let c = &pa.pattern.steps[j.step].call;
                    c.func[..] == func[..func.len().min(4)]
                        && args.len() == c.ssas.len() + 1
                        && args[1..].iter().zip(&c.ssas).all(|(x, y)| x[..] == y[..])
                        && args[0].len() == c.io_len as usize
                }),
            };
        if same && !a.items.is_empty() && remote::ahead_give(&a.state) {
            let x = a.items.pop_front().expect("a result");
            if is_ghn {
                p.r_cyc_cur += 1;
            }
            let done = a.items.is_empty();
            let after_gu = a.after_gu;
            let (a_got, a_natural) = (a.got, a.natural_end);
            let walk_call = !a.after_gu && a.pat.is_none();
            if walk_call {
                p.r_win.pcb(pi).run += 1;
                p.r_last_walk = Some((pi, func[..func.len().min(4)].to_vec()));
            } else {
                p.r_last_walk = None;
            }
            let st = remote_apply(p, x, mem, args);
            pat_note(p, pi, func, args, st.0);
            if let Some(pa) = p.r_ahead.as_mut().and_then(|a| a.pat.as_mut()) {
                pa.cursor = pa.cursor.and_then(|j| pa.pattern.advance(j, oliviadb_dli::pattern::Outcome::of(st.0)));
            }
            if done && p.r_ahead.as_ref().is_some_and(|a| a.pat.is_some()) {
                // A pattern's read-ahead given in full: its window grows when the server stopped
                // at the window, not where the pattern ended.
                let a = p.r_ahead.take().expect("the read-ahead");
                if let (Some(pa), Some(l)) = (a.pat, p.r_pat.learned.get_mut(&pi)) {
                    l.misses = 0;
                    if a_got >= pa.asked {
                        l.win.used_in_full(l.cap);
                    } else {
                        l.win.ended_with_data(a_got);
                    }
                }
            } else if done {
                let (pi, got, natural) = (pi, a_got, a_natural);
                p.r_ahead = None;
                let w = p.r_win.pcb(pi);
                let k = if after_gu { &mut w.record } else { &mut w.walk };
                if natural {
                    k.ended_with_data(got);
                } else {
                    k.used_in_full(window::WINDOW_MAX);
                    if after_gu {
                        // The record goes on past the results run ahead: its GNPs walk on.
                        let n = w.record.ask();
                        w.walk.raise_to(n);
                    }
                }
            } else if let Some(a) = p.r_ahead.as_mut() {
                a.mask = mem.to_vec();
            }
            return Ok(st);
        }
        ahead_end(p);
    }
    let fd = p.prog.rt.charset.decode(&func[..func.len().min(4)]);
    let is_gu = matches!(&fd[..], b"GU  ");
    // The walk a GN, GNP, GHN or GHNP goes on with: the call right after one of the same
    // function on the same PCB.
    let prev_walk = p.r_last_walk.take();
    if pi > 0 && matches!(&fd[..], b"GN  " | b"GNP " | b"GHN " | b"GHNP") {
        let same = prev_walk.is_some_and(|(q, g)| q == pi && g[..] == func[..func.len().min(4)]);
        let w = p.r_win.pcb(pi);
        w.run = if same { w.run + 1 } else { 1 };
        p.r_last_walk = Some((pi, func[..func.len().min(4)].to_vec()));
    }
    // A GU followed at once by an unqualified GNP on the same PCB is a program reading a
    // parent's dependents: the next GUs ask the server for them ahead (spec 3.6).
    if matches!(&fd[..], b"GNP ") && args.len() == 1 && p.r_last_gu == Some(pi) {
        p.r_win.pcb(pi).gu_gnp = true;
    }
    p.r_last_gu = (is_gu && pi > 0).then_some(pi);
    let gu_gnp = pi > 0 && p.r_win.peek(pi).is_some_and(|w| w.gu_gnp);
    let pending = p.r_pending.take();
    if pi > 0 && !is_ghn && !matches!(&fd[..], b"REPL") {
        cycle_break(p);
    }
    // A hold walk's read-ahead stops where the last cycle (the GHNs between two sync points or
    // keyed GUs) ended: the results past that are run, and read from the database, for nothing.
    let cyc_cap = if is_ghn && pi > 0 {
        let cap = (p.r_cyc_prev > 0 && p.r_cyc_cur < p.r_cyc_prev).then(|| (p.r_cyc_prev - p.r_cyc_cur - 1).min(u32::from(u16::MAX)) as u16);
        p.r_cyc_cur += 1;
        cap
    } else {
        None
    };
    let Some((r, n)) = remote_of(p) else { return Err(-1) };
    let mut r = r.lock();
    // A commit point takes the session's next sequence number (spec/dli-programs.md 3.4).
    let f = p.prog.rt.charset.decode(&func[..func.len().min(4)]);
    let seq = if pi == 0 && matches!(&f[..], b"CHKP" | b"SYNC") { r.next_seq() } else { 0 };
    // A call-site layout registered before is sent again before a call that writes, so the
    // server's program records it (spec/dli-programs.md 3.5).
    if let Some((pcb, variant, json)) = pending
        && matches!(&f[..], b"ISRT" | b"REPL")
        && let Err(e) = r.layout(n, pcb, variant, &json)
    {
        set_error(format!("{}: layout: {}", String::from_utf8_lossy(&f).trim_end(), e.text()));
        return Err(e.code());
    }
    let areas: Vec<&[u8]> = args.iter().map(|a| &a[..]).collect();
    let limit = r.read_ahead();
    let gu_ahead = is_gu && gu_gnp && args.len() >= 2 && !args[0].is_empty();
    let prefetch = r.set.record_prefetch.unwrap_or(true);
    // A call pattern learned for the PCB whose first step this call is: the server runs the
    // steps that follow it (spec/dli-programs.md 3.6, "Patterns").
    let pat_ok = r.pattern();
    p.r_pat.off.set(!pat_ok);
    let pat_send = if pat_ok && limit > 0 && pi > 0 && seq == 0 && matches!(&f[..], b"GU  " | b"GN  " | b"GNP ") && !args.is_empty() {
        p.r_pat
            .learned
            .get(&pi)
            .filter(|l| l.pattern.steps[0].call.shape_eq(&call_of(func, args)))
            .map(|l| (l.pattern.clone(), !l.announced, l.bytes.clone(), l.win.ask().min(limit)))
    } else {
        None
    };
    let ahead = if let Some((_, _, _, ask)) = &pat_send {
        *ask
    } else if limit > 0 && pi > 0 && seq == 0 && matches!(&f[..], b"GN  " | b"GNP " | b"GHN " | b"GHNP") {
        p.r_win.walk_ask(pi).min(limit)
    } else if limit > 0 && pi > 0 && seq == 0 && gu_ahead && prefetch {
        p.r_win.record_ask(pi).min(limit)
    } else {
        0
    };
    let ahead = ahead.min(cyc_cap.unwrap_or(u16::MAX));
    let got = if limit > 0 {
        r.call_ahead(n, pi as u16, func, seq, mem, &areas, ahead, pat_send.as_ref().map(|(_, new, b, _)| (*new, &b[..])))
    } else {
        r.call(n, pi as u16, func, seq, mem, &areas).map(|x| (x, vec![]))
    };
    let (x, more) = match got {
        Ok(x) => x,
        Err(e) => {
            let what = String::from_utf8_lossy(&f).trim_end().to_string();
            set_error(match &e {
                remote::Fail::Lost(t) if seq > 0 => format!("{what}: {t}; ask oliviadb_outcome whether the commit point committed"),
                _ => format!("{what}: {}", e.text()),
            });
            return Err(e.code());
        }
    };
    drop(r);
    let st = remote_apply(p, x, mem, args);
    pat_note(p, pi, func, args, st.0);
    if pat_send.is_some()
        && let Some(l) = p.r_pat.learned.get_mut(&pi)
    {
        l.announced = true;
    }
    if !more.is_empty() {
        p.r_batches += 1;
        let state = r_state(p);
        if remote::ahead_begin(&state, p.r_batches) {
            let natural_end = x_last_ends(&more);
            let is_pat = pat_send.is_some();
            let pat = pat_send.map(|(pattern, _, _, asked)| PatAhead {
                cursor: pattern.advance(pattern.first(), oliviadb_dli::pattern::Outcome::of(st.0)),
                pattern,
                asked,
            });
            p.r_ahead = Some(Ahead {
                pat,
                after_gu: is_gu && !is_pat,
                got: more.len().min(usize::from(u16::MAX)) as u16,
                natural_end,
                pcb: pi,
                func: if is_gu { p.prog.rt.charset.encode(b"GNP ") } else { func[..func.len().min(4)].to_vec() },
                ssas: if is_gu { vec![] } else { args[1..].iter().map(|a| a.to_vec()).collect() },
                mask: mem.to_vec(),
                io_len: args[0].len(),
                items: more.into(),
                state,
            });
        } else if let Some((r, n)) = remote_of(p) {
            // Asked back before its results arrived: none given.
            r.lock().served(n, 0);
        }
    }
    Ok(st)
}

/// Whether the last of the results run ahead is the end of the data (GB or GE; Messages and
/// Codes, Volume 4, GC19-4243-03, "GB" and "GE").
fn x_last_ends(more: &[remote::Result_]) -> bool {
    const GB: i32 = (b'G' as i32) << 8 | b'B' as i32;
    const GE: i32 = (b'G' as i32) << 8 | b'E' as i32;
    more.last().is_some_and(|x| x.rc == GB || x.rc == GE)
}

fn r_state(p: &OliviaDbProgram) -> remote::AheadState {
    match remote_of(p) {
        Some((r, n)) => r.lock().ahead_state(n),
        None => Default::default(),
    }
}

/// A call that is not part of the hold walk ends its cycle: the number of GHNs it had is what
/// the next cycle's read-ahead is bounded by.
fn cycle_break(p: &mut OliviaDbProgram) {
    if p.r_cyc_cur > 0 {
        p.r_cyc_prev = p.r_cyc_cur;
        p.r_cyc_cur = 0;
    }
}

/// End the program's read-ahead, if it has one with results not given: the server is told
/// with the program's next request how many it was given (spec/dli-programs.md 3.6).
fn ahead_end(p: &mut OliviaDbProgram) {
    cycle_break(p);
    let Some(a) = p.r_ahead.take() else { return };
    let given = remote::ahead_close(&a.state);
    if let Some(pa) = &a.pat {
        // A call pattern's read-ahead the program left: the window is what it took, and a
        // pattern the program takes nothing of three times in a row is forgotten (it is
        // learned again from the program's next occurrence).
        let gone = p.r_pat.learned.get_mut(&a.pcb).is_some_and(|l| {
            l.win.stopped_early(u32::from(given) + 1);
            l.misses = if given == 0 { l.misses + 1 } else { 0 };
            l.misses >= 3
        });
        if gone {
            p.r_pat.learned.remove(&a.pcb);
        }
        let _ = pa;
        if let Some((r, n)) = remote_of(p) {
            r.lock().served(n, given);
        }
        return;
    }
    let w = p.r_win.pcb(a.pcb);
    if a.after_gu {
        // The GU's dependents were not read: stop asking for them until a GU is followed
        // by a GNP again; else the window is what the program took.
        if given == 0 {
            w.gu_gnp = false;
        }
        w.record.stopped_early(u32::from(given) + 1);
    } else {
        w.walk.stopped_early(w.run);
        w.run = 0;
    }
    if let Some((r, n)) = remote_of(p) {
        r.lock().served(n, given);
    }
}

/// The call a program made, as a pattern remembers it.
fn call_of(func: &[u8], args: &[&mut [u8]]) -> oliviadb_dli::pattern::Call {
    let mut f = [b' '; 4];
    let k = func.len().min(4);
    f[..k].copy_from_slice(&func[..k]);
    oliviadb_dli::pattern::Call { func: f, io_len: args.first().map_or(0, |a| a.len() as u32), ssas: args.iter().skip(1).map(|a| a.to_vec()).collect() }
}

/// The most calls a pattern's read-ahead asks for: 32, or four occurrences when one is longer.
fn pattern_cap(calls: u32) -> u16 {
    calls.saturating_mul(4).clamp(32, u32::from(window::WINDOW_MAX)) as u16
}

/// The program made a call: learn from it (a retrieval call on a database PCB goes to the
/// PCB's pattern learner; any other call ends the occurrence in progress).
fn pat_note(p: &mut OliviaDbProgram, pi: usize, func: &[u8], args: &[&mut [u8]], status: [u8; 2]) {
    use oliviadb_dli::pattern::Pattern;
    if p.r_pat.off.get() {
        return;
    }
    let retrieval = pi > 0 && func.len() >= 4 && !args.is_empty() && matches!(&p.prog.rt.charset.decode(&func[..4])[..], b"GU  " | b"GN  " | b"GNP ");
    if !retrieval || p.r_pat.pcb != pi {
        p.r_pat.learner.reset();
        p.r_pat.pcb = pi;
        if !retrieval {
            return;
        }
    }
    let Some((pattern, calls)) = p.r_pat.learner.observe(call_of(func, args), status) else { return };
    match p.r_pat.learned.get_mut(&pi) {
        Some(l)
            if l.pattern.cycle == pattern.cycle
                && l.pattern.steps.len() == pattern.steps.len()
                && l.pattern.steps.iter().zip(&pattern.steps).all(|(a, b)| a.call == b.call) =>
        {
            // The same calls again: a step that was a run in either occurrence stays one, and the
            // window covers the longest occurrence seen.
            l.win.raise_to((calls.saturating_mul(2)).clamp(4, u32::from(window::WINDOW_MAX)) as u16);
            l.cap = l.cap.max(pattern_cap(calls));
            // The longest run seen bounds each run: a program that walks further than before
            // widens it, and the pattern is sent again.
            let eff = |s: &oliviadb_dli::pattern::Step| match (s.repeat, s.times) {
                (false, _) => 1,
                (true, 0) => u32::MAX,
                (true, t) => t,
            };
            if l.pattern.steps.iter().zip(&pattern.steps).any(|(a, b)| eff(b) > eff(a)) {
                let mut merged: Pattern = (*l.pattern).clone();
                for (a, b) in merged.steps.iter_mut().zip(&pattern.steps) {
                    let n = eff(a).max(eff(b));
                    a.repeat = n > 1;
                    a.times = if n > 1 && n != u32::MAX { n } else { 0 };
                }
                l.bytes = merged.encode();
                l.pattern = std::sync::Arc::new(merged);
                l.announced = false;
            }
        }
        _ => {
            let start = (calls.saturating_mul(2)).clamp(4, u32::from(window::WINDOW_MAX)) as u16;
            let bytes = pattern.encode();
            p.r_pat.learned.insert(
                pi,
                Learned { pattern: std::sync::Arc::new(pattern), bytes, win: window::Window::new(start), cap: pattern_cap(calls), announced: false, misses: 0 },
            );
        }
    }
}

/// An area of a server's answer into the program's argument `to` of `len` bytes: only the bytes
/// from the first that differs to the last, and no store at all when none does. An answer carries
/// areas the call only read (a system service call's areas are all sent back, and a REPL's I/O
/// area), and the program may have those in read-only storage: a COBOL literal, such as the
/// checkpoint ID of `CALL 'CBLTDLI' USING 'CHKP' IO-PCB 'CHKP0001'`. That ID, the I/O area of
/// ISRT, REPL, DLET, SETS, LOG and INIT, and every SSA are input parameters (Application
/// Programming APIs, IMS 15.5, each call's "Parameters"). The engine ran on a copy of what the
/// program holds, so the bytes that differ are the ones the call wrote, as in process.
///
/// # Safety
/// `to` is readable for `len` bytes, and writable where the call writes.
pub(crate) unsafe fn store_area(to: *mut u8, len: usize, from: &[u8]) {
    let n = len.min(from.len());
    if n == 0 {
        return;
    }
    let (first, last) = {
        let old = unsafe { std::slice::from_raw_parts(to.cast_const(), n) };
        let differs = |(a, b): (&u8, &u8)| a != b;
        let Some(first) = old.iter().zip(from).position(differs) else { return };
        (first, old.iter().zip(&from[..n]).rposition(differs).unwrap_or(first))
    };
    unsafe { std::ptr::copy_nonoverlapping(from.as_ptr().add(first), to.add(first), last + 1 - first) };
}

/// A call's result into the program's storage: the mask into `mem`, the areas the server
/// wrote into `args`, the I/O area's bytes used, the other masks' statuses, the abend and
/// error text.
fn remote_apply(p: &mut OliviaDbProgram, x: remote::Result_, mem: &mut [u8], args: &mut [&mut [u8]]) -> Status {
    let k = mem.len().min(x.mask.len());
    mem[..k].copy_from_slice(&x.mask[..k]);
    for (i, d) in &x.areas {
        if let Some(a) = args.get_mut(*i) {
            unsafe { store_area(a.as_mut_ptr(), a.len(), d) };
        }
    }
    p.r_used = x.used;
    p.r_updates = x.updates.into_iter().map(|(pcb, st, seg)| (pcb, Status(st), (!seg.is_empty()).then_some(seg))).collect();
    if !x.abend.is_empty() {
        p.r_abend = Some(x.abend);
    }
    if !x.error.is_empty() {
        set_error(x.error);
    }
    if x.rc > 0 { Status([(x.rc >> 8) as u8, x.rc as u8]) } else { Status::OK }
}

/// One member of a remote group, with owned argument areas for use by language bindings.
pub struct GroupCall {
    pub func: [u8; 4],
    pub areas: Vec<Vec<u8>>,
}

/// One member of independent reads (C ABI 19): a GU, GN or GNP through its own database PCB.
pub struct ReadCall {
    pub pcb: usize,
    pub func: [u8; 4],
    /// The PCB's mask as the program holds it; updated in place.
    pub mask: Vec<u8>,
    pub areas: Vec<Vec<u8>>,
}

/// The return code and database PCB mask after one attempted group member.
pub struct GroupResult {
    pub rc: c_int,
    pub mask: Vec<u8>,
}

/// Run a group on a remote program. The mask and each executed call's I/O area are
/// updated in place. Refuse before sending if a call-site layout is pending.
pub fn call_group(p: &mut OliviaDbProgram, pi: usize, mem: &mut [u8], calls: &mut [GroupCall]) -> Result<Vec<GroupResult>, c_int> {
    group_impl(p, pi, mem, calls, false).map(|(r, _)| r)
}

/// Independent retrievals through distinct database PCBs in one request (C ABI 19,
/// spec/dli-programs.md 3.8): the results in member order, each member's mask and I/O area
/// updated. Fewer results than members when the program ended abnormally or a member was
/// refused (the last one says which). Never repeated after an error.
pub fn call_reads(p: &mut OliviaDbProgram, calls: &mut [ReadCall]) -> Result<Vec<GroupResult>, c_int> {
    let who = "oliviadb_call_reads";
    let mut seen = std::collections::BTreeSet::new();
    if !(2..=64).contains(&calls.len())
        || calls.iter().any(|c| {
            !(1..=usize::from(u16::MAX)).contains(&c.pcb)
                || c.pcb >= p.pcbs.len()
                || c.mask.len() < p.pcbs[c.pcb].len()
                || c.areas.len() > 64
                || !seen.insert(c.pcb)
        })
    {
        set_error(format!("{who}: 2 to 64 members, each a database PCB of the PSB, once, with its mask"));
        return Err(-1);
    }
    if p.r_pending.is_some() {
        set_error(format!("{who}: call-site layout pending; use oliviadb_call"));
        return Err(-1);
    }
    if p.remote.is_none() {
        set_error(format!("{who}: requires a DL/I server"));
        return Err(-1);
    }
    ahead_end(p);
    flush_deferred(p, None)?;
    let (r, n) = remote_of(p).expect("remote program");
    let results = r.lock().call_reads(n, calls).map_err(|e| {
        set_error(format!("{who}: {}", e.text()));
        e.code()
    })?;
    Ok(results
        .into_iter()
        .zip(calls)
        .map(|(x, call)| {
            let rc = x.rc;
            if rc == -1 {
                set_error(x.error);
            } else {
                let mut args: Vec<&mut [u8]> = call.areas.iter_mut().map(Vec::as_mut_slice).collect();
                remote_apply(p, x, &mut call.mask, &mut args);
            }
            GroupResult { rc, mask: call.mask.clone() }
        })
        .collect())
}

/// A group closed by a commit point (C ABI 18, spec/dli-programs.md 3.7): [`call_group`], and
/// when every member returned blank the commit point `oliviadb_sync` makes, in the same
/// request. The results and whether the commit point was made. A loss (`-5`) is a commit
/// point's: `oliviadb_outcome` says whether it committed; the group is never repeated.
pub fn call_group_sync(p: &mut OliviaDbProgram, pi: usize, mem: &mut [u8], calls: &mut [GroupCall]) -> Result<(Vec<GroupResult>, bool), c_int> {
    group_impl(p, pi, mem, calls, true)
}

fn group_impl(p: &mut OliviaDbProgram, pi: usize, mem: &mut [u8], calls: &mut [GroupCall], sync: bool) -> Result<(Vec<GroupResult>, bool), c_int> {
    let who = if sync { "oliviadb_call_group_sync" } else { "oliviadb_call_group" };
    if !(1..=usize::from(u16::MAX)).contains(&pi)
        || pi >= p.pcbs.len()
        || mem.len() < p.pcbs[pi].len()
        || calls.is_empty()
        || calls.len() > oliviadb_dli::program::MAX_CALL_GROUP
        || calls.iter().any(|c| !(1..=64).contains(&c.areas.len()))
    {
        set_error(format!("{who}: bad PCB, mask or argument count"));
        return Err(-1);
    }
    if p.r_pending.is_some() {
        set_error(format!("{who}: call-site layout pending; use oliviadb_call"));
        return Err(-1);
    }
    if p.remote.is_none() {
        set_error(format!("{who}: requires a DL/I server"));
        return Err(-1);
    }
    ahead_end(p);
    flush_deferred(p, None)?;
    p.r_hold = None;
    let (r, n) = remote_of(p).expect("remote program");
    let results = {
        let mut r = r.lock();
        if sync { r.call_group_sync(n, pi as u16, mem, calls) } else { r.call_group(n, pi as u16, mem, calls).map(|x| (x, false)) }
    };
    let (results, committed) = results.map_err(|e| {
        set_error(format!("{who}: {}", e.text()));
        e.code()
    })?;
    let out = results
        .into_iter()
        .zip(calls)
        .map(|(x, call)| {
            let rc = x.rc;
            if rc == -1 {
                set_error(x.error);
            } else {
                let mut args: Vec<&mut [u8]> = call.areas.iter_mut().map(Vec::as_mut_slice).collect();
                remote_apply(p, x, mem, &mut args);
            }
            GroupResult { rc, mask: mem.to_vec() }
        })
        .collect();
    Ok((out, committed))
}

/// C ABI 14: a system bound to the DL/I server at `address` (`host:port`, TLS; or
/// `unix:/path`), `options` a JSON object (`key`, `key_file`, `ca_file`, `server_name`,
/// `store`) or NULL for the environment's settings. NULL on error.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_connect(address: *const c_char, options: *const c_char) -> *mut OliviaDbSystem {
    if address.is_null() {
        set_error("oliviadb_connect: no address");
        return std::ptr::null_mut();
    }
    let a = unsafe { CStr::from_ptr(address) }.to_string_lossy().into_owned();
    let o = (!options.is_null()).then(|| unsafe { CStr::from_ptr(options) }.to_string_lossy().into_owned());
    match remote::Settings::with_options(&a, o.as_deref()) {
        Ok(set) => connect_remote(set),
        Err(e) => {
            set_error(format!("oliviadb_connect: {e}"));
            std::ptr::null_mut()
        }
    }
}

/// C ABI 14: 1 for a system bound to a DL/I server, 0 otherwise.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_is_remote(sys: *const OliviaDbSystem) -> c_int {
    unsafe { sys.as_ref() }.is_some_and(|s| s.remote.is_some()) as c_int
}

/// C ABI 14: after a call answered OLIVIADB_LOST, connect again (the same session) and ask
/// whether the last commit point asked for committed: 1 yes, 0 no; -1 not in client mode,
/// LOST while the server cannot be reached.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_outcome(sys: *mut OliviaDbSystem) -> c_int {
    let Some(r) = unsafe { sys.as_ref() }.and_then(|s| s.remote.as_ref()) else {
        set_error("oliviadb_outcome: the system is not bound to a DL/I server");
        return -1;
    };
    match r.outcome() {
        Ok(b) => b as c_int,
        Err(f) => {
            set_error(format!("oliviadb_outcome: {}", f.text()));
            f.code()
        }
    }
}

/// C ABI 24: whether the last commit point of the program `program` (`oliviadb_program_id`,
/// taken while the program lived) committed: 1 yes, 0 no (also when it asked for none); -1 for
/// a system that is not bound to a DL/I server or a program it did not schedule, LOST while
/// the server cannot be reached. Unlike `oliviadb_outcome` it cannot answer for another
/// program.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_program_outcome(sys: *mut OliviaDbSystem, program: u64) -> c_int {
    let Some(r) = unsafe { sys.as_ref() }.and_then(|s| s.remote.as_ref()) else {
        set_error("oliviadb_program_outcome: the system is not bound to a DL/I server");
        return -1;
    };
    match r.outcome_of(program) {
        Ok(b) => b as c_int,
        Err(f) => {
            set_error(format!("oliviadb_program_outcome: {}", f.text()));
            f.code()
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_register_randomizer(
    sys: *mut OliviaDbSystem,
    name: *const c_char,
    f: Option<unsafe extern "C" fn(*const u8, usize, u32, u32, *mut u32, *mut u32)>,
) -> c_int {
    let Some(s) = (unsafe { sys.as_ref() }) else {
        return -1;
    };
    if refused_in_client_mode(s, "oliviadb_register_randomizer") {
        return -1;
    }
    let (Some(f), false) = (f, name.is_null()) else {
        return -1;
    };
    let name = unsafe { CStr::from_ptr(name) }.to_string_lossy().into_owned();
    let r = FnRandomizer(Box::new(move |key: &[u8], rm: &Rmname| {
        let (mut b, mut a) = (1u32, 1u32);
        unsafe { f(key.as_ptr(), key.len(), rm.anchors, rm.blocks, &mut b, &mut a) };
        // As System Utilities, SC19-3662-04, "DBD statement", RMNAME= anch and rbn, PDF
        // p.54-55 (zero becomes 1, above the limit the highest); see Store::bucket.
        Ok((b.clamp(1, rm.blocks.max(1)), a.clamp(1, rm.anchors.max(1))))
    }));
    s.sys.write().unwrap().randomizers.register(&name, Arc::new(r));
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_to_ebcdic(buf: *mut u8, len: usize) {
    if buf.is_null() || slice_len(len, 1).is_none() {
        return;
    }
    let b = unsafe { std::slice::from_raw_parts_mut(buf, len) };
    let e = to_ebcdic(b);
    b.copy_from_slice(&e);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_from_ebcdic(buf: *mut u8, len: usize) {
    if buf.is_null() || slice_len(len, 1).is_none() {
        return;
    }
    let b = unsafe { std::slice::from_raw_parts_mut(buf, len) };
    let e = from_ebcdic(b);
    b.copy_from_slice(&e);
}

// ---- ABI version 2 ----------------------------------------------------------------------

/// An argument with its length (version 2 calls).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct OliviaDbArg {
    pub ptr: *mut c_void,
    pub len: usize,
}

/// RMNAME parameters of a DBD (version 2 randomizers).
#[repr(C)]
pub struct OliviaDbRmname {
    pub anchors: u32,
    pub blocks: u32,
    /// Maximum bytes of a database record in the root addressable area.
    pub bytes: u32,
}

/// The C ABI version: 1 (phase 0 functions), 2 (adds `oliviadb_call`, host-owned masks,
/// `oliviadb_register_randomizer2`, `oliviadb_set_resolver`, `oliviadb_map_database`, unload and
/// reload). Version 1 functions keep working. Version 9 is version 8 under the product's
/// name: every symbol `oliviadb_*` (was `hdb_*`), the header `oliviadb_dli.h`, the library
/// `liboliviadb_dli` (docs/integration.md, "C ABI version 9"). Version 10 adds the client of
/// the DL/I server's local call path, `oliviadb_local_*` ([`local`]); version 11 the index
/// maintenance exit routines and compression-only edit routines; version 12 the AIB's
/// fields (AIBLEN, AIBSFUNC, AIBOALEN, AIBOAUSE, AIBRSA1: docs/integration.md); version 13
/// the DL/I entries for callers that do not use the variadic convention on Apple arm64 and
/// their variadic twins `oliviadb_<NAME>_va` (`dli_entry`).
#[unsafe(no_mangle)]
pub extern "C" fn oliviadb_abi_version() -> c_int {
    // 14: client mode (oliviadb_connect, oliviadb_is_remote, oliviadb_outcome, OLIVIADB_LOST).
    // 15: oliviadb_set_bmp, oliviadb_register_partition_selector2 (the exit's partition order),
    // oliviadb_register_olvhash1.
    // 16: oliviadb_call_layout (a call site's layout with its copybook text, also in client
    // mode). 17: oliviadb_call_group (ordered database calls through a DL/I server).
    // 18: oliviadb_call_group_sync (such a group closed by a commit point, one request).
    // 19: oliviadb_call_reads (independent GU/GN/GNP through distinct database PCBs, one request).
    // 20: oliviadb_replace_records (a whole database's content in one atomic step, or only checked),
    // oliviadb_export_records (its segments in hierarchic sequence).
    // 21: oliviadb_test_schedule, oliviadb_test_reset, oliviadb_test_end (unit tests of programs).
    // 22: oliviadb_program_pcb, oliviadb_set_pcb_list (a program without a PCB list).
    // 23: oliviadb_program_id, oliviadb_waiting_for (who blocks a call that returned -3).
    // 24: oliviadb_program_outcome (a lost commit point, asked about for its program),
    // oliviadb_apply_capture_log2 (the changes that found the copy different).
    24
}

/// ABI 23. The program's id: greater than 0 and not reused within the process. 0 for a null
/// program.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_program_id(prog: *const OliviaDbProgram) -> u64 {
    unsafe { prog.as_ref() }.map_or(0, |p| p.prog.id())
}

/// ABI 23. The programs that block the program's call that returned -3, now: those that hold
/// a lock it needs in a conflicting mode and those queued before it. Writes at most `cap`
/// ids to `ids` and returns how many there are: more than `cap` means ask again with more
/// room; 0 means nothing blocks it (or its last call did not wait): make the call again.
/// -1 on error, and in client mode, where a call waits in the server and never returns -3.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_waiting_for(prog: *const OliviaDbProgram, ids: *mut u64, cap: c_int) -> c_int {
    let Some(p) = (unsafe { prog.as_ref() }) else {
        set_error("oliviadb_waiting_for: no program");
        return -1;
    };
    let cap = usize::try_from(cap).unwrap_or(0);
    if ids.is_null() && cap > 0 {
        set_error("oliviadb_waiting_for: no room for the ids");
        return -1;
    }
    if p.remote.is_some() {
        set_error("oliviadb_waiting_for: not available in client mode, where a call that needs a lock waits in the server");
        return -1;
    }
    let found = p.prog.waiting_for(&p.sys.sys.read().unwrap());
    for (i, id) in found.iter().take(cap).enumerate() {
        unsafe { *ids.add(i) = *id };
    }
    c_int::try_from(found.len()).unwrap_or(c_int::MAX)
}

/// ABI 8. The extensions this library has, as bits: 1 Fast Path (DEDB, MSDB), 2 HALDB,
/// 4 IMS log data capture (`oliviadb_apply_capture_log`), 8 IMS unload formats
/// (`oliviadb_load_msdbinit`, `oliviadb_load_hd_unload`). Without a bit the functions of that
/// extension fail and such databases are refused when first used.
#[unsafe(no_mangle)]
pub extern "C" fn oliviadb_extensions() -> u32 {
    ext::get().map_or(0, |x| x.flags())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_mask_len(prog: *const OliviaDbProgram, i: c_int) -> usize {
    unsafe { prog.as_ref() }.map_or(0, |p| p.prog.mask_len(pcb_ref(i.max(0) as usize)))
}

/// Fill a host-owned PCB mask as at program start. 0, or -1 if `len` is too small.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_mask_init(prog: *const OliviaDbProgram, i: c_int, mask: *mut c_void, len: usize) -> c_int {
    let Some(p) = (unsafe { prog.as_ref() }) else { return -1 };
    let pcb = pcb_ref(i.max(0) as usize);
    if mask.is_null() || len < p.prog.mask_len(pcb) || slice_len(len, 1).is_none() || (i as usize) >= p.pcbs.len() {
        set_error("oliviadb_mask_init: mask missing or shorter than oliviadb_mask_len");
        return -1;
    }
    let mem = unsafe { std::slice::from_raw_parts_mut(mask as *mut u8, len) };
    p.prog.init_mask(pcb, mem);
    0
}

/// Let the IMS-style entry points accept a host-owned mask for PCB `i` (its address is
/// what the program passes).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_register_mask(prog: *mut OliviaDbProgram, i: c_int, mask: *mut c_void, len: usize) -> c_int {
    let Some(p) = (unsafe { prog.as_mut() }) else { return -1 };
    let i = i.max(0) as usize;
    if mask.is_null() || i >= p.pcbs.len() || len < p.prog.mask_len(pcb_ref(i)) {
        set_error("oliviadb_register_mask: bad PCB index or mask");
        return -1;
    }
    p.host_masks[i] = Some((mask as usize, len));
    0
}

/// Run a call on PCB `pi` with mask storage `mem`; `args` after the PCB with lengths
/// (a zero length means "as far as the call needs": the I/O area size or the SSA's own
/// extent, for entry points that do not know lengths).
unsafe fn call_on(p: &mut OliviaDbProgram, pi: usize, func: &[u8], mem: &mut [u8], args: &[OliviaDbArg], lengths_unknown: bool) -> c_int {
    let rt = p.prog.rt;
    let inferred;
    let args: &[OliviaDbArg] = if pi == 0 && lengths_unknown {
        let raw: Vec<*mut c_void> = args.iter().map(|a| a.ptr).collect();
        inferred = unsafe { io_args(rt, func, &raw) };
        &inferred
    } else {
        args
    };
    let st = if pi == 0 {
        let mut slices: Vec<&mut [u8]> =
            args.iter().filter(|a| !a.ptr.is_null()).map(|a| unsafe { std::slice::from_raw_parts_mut(a.ptr as *mut u8, a.len) }).collect();
        let st = if p.remote.is_some() {
            match remote_call(p, 0, func, mem, &mut slices) {
                Ok(st) => st,
                Err(code) => return code,
            }
        } else {
            p.prog.call_io(&mut p.sys.sys.write().unwrap(), func, mem, &mut slices)
        };
        apply_mask_updates(p);
        st
    } else {
        let pcb = pcb_ref(pi);
        let special = unsafe { stat_snap_lens(p, func, args.first().map(|a| a.ptr), args.get(1).map(|a| a.ptr)) };
        let io_len = special.map_or(p.prog.io_size(pcb), |x| x.0);
        let mut empty: [u8; 0] = [];
        let io: &mut [u8] = match args.first() {
            Some(a) if !a.ptr.is_null() => unsafe { std::slice::from_raw_parts_mut(a.ptr as *mut u8, if a.len == 0 { io_len } else { a.len }) },
            _ => &mut empty,
        };
        let mut ssas: Vec<&[u8]> = vec![];
        for a in args.iter().skip(1) {
            if a.ptr.is_null() {
                break;
            }
            let base = a.ptr as *const u8;
            let n = match (a.len, special) {
                (0, Some((_, f))) if f > 0 => f,
                (0, _) => p.prog.ssa_extent(pcb, 4096, |k| unsafe { *base.add(k) }),
                (n, _) => n,
            };
            ssas.push(unsafe { std::slice::from_raw_parts(base, n) });
        }
        if p.remote.is_some() {
            let mut own: Vec<Vec<u8>> = ssas.iter().map(|x| x.to_vec()).collect();
            let mut args: Vec<&mut [u8]> = vec![io];
            args.extend(own.iter_mut().map(|x| x.as_mut_slice()));
            match remote_call(p, pi, func, mem, &mut args) {
                Ok(st) => st,
                Err(code) => return code,
            }
        } else {
            local_call(&p.sys, &mut p.prog, func, pcb, mem, io, &ssas)
        }
    };
    if let Err(e) = settle(p) {
        set_error(e.to_string());
        return -1;
    }
    if let Some(a) = abend_of(p) {
        set_error(abend_message(&p.prog, &a));
        return -2;
    }
    if st == Status::WAIT {
        return -3;
    }
    if st == Status::AO
        && let Some(e) = p.prog.last_error()
    {
        set_error(e.to_string());
    }
    status_code(st)
}

/// Version 2 call: PCB index `pcb` (0 = I/O PCB, 1.. = the PSB's PCBs), the 4-byte
/// function code, the mask (host storage of `mask_len` bytes, or NULL for the library's
/// own), and the arguments after the PCB with their lengths: the I/O area then the SSAs
/// for database calls; the call's argument areas for system service calls.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_call(
    prog: *mut OliviaDbProgram,
    pcb: c_int,
    func: *const c_void,
    mask: *mut c_void,
    mask_len: usize,
    args: *const OliviaDbArg,
    nargs: c_int,
) -> c_int {
    let Some(p) = (unsafe { prog.as_mut() }) else { return -1 };
    set_error("");
    let pi = pcb.max(0) as usize;
    if func.is_null() || pi >= p.pcbs.len() {
        set_error("oliviadb_call: no function code or bad PCB index");
        return -1;
    }
    let func = unsafe { std::slice::from_raw_parts(func as *const u8, 4) };
    let args: &[OliviaDbArg] = if args.is_null() || nargs <= 0 { &[] } else { unsafe { std::slice::from_raw_parts(args, nargs as usize) } };
    let args = args.to_vec();
    if mask.is_null() {
        let mut mem = std::mem::take(&mut p.pcbs[pi]);
        let r = unsafe { call_on(p, pi, func, &mut mem, &args, false) };
        p.pcbs[pi] = mem;
        r
    } else {
        if mask_len < p.prog.mask_len(pcb_ref(pi)) {
            set_error("oliviadb_call: mask shorter than oliviadb_mask_len");
            return -1;
        }
        let mem = unsafe { std::slice::from_raw_parts_mut(mask as *mut u8, mask_len) };
        unsafe { call_on(p, pi, func, mem, &args, false) }
    }
}

/// A group member with explicit argument lengths (C ABI 17).
#[repr(C)]
pub struct OliviaDbGroupCall {
    pub func: [u8; 4],
    pub args: *const OliviaDbArg,
    pub nargs: usize,
    pub result_mask: *mut c_void,
    pub status: c_int,
}

/// C ABI 17: an ordered database-call group (see oliviadb_dli.h for the contract).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_call_group(
    prog: *mut OliviaDbProgram,
    pcb: c_int,
    mask: *mut c_void,
    mask_len: usize,
    calls: *mut OliviaDbGroupCall,
    count: usize,
) -> c_int {
    set_error("");
    unsafe { group_c(prog, pcb, mask, mask_len, calls, count, None) }
}

/// C ABI 18: an ordered group closed by a commit point (see oliviadb_dli.h for the contract).
/// `*committed` is 1 when the commit point was made, 0 when a member stopped the group.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_call_group_sync(
    prog: *mut OliviaDbProgram,
    pcb: c_int,
    mask: *mut c_void,
    mask_len: usize,
    calls: *mut OliviaDbGroupCall,
    count: usize,
    committed: *mut c_int,
) -> c_int {
    if committed.is_null() {
        set_error("oliviadb_call_group_sync: no place for the commit flag");
        return -1;
    }
    set_error("");
    unsafe { group_c(prog, pcb, mask, mask_len, calls, count, Some(&mut *committed)) }
}

/// A member of independent reads with explicit argument lengths (C ABI 19).
#[repr(C)]
pub struct OliviaDbReadCall {
    pub pcb: c_int,
    pub func: [u8; 4],
    /// The PCB's mask, `mask_len` bytes, updated in place.
    pub mask: *mut c_void,
    pub mask_len: usize,
    pub args: *const OliviaDbArg,
    pub nargs: usize,
    pub status: c_int,
}

/// C ABI 19: independent retrievals through distinct database PCBs in one request (see
/// oliviadb_dli.h for the contract).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_call_reads(prog: *mut OliviaDbProgram, calls: *mut OliviaDbReadCall, count: usize) -> c_int {
    let Some(p) = (unsafe { prog.as_mut() }) else { return -1 };
    set_error("");
    if !(2..=64).contains(&count) || calls.is_null() {
        set_error("oliviadb_call_reads: 2 to 64 members");
        return -1;
    }
    let calls = unsafe { std::slice::from_raw_parts_mut(calls, count) };
    let mut reads = Vec::with_capacity(count);
    let mut io_out = Vec::with_capacity(count);
    for c in calls.iter() {
        if c.mask.is_null() || slice_len(c.mask_len, 1).is_none() || c.pcb < 1 || (c.nargs > 0 && c.args.is_null()) || c.nargs > 64 {
            set_error("oliviadb_call_reads: bad mask, PCB or area count");
            return -1;
        }
        let args = if c.nargs == 0 { &[][..] } else { unsafe { std::slice::from_raw_parts(c.args, c.nargs) } };
        if args.iter().any(|a| a.ptr.is_null() || slice_len(a.len, 1).is_none()) {
            set_error("oliviadb_call_reads: bad argument area");
            return -1;
        }
        io_out.push(args.first().copied());
        reads.push(ReadCall {
            pcb: c.pcb as usize,
            func: c.func,
            mask: unsafe { std::slice::from_raw_parts(c.mask.cast::<u8>(), c.mask_len) }.to_vec(),
            areas: args.iter().map(|a| unsafe { std::slice::from_raw_parts(a.ptr.cast::<u8>(), a.len) }.to_vec()).collect(),
        });
    }
    let results = match call_reads(p, &mut reads) {
        Ok(r) => r,
        Err(code) => return code,
    };
    let n = results.len() as c_int;
    for (((c, result), read), out) in calls.iter_mut().zip(results).zip(reads).zip(io_out) {
        c.status = result.rc;
        unsafe { std::ptr::copy_nonoverlapping(read.mask.as_ptr(), c.mask.cast::<u8>(), c.mask_len) };
        if let Some(out) = out {
            unsafe { store_area(out.ptr.cast::<u8>(), out.len, &read.areas[0]) };
        }
    }
    n
}

unsafe fn group_c(
    prog: *mut OliviaDbProgram,
    pcb: c_int,
    mask: *mut c_void,
    mask_len: usize,
    calls: *mut OliviaDbGroupCall,
    count: usize,
    committed: Option<&mut c_int>,
) -> c_int {
    let who = if committed.is_some() { "oliviadb_call_group_sync" } else { "oliviadb_call_group" };
    let Some(p) = (unsafe { prog.as_mut() }) else { return -1 };
    if !(1..=oliviadb_dli::program::MAX_CALL_GROUP).contains(&count) || calls.is_null() || mask.is_null() || slice_len(mask_len, 1).is_none() {
        set_error(format!("{who}: missing mask or bad call count"));
        return -1;
    }
    let calls = unsafe { std::slice::from_raw_parts_mut(calls, count) };
    let mut group = Vec::with_capacity(count);
    let mut io_out = Vec::with_capacity(count);
    for c in calls.iter() {
        if c.args.is_null() || !(1..=64).contains(&c.nargs) {
            set_error(format!("{who}: bad area count"));
            return -1;
        }
        let args = unsafe { std::slice::from_raw_parts(c.args, c.nargs) };
        if args.iter().any(|a| a.ptr.is_null() || slice_len(a.len, 1).is_none()) {
            set_error(format!("{who}: bad argument area"));
            return -1;
        }
        io_out.push(args[0]);
        group.push(GroupCall { func: c.func, areas: args.iter().map(|a| unsafe { std::slice::from_raw_parts(a.ptr.cast::<u8>(), a.len) }.to_vec()).collect() });
    }
    let mem = unsafe { std::slice::from_raw_parts_mut(mask.cast::<u8>(), mask_len) };
    let done = match &committed {
        Some(_) => call_group_sync(p, pcb as usize, mem, &mut group),
        None => call_group(p, pcb as usize, mem, &mut group).map(|r| (r, false)),
    };
    let (results, did) = match done {
        Ok(r) => r,
        Err(code) => return code,
    };
    if let Some(flag) = committed {
        *flag = did as c_int;
    }
    let n = results.len() as c_int;
    for (((c, result), call), out) in calls.iter_mut().zip(results).zip(group).zip(io_out) {
        c.status = result.rc;
        if !c.result_mask.is_null() {
            unsafe { std::ptr::copy_nonoverlapping(result.mask.as_ptr(), c.result_mask.cast::<u8>(), mask_len) };
        }
        unsafe { store_area(out.ptr.cast::<u8>(), out.len, &call.areas[0]) };
    }
    n
}

struct CtxPtr(*mut c_void);
// The host promises its context can be used from the threads it calls OliviaDB on.
unsafe impl Send for CtxPtr {}
unsafe impl Sync for CtxPtr {}

pub type Randomizer2 = unsafe extern "C" fn(*mut c_void, *const c_char, *const u8, usize, *const OliviaDbRmname, *mut u32, *mut u32) -> c_int;

/// ABI version 15. OliviaDB's own randomizing module, OLVHASH1, under `name` (`*`: every
/// module not registered by its own name). A DBD whose module is registered neither by name
/// nor as `*` is refused when its database is first used; registering OLVHASH1 is the
/// installation's choice of OliviaDB's root order over its own module's (docs/integration.md,
/// "HDAM and PHDAM root order"). Not in client mode.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_register_olvhash1(sys: *mut OliviaDbSystem, name: *const c_char) -> c_int {
    let Some(s) = (unsafe { sys.as_ref() }) else { return -1 };
    if refused_in_client_mode(s, "oliviadb_register_olvhash1") || name.is_null() {
        return -1;
    }
    let name = unsafe { CStr::from_ptr(name) }.to_string_lossy().into_owned();
    s.sys.write().unwrap().randomizers.register(&name, Arc::new(oliviadb_dli::randomizer::OlvHash1));
    0
}

/// Register a randomizing module (version 2): called with the host's `ctx`, the module
/// name the DBD uses, the key, all RMNAME parameters; returns 0 and sets block and anchor
/// point (1-based), or non-zero for a failure (the call gets status AO). The name `*`
/// registers a module for every name not registered on its own.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_register_randomizer2(sys: *mut OliviaDbSystem, name: *const c_char, f: Option<Randomizer2>, ctx: *mut c_void) -> c_int {
    let Some(s) = (unsafe { sys.as_ref() }) else { return -1 };
    if refused_in_client_mode(s, "oliviadb_register_randomizer2") {
        return -1;
    }
    let (Some(f), false) = (f, name.is_null()) else { return -1 };
    let name = unsafe { CStr::from_ptr(name) }.to_string_lossy().into_owned();
    let ctx = CtxPtr(ctx);
    let r = FnRandomizer(Box::new(move |key: &[u8], rm: &Rmname| {
        let c = &ctx;
        let module = CString::new(rm.module.clone()).unwrap_or_default();
        let parms = OliviaDbRmname { anchors: rm.anchors, blocks: rm.blocks, bytes: rm.bytes };
        let (mut b, mut a) = (0u32, 0u32);
        let rc = unsafe { f(c.0, module.as_ptr(), key.as_ptr(), key.len(), &parms, &mut b, &mut a) };
        if rc != 0 {
            return Err(format!("randomizing module {} failed (return code {rc})", rm.module));
        }
        Ok((b, a))
    }));
    s.sys.write().unwrap().randomizers.register(&name, Arc::new(r));
    0
}

pub type IndexExitFn = unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char, *const c_char, *const u8, usize, *const u8, usize) -> c_int;

/// ABI 11. Register an index maintenance exit routine (XDFLD EXTRTN=) before its database
/// is first used: called with the host's `ctx`, the routine's name, the indexed segment's
/// name, the XDFLD's name, the index entry (search then subsequence fields) and the index
/// source segment; returns 0 to keep the entry, 4 to suppress it (Exit Routines,
/// SC19-4217-02, "Secondary Index Database Maintenance exit routine", p.110), anything else
/// fails the call that changed the source (status AO, the call has no effect).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_register_index_exit(sys: *mut OliviaDbSystem, name: *const c_char, f: Option<IndexExitFn>, ctx: *mut c_void) -> c_int {
    let Some(s) = (unsafe { sys.as_ref() }) else { return -1 };
    if refused_in_client_mode(s, "oliviadb_register_index_exit") {
        return -1;
    }
    let (Some(f), false) = (f, name.is_null()) else { return -1 };
    let name = unsafe { CStr::from_ptr(name) }.to_string_lossy().into_owned();
    let ctx = CtxPtr(ctx);
    let x = oliviadb_dli::index::FnIndexExit(Box::new(move |c: &oliviadb_dli::index::IndexExitCall| {
        let cx = &ctx;
        let cs = |t: &str| CString::new(t).unwrap_or_default();
        let (e, g, x) = (cs(c.exit), cs(c.segment), cs(c.xdfld));
        let rc = unsafe { f(cx.0, e.as_ptr(), g.as_ptr(), x.as_ptr(), c.entry.as_ptr(), c.entry.len(), c.source.as_ptr(), c.source.len()) };
        match rc {
            0 => Ok(true),
            4 => Ok(false),
            rc => Err(format!("return code {rc}")),
        }
    }));
    s.sys.write().unwrap().register_index_exit(&name, Arc::new(x));
    0
}

/// ABI 11. Declare a segment edit/compression routine (SEGM COMPRTN=) as compression only:
/// its segments are stored as programs see them. A DBD naming a routine not declared is
/// refused when the database is first used.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_declare_compression_only(sys: *mut OliviaDbSystem, name: *const c_char) -> c_int {
    let Some(s) = (unsafe { sys.as_ref() }) else { return -1 };
    if refused_in_client_mode(s, "oliviadb_declare_compression_only") {
        return -1;
    }
    if name.is_null() {
        return -1;
    }
    let name = unsafe { CStr::from_ptr(name) }.to_string_lossy().into_owned();
    s.sys.write().unwrap().declare_compression_only(&name);
    0
}

pub type ResolverFn = unsafe extern "C" fn(*mut c_void, c_int, *const c_char, *mut *const c_char, *mut usize) -> c_int;

/// Supply DBD (kind 0) and PSB (kind 1) source by name on demand: the callback returns
/// 0 and points `text`/`len` at the source (valid until it returns), or non-zero if it
/// has none.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_set_resolver(sys: *mut OliviaDbSystem, f: Option<ResolverFn>, ctx: *mut c_void) -> c_int {
    let Some(s) = (unsafe { sys.as_ref() }) else { return -1 };
    if refused_in_client_mode(s, "oliviadb_set_resolver") {
        return -1;
    }
    let Some(f) = f else { return -1 };
    let ctx = CtxPtr(ctx);
    s.sys.write().unwrap().set_resolver(Box::new(move |kind, name| {
        let c = &ctx;
        let cname = CString::new(name).ok()?;
        let mut text: *const c_char = std::ptr::null();
        let mut len = 0usize;
        let k = match kind {
            oliviadb_dli::system::SourceKind::Dbd => 0,
            oliviadb_dli::system::SourceKind::Psb => 1,
        };
        let rc = unsafe { f(c.0, k, cname.as_ptr(), &mut text, &mut len) };
        if rc != 0 || text.is_null() {
            return None;
        }
        let b = unsafe { std::slice::from_raw_parts(text as *const u8, len) };
        Some(String::from_utf8_lossy(b).into_owned())
    }));
    0
}

/// Keep database `dbd` in the store at `path` (before its first use).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_map_database(sys: *mut OliviaDbSystem, dbd: *const c_char, path: *const c_char) -> c_int {
    let Some(s) = (unsafe { sys.as_ref() }) else { return -1 };
    if refused_in_client_mode(s, "oliviadb_map_database") {
        return -1;
    }
    if dbd.is_null() || path.is_null() {
        return -1;
    }
    let (d, p) = (unsafe { CStr::from_ptr(dbd) }.to_string_lossy().into_owned(), unsafe { CStr::from_ptr(path) }.to_string_lossy().into_owned());
    match s.sys.write().unwrap().map_database(&d, &p) {
        Ok(()) => 0,
        Err(e) => {
            set_error(e.to_string());
            -1
        }
    }
}

/// Write database `dbd` to an unload file; returns the segment count or -1.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_export(sys: *mut OliviaDbSystem, dbd: *const c_char, path: *const c_char) -> i64 {
    let Some(s) = (unsafe { sys.as_ref() }) else { return -1 };
    if refused_in_client_mode(s, "oliviadb_export") {
        return -1;
    }
    if dbd.is_null() || path.is_null() {
        return -1;
    }
    let (d, p) = (unsafe { CStr::from_ptr(dbd) }.to_string_lossy().into_owned(), unsafe { CStr::from_ptr(path) }.to_string_lossy().into_owned());
    let r = std::fs::File::create(&p).map_err(|e| e.to_string()).and_then(|f| {
        let mut w = std::io::BufWriter::new(f);
        let n = s.sys.write().unwrap().export_database(&d, &mut w).map_err(|e| e.to_string())?;
        use std::io::Write;
        w.flush().map_err(|e| e.to_string())?;
        Ok(n)
    });
    match r {
        Ok(n) => n as i64,
        Err(e) => {
            set_error(e);
            -1
        }
    }
}

/// Load an unload file into database `dbd`; returns the segment count or -1.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_import(sys: *mut OliviaDbSystem, dbd: *const c_char, path: *const c_char, runtime: c_int) -> i64 {
    let Some(s) = (unsafe { sys.as_ref() }) else { return -1 };
    if refused_in_client_mode(s, "oliviadb_import") {
        return -1;
    }
    let Some(rt) = super_runtime(runtime) else { return -1 };
    if dbd.is_null() || path.is_null() {
        return -1;
    }
    let (d, p) = (unsafe { CStr::from_ptr(dbd) }.to_string_lossy().into_owned(), unsafe { CStr::from_ptr(path) }.to_string_lossy().into_owned());
    let r = std::fs::File::open(&p)
        .map_err(|e| e.to_string())
        .and_then(|f| s.sys.write().unwrap().import_database(&d, &mut std::io::BufReader::new(f), rt).map_err(|e| e.to_string()));
    match r {
        Ok(n) => n as i64,
        Err(e) => {
            set_error(e);
            -1
        }
    }
}

/// ABI 20. One segment of [`oliviadb_export_records`]: its name and image, valid until the
/// callback returns; a non-zero return stops the walk (the call then fails).
pub type RecordFn = unsafe extern "C" fn(ctx: *mut c_void, segment: *const c_char, image: *const u8, len: usize) -> c_int;

/// ABI 20. Hand every committed segment of database `dbd`, in hierarchic sequence, to `f`;
/// returns the segment count, or -1 (a non-zero return of `f` too).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_export_records(sys: *mut OliviaDbSystem, dbd: *const c_char, f: Option<RecordFn>, ctx: *mut c_void) -> i64 {
    let Some(s) = (unsafe { sys.as_ref() }) else { return -1 };
    if refused_in_client_mode(s, "oliviadb_export_records") {
        return -1;
    }
    let Some(f) = f else { return -1 };
    if dbd.is_null() {
        return -1;
    }
    let d = unsafe { CStr::from_ptr(dbd) }.to_string_lossy().into_owned();
    let mut stopped = false;
    let r = s.sys.write().unwrap().for_each_record(&d, &mut |name, image| {
        let Ok(c) = CString::new(name) else { return false };
        if unsafe { f(ctx, c.as_ptr(), image.as_ptr(), image.len()) } != 0 {
            stopped = true;
            return false;
        }
        true
    });
    match r {
        Ok(_) if stopped => {
            set_error("the record callback stopped the export");
            -1
        }
        Ok(n) => n as i64,
        Err(e) => {
            set_error(e.to_string());
            -1
        }
    }
}

/// ABI 20. Replace the whole content of database `dbd` with `count` segments given in
/// hierarchic sequence (`segments[i]`: the name; `images[i]`, `lens[i]`: the image), as one
/// unit of work: the input is validated first with the database untouched, then the old
/// segments and the index entries they own are removed and the new ones written in one atomic
/// commit. With `check_only` non-zero nothing is written. Returns the segment count, or -1.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_replace_records(
    sys: *mut OliviaDbSystem,
    dbd: *const c_char,
    count: usize,
    segments: *const *const c_char,
    images: *const *const u8,
    lens: *const usize,
    runtime: c_int,
    check_only: c_int,
) -> i64 {
    let Some(s) = (unsafe { sys.as_ref() }) else { return -1 };
    if refused_in_client_mode(s, "oliviadb_replace_records") {
        return -1;
    }
    let Some(rt) = super_runtime(runtime) else { return -1 };
    if dbd.is_null() || (count > 0 && (segments.is_null() || images.is_null() || lens.is_null())) {
        return -1;
    }
    let d = unsafe { CStr::from_ptr(dbd) }.to_string_lossy().into_owned();
    let mut sys = s.sys.write().unwrap();
    let store = match sys.store(&d) {
        Ok(st) => st,
        Err(e) => {
            set_error(e.to_string());
            return -1;
        }
    };
    let mut recs: Vec<(usize, Vec<u8>)> = Vec::with_capacity(count);
    for i in 0..count {
        let (name, ptr, len) = unsafe { (*segments.add(i), *images.add(i), *lens.add(i)) };
        if name.is_null() || (ptr.is_null() && len > 0) || slice_len(len, 1).is_none() {
            set_error(format!("record {i}: no segment name or image"));
            return -1;
        }
        let name = unsafe { CStr::from_ptr(name) }.to_string_lossy();
        let name = name.trim_end();
        let Some(ix) = store.dbd.segments.iter().position(|g| g.name.eq_ignore_ascii_case(name)) else {
            set_error(format!("record {i}: {} has no segment {name}", store.dbd.name));
            return -1;
        };
        let image = if len == 0 { &[][..] } else { unsafe { std::slice::from_raw_parts(ptr, len) } };
        recs.push((ix, image.to_vec()));
    }
    let r = if check_only != 0 { sys.check_records(&store, recs, rt, &[]) } else { sys.replace_records(&store, recs, rt, &[], |_, _| Ok(())).map(|x| x.0) };
    match r {
        Ok(n) => n as i64,
        Err(e) => {
            set_error(e.to_string());
            -1
        }
    }
}

fn super_runtime(code: c_int) -> Option<Runtime> {
    runtime(code)
}

// ---- Data sets for GSAM and HSAM (ABI version 2) ---------------------------------------

/// What DD name `dd` refers to for programs scheduled afterwards: data set `dataset`, or
/// a dummy when `dataset` is NULL. A DD never set refers to the data set of its own name.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_set_dd(sys: *mut OliviaDbSystem, dd: *const c_char, dataset: *const c_char) -> c_int {
    let Some(s) = (unsafe { sys.as_ref() }) else { return -1 };
    if refused_data_set_in_client_mode(s, "oliviadb_set_dd") {
        return -1;
    }
    if dd.is_null() {
        return -1;
    }
    let dd = unsafe { CStr::from_ptr(dd) }.to_string_lossy().into_owned();
    let ds = (!dataset.is_null()).then(|| unsafe { CStr::from_ptr(dataset) }.to_string_lossy().into_owned());
    s.sys.write().unwrap().set_dd(&dd, ds.as_deref());
    0
}

/// Forget every DD setting (between job steps).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_clear_dds(sys: *mut OliviaDbSystem) -> c_int {
    let Some(s) = (unsafe { sys.as_ref() }) else { return -1 };
    if refused_data_set_in_client_mode(s, "oliviadb_clear_dds") {
        return -1;
    }
    s.sys.write().unwrap().clear_dds();
    0
}

/// Replace a data set's records with `count` fixed-length records of `reclen` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_dataset_write(sys: *mut OliviaDbSystem, name: *const c_char, data: *const c_void, reclen: usize, count: usize) -> c_int {
    let Some(s) = (unsafe { sys.as_ref() }) else { return -1 };
    if refused_data_set_in_client_mode(s, "oliviadb_dataset_write") {
        return -1;
    }
    if name.is_null() || (data.is_null() && count > 0) || reclen == 0 {
        return -1;
    }
    let name = unsafe { CStr::from_ptr(name) }.to_string_lossy().into_owned();
    // reclen * count bytes, checked: an overflowing or oversized product is refused, never
    // wrapped into a short slice.
    let Some(total) = slice_len(reclen, count) else {
        set_error(format!("oliviadb_dataset_write: {count} records of {reclen} bytes is more than a buffer can hold"));
        return -1;
    };
    let all = if count == 0 { &[][..] } else { unsafe { std::slice::from_raw_parts(data as *const u8, total) } };
    let recs: Vec<Vec<u8>> = all.chunks(reclen).map(|c| c.to_vec()).collect();
    match s.sys.write().unwrap().put_dataset_fixed(&name, &recs, reclen) {
        Ok(()) => 0,
        Err(e) => {
            set_error(e.to_string());
            -1
        }
    }
}

/// Copy a data set's records into `buf` (each padded or cut to `reclen` bytes, as many as
/// fit in `buflen`); returns the data set's record count, or -1.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_dataset_read(sys: *mut OliviaDbSystem, name: *const c_char, buf: *mut c_void, buflen: usize, reclen: usize) -> i64 {
    let Some(s) = (unsafe { sys.as_ref() }) else { return -1 };
    if refused_data_set_in_client_mode(s, "oliviadb_dataset_read") {
        return -1;
    }
    if name.is_null() || reclen == 0 {
        return -1;
    }
    if slice_len(buflen, 1).is_none() {
        set_error("oliviadb_dataset_read: buflen over isize::MAX");
        return -1;
    }
    let name = unsafe { CStr::from_ptr(name) }.to_string_lossy().into_owned();
    match s.sys.write().unwrap().dataset_fixed(&name, reclen) {
        Ok(recs) => {
            if !buf.is_null() {
                let out = unsafe { std::slice::from_raw_parts_mut(buf as *mut u8, buflen) };
                for (k, r) in recs.iter().enumerate().take(buflen / reclen) {
                    let dst = &mut out[k * reclen..(k + 1) * reclen];
                    let n = r.len().min(reclen);
                    dst[..n].copy_from_slice(&r[..n]);
                    dst[n..].fill(0);
                }
            }
            recs.len() as i64
        }
        Err(e) => {
            set_error(e.to_string());
            -1
        }
    }
}

/// Abend code of a program that a call ended abnormally ("U0778"), or NULL. The string
/// stays valid until the next call of this function on the same thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_abend_code(prog: *const OliviaDbProgram) -> *const c_char {
    let Some(p) = (unsafe { prog.as_ref() }) else { return std::ptr::null() };
    match abend_of(p) {
        Some(c) => ABEND.with(|a| {
            *a.borrow_mut() = CString::new(c).unwrap_or_default();
            a.borrow().as_ptr()
        }),
        None => std::ptr::null(),
    }
}

/// Replace a data set with variable-length records in RDW form: each record is a 4-byte
/// record descriptor word (2-byte big-endian length including the RDW, 2 zero bytes)
/// followed by its data; `len` bytes in all.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_dataset_write_v(sys: *mut OliviaDbSystem, name: *const c_char, data: *const c_void, len: usize) -> c_int {
    let Some(s) = (unsafe { sys.as_ref() }) else { return -1 };
    if refused_data_set_in_client_mode(s, "oliviadb_dataset_write_v") {
        return -1;
    }
    if name.is_null() || (data.is_null() && len > 0) {
        return -1;
    }
    if slice_len(len, 1).is_none() {
        set_error("oliviadb_dataset_write_v: len over isize::MAX");
        return -1;
    }
    let name = unsafe { CStr::from_ptr(name) }.to_string_lossy().into_owned();
    let all = if len == 0 { &[][..] } else { unsafe { std::slice::from_raw_parts(data as *const u8, len) } };
    let mut recs = vec![];
    let mut p = 0;
    while p < all.len() {
        if p + 4 > all.len() {
            set_error("oliviadb_dataset_write_v: truncated RDW");
            return -1;
        }
        let l = u16::from_be_bytes([all[p], all[p + 1]]) as usize;
        if l < 4 || p + l > all.len() {
            set_error(format!("oliviadb_dataset_write_v: bad RDW length {l} at offset {p}"));
            return -1;
        }
        recs.push(all[p + 4..p + l].to_vec());
        p += l;
    }
    match s.sys.write().unwrap().put_dataset(&name, &recs) {
        Ok(()) => 0,
        Err(e) => {
            set_error(e.to_string());
            -1
        }
    }
}

/// Copy a data set's records into `buf` in RDW form (whole records, as many as fit);
/// returns the number of bytes all records need, or -1.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_dataset_read_v(sys: *mut OliviaDbSystem, name: *const c_char, buf: *mut c_void, buflen: usize) -> i64 {
    let Some(s) = (unsafe { sys.as_ref() }) else { return -1 };
    if refused_data_set_in_client_mode(s, "oliviadb_dataset_read_v") {
        return -1;
    }
    if name.is_null() {
        return -1;
    }
    let name = unsafe { CStr::from_ptr(name) }.to_string_lossy().into_owned();
    match s.sys.write().unwrap().dataset(&name) {
        Ok(recs) => {
            let mut need = 0usize;
            let out: &mut [u8] = if buf.is_null() { &mut [] } else { unsafe { std::slice::from_raw_parts_mut(buf as *mut u8, buflen) } };
            let mut full = false;
            for r in &recs {
                let l = r.len() + 4;
                if l > 0xFFFF {
                    set_error("oliviadb_dataset_read_v: record longer than an RDW can describe");
                    return -1;
                }
                if !full && need + l <= out.len() {
                    out[need..need + 2].copy_from_slice(&(l as u16).to_be_bytes());
                    out[need + 2..need + 4].fill(0);
                    out[need + 4..need + l].copy_from_slice(r);
                } else {
                    full = true;
                }
                need += l;
            }
            need as i64
        }
        Err(e) => {
            set_error(e.to_string());
            -1
        }
    }
}

// ---- Online use (ABI version 3) ---------------------------------------------------------

/// Sync point for a program that goes on: commit, release locks, keep it scheduled
/// (positions reset, as after SYNC). 0, or -1 with oliviadb_last_error.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_sync(prog: *mut OliviaDbProgram) -> c_int {
    set_error("");
    let Some(p) = (unsafe { prog.as_mut() }) else { return -1 };
    ahead_end(p);
    if let Err(c) = flush_deferred(p, None) {
        return c;
    }
    p.r_hold = None;
    if let Some((r, n)) = remote_of(p) {
        return match r.lock().end(n, 2) {
            Ok(()) => 0,
            Err(f) => {
                set_error(format!("oliviadb_sync: {}", f.text()));
                f.code()
            }
        };
    }
    let r = p.prog.sync_point(&mut p.sys.sys.write().unwrap());
    match r.and_then(|_| settle(p)) {
        Ok(()) => 0,
        Err(e) => {
            set_error(e.to_string());
            -1
        }
    }
}

/// Back out to the last sync point and keep the program scheduled.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_backout(prog: *mut OliviaDbProgram) -> c_int {
    set_error("");
    let Some(p) = (unsafe { prog.as_mut() }) else { return -1 };
    ahead_end(p);
    // A REPL not sent is backed out with the rest of the unit of work.
    p.r_defer = None;
    p.r_hold = None;
    if let Some((r, n)) = remote_of(p) {
        return match r.lock().end(n, 3) {
            Ok(()) => 0,
            Err(f) => {
                set_error(format!("oliviadb_backout: {}", f.text()));
                f.code()
            }
        };
    }
    p.prog.backout(&mut p.sys.sys.write().unwrap());
    0
}

/// The test system of `oliviadb_test_schedule`: the store directory, the system and the program
/// that is scheduled now (addresses kept as integers: the state is process wide).
struct TestState {
    dir: String,
    sys: usize,
    prog: usize,
}

static TEST_STATE: std::sync::Mutex<Option<TestState>> = std::sync::Mutex::new(None);

/// ABI 21. For unit tests of programs (a COBOL test framework that runs the program under test in
/// one process: test cases run one after the other, and each must start on the data the test
/// suite put in the store). Opens the store `dir` (once: the same `dir` again reuses the open
/// system; `sync` is off, a test does not need durability), reads the DBD and PSB sources of
/// `library` into it (NULL: none), ends the program that an earlier call scheduled (its changes
/// are discarded), schedules `psb` with the data representation `runtime` (as
/// `oliviadb_schedule`), makes it the program that this thread's `CBLTDLI` calls go to and
/// returns it (`oliviadb_pcb_address` gives its PCBs). NULL on error (`oliviadb_last_error`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_test_schedule(dir: *const c_char, library: *const c_char, psb: *const c_char, rt: c_int) -> *mut OliviaDbProgram {
    if dir.is_null() || psb.is_null() {
        set_error("oliviadb_test_schedule: no directory or no PSB");
        return std::ptr::null_mut();
    }
    let d = unsafe { CStr::from_ptr(dir) }.to_string_lossy().into_owned();
    let mut g = TEST_STATE.lock().unwrap();
    if let Some(st) = g.as_mut() {
        if st.prog != 0 {
            unsafe { oliviadb_abort(st.prog as *mut OliviaDbProgram) };
            st.prog = 0;
        }
        if st.dir != d {
            unsafe { oliviadb_close(st.sys as *mut OliviaDbSystem) };
            *g = None;
        }
    }
    if g.is_none() {
        let sys = unsafe { oliviadb_open(dir, 0) };
        if sys.is_null() {
            return std::ptr::null_mut();
        }
        if !library.is_null() && unsafe { oliviadb_load_library(sys, library) } != 0 {
            unsafe { oliviadb_close(sys) };
            return std::ptr::null_mut();
        }
        *g = Some(TestState { dir: d, sys: sys as usize, prog: 0 });
    }
    let st = g.as_mut().unwrap();
    let prog = unsafe { oliviadb_schedule(st.sys as *mut OliviaDbSystem, psb, rt) };
    if prog.is_null() {
        return prog;
    }
    st.prog = prog as usize;
    unsafe { oliviadb_set_current(prog) };
    prog
}

/// ABI 21. Between test cases: backs out everything the program of `oliviadb_test_schedule` changed
/// since it was scheduled (or since the last reset) and sets every PCB's position back to the
/// start of its database, with a blank status, so the next test case sees the data as the suite
/// loaded it. Nothing is committed. 0, or -1 when no test program is scheduled.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_test_reset() -> c_int {
    let g = TEST_STATE.lock().unwrap();
    let Some(st) = g.as_ref().filter(|s| s.prog != 0) else {
        set_error("oliviadb_test_reset: no test program is scheduled (oliviadb_test_schedule)");
        return -1;
    };
    unsafe { oliviadb_backout(st.prog as *mut OliviaDbProgram) }
}

/// ABI 21. Ends the test program (its changes are discarded) and closes the test system. 0.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_test_end() -> c_int {
    if let Some(st) = TEST_STATE.lock().unwrap().take() {
        if st.prog != 0 {
            unsafe { oliviadb_abort(st.prog as *mut OliviaDbProgram) };
        }
        unsafe { oliviadb_close(st.sys as *mut OliviaDbSystem) };
    }
    0
}

/// Lock granularity: 0 = database record (default), 1 = segment (ancestors shared).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_set_lock_level(sys: *mut OliviaDbSystem, level: c_int) -> c_int {
    let Some(s) = (unsafe { sys.as_ref() }) else { return -1 };
    if refused_in_client_mode(s, "oliviadb_set_lock_level") {
        return -1;
    }
    s.sys.write().unwrap().lock_level = if level == 1 { oliviadb_dli::system::LockLevel::Segment } else { oliviadb_dli::system::LockLevel::Record };
    0
}

/// Online region: ROLB backs out and goes on (batch: see `oliviadb_schedule_batch`), and Q
/// command codes reserve segments until DEQ or the sync point (a batch program's are
/// ignored). In client mode it says only the latter, of the programs scheduled afterwards,
/// and fails against a server that does not take it (older than 0.7.1). Application
/// Programming APIs, IMS 15.5, "Q command code".
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_set_online(sys: *mut OliviaDbSystem, online: c_int) -> c_int {
    let Some(s) = (unsafe { sys.as_ref() }) else { return -1 };
    if let Some(r) = &s.remote {
        if online != 0 && !r.takes_online {
            set_error(
                "oliviadb_set_online: the DL/I server does not take it from a client (a server older than 0.7.1): its programs' Q command codes would reserve nothing",
            );
            return -1;
        }
        s.online.store(online != 0, std::sync::atomic::Ordering::Release);
        return 0;
    }
    s.sys.write().unwrap().online = online != 0;
    0
}

/// Mark a database unavailable (1) or available (0): calls on it get BA after INIT STATUS
/// GROUPA/B, otherwise the program ends abnormally (U3303, backed out; Application
/// Programming APIs, SC19-3647-04, "INIT call", PDF p.62-63).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_set_unavailable(sys: *mut OliviaDbSystem, dbd: *const c_char, unavailable: c_int) -> c_int {
    let Some(s) = (unsafe { sys.as_ref() }) else { return -1 };
    if refused_in_client_mode(s, "oliviadb_set_unavailable") {
        return -1;
    }
    if dbd.is_null() {
        return -1;
    }
    let d = unsafe { CStr::from_ptr(dbd) }.to_string_lossy().into_owned();
    let mut g = s.sys.write().unwrap();
    if unavailable != 0 {
        g.unavailable.insert(d);
    } else {
        g.unavailable.remove(&d);
    }
    0
}

// ---- Replica: unloads, MSDB initial data, change capture, reads as of (ABI version 4) ----

unsafe fn bytes<'a>(data: *const c_void, len: usize) -> Option<&'a [u8]> {
    if data.is_null() && len > 0 {
        return None;
    }
    Some(if len == 0 { &[] } else { unsafe { std::slice::from_raw_parts(data as *const u8, len) } })
}

fn count(r: Result<u64, oliviadb_dli::Error>) -> i64 {
    match r {
        Ok(n) => n as i64,
        Err(e) => {
            set_error(e.to_string());
            -1
        }
    }
}

/// Load main storage databases from MSDBINIT records (one after the other); the number of
/// segments, or -1.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_load_msdbinit(sys: *mut OliviaDbSystem, data: *const c_void, len: usize, runtime: c_int) -> i64 {
    let Some(s) = (unsafe { sys.as_ref() }) else { return -1 };
    if refused_in_client_mode(s, "oliviadb_load_msdbinit") {
        return -1;
    }
    let (Some(rt), Some(b)) = (super_runtime(runtime), unsafe { bytes(data, len) }) else { return -1 };
    let Some(x) = ext::get() else {
        set_error(ext::missing("oliviadb_load_msdbinit", "loading MSDBINIT records"));
        return -1;
    };
    count(x.load_msdbinit(&mut s.sys.write().unwrap(), b, rt))
}

/// Load database `dbd` from an HD Reorganization Unload data set (records with their
/// RDWs); the number of segments, or -1.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_load_hd_unload(sys: *mut OliviaDbSystem, dbd: *const c_char, data: *const c_void, len: usize, runtime: c_int) -> i64 {
    let Some(s) = (unsafe { sys.as_ref() }) else { return -1 };
    if refused_in_client_mode(s, "oliviadb_load_hd_unload") {
        return -1;
    }
    let (Some(rt), Some(b)) = (super_runtime(runtime), unsafe { bytes(data, len) }) else { return -1 };
    if dbd.is_null() {
        return -1;
    }
    let d = unsafe { CStr::from_ptr(dbd) }.to_string_lossy().into_owned();
    let Some(x) = ext::get() else {
        set_error(ext::missing("oliviadb_load_hd_unload", "loading HD unload data sets"));
        return -1;
    };
    count(x.load_hd_unload(&mut s.sys.write().unwrap(), &d, b, rt))
}

/// Apply the committed units of work in IMS log records with data capture records
/// (records with their RDWs); the number of units applied, or -1. `pending`, when not
/// NULL, receives the number of changes after the last commit point (not applied).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_apply_capture_log(sys: *mut OliviaDbSystem, data: *const c_void, len: usize, runtime: c_int, pending: *mut u64) -> i64 {
    set_error("");
    let Some(s) = (unsafe { sys.as_ref() }) else { return -1 };
    if refused_in_client_mode(s, "oliviadb_apply_capture_log") {
        return -1;
    }
    let (Some(rt), Some(b)) = (super_runtime(runtime), unsafe { bytes(data, len) }) else { return -1 };
    let Some(x) = ext::get() else {
        set_error(ext::missing("oliviadb_apply_capture_log", "reading IMS log data capture records"));
        return -1;
    };
    let (r, p) = x.apply_capture_log(&mut s.sys.write().unwrap(), b, rt);
    if !pending.is_null() {
        unsafe { *pending = p };
    }
    count(r)
}

/// ABI 24. Like [`oliviadb_apply_capture_log`], and `mismatches`, when not NULL, receives
/// the number of changes that found the copy different (an insert of an existing segment,
/// or a replace or delete of an absent one; OliviaDB/oliviadb-enterprise#26).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_apply_capture_log2(
    sys: *mut OliviaDbSystem,
    data: *const c_void,
    len: usize,
    runtime: c_int,
    pending: *mut u64,
    mismatches: *mut u64,
) -> i64 {
    set_error("");
    let Some(s) = (unsafe { sys.as_ref() }) else { return -1 };
    if refused_in_client_mode(s, "oliviadb_apply_capture_log2") {
        return -1;
    }
    let (Some(rt), Some(b)) = (super_runtime(runtime), unsafe { bytes(data, len) }) else { return -1 };
    let Some(x) = ext::get() else {
        set_error(ext::missing("oliviadb_apply_capture_log2", "reading IMS log data capture records"));
        return -1;
    };
    let (r, p, m) = x.apply_capture_log_report(&mut s.sys.write().unwrap(), b, rt);
    if !pending.is_null() {
        unsafe { *pending = p };
    }
    if !mismatches.is_null() {
        unsafe { *mismatches = m };
    }
    count(r)
}

/// The OliviaDB version holding database `dbd` as it was at source time `time` (store clock):
/// 1 and `*version` set, 0 when no unit at or before that time was applied, -1 on error.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_version_at(sys: *mut OliviaDbSystem, dbd: *const c_char, time: u64, version: *mut u64) -> c_int {
    let Some(s) = (unsafe { sys.as_ref() }) else { return -1 };
    if refused_in_client_mode(s, "oliviadb_version_at") {
        return -1;
    }
    if dbd.is_null() || version.is_null() {
        return -1;
    }
    let d = unsafe { CStr::from_ptr(dbd) }.to_string_lossy().into_owned();
    match s.sys.write().unwrap().version_at(&d, time) {
        Ok(Some(v)) => {
            unsafe { *version = v };
            1
        }
        Ok(None) => 0,
        Err(e) => {
            set_error(e.to_string());
            -1
        }
    }
}

fn text(p: *const c_char) -> Option<String> {
    (!p.is_null()).then(|| unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned())
}

/// ABI 6. Register a layout (JSON, `spec/schema.md` 4.1, with or without `source`) for a
/// node type of database `dbd`: its local number (the same for the same layout), or -1.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_register_layout(sys: *mut OliviaDbSystem, dbd: *const c_char, json: *const c_char, len: usize) -> i64 {
    let Some(s) = (unsafe { sys.as_ref() }) else { return -1 };
    if refused_in_client_mode(s, "oliviadb_register_layout") {
        return -1;
    }
    let Some(d) = text(dbd) else { return -1 };
    if json.is_null() {
        return -1;
    }
    let b = unsafe { std::slice::from_raw_parts(json as *const u8, len) };
    let Ok(j) = std::str::from_utf8(b) else {
        set_error("oliviadb_register_layout: the layout is not UTF-8");
        return -1;
    };
    match s.sys.write().unwrap().register_layout(&d, j) {
        Ok(e) => e.number as i64,
        Err(e) => {
            set_error(e.to_string());
            -1
        }
    }
}

/// ABI 16. A call site's layout: the layout (JSON, `spec/schema.md` 4.1; its `source` with
/// `kind`, `name` and the `text` of the copybook the host compiled the I/O area from) of the
/// I/O area of the program's next call through database PCB `pcb` (1: the PSB's first
/// database PCB). It is registered in the registry of that PCB's database (the same layout
/// keeps its number, the text is kept once under its digest), and the next call's writes of
/// its node type record it with `variant` (-1: none), as `oliviadb_set_write_layout` does. In
/// client mode the server registers it (DLI_LAYOUT, `spec/dli-programs.md` 3.5). The layout's
/// local number (0: the server keeps none, the PCB or the user's key cannot change data), or -1.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_call_layout(prog: *mut OliviaDbProgram, pcb: c_int, json: *const c_char, len: usize, variant: i32) -> i64 {
    let Some(p) = (unsafe { prog.as_mut() }) else { return -1 };
    if json.is_null() || pcb < 1 || pcb > u16::MAX as c_int {
        set_error(format!("oliviadb_call_layout: no database PCB {pcb}"));
        return -1;
    }
    let b = unsafe { std::slice::from_raw_parts(json as *const u8, len) };
    let Ok(j) = std::str::from_utf8(b) else {
        set_error("oliviadb_call_layout: the layout is not UTF-8");
        return -1;
    };
    let variant = variant.max(-1);
    ahead_end(p);
    if let Err(c) = flush_deferred(p, None) {
        return i64::from(c);
    }
    if let Some((r, n)) = remote_of(p) {
        let k = (pcb as u16, variant, j.to_string());
        if let Some(&num) = p.r_layouts.get(&k) {
            p.r_pending = Some(k);
            return num as i64;
        }
        let got = r.lock().layout(n, pcb as u16, variant, j);
        return match got {
            Ok(num) => {
                p.r_pending = None;
                p.r_layouts.insert(k, num);
                num as i64
            }
            Err(e) => {
                set_error(format!("oliviadb_call_layout: {}", e.text()));
                e.code() as i64
            }
        };
    }
    let r = p.prog.call_layout(&mut p.sys.sys.write().unwrap(), pcb as usize - 1, j, (variant >= 0).then_some(variant as u32));
    match r {
        Ok(n) => n as i64,
        Err(e) => {
            set_error(format!("oliviadb_call_layout: {e}"));
            -1
        }
    }
}

/// ABI 6. Write database `dbd` to file `path` in unload format version 2 (the writer
/// layouts kept; `oliviadb_import` reads both versions): the segment count, or -1.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_export_layouts(sys: *mut OliviaDbSystem, dbd: *const c_char, path: *const c_char) -> i64 {
    let Some(s) = (unsafe { sys.as_ref() }) else { return -1 };
    if refused_in_client_mode(s, "oliviadb_export_layouts") {
        return -1;
    }
    let (Some(d), Some(p)) = (text(dbd), text(path)) else { return -1 };
    let r = std::fs::File::create(&p).map_err(|e| e.to_string()).and_then(|f| {
        let mut w = std::io::BufWriter::new(f);
        let n = s.sys.write().unwrap().export_database_layouts(&d, &mut w).map_err(|e| e.to_string())?;
        use std::io::Write;
        w.flush().map_err(|e| e.to_string())?;
        Ok(n)
    });
    match r {
        Ok(n) => n as i64,
        Err(e) => {
            set_error(e);
            -1
        }
    }
}

/// ABI 6. Write database `dbd` as of `version` (`UINT64_MAX`: latest) to file `path` as
/// JSON lines, each segment decoded by its writer's layout; the segment count, or -1.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_export_json(sys: *mut OliviaDbSystem, dbd: *const c_char, version: u64, path: *const c_char) -> i64 {
    let Some(s) = (unsafe { sys.as_ref() }) else { return -1 };
    if refused_in_client_mode(s, "oliviadb_export_json") {
        return -1;
    }
    let (Some(d), Some(p)) = (text(dbd), text(path)) else { return -1 };
    let r = std::fs::File::create(&p).map_err(|e| e.to_string()).and_then(|f| {
        let mut w = std::io::BufWriter::new(f);
        let n = s.sys.write().unwrap().export_json(&d, version, &mut w).map_err(|e| e.to_string())?;
        use std::io::Write;
        w.flush().map_err(|e| e.to_string())?;
        Ok(n)
    });
    match r {
        Ok(n) => n as i64,
        Err(e) => {
            set_error(e);
            -1
        }
    }
}

/// ABI 6. Make layout `number` the default of a node type (0), or bind it to the writes of
/// a program (`program` not NULL: `oliviadb_set_program_name`'s name, else the PSB name); -1.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_set_segment_layout(
    sys: *mut OliviaDbSystem,
    program: *const c_char,
    dbd: *const c_char,
    segment: *const c_char,
    number: u32,
) -> c_int {
    let Some(s) = (unsafe { sys.as_ref() }) else { return -1 };
    if refused_in_client_mode(s, "oliviadb_set_segment_layout") {
        return -1;
    }
    let (Some(d), Some(g)) = (text(dbd), text(segment)) else { return -1 };
    let mut sys = s.sys.write().unwrap();
    let r = match text(program) {
        Some(p) => sys.bind_layout(&p, &d, &g, number),
        None => sys.set_default_layout(&d, &g, number),
    };
    match r {
        Ok(()) => 0,
        Err(e) => {
            set_error(e.to_string());
            -1
        }
    }
}

/// ABI 6. Whether this node registers layouts: 1 (a primary, a single node) or 0 (a standby,
/// a promoted standby: refused until registration is replicated). 0, or -1.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_set_layout_registration(sys: *mut OliviaDbSystem, allowed: c_int) -> c_int {
    let Some(s) = (unsafe { sys.as_ref() }) else { return -1 };
    if refused_in_client_mode(s, "oliviadb_set_layout_registration") {
        return -1;
    }
    s.sys.write().unwrap().layout_registration = if allowed != 0 {
        oliviadb_dli::registry::Registration::Allowed
    } else {
        oliviadb_dli::registry::Registration::Refused("set by the host (a standby, or a promoted standby)".into())
    };
    0
}

/// ABI 6. The program's name for its layout bindings (default: the PSB name); 0, or -1.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_set_program_name(prog: *mut OliviaDbProgram, name: *const c_char) -> c_int {
    let Some(p) = (unsafe { prog.as_mut() }) else { return -1 };
    if refused_in_client_mode(&p.sys, "oliviadb_set_program_name") {
        return -1;
    }
    let Some(n) = text(name) else { return -1 };
    match p.prog.set_program_name(&mut p.sys.sys.write().unwrap(), &n) {
        Ok(()) => 0,
        Err(e) => {
            set_error(e.to_string());
            -1
        }
    }
}

/// ABI 6. The layout (local number, 0 none) and variant (-1 none) that the next call's
/// writes of segment type `segment` record; 0, or -1.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_set_write_layout(prog: *mut OliviaDbProgram, segment: *const c_char, layout: u32, variant: i32) -> c_int {
    let Some(p) = (unsafe { prog.as_mut() }) else { return -1 };
    if refused_in_client_mode(&p.sys, "oliviadb_set_write_layout") {
        return -1;
    }
    let Some(g) = text(segment) else { return -1 };
    p.prog.set_write_layout(&g, layout, (variant >= 0).then_some(variant as u32));
    0
}

/// Schedule a read-only program that sees the databases as they were at `version`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_schedule_at(sys: *mut OliviaDbSystem, psb: *const c_char, rt: c_int, version: u64) -> *mut OliviaDbProgram {
    if unsafe { sys.as_ref() }.is_some_and(|s| refused_in_client_mode(s, "oliviadb_schedule_at")) {
        return std::ptr::null_mut();
    }
    unsafe { schedule_with(sys, psb, rt, "oliviadb_schedule_at", &[], |s: &mut System, name: &str, rt: Runtime| s.schedule_at(name, rt, version)) }
}

/// Keep versions from `version` on for reads at a version; 0, or -1.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_retain_versions_from(sys: *mut OliviaDbSystem, version: u64) -> c_int {
    let Some(s) = (unsafe { sys.as_ref() }) else { return -1 };
    if refused_in_client_mode(s, "oliviadb_retain_versions_from") {
        return -1;
    }
    match s.sys.write().unwrap().retain_versions_from(version) {
        Ok(()) => 0,
        Err(e) => {
            set_error(e.to_string());
            -1
        }
    }
}

// ---- HALDB (ABI version 5) --------------------------------------------------------------

/// Partition definitions of HALDB databases as DBRC command text (`INIT.DB ...
/// TYPHALDB`, `INIT.PART ... KEYSTRNG(...)`); character high keys are converted to the
/// runtime's character set. Number of databases defined, or -1 (oliviadb_last_error).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_define_partitions(sys: *mut OliviaDbSystem, text: *const c_char, rt: c_int) -> c_int {
    let Some(s) = (unsafe { sys.as_ref() }) else { return -1 };
    if refused_in_client_mode(s, "oliviadb_define_partitions") {
        return -1;
    }
    let (false, Some(rt)) = (text.is_null(), runtime(rt)) else {
        set_error("oliviadb_define_partitions: no text or unknown runtime");
        return -1;
    };
    let t = unsafe { CStr::from_ptr(text) }.to_string_lossy().into_owned();
    let Some(x) = ext::get() else {
        set_error(ext::missing("oliviadb_define_partitions", "HALDB"));
        return -1;
    };
    match x.define_partitions(&mut s.sys.write().unwrap(), &t, rt) {
        Ok(n) => n as c_int,
        Err(e) => {
            set_error(e.to_string());
            -1
        }
    }
}

/// HALDB control statements (`HALDB PCB=(nnn,partition)`, the DFSHALDB data set) for
/// programs scheduled afterwards; NULL or "" clears them. 0, or -1.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_set_haldb_control(sys: *mut OliviaDbSystem, text: *const c_char) -> c_int {
    let Some(s) = (unsafe { sys.as_ref() }) else { return -1 };
    if refused_in_client_mode(s, "oliviadb_set_haldb_control") {
        return -1;
    }
    let t = if text.is_null() { String::new() } else { unsafe { CStr::from_ptr(text) }.to_string_lossy().into_owned() };
    let Some(x) = ext::get() else {
        set_error(ext::missing("oliviadb_set_haldb_control", "HALDB"));
        return -1;
    };
    match x.set_haldb_control(&mut s.sys.write().unwrap(), &t) {
        Ok(()) => 0,
        Err(e) => {
            set_error(e.to_string());
            -1
        }
    }
}

pub type PartSelectFn = unsafe extern "C" fn(*mut c_void, *const u8, usize, *mut c_int) -> c_int;

/// Register a partition selection exit under the name RECON (PARTSEL) or the DBD
/// (PSNAME) gives: called with `ctx` and the root key, it returns 0 and sets the
/// partition ID (1, 2, ... in INIT.PART order), or 0 with ID 0 when no partition takes
/// the key (the call gets FM); non-zero is a failure (status AO). Partitions are
/// processed in ID order; `oliviadb_register_partition_selector2` lets the exit give the
/// order (Database Administration, "Partition selection using a partition selection exit
/// routine").
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_register_partition_selector(
    sys: *mut OliviaDbSystem,
    name: *const c_char,
    f: Option<PartSelectFn>,
    ctx: *mut c_void,
) -> c_int {
    let Some(s) = (unsafe { sys.as_ref() }) else { return -1 };
    if refused_in_client_mode(s, "oliviadb_register_partition_selector") {
        return -1;
    }
    let (Some(f), false) = (f, name.is_null()) else { return -1 };
    let name = unsafe { CStr::from_ptr(name) }.to_string_lossy().into_owned();
    let ctx = CtxPtr(ctx);
    let Some(x) = ext::get() else {
        set_error(ext::missing("oliviadb_register_partition_selector", "HALDB"));
        return -1;
    };
    let sel: ext::SelectById = Box::new(move |key: &[u8]| {
        let c = &ctx;
        let mut id: c_int = 0;
        let rc = unsafe { f(c.0, key.as_ptr(), key.len(), &mut id) };
        if rc != 0 {
            return Err(format!("partition selection exit failed (return code {rc})"));
        }
        if id == 0 {
            return Ok(None);
        }
        u16::try_from(id).map(Some).map_err(|_| format!("partition selection exit returned unknown partition ID {id}"))
    });
    match x.register_partition_selector(&mut s.sys.write().unwrap(), &name, sel) {
        Ok(()) => 0,
        Err(e) => {
            set_error(e.to_string());
            -1
        }
    }
}

/// The order of the partitions from a partition selection exit: called with `ctx` and a
/// partition ID (0: before the first), it returns 0 and sets the ID of the partition
/// processed next (0: none, the end); non-zero is a failure.
pub type PartNextFn = unsafe extern "C" fn(*mut c_void, c_int, *mut c_int) -> c_int;

/// ABI version 15. `oliviadb_register_partition_selector` with the exit's processing order:
/// IMS asks a partition selection exit for the first partition and for the partition after
/// each one, and sequential processing (unqualified GN) visits them in that order (Database
/// Administration, "Partition selection using a partition selection exit routine": "The exit
/// routine also determines the order in which sequential processing accesses the
/// partitions"). `next` is asked when the database is first used; an order that leaves a
/// partition out or names one twice is refused then.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_register_partition_selector2(
    sys: *mut OliviaDbSystem,
    name: *const c_char,
    f: Option<PartSelectFn>,
    next: Option<PartNextFn>,
    ctx: *mut c_void,
) -> c_int {
    let Some(s) = (unsafe { sys.as_ref() }) else { return -1 };
    if refused_in_client_mode(s, "oliviadb_register_partition_selector2") {
        return -1;
    }
    let (Some(f), Some(next), false) = (f, next, name.is_null()) else { return -1 };
    let name = unsafe { CStr::from_ptr(name) }.to_string_lossy().into_owned();
    let Some(x) = ext::get() else {
        set_error(ext::missing("oliviadb_register_partition_selector2", "HALDB"));
        return -1;
    };
    let (c1, c2) = (CtxPtr(ctx), CtxPtr(ctx));
    let sel: ext::SelectById = Box::new(move |key: &[u8]| {
        let c = &c1;
        let mut id: c_int = 0;
        let rc = unsafe { f(c.0, key.as_ptr(), key.len(), &mut id) };
        if rc != 0 {
            return Err(format!("partition selection exit failed (return code {rc})"));
        }
        if id == 0 {
            return Ok(None);
        }
        u16::try_from(id).map(Some).map_err(|_| format!("partition selection exit returned unknown partition ID {id}"))
    });
    let order: ext::OrderByIds = Box::new(move || {
        let c = &c2;
        let (mut out, mut at): (Vec<u16>, c_int) = (vec![], 0);
        loop {
            let mut id: c_int = 0;
            let rc = unsafe { next(c.0, at, &mut id) };
            if rc != 0 {
                return Err(format!("partition selection exit failed to give the next partition (return code {rc})"));
            }
            if id == 0 {
                return Ok(out);
            }
            let id = u16::try_from(id).map_err(|_| format!("partition selection exit gave unknown partition ID {id} as the next"))?;
            if out.contains(&id) || out.len() > 1001 {
                return Err(format!("partition selection exit gave partition ID {id} twice in its order"));
            }
            out.push(id);
            at = c_int::from(id);
        }
    });
    match x.register_partition_selector_ordered(&mut s.sys.write().unwrap(), &name, sel, order) {
        Ok(()) => 0,
        Err(e) => {
            set_error(e.to_string());
            -1
        }
    }
}
