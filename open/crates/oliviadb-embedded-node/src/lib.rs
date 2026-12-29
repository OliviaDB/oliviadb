// SPDX-License-Identifier: Apache-2.0
//! N-API addon of the embedded aggregates C ABI for the JavaScript SDK. Thin on purpose: each
//! function is one C ABI call; the JavaScript side (`embedded.ts`) makes a transport of them.
//! The addon declares the few N-API functions it calls itself (the Node API is a stable C ABI,
//! <https://nodejs.org/api/n-api.html>), so it needs no build tool and no crate beyond the C
//! library's. A store is a number of [`oliviadb_embedded_ffi::registry`]; a failure throws an
//! `Error` in the calling JavaScript. The calls of a temporary store are synchronous: the engine
//! answers in memory. Those of a database on disk wait for the disk, so they run on Node's thread
//! pool and give a promise.
//!
//! Functions of the exported object: `abiVersion()`, `open(schema)`, `freshTenant(h)`,
//! `request(h, tenant, principal, method, path, body | null)` giving `{ status, body }`,
//! `loadNdjson(h, tenant, principal, text)`, `close(h)`; and with promises `openAt(dir, schema,
//! mode, durability)`, `requestAsync(h, admin, tenant, principal, method, path, body | null)`,
//! `loadNdjsonAsync(h, tenant, principal, text)`, `shutdown(h)`, `backup(h, out)`,
//! `restore(backup, dir)`, `releaseHistory(h)` (null when released, else why not yet).
//!
//! A database belongs to the thread (the environment) that opened it: it is closed when that
//! environment ends, as when a worker is terminated.

#![allow(non_camel_case_types, clippy::missing_safety_doc)]

use oliviadb_embedded_ffi::*;
use std::ffi::{c_char, c_int, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;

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
    fn napi_throw_error(env: napi_env, code: *const c_char, msg: *const c_char) -> napi_status;
    fn napi_typeof(env: napi_env, v: napi_value, out: *mut c_int) -> napi_status;
    fn napi_get_null(env: napi_env, out: *mut napi_value) -> napi_status;
    fn napi_create_error(env: napi_env, code: napi_value, msg: napi_value, out: *mut napi_value) -> napi_status;
    fn napi_create_promise(env: napi_env, deferred: *mut *mut c_void, promise: *mut napi_value) -> napi_status;
    fn napi_resolve_deferred(env: napi_env, deferred: *mut c_void, value: napi_value) -> napi_status;
    fn napi_reject_deferred(env: napi_env, deferred: *mut c_void, value: napi_value) -> napi_status;
    fn napi_create_async_work(
        env: napi_env,
        resource: napi_value,
        name: napi_value,
        execute: unsafe extern "C" fn(napi_env, *mut c_void),
        complete: unsafe extern "C" fn(napi_env, napi_status, *mut c_void),
        data: *mut c_void,
        out: *mut *mut c_void,
    ) -> napi_status;
    fn napi_queue_async_work(env: napi_env, work: *mut c_void) -> napi_status;
    fn napi_delete_async_work(env: napi_env, work: *mut c_void) -> napi_status;
    fn napi_add_env_cleanup_hook(env: napi_env, f: unsafe extern "C" fn(*mut c_void), arg: *mut c_void) -> napi_status;
}

const NAPI_NULL: c_int = 1; // napi_valuetype: undefined 0, null 1
const NAPI_UNDEFINED: c_int = 0;
const STALE: &str = "the embedded store handle is unknown or closed";

/// The arguments of a call (up to 7; missing ones are null pointers).
unsafe fn args(env: napi_env, info: napi_callback_info) -> [napi_value; 7] {
    let mut argc = 7usize;
    let mut argv = [std::ptr::null_mut(); 7];
    // SAFETY: `argv` has room for `argc` values.
    unsafe { napi_get_cb_info(env, info, &mut argc, argv.as_mut_ptr(), std::ptr::null_mut(), std::ptr::null_mut()) };
    argv
}

unsafe fn throw(env: napi_env, msg: &str) -> napi_value {
    let m: Vec<u8> = msg.bytes().filter(|b| *b != 0).chain(std::iter::once(0)).collect();
    // SAFETY: `m` is NUL-terminated.
    unsafe { napi_throw_error(env, std::ptr::null(), m.as_ptr() as *const c_char) };
    std::ptr::null_mut()
}

unsafe fn string(env: napi_env, v: napi_value) -> Option<String> {
    if v.is_null() {
        return None;
    }
    let mut n = 0usize;
    // SAFETY: a null buffer asks for the length.
    if unsafe { napi_get_value_string_utf8(env, v, std::ptr::null_mut(), 0, &mut n) } != 0 {
        return None;
    }
    let mut buf = vec![0u8; n + 1];
    let mut m = 0usize;
    // SAFETY: `buf` holds `n + 1` bytes.
    if unsafe { napi_get_value_string_utf8(env, v, buf.as_mut_ptr() as *mut c_char, n + 1, &mut m) } != 0 {
        return None;
    }
    buf.truncate(m);
    String::from_utf8(buf).ok()
}

unsafe fn number(env: napi_env, v: napi_value) -> Option<f64> {
    let mut d = 0f64;
    // SAFETY: `d` is writable.
    (!v.is_null() && unsafe { napi_get_value_double(env, v, &mut d) } == 0).then_some(d)
}

unsafe fn is_null_or_undefined(env: napi_env, v: napi_value) -> bool {
    if v.is_null() {
        return true;
    }
    let mut t = -1;
    // SAFETY: `t` is writable.
    unsafe { napi_typeof(env, v, &mut t) };
    t == NAPI_NULL || t == NAPI_UNDEFINED
}

unsafe fn js_string(env: napi_env, s: &str) -> napi_value {
    let mut out = std::ptr::null_mut();
    // SAFETY: the pointer and length name `s`.
    unsafe { napi_create_string_utf8(env, s.as_ptr() as *const c_char, s.len(), &mut out) };
    out
}

unsafe fn js_number(env: napi_env, v: f64) -> napi_value {
    let mut out = std::ptr::null_mut();
    // SAFETY: `out` is writable.
    unsafe { napi_create_double(env, v, &mut out) };
    out
}

fn take(p: *mut u8, n: usize) -> String {
    if p.is_null() {
        return String::new();
    }
    // SAFETY: the buffer came from the library: `n` bytes, freed once here.
    let t = String::from_utf8_lossy(unsafe { std::slice::from_raw_parts(p, n) }).into_owned();
    unsafe { oliviadb_embedded_free(p, n) };
    t
}

/// Runs `f`, turning a panic into a thrown `Error`.
unsafe fn guarded(env: napi_env, f: impl FnOnce() -> Result<napi_value, String>) -> napi_value {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(v)) => v,
        Ok(Err(m)) => unsafe { throw(env, &m) },
        Err(_) => unsafe { throw(env, "panic in the embedded addon") },
    }
}

unsafe extern "C" fn abi_version(env: napi_env, _i: napi_callback_info) -> napi_value {
    // SAFETY: N-API call on the caller's environment.
    unsafe { js_number(env, oliviadb_embedded_abi_version() as f64) }
}

unsafe extern "C" fn open(env: napi_env, info: napi_callback_info) -> napi_value {
    // SAFETY: the N-API values belong to this call.
    unsafe {
        let a = args(env, info);
        guarded(env, || {
            let s = string(env, a[0]).ok_or("open(schema): the schema is not a string")?;
            let (mut err, mut n) = (std::ptr::null_mut(), 0usize);
            let p = oliviadb_embedded_open(s.as_ptr(), s.len(), &mut err, &mut n);
            if p.is_null() {
                return Err(take(err, n));
            }
            Ok(js_number(env, registry::add(p) as f64))
        })
    }
}

unsafe fn handle(env: napi_env, v: napi_value) -> Result<i64, String> {
    // SAFETY: as the callers.
    unsafe { number(env, v) }.map(|d| d as i64).ok_or_else(|| "the store handle is not a number".to_string())
}

unsafe extern "C" fn fresh_tenant(env: napi_env, info: napi_callback_info) -> napi_value {
    // SAFETY: the N-API values belong to this call.
    unsafe {
        let a = args(env, info);
        guarded(env, || {
            let h = handle(env, a[0])?;
            let (rc, t) = registry::with(h, |p| {
                let (mut out, mut n) = (std::ptr::null_mut(), 0usize);
                let rc = oliviadb_embedded_fresh_tenant(p, &mut out, &mut n);
                (rc, take(out, n))
            })
            .ok_or(STALE)?;
            if rc != 0 {
                return Err(t);
            }
            Ok(js_string(env, &t))
        })
    }
}

unsafe extern "C" fn request(env: napi_env, info: napi_callback_info) -> napi_value {
    // SAFETY: the N-API values belong to this call.
    unsafe {
        let a = args(env, info);
        guarded(env, || {
            let h = handle(env, a[0])?;
            let mut text = Vec::new();
            for v in &a[1..5] {
                text.push(string(env, *v).ok_or("request: tenant, principal, method and path are strings")?);
            }
            let body = if is_null_or_undefined(env, a[5]) { None } else { Some(string(env, a[5]).ok_or("request: the body is a string or null")?) };
            let (rc, st, out) = registry::with(h, |p| {
                let (mut st, mut out, mut n) = (0u16, std::ptr::null_mut(), 0usize);
                let (bp, bl) = body.as_ref().map(|s| (s.as_ptr(), s.len())).unwrap_or((std::ptr::null(), 0));
                let rc = oliviadb_embedded_request(
                    p,
                    text[0].as_ptr(),
                    text[0].len(),
                    text[1].as_ptr(),
                    text[1].len(),
                    text[2].as_ptr(),
                    text[2].len(),
                    text[3].as_ptr(),
                    text[3].len(),
                    bp,
                    bl,
                    &mut st,
                    &mut out,
                    &mut n,
                );
                (rc, st, take(out, n))
            })
            .ok_or(STALE)?;
            if rc != 0 {
                return Err(out);
            }
            Ok(answer(env, st, &out))
        })
    }
}

unsafe extern "C" fn load_ndjson(env: napi_env, info: napi_callback_info) -> napi_value {
    // SAFETY: the N-API values belong to this call.
    unsafe {
        let a = args(env, info);
        guarded(env, || {
            let h = handle(env, a[0])?;
            let mut t = Vec::new();
            for v in &a[1..4] {
                t.push(string(env, *v).ok_or("loadNdjson: tenant, principal and text are strings")?);
            }
            let (c, m) = registry::with(h, |p| {
                let (mut out, mut n) = (std::ptr::null_mut(), 0usize);
                let c = oliviadb_embedded_load_ndjson(p, t[0].as_ptr(), t[0].len(), t[1].as_ptr(), t[1].len(), t[2].as_ptr(), t[2].len(), &mut out, &mut n);
                (c, take(out, n))
            })
            .ok_or(STALE)?;
            if c < 0 {
                return Err(m);
            }
            Ok(js_number(env, c as f64))
        })
    }
}

unsafe extern "C" fn close(env: napi_env, info: napi_callback_info) -> napi_value {
    // SAFETY: the N-API values belong to this call.
    unsafe {
        let a = args(env, info);
        guarded(env, || {
            let h = handle(env, a[0])?;
            owned().retain(|x| x.0 != h);
            registry::close(h);
            Ok(std::ptr::null_mut())
        })
    }
}

/// The databases on disk and the environment each belongs to.
static OWNED: Mutex<Vec<(i64, usize)>> = Mutex::new(Vec::new());

fn owned() -> std::sync::MutexGuard<'static, Vec<(i64, usize)>> {
    OWNED.lock().unwrap_or_else(|e| e.into_inner())
}

/// Closes what the ending environment left open, so that the directory is free again.
unsafe extern "C" fn end_of_env(of_env: *mut c_void) {
    // SAFETY: boxed at the load of the module; the hook runs once.
    let env = unsafe { *Box::from_raw(of_env as *mut usize) };
    let mine: Vec<i64> = {
        let mut o = owned();
        let mine = o.iter().filter(|x| x.1 == env).map(|x| x.0).collect();
        o.retain(|x| x.1 != env);
        mine
    };
    for h in mine {
        let _ = catch_unwind(|| registry::shutdown(h));
    }
}

/// What a job on the thread pool gives to its promise.
enum Out {
    Number(f64),
    Answer(u16, String),
    Text(String),
    Null,
}

type Work = Box<dyn FnOnce() -> Result<Out, String> + Send>;

struct Job {
    work: Option<Work>,
    result: Option<Result<Out, String>>,
    deferred: *mut c_void,
    handle: *mut c_void,
}

/// On a thread of the pool, where no N-API call may be made.
unsafe extern "C" fn execute(_env: napi_env, data: *mut c_void) {
    // SAFETY: `data` is the job of `promise`, used by this thread alone until `complete`.
    let job = unsafe { &mut *(data as *mut Job) };
    if let Some(f) = job.work.take() {
        job.result = Some(catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| Err("panic in the embedded addon".into())));
    }
}

/// On the thread of the environment: settles the promise and frees the job.
unsafe extern "C" fn complete(env: napi_env, _status: napi_status, data: *mut c_void) {
    // SAFETY: the job was boxed by `promise`; `complete` runs once.
    let job = unsafe { Box::from_raw(data as *mut Job) };
    let result = job.result.unwrap_or_else(|| Err("the call was cancelled".into()));
    // SAFETY: N-API calls on the environment of the job.
    unsafe {
        match result {
            Ok(out) => {
                let v = match out {
                    Out::Number(n) => js_number(env, n),
                    Out::Text(t) => js_string(env, &t),
                    Out::Answer(st, body) => answer(env, st, &body),
                    Out::Null => {
                        let mut v = std::ptr::null_mut();
                        napi_get_null(env, &mut v);
                        v
                    }
                };
                napi_resolve_deferred(env, job.deferred, v);
            }
            Err(m) => {
                let mut error = std::ptr::null_mut();
                napi_create_error(env, std::ptr::null_mut(), js_string(env, &m), &mut error);
                napi_reject_deferred(env, job.deferred, error);
            }
        }
        napi_delete_async_work(env, job.handle);
    }
}

/// A promise of what `work` gives on the thread pool.
unsafe fn promise(env: napi_env, work: impl FnOnce() -> Result<Out, String> + Send + 'static) -> Result<napi_value, String> {
    let job = Box::into_raw(Box::new(Job { work: Some(Box::new(work)), result: None, deferred: std::ptr::null_mut(), handle: std::ptr::null_mut() }));
    let mut p = std::ptr::null_mut();
    // SAFETY: `job` is a live box; the pool gets it only when the work is queued.
    unsafe {
        let queued = napi_create_promise(env, &mut (*job).deferred, &mut p) == 0
            && napi_create_async_work(
                env,
                std::ptr::null_mut(),
                js_string(env, "oliviadb-embedded"),
                execute,
                complete,
                job as *mut c_void,
                &mut (*job).handle,
            ) == 0
            && napi_queue_async_work(env, (*job).handle) == 0;
        if !queued {
            drop(Box::from_raw(job));
            return Err("the call could not be queued".into());
        }
    }
    Ok(p)
}

unsafe fn answer(env: napi_env, status: u16, body: &str) -> napi_value {
    let mut o = std::ptr::null_mut();
    // SAFETY: N-API calls on the caller's environment.
    unsafe {
        napi_create_object(env, &mut o);
        napi_set_named_property(env, o, c"status".as_ptr(), js_number(env, status as f64));
        napi_set_named_property(env, o, c"body".as_ptr(), js_string(env, body));
    }
    o
}

/// The string arguments `a`, all of them or an error naming the function.
unsafe fn strings(env: napi_env, a: &[napi_value], what: &str) -> Result<Vec<String>, String> {
    // SAFETY: the values belong to the current call.
    a.iter().map(|v| unsafe { string(env, *v) }.ok_or_else(|| format!("{what}: the arguments are strings"))).collect()
}

unsafe extern "C" fn open_at(env: napi_env, info: napi_callback_info) -> napi_value {
    // SAFETY: the N-API values belong to this call.
    unsafe {
        let a = args(env, info);
        guarded(env, || {
            let t = strings(env, &a[0..2], "openAt")?;
            let (mode, durability) = (number(env, a[2]).ok_or("openAt: the mode is a number")?, number(env, a[3]).ok_or("openAt: the durability is a number")?);
            let owner = env as usize;
            promise(env, move || {
                let (mut err, mut n) = (std::ptr::null_mut(), 0usize);
                let p = oliviadb_embedded_open_at(t[0].as_ptr(), t[0].len(), t[1].as_ptr(), t[1].len(), mode as u32, durability as u32, &mut err, &mut n);
                if p.is_null() {
                    return Err(take(err, n));
                }
                let h = registry::add(p);
                owned().push((h, owner));
                Ok(Out::Number(h as f64))
            })
        })
    }
}

unsafe extern "C" fn request_async(env: napi_env, info: napi_callback_info) -> napi_value {
    // SAFETY: the N-API values belong to this call.
    unsafe {
        let a = args(env, info);
        guarded(env, || {
            let h = handle(env, a[0])?;
            let admin = number(env, a[1]).ok_or("requestAsync: admin is 0 or 1")? != 0.0;
            let t = strings(env, &a[2..6], "requestAsync")?;
            let body = if is_null_or_undefined(env, a[6]) { None } else { Some(string(env, a[6]).ok_or("requestAsync: the body is a string or null")?) };
            promise(env, move || {
                registry::with(h, |p| {
                    let (mut st, mut out, mut n) = (0u16, std::ptr::null_mut(), 0usize);
                    let (bp, bl) = body.as_ref().map(|s| (s.as_ptr(), s.len())).unwrap_or((std::ptr::null(), 0));
                    let call = if admin { oliviadb_embedded_admin_request } else { oliviadb_embedded_request };
                    let rc = call(
                        p,
                        t[0].as_ptr(),
                        t[0].len(),
                        t[1].as_ptr(),
                        t[1].len(),
                        t[2].as_ptr(),
                        t[2].len(),
                        t[3].as_ptr(),
                        t[3].len(),
                        bp,
                        bl,
                        &mut st,
                        &mut out,
                        &mut n,
                    );
                    let text = take(out, n);
                    if rc == 0 { Ok(Out::Answer(st, text)) } else { Err(text) }
                })
                .unwrap_or_else(|| Err(STALE.into()))
            })
        })
    }
}

unsafe extern "C" fn load_ndjson_async(env: napi_env, info: napi_callback_info) -> napi_value {
    // SAFETY: the N-API values belong to this call.
    unsafe {
        let a = args(env, info);
        guarded(env, || {
            let h = handle(env, a[0])?;
            let t = strings(env, &a[1..4], "loadNdjsonAsync")?;
            promise(env, move || {
                registry::with(h, |p| {
                    let (mut out, mut n) = (std::ptr::null_mut(), 0usize);
                    let c = oliviadb_embedded_load_ndjson(p, t[0].as_ptr(), t[0].len(), t[1].as_ptr(), t[1].len(), t[2].as_ptr(), t[2].len(), &mut out, &mut n);
                    let m = take(out, n);
                    if c >= 0 { Ok(Out::Number(c as f64)) } else { Err(m) }
                })
                .unwrap_or_else(|| Err(STALE.into()))
            })
        })
    }
}

unsafe extern "C" fn shutdown(env: napi_env, info: napi_callback_info) -> napi_value {
    // SAFETY: the N-API values belong to this call.
    unsafe {
        let a = args(env, info);
        guarded(env, || {
            let h = handle(env, a[0])?;
            owned().retain(|x| x.0 != h);
            promise(env, move || registry::shutdown(h).map(|()| Out::Null))
        })
    }
}

unsafe extern "C" fn backup(env: napi_env, info: napi_callback_info) -> napi_value {
    // SAFETY: the N-API values belong to this call.
    unsafe {
        let a = args(env, info);
        guarded(env, || {
            let h = handle(env, a[0])?;
            let t = strings(env, &a[1..2], "backup")?;
            promise(env, move || {
                registry::with(h, |p| {
                    let (mut err, mut n) = (std::ptr::null_mut(), 0usize);
                    let rc = oliviadb_embedded_backup(p, t[0].as_ptr(), t[0].len(), &mut err, &mut n);
                    if rc == 0 { Ok(Out::Null) } else { Err(take(err, n)) }
                })
                .unwrap_or_else(|| Err(STALE.into()))
            })
        })
    }
}

unsafe extern "C" fn restore(env: napi_env, info: napi_callback_info) -> napi_value {
    // SAFETY: the N-API values belong to this call.
    unsafe {
        let a = args(env, info);
        guarded(env, || {
            let t = strings(env, &a[0..2], "restore")?;
            promise(env, move || {
                let (mut err, mut n) = (std::ptr::null_mut(), 0usize);
                let rc = oliviadb_embedded_restore(t[0].as_ptr(), t[0].len(), t[1].as_ptr(), t[1].len(), &mut err, &mut n);
                if rc == 0 { Ok(Out::Null) } else { Err(take(err, n)) }
            })
        })
    }
}

unsafe extern "C" fn release_history(env: napi_env, info: napi_callback_info) -> napi_value {
    // SAFETY: the N-API values belong to this call.
    unsafe {
        let a = args(env, info);
        guarded(env, || {
            let h = handle(env, a[0])?;
            promise(env, move || {
                registry::with(h, |p| {
                    let (mut out, mut n) = (std::ptr::null_mut(), 0usize);
                    let rc = oliviadb_embedded_release_history(p, &mut out, &mut n);
                    let text = take(out, n);
                    match rc {
                        0 => Ok(Out::Null),
                        1 => Ok(Out::Text(text)),
                        _ => Err(text),
                    }
                })
                .unwrap_or_else(|| Err(STALE.into()))
            })
        })
    }
}

/// The module's entry point, found by Node in the loaded file (`napi_register_module_v1`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn napi_register_module_v1(env: napi_env, exports: napi_value) -> napi_value {
    let table: [(&std::ffi::CStr, napi_callback); 13] = [
        (c"abiVersion", abi_version),
        (c"open", open),
        (c"freshTenant", fresh_tenant),
        (c"request", request),
        (c"loadNdjson", load_ndjson),
        (c"close", close),
        (c"openAt", open_at),
        (c"requestAsync", request_async),
        (c"loadNdjsonAsync", load_ndjson_async),
        (c"shutdown", shutdown),
        (c"backup", backup),
        (c"restore", restore),
        (c"releaseHistory", release_history),
    ];
    // Its own allocation for each load: Node refuses the same hook and argument twice.
    let of_env = Box::into_raw(Box::new(env as usize));
    // SAFETY: the hook takes the box back, once.
    unsafe { napi_add_env_cleanup_hook(env, end_of_env, of_env as *mut c_void) };
    for (name, f) in table {
        let mut v = std::ptr::null_mut();
        // SAFETY: N-API calls on the environment Node passed.
        unsafe {
            napi_create_function(env, name.as_ptr(), name.to_bytes().len(), f, std::ptr::null_mut(), &mut v);
            napi_set_named_property(env, exports, name.as_ptr(), v);
        }
    }
    exports
}

/// The N-API version the addon was written for (8: Node 12.22 and later).
#[unsafe(no_mangle)]
pub extern "C" fn node_api_module_get_api_version_v1() -> i32 {
    8
}
