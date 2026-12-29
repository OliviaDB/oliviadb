// SPDX-License-Identifier: Apache-2.0
//! N-API addon of the DL/I C ABI (`oliviadb_dli.h`) for the JavaScript SDK (`@olivia-db/dli`).
//! Thin on purpose: each function is one C ABI call on the library this addon contains. The
//! JavaScript side runs a scheduled program on a worker thread of its own, so a call that waits
//! (a lock at a DL/I server, the network) does not hold the event loop.
//!
//! As `oliviadb-embedded-node`, it declares the N-API functions it uses (the Node API is a stable
//! C ABI, <https://nodejs.org/api/n-api.html>). Systems and programs are numbers, shared by the
//! process's threads. A call that returns a code gives `{ rc, error, abend }`, the error text
//! being `oliviadb_last_error` of the same thread.

#![allow(non_camel_case_types, clippy::missing_safety_doc)]

use oliviadb_dli_ffi::*;
use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::{null, null_mut};
use std::sync::{Mutex, MutexGuard, PoisonError};

type napi_env = *mut c_void;
type napi_value = *mut c_void;
type napi_callback_info = *mut c_void;
type napi_status = c_int;
type napi_callback = unsafe extern "C" fn(napi_env, napi_callback_info) -> napi_value;

unsafe extern "C" {
    fn napi_create_function(env: napi_env, name: *const c_char, len: usize, cb: napi_callback, data: *mut c_void, out: *mut napi_value) -> napi_status;
    fn napi_set_named_property(env: napi_env, object: napi_value, name: *const c_char, value: napi_value) -> napi_status;
    fn napi_get_cb_info(
        env: napi_env,
        info: napi_callback_info,
        argc: *mut usize,
        argv: *mut napi_value,
        this: *mut napi_value,
        data: *mut *mut c_void,
    ) -> napi_status;
    fn napi_get_value_string_utf8(env: napi_env, v: napi_value, buf: *mut c_char, size: usize, out: *mut usize) -> napi_status;
    fn napi_create_string_utf8(env: napi_env, s: *const c_char, len: usize, out: *mut napi_value) -> napi_status;
    fn napi_create_double(env: napi_env, v: f64, out: *mut napi_value) -> napi_status;
    fn napi_get_value_double(env: napi_env, v: napi_value, out: *mut f64) -> napi_status;
    fn napi_create_object(env: napi_env, out: *mut napi_value) -> napi_status;
    fn napi_create_buffer_copy(env: napi_env, len: usize, data: *const c_void, out_data: *mut *mut c_void, out: *mut napi_value) -> napi_status;
    fn napi_get_buffer_info(env: napi_env, v: napi_value, data: *mut *mut c_void, len: *mut usize) -> napi_status;
    fn napi_get_array_length(env: napi_env, v: napi_value, out: *mut u32) -> napi_status;
    fn napi_get_element(env: napi_env, v: napi_value, i: u32, out: *mut napi_value) -> napi_status;
    fn napi_create_array(env: napi_env, out: *mut napi_value) -> napi_status;
    fn napi_set_element(env: napi_env, object: napi_value, i: u32, value: napi_value) -> napi_status;
    fn napi_throw_error(env: napi_env, code: *const c_char, msg: *const c_char) -> napi_status;
}

#[derive(Default)]
struct Registry {
    next: u32,
    systems: HashMap<u32, usize>,
    /// Program number to its pointer and its system's number.
    programs: HashMap<u32, (usize, u32)>,
}

fn registry() -> MutexGuard<'static, Registry> {
    static R: std::sync::OnceLock<Mutex<Registry>> = std::sync::OnceLock::new();
    R.get_or_init(Default::default).lock().unwrap_or_else(PoisonError::into_inner)
}

type Out = Result<napi_value, String>;

/// The arguments of a call (up to 6; missing ones are null pointers).
struct Args {
    env: napi_env,
    v: [napi_value; 6],
}

impl Args {
    fn string(&self, i: usize) -> Result<CString, String> {
        let bad = || format!("argument {} is not a string", i + 1);
        let mut n = 0usize;
        // SAFETY: a null buffer asks for the length.
        if self.v[i].is_null() || unsafe { napi_get_value_string_utf8(self.env, self.v[i], null_mut(), 0, &mut n) } != 0 {
            return Err(bad());
        }
        let mut buf = vec![0u8; n + 1];
        let mut m = 0usize;
        // SAFETY: `buf` holds `n + 1` bytes.
        if unsafe { napi_get_value_string_utf8(self.env, self.v[i], buf.as_mut_ptr() as *mut c_char, n + 1, &mut m) } != 0 {
            return Err(bad());
        }
        buf.truncate(m);
        CString::new(buf).map_err(|_| format!("argument {} contains a NUL character", i + 1))
    }

    fn number(&self, i: usize) -> Result<i64, String> {
        let mut d = 0f64;
        // SAFETY: `d` is writable.
        if self.v[i].is_null() || unsafe { napi_get_value_double(self.env, self.v[i], &mut d) } != 0 {
            return Err(format!("argument {} is not a number", i + 1));
        }
        Ok(d as i64)
    }

    fn int(&self, i: usize) -> Result<c_int, String> {
        c_int::try_from(self.number(i)?).map_err(|_| format!("argument {} is out of range", i + 1))
    }

    fn system(&self, i: usize) -> Result<*mut OliviaDbSystem, String> {
        let h = u32::try_from(self.number(i)?).map_err(|_| "no such system".to_string())?;
        registry().systems.get(&h).map(|&p| p as *mut OliviaDbSystem).ok_or_else(|| "the system is closed".into())
    }

    fn program(&self, i: usize) -> Result<*mut OliviaDbProgram, String> {
        let h = u32::try_from(self.number(i)?).map_err(|_| "no such program".to_string())?;
        registry().programs.get(&h).map(|&(p, _)| p as *mut OliviaDbProgram).ok_or_else(|| "the program has ended".into())
    }

    /// Take a program out of the registry: it ends with the call that follows.
    fn take_program(&self, i: usize) -> Result<*mut OliviaDbProgram, String> {
        let h = u32::try_from(self.number(i)?).map_err(|_| "no such program".to_string())?;
        registry().programs.remove(&h).map(|(p, _)| p as *mut OliviaDbProgram).ok_or_else(|| "the program has ended".into())
    }

    /// The bytes of a `Buffer`, written in place by the library.
    fn buffer(&self, v: napi_value) -> Result<(*mut c_void, usize), String> {
        let (mut data, mut len) = (null_mut(), 0usize);
        // SAFETY: both are writable.
        if v.is_null() || unsafe { napi_get_buffer_info(self.env, v, &mut data, &mut len) } != 0 {
            return Err("an argument is not a Buffer".into());
        }
        Ok((data, len))
    }

    fn array(&self, v: napi_value) -> Result<Vec<napi_value>, String> {
        let mut count = 0u32;
        // SAFETY: `count` is writable.
        if v.is_null() || unsafe { napi_get_array_length(self.env, v, &mut count) } != 0 {
            return Err("an argument is not an array".into());
        }
        Ok((0..count)
            .map(|i| {
                let mut e = null_mut();
                // SAFETY: `i` is below the array's length.
                unsafe { napi_get_element(self.env, v, i, &mut e) };
                e
            })
            .collect())
    }

    /// An array of Buffers as the library's argument areas.
    fn areas(&self, v: napi_value) -> Result<Vec<OliviaDbArg>, String> {
        self.array(v)?.into_iter().map(|e| self.buffer(e).map(|(ptr, len)| OliviaDbArg { ptr, len })).collect()
    }

    /// A function code: a Buffer of 4 bytes.
    fn func(&self, v: napi_value) -> Result<[u8; 4], String> {
        let (p, n) = self.buffer(v)?;
        if n != 4 {
            return Err("the function code is 4 bytes".into());
        }
        // SAFETY: the Buffer's 4 bytes.
        Ok(unsafe { *p.cast::<[u8; 4]>() })
    }

    fn js_array(&self, values: &[napi_value]) -> napi_value {
        let mut out = null_mut();
        // SAFETY: N-API calls on the caller's environment.
        unsafe {
            napi_create_array(self.env, &mut out);
            for (i, v) in values.iter().enumerate() {
                napi_set_element(self.env, out, i as u32, *v);
            }
        }
        out
    }

    fn js_bytes(&self, data: *const c_void, len: usize) -> napi_value {
        let mut out = null_mut();
        let data = if len == 0 { [0u8].as_ptr().cast() } else { data };
        // SAFETY: `len` bytes at `data`.
        unsafe { napi_create_buffer_copy(self.env, len, data, null_mut(), &mut out) };
        out
    }

    fn set(&self, o: napi_value, name: &CStr, v: napi_value) {
        // SAFETY: N-API call on the caller's environment.
        unsafe { napi_set_named_property(self.env, o, name.as_ptr(), v) };
    }

    fn js_number(&self, v: f64) -> napi_value {
        let mut out = null_mut();
        // SAFETY: `out` is writable.
        unsafe { napi_create_double(self.env, v, &mut out) };
        out
    }

    fn js_string(&self, s: &str) -> napi_value {
        let mut out = null_mut();
        // SAFETY: the pointer and length name `s`.
        unsafe { napi_create_string_utf8(self.env, s.as_ptr() as *const c_char, s.len(), &mut out) };
        out
    }

    /// `{ rc, error, abend }`.
    fn result(&self, rc: c_int, error: &str, abend: &str) -> napi_value {
        let mut o = null_mut();
        // SAFETY: N-API calls on the caller's environment.
        unsafe {
            napi_create_object(self.env, &mut o);
            napi_set_named_property(self.env, o, c"rc".as_ptr(), self.js_number(f64::from(rc)));
            napi_set_named_property(self.env, o, c"error".as_ptr(), self.js_string(error));
            napi_set_named_property(self.env, o, c"abend".as_ptr(), self.js_string(abend));
        }
        o
    }

    fn coded(&self, rc: c_int) -> napi_value {
        self.result(rc, &if rc < 0 { last_error() } else { String::new() }, "")
    }
}

fn text(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    // SAFETY: a NUL-terminated string of the library.
    unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
}

fn last_error() -> String {
    // SAFETY: the message of this thread's last failure.
    text(unsafe { oliviadb_last_error() })
}

fn system(a: &Args, p: *mut OliviaDbSystem) -> Out {
    if p.is_null() {
        return Err(last_error());
    }
    let mut r = registry();
    r.next += 1;
    let h = r.next;
    r.systems.insert(h, p as usize);
    Ok(a.js_number(f64::from(h)))
}

fn abi_version(a: &Args) -> Out {
    Ok(a.js_number(f64::from(oliviadb_abi_version())))
}

fn open(a: &Args) -> Out {
    let (dir, sync) = (a.string(0)?, a.int(1)?);
    // SAFETY: a NUL-terminated path.
    system(a, unsafe { oliviadb_open(dir.as_ptr(), sync) })
}

fn connect(a: &Args) -> Out {
    let (address, options) = (a.string(0)?, a.string(1)?);
    // SAFETY: NUL-terminated strings.
    system(a, unsafe { oliviadb_connect(address.as_ptr(), options.as_ptr()) })
}

fn is_remote(a: &Args) -> Out {
    // SAFETY: a live system.
    Ok(a.js_number(f64::from(unsafe { oliviadb_is_remote(a.system(0)?) })))
}

fn outcome(a: &Args) -> Out {
    // SAFETY: a live system.
    let rc = unsafe { oliviadb_outcome(a.system(0)?) };
    Ok(a.coded(rc))
}

/// `programOutcome(system, programId)`.
fn program_outcome(a: &Args) -> Out {
    let (s, id) = (a.system(0)?, u64::try_from(a.number(1)?).map_err(|_| "no such program".to_string())?);
    // SAFETY: a live system.
    let rc = unsafe { oliviadb_program_outcome(s, id) };
    Ok(a.coded(rc))
}

fn define(a: &Args) -> Out {
    let (s, src) = (a.system(0)?, a.string(1)?);
    let bytes = src.as_bytes();
    // SAFETY: the pointer and length name `bytes`.
    let rc = unsafe { oliviadb_define(s, bytes.as_ptr().cast(), bytes.len()) };
    Ok(a.coded(rc))
}

fn load_library(a: &Args) -> Out {
    let (s, dir) = (a.system(0)?, a.string(1)?);
    // SAFETY: a live system and a NUL-terminated path.
    let rc = unsafe { oliviadb_load_library(s, dir.as_ptr()) };
    Ok(a.coded(rc))
}

fn map_database(a: &Args) -> Out {
    let (s, dbd, path) = (a.system(0)?, a.string(1)?, a.string(2)?);
    // SAFETY: a live system and NUL-terminated strings.
    let rc = unsafe { oliviadb_map_database(s, dbd.as_ptr(), path.as_ptr()) };
    Ok(a.coded(rc))
}

fn set_dd(a: &Args) -> Out {
    let (s, dd) = (a.system(0)?, a.string(1)?);
    let dataset = a.string(2).ok();
    // SAFETY: a live system and NUL-terminated strings; null: a dummy.
    let rc = unsafe { oliviadb_set_dd(s, dd.as_ptr(), dataset.as_ref().map_or(null(), |d| d.as_ptr())) };
    Ok(a.coded(rc))
}

fn close(a: &Args) -> Out {
    let h = u32::try_from(a.number(0)?).map_err(|_| "no such system".to_string())?;
    let p = {
        let mut r = registry();
        if r.programs.values().any(|&(_, s)| s == h) {
            return Err("the system has scheduled programs: end them first".into());
        }
        r.systems.remove(&h)
    };
    if let Some(p) = p {
        // SAFETY: removed from the registry: closed once.
        unsafe { oliviadb_close(p as *mut OliviaDbSystem) };
    }
    Ok(null_mut())
}

fn schedule(a: &Args) -> Out {
    let h = u32::try_from(a.number(0)?).map_err(|_| "no such system".to_string())?;
    let (s, psb, runtime) = (a.system(0)?, a.string(1)?, a.int(2)?);
    // SAFETY: a live system and a NUL-terminated name.
    let p = unsafe { oliviadb_schedule(s, psb.as_ptr(), runtime) };
    if p.is_null() {
        return Err(last_error());
    }
    let mut r = registry();
    r.next += 1;
    let id = r.next;
    r.programs.insert(id, (p as usize, h));
    Ok(a.js_number(f64::from(id)))
}

fn pcb_count(a: &Args) -> Out {
    // SAFETY: a live program.
    Ok(a.js_number(f64::from(unsafe { oliviadb_pcb_count(a.program(0)?) })))
}

fn io_size(a: &Args) -> Out {
    // SAFETY: a live program.
    Ok(a.js_number(unsafe { oliviadb_io_size(a.program(0)?, a.int(1)?) } as f64))
}

/// A copy of a PCB mask.
fn mask(a: &Args) -> Out {
    let (p, i) = (a.program(0)?, a.int(1)?);
    // SAFETY: a live program; the mask lives as long as it.
    let (len, addr) = unsafe {
        if i < 0 || i >= oliviadb_pcb_count(p) {
            return Err(format!("no PCB {i}"));
        }
        (oliviadb_mask_len(p, i), oliviadb_pcb_address(p, i))
    };
    if addr.is_null() {
        return Err(last_error());
    }
    let mut out = null_mut();
    // SAFETY: `len` bytes at `addr`.
    unsafe { napi_create_buffer_copy(a.env, len, addr, null_mut(), &mut out) };
    Ok(out)
}

/// `call(program, pcb, function, areas)`: the function code's 4 bytes and the arguments after
/// the PCB, written in place.
fn call(a: &Args) -> Out {
    let (p, pcb) = (a.program(0)?, a.int(1)?);
    let (func, n) = a.buffer(a.v[2])?;
    if n != 4 {
        return Err("the function code is 4 bytes".into());
    }
    let areas = a.areas(a.v[3])?;
    // SAFETY: the areas are Buffers of this call, alive while it runs.
    let rc = unsafe { oliviadb_call(p, pcb, func, null_mut(), 0, areas.as_ptr(), areas.len() as c_int) };
    let abend = if rc == -2 { text(unsafe { oliviadb_abend_code(p) }) } else { String::new() };
    Ok(a.result(rc, &if rc < 0 { last_error() } else { String::new() }, &abend))
}

/// The statuses of a group's members that ran, with the abend code when one ended the program.
fn members(a: &Args, p: *mut OliviaDbProgram, rc: c_int, statuses: &[c_int], committed: c_int) -> napi_value {
    let ran = usize::try_from(rc).unwrap_or(0).min(statuses.len());
    let abend = if statuses[..ran].contains(&-2) {
        // SAFETY: a live program.
        text(unsafe { oliviadb_abend_code(p) })
    } else {
        String::new()
    };
    let error = if rc < 0 || statuses[..ran].iter().any(|&s| s < 0) { last_error() } else { String::new() };
    let o = a.result(rc, &error, &abend);
    let list: Vec<napi_value> = statuses[..ran].iter().map(|&s| a.js_number(f64::from(s))).collect();
    a.set(o, c"statuses", a.js_array(&list));
    a.set(o, c"committed", a.js_number(f64::from(committed)));
    o
}

/// `callGroup(program, pcb, [[function, areas], ...], sync)`.
fn call_group(a: &Args) -> Out {
    let (p, pcb, sync) = (a.program(0)?, a.int(1)?, a.int(3)?);
    let mut given = vec![];
    for m in a.array(a.v[2])? {
        let m = a.array(m)?;
        if m.len() != 2 {
            return Err("a member is [function, areas]".into());
        }
        given.push((a.func(m[0])?, a.areas(m[1])?));
    }
    let mut calls: Vec<OliviaDbGroupCall> = given
        .iter()
        .map(|(func, areas)| OliviaDbGroupCall { func: *func, args: areas.as_ptr(), nargs: areas.len(), result_mask: null_mut(), status: -99 })
        .collect();
    let mut committed = 0;
    // SAFETY: a live program; its own mask; the areas are Buffers of this call.
    let rc = unsafe {
        if pcb < 0 || pcb >= oliviadb_pcb_count(p) {
            return Err(format!("no PCB {pcb}"));
        }
        let (mask, len) = (oliviadb_pcb_address(p, pcb), oliviadb_mask_len(p, pcb));
        if sync != 0 {
            oliviadb_call_group_sync(p, pcb, mask, len, calls.as_mut_ptr(), calls.len(), &mut committed)
        } else {
            oliviadb_call_group(p, pcb, mask, len, calls.as_mut_ptr(), calls.len())
        }
    };
    let statuses: Vec<c_int> = calls.iter().map(|c| c.status).collect();
    Ok(members(a, p, rc, &statuses, committed))
}

/// `callReads(program, [[pcb, function, areas], ...])`.
fn call_reads(a: &Args) -> Out {
    let p = a.program(0)?;
    let mut given = vec![];
    for m in a.array(a.v[1])? {
        let m = a.array(m)?;
        if m.len() != 3 {
            return Err("a member is [pcb, function, areas]".into());
        }
        let mut d = 0f64;
        // SAFETY: `d` is writable.
        if unsafe { napi_get_value_double(a.env, m[0], &mut d) } != 0 {
            return Err("a member's PCB is a number".into());
        }
        given.push((d as c_int, a.func(m[1])?, a.areas(m[2])?));
    }
    let mut calls = vec![];
    for (pcb, func, areas) in &given {
        // SAFETY: a live program; its own masks.
        let (mask, mask_len) = unsafe {
            if *pcb < 0 || *pcb >= oliviadb_pcb_count(p) {
                return Err(format!("no PCB {pcb}"));
            }
            (oliviadb_pcb_address(p, *pcb), oliviadb_mask_len(p, *pcb))
        };
        calls.push(OliviaDbReadCall { pcb: *pcb, func: *func, mask, mask_len, args: areas.as_ptr(), nargs: areas.len(), status: -99 });
    }
    // SAFETY: a live program; the areas are Buffers of this call.
    let rc = unsafe { oliviadb_call_reads(p, calls.as_mut_ptr(), calls.len()) };
    let statuses: Vec<c_int> = calls.iter().map(|c| c.status).collect();
    Ok(members(a, p, rc, &statuses, 0))
}

/// `callLayout(program, pcb, json, variant)`: `rc` is the layout's local number.
fn call_layout(a: &Args) -> Out {
    let (p, pcb, json, variant) = (a.program(0)?, a.int(1)?, a.string(2)?, a.int(3)?);
    let bytes = json.as_bytes();
    // SAFETY: a live program; the pointer and length name `bytes`.
    let rc = unsafe { oliviadb_call_layout(p, pcb, bytes.as_ptr().cast(), bytes.len(), variant) };
    let o = a.result(0, &if rc < 0 { last_error() } else { String::new() }, "");
    a.set(o, c"rc", a.js_number(rc as f64));
    Ok(o)
}

fn register_olvhash1(a: &Args) -> Out {
    let (s, name) = (a.system(0)?, a.string(1)?);
    // SAFETY: a live system and a NUL-terminated name.
    let rc = unsafe { oliviadb_register_olvhash1(s, name.as_ptr()) };
    Ok(a.coded(rc))
}

/// `replaceRecords(system, dbd, names, images, runtime, checkOnly)`: `rc` is the segment count.
fn replace_records(a: &Args) -> Out {
    let (s, dbd) = (a.system(0)?, a.string(1)?);
    let names = a
        .array(a.v[2])?
        .into_iter()
        .map(|v| Args { env: a.env, v: [v, null_mut(), null_mut(), null_mut(), null_mut(), null_mut()] }.string(0))
        .collect::<Result<Vec<_>, _>>()?;
    let images = a.areas(a.v[3])?;
    if names.len() != images.len() {
        return Err("one image for each segment name".into());
    }
    let (runtime, check) = (a.int(4)?, a.int(5)?);
    let segments: Vec<*const c_char> = names.iter().map(|n| n.as_ptr()).collect();
    let data: Vec<*const u8> = images.iter().map(|i| i.ptr.cast_const().cast()).collect();
    let lens: Vec<usize> = images.iter().map(|i| i.len).collect();
    // SAFETY: `names.len()` entries in each array, alive while the call runs.
    let rc = unsafe { oliviadb_replace_records(s, dbd.as_ptr(), names.len(), segments.as_ptr(), data.as_ptr(), lens.as_ptr(), runtime, check) };
    let o = a.result(0, &if rc < 0 { last_error() } else { String::new() }, "");
    a.set(o, c"rc", a.js_number(rc as f64));
    Ok(o)
}

struct Export<'a> {
    args: &'a Args,
    records: Vec<napi_value>,
}

unsafe extern "C" fn take_record(ctx: *mut c_void, segment: *const c_char, image: *const u8, len: usize) -> c_int {
    // SAFETY: `ctx` is the Export of the call that runs.
    let e = unsafe { &mut *ctx.cast::<Export>() };
    let pair = [e.args.js_string(&text(segment)), e.args.js_bytes(image.cast(), len)];
    e.records.push(e.args.js_array(&pair));
    0
}

/// `exportRecords(system, dbd)`: `[[segment, image], ...]`.
fn export_records(a: &Args) -> Out {
    let (s, dbd) = (a.system(0)?, a.string(1)?);
    let mut e = Export { args: a, records: vec![] };
    // SAFETY: a live system; the callback's context outlives the call.
    let rc = unsafe { oliviadb_export_records(s, dbd.as_ptr(), Some(take_record), (&raw mut e).cast()) };
    if rc < 0 {
        return Err(last_error());
    }
    Ok(a.js_array(&e.records))
}

fn sync(a: &Args) -> Out {
    // SAFETY: a live program.
    let rc = unsafe { oliviadb_sync(a.program(0)?) };
    Ok(a.coded(rc))
}

fn backout(a: &Args) -> Out {
    // SAFETY: a live program.
    let rc = unsafe { oliviadb_backout(a.program(0)?) };
    Ok(a.coded(rc))
}

fn terminate(a: &Args) -> Out {
    // SAFETY: taken out of the registry: ended once, whatever the call returns.
    let rc = unsafe { oliviadb_terminate(a.take_program(0)?) };
    Ok(a.coded(rc))
}

fn abort(a: &Args) -> Out {
    // SAFETY: as terminate.
    unsafe { oliviadb_abort(a.take_program(0)?) };
    Ok(null_mut())
}

unsafe fn run(env: napi_env, info: napi_callback_info, f: fn(&Args) -> Out) -> napi_value {
    let mut argc = 6usize;
    let mut v = [null_mut(); 6];
    // SAFETY: `v` has room for `argc` values.
    unsafe { napi_get_cb_info(env, info, &mut argc, v.as_mut_ptr(), null_mut(), null_mut()) };
    let a = Args { env, v };
    let message = match catch_unwind(AssertUnwindSafe(|| f(&a))) {
        Ok(Ok(v)) => return v,
        Ok(Err(m)) => m,
        Err(_) => "panic in the DL/I addon".into(),
    };
    let m: Vec<u8> = message.bytes().filter(|b| *b != 0).chain(std::iter::once(0)).collect();
    // SAFETY: `m` is NUL-terminated.
    unsafe { napi_throw_error(env, null(), m.as_ptr() as *const c_char) };
    null_mut()
}

/// `programId(program)`.
fn program_id(a: &Args) -> Out {
    // SAFETY: a live program.
    Ok(a.js_number(unsafe { oliviadb_program_id(a.program(0)?) } as f64))
}

/// `waitingFor(program)`: `{ rc, error, abend, ids }`, rc the number of programs that block the
/// program's waiting call.
fn waiting_for(a: &Args) -> Out {
    let p = a.program(0)?;
    let mut ids = vec![0u64; 8];
    let rc = loop {
        // SAFETY: a live program and room for `ids.len()` ids.
        let rc = unsafe { oliviadb_waiting_for(p, ids.as_mut_ptr(), ids.len() as c_int) };
        match usize::try_from(rc) {
            Ok(n) if n > ids.len() => ids.resize(n, 0),
            _ => break rc,
        }
    };
    let o = a.coded(rc);
    ids.truncate(usize::try_from(rc).unwrap_or(0));
    let list: Vec<napi_value> = ids.iter().map(|&i| a.js_number(i as f64)).collect();
    a.set(o, c"ids", a.js_array(&list));
    Ok(o)
}

macro_rules! exports {
    ($env:ident, $exports:ident, $($name:literal => $f:ident),* $(,)?) => {$({
        unsafe extern "C" fn callback(env: napi_env, info: napi_callback_info) -> napi_value {
            // SAFETY: Node's call.
            unsafe { run(env, info, $f) }
        }
        let mut v = null_mut();
        // SAFETY: N-API calls on the environment Node passed.
        unsafe {
            napi_create_function($env, $name.as_ptr(), $name.to_bytes().len(), callback, null_mut(), &mut v);
            napi_set_named_property($env, $exports, $name.as_ptr(), v);
        }
    })*};
}

/// The module's entry point, found by Node in the loaded file (`napi_register_module_v1`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn napi_register_module_v1(env: napi_env, exports: napi_value) -> napi_value {
    exports!(env, exports,
        c"abiVersion" => abi_version,
        c"open" => open,
        c"connect" => connect,
        c"isRemote" => is_remote,
        c"outcome" => outcome,
        c"programOutcome" => program_outcome,
        c"define" => define,
        c"loadLibrary" => load_library,
        c"mapDatabase" => map_database,
        c"setDd" => set_dd,
        c"close" => close,
        c"schedule" => schedule,
        c"pcbCount" => pcb_count,
        c"programId" => program_id,
        c"waitingFor" => waiting_for,
        c"ioSize" => io_size,
        c"mask" => mask,
        c"call" => call,
        c"callGroup" => call_group,
        c"callReads" => call_reads,
        c"callLayout" => call_layout,
        c"registerOlvhash1" => register_olvhash1,
        c"replaceRecords" => replace_records,
        c"exportRecords" => export_records,
        c"sync" => sync,
        c"backout" => backout,
        c"terminate" => terminate,
        c"abort" => abort,
    );
    exports
}

/// The N-API version the addon was written for (8: Node 12.22 and later).
#[unsafe(no_mangle)]
pub extern "C" fn node_api_module_get_api_version_v1() -> i32 {
    8
}
