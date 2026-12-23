// SPDX-License-Identifier: Apache-2.0
//! C ABI version 10: a program's calls to the DL/I server on its node through the local
//! call path (docs/integration.md, "C ABI version 10: the local call path"), instead of
//! running DL/I in the calling process. The host keeps its PCB masks; each call sends the
//! I/O area and SSAs and copies the I/O area and mask the server returns.

use crate::{OliviaDbArg, set_error};
use oliviadb_core::json::Json;
use oliviadb_shm::client::{Failure, LocalClient, Mode};
use std::ffi::{CStr, c_char, c_int, c_void};
use std::path::Path;

/// Return value of a call whose server died: the unit of work since the last sync point is
/// gone, positions and locks too (oliviadb_last_error says what was in flight).
pub const LOST: c_int = -5;

pub struct OliviaDbLocal {
    c: LocalClient,
    path: String,
    mode: Mode,
    /// The session id the server records each sync point under (asked again by
    /// `oliviadb_local_outcome` after a reconnect).
    session: String,
    /// Initial masks of the scheduled program ([0] the I/O PCB).
    masks: Vec<Vec<u8>>,
    /// Sequence number of the last sync point asked for.
    seq: u64,
}

fn obj(kv: &[(&str, Json)]) -> Json {
    Json::Obj(kv.iter().map(|(k, v)| (k.to_string(), v.clone())).collect())
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect()
}

fn session_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    format!("{t:x}.{}.c{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed))
}

impl OliviaDbLocal {
    /// A request of the line protocol: 0 when the server says ok, -1 refused, LOST.
    fn ask(&mut self, req: Json, what: &str) -> Result<Json, c_int> {
        match self.c.request(&req) {
            Ok(j) if j.get("ok").and_then(|v| v.as_bool()) == Some(true) => Ok(j),
            Ok(j) => {
                let e = j.get("error").and_then(|v| v.as_str()).unwrap_or("refused");
                set_error(format!("{what}: {e}"));
                // A commit point that may or may not have happened: the same answer as for a
                // lost server, the outcome is asked for.
                Err(if matches!(what, "sync" | "term") && e.starts_with("outcome unknown") { LOST } else { -1 })
            }
            Err(Failure::Lost) => {
                set_error(match what {
                    // Whether it committed is known to the restarted server only (`outcome`
                    // for this session); the host reconnects and asks.
                    "sync" | "term" => format!("{what}: the DL/I server died before answering; ask the restarted server with oliviadb_local_outcome"),
                    _ => format!("{what}: the DL/I server died; the unit of work since the last sync point is gone"),
                });
                Err(LOST)
            }
            Err(Failure::Protocol(e)) => {
                set_error(format!("{what}: {e}"));
                Err(-1)
            }
        }
    }
}

/// Attach to the DL/I server's local socket (`oliviadb serve --local SOCKET`); `mode` 0:
/// wake (sleep between calls), 1: poll (spin; lowest latency). NULL on error.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_local_connect(socket: *const c_char, mode: c_int) -> *mut OliviaDbLocal {
    if socket.is_null() || !(0..=1).contains(&mode) {
        set_error("oliviadb_local_connect: no socket path, or mode not 0 or 1");
        return std::ptr::null_mut();
    }
    let path = unsafe { CStr::from_ptr(socket) }.to_string_lossy().into_owned();
    let session = session_id();
    let mode = if mode == 1 { Mode::Poll } else { Mode::Wake };
    match LocalClient::attach(Path::new(&path), mode, &session) {
        Ok(c) => Box::into_raw(Box::new(OliviaDbLocal { c, path, mode, session, masks: vec![], seq: 0 })),
        Err(e) => {
            set_error(format!("oliviadb_local_connect: {path}: {e}"));
            std::ptr::null_mut()
        }
    }
}

/// Schedule a program with PSB `psb`; returns the number of PCBs (the I/O PCB and the
/// PSB's), -1 on error, LOST.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_local_schedule(c: *mut OliviaDbLocal, psb: *const c_char) -> c_int {
    let Some(c) = (unsafe { c.as_mut() }) else { return -1 };
    if psb.is_null() {
        return -1;
    }
    let psb = unsafe { CStr::from_ptr(psb) }.to_string_lossy().into_owned();
    let j = match c.ask(obj(&[("op", Json::Str("schedule".into())), ("psb", Json::Str(psb))]), "schedule") {
        Ok(j) => j,
        Err(r) => return r,
    };
    let masks: Option<Vec<Vec<u8>>> = j.get("masks").and_then(|v| v.as_arr()).map(|a| a.iter().map(|m| m.as_str().and_then(unhex)).collect()).unwrap_or(None);
    match masks {
        Some(m) => {
            c.masks = m;
            c.masks.len() as c_int
        }
        None => {
            set_error("schedule: the server's answer has no PCB masks");
            -1
        }
    }
}

/// Length of PCB `i`'s mask (0 = I/O PCB); 0 for no such PCB.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_local_mask_len(c: *const OliviaDbLocal, i: c_int) -> usize {
    unsafe { c.as_ref() }.and_then(|c| c.masks.get(i.max(0) as usize)).map_or(0, |m| m.len())
}

/// Fill host storage `mask` (`len` bytes) with PCB `i`'s mask as the program starts.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_local_mask_init(c: *const OliviaDbLocal, i: c_int, mask: *mut c_void, len: usize) -> c_int {
    let Some(m) = (unsafe { c.as_ref() }).and_then(|c| c.masks.get(i.max(0) as usize)) else { return -1 };
    if mask.is_null() || len < m.len() {
        return -1;
    }
    unsafe { std::ptr::copy_nonoverlapping(m.as_ptr(), mask as *mut u8, m.len()) };
    0
}

/// A DL/I call on PCB `pcb` (0 = I/O PCB) as `oliviadb_call`: the 4-byte function code,
/// the mask in host storage, then the I/O area and the SSAs with their lengths. Returns as
/// the entry points (0, the status characters, -1), -3 when a lock was not granted within
/// the server's lock wait (nothing done; retry), LOST.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_local_call(
    c: *mut OliviaDbLocal,
    pcb: c_int,
    func: *const c_void,
    mask: *mut c_void,
    mask_len: usize,
    args: *const OliviaDbArg,
    nargs: c_int,
) -> c_int {
    let Some(c) = (unsafe { c.as_mut() }) else { return -1 };
    let pi = pcb.max(0) as usize;
    if func.is_null() || mask.is_null() || pi >= c.masks.len() || mask_len < c.masks[pi].len() || pi > u16::MAX as usize {
        set_error("oliviadb_local_call: no function code or mask, bad PCB index, or a mask shorter than oliviadb_local_mask_len");
        return -1;
    }
    let mut f = [0u8; 4];
    f.copy_from_slice(unsafe { std::slice::from_raw_parts(func as *const u8, 4) });
    let args: &[OliviaDbArg] = if args.is_null() || nargs <= 0 { &[] } else { unsafe { std::slice::from_raw_parts(args, nargs as usize) } };
    let part =
        |a: &OliviaDbArg| -> &[u8] { if a.ptr.is_null() || a.len == 0 { &[] } else { unsafe { std::slice::from_raw_parts(a.ptr as *const u8, a.len) } } };
    let io = args.first().map_or(&[][..], part);
    let ssas: Vec<&[u8]> = args.iter().skip(1).map(part).collect();
    // The server takes the function code as text; the host's is in program storage's
    // character set, which is the server's.
    if c.c.hello.get("charset").and_then(|v| v.as_str()) == Some("ebcdic") {
        let t = oliviadb_dli::ebcdic::Charset::Ebcdic.decode(&f);
        f.copy_from_slice(&t[..4]);
    }
    match c.c.call(&f, pi as u16, io, &ssas) {
        Ok(Ok(r)) => {
            if let Some(a) = args.first()
                && !a.ptr.is_null()
            {
                let n = r.io.len().min(a.len);
                unsafe { std::ptr::copy_nonoverlapping(r.io.as_ptr(), a.ptr as *mut u8, n) };
            }
            let n = r.mask.len().min(mask_len);
            unsafe { std::ptr::copy_nonoverlapping(r.mask.as_ptr(), mask as *mut u8, n) };
            if let Some(e) = r.error {
                set_error(e);
            }
            if r.status == *b"  " { 0 } else { ((r.status[0] as c_int) << 8) | r.status[1] as c_int }
        }
        Ok(Err(j)) => {
            let retry = j.get("retryable").and_then(|v| v.as_bool()) == Some(true);
            set_error(j.get("error").and_then(|v| v.as_str()).unwrap_or("refused").to_string());
            if retry && !j.get("frozen").and_then(|v| v.as_bool()).unwrap_or(false) { -3 } else { -1 }
        }
        Err(Failure::Lost) => {
            set_error("the DL/I server died during the call; the unit of work since the last sync point is gone");
            LOST
        }
        Err(Failure::Protocol(e)) => {
            set_error(e);
            -1
        }
    }
}

fn end(c: *mut OliviaDbLocal, op: &str) -> c_int {
    let Some(c) = (unsafe { c.as_mut() }) else { return -1 };
    c.seq += 1;
    let req = obj(&[("op", Json::Str(op.into())), ("seq", Json::Str(c.seq.to_string()))]);
    c.ask(req, op).map_or_else(|r| r, |_| 0)
}

/// A sync point: commit the unit of work. 0, -1 (not committed, backed out), LOST (the server
/// died, or it answered that the outcome is unknown: ask with oliviadb_local_outcome).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_local_sync(c: *mut OliviaDbLocal) -> c_int {
    end(c, "sync")
}

/// End the program normally (its unit of work committed). 0, -1, LOST.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_local_term(c: *mut OliviaDbLocal) -> c_int {
    end(c, "term")
}

/// Back out to the last sync point. 0, -1, LOST.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_local_backout(c: *mut OliviaDbLocal) -> c_int {
    let Some(c) = (unsafe { c.as_mut() }) else { return -1 };
    c.ask(obj(&[("op", Json::Str("rollback".into()))]), "rollback").map_or_else(|r| r, |_| 0)
}

/// Attach again after the server died (the same session; the program must be scheduled
/// again: positions and the unit of work are gone). 0, or -1 while the server is not back.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_local_reconnect(c: *mut OliviaDbLocal) -> c_int {
    let Some(c) = (unsafe { c.as_mut() }) else { return -1 };
    match LocalClient::attach(Path::new(&c.path), c.mode, &c.session) {
        Ok(n) => {
            c.c = n;
            c.masks.clear();
            0
        }
        Err(e) => {
            set_error(format!("oliviadb_local_reconnect: {}: {e}", c.path));
            -1
        }
    }
}

/// After a sync point or the program's end answered LOST and `oliviadb_local_reconnect`:
/// 1 when that sync point committed, 0 when it did not (its unit of work is gone), -1 on
/// error, LOST.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_local_outcome(c: *mut OliviaDbLocal) -> c_int {
    let Some(c) = (unsafe { c.as_mut() }) else { return -1 };
    let req = obj(&[("op", Json::Str("outcome".into())), ("session", Json::Str(c.session.clone()))]);
    match c.ask(req, "outcome") {
        Ok(j) => {
            let last: u64 = j.get("last_committed").and_then(|v| v.as_str()).and_then(|v| v.parse().ok()).unwrap_or(0);
            (last >= c.seq) as c_int
        }
        Err(r) => r,
    }
}

/// Detach (a program still scheduled is backed out by the server).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_local_close(c: *mut OliviaDbLocal) {
    if !c.is_null() {
        drop(unsafe { Box::from_raw(c) });
    }
}
