// SPDX-License-Identifier: Apache-2.0
//! N-API addon of the embedded aggregates C ABI for the JavaScript SDK. Thin on purpose: each
//! function is one C ABI call; the JavaScript side (`embedded.ts`) makes a transport of them.
//! The addon declares the few N-API functions it calls itself (the Node API is a stable C ABI,
//! <https://nodejs.org/api/n-api.html>), so it needs no build tool and no crate beyond the C
//! library's. A store is a number of [`oliviadb_embedded_ffi::registry`]; a failure throws an
//! `Error` in the calling JavaScript. Calls are synchronous: the engine answers in memory.
//!
//! Functions of the exported object: `abiVersion()`, `open(schema)`, `freshTenant(h)`,
//! `request(h, tenant, principal, method, path, body | null)` giving `{ status, body }`,
//! `loadNdjson(h, tenant, principal, text)`, `close(h)`.

#![allow(non_camel_case_types, clippy::missing_safety_doc)]

use oliviadb_embedded_ffi::*;
use std::ffi::{c_char, c_int, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};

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
}

const NAPI_NULL: c_int = 1; // napi_valuetype: undefined 0, null 1
const NAPI_UNDEFINED: c_int = 0;
const STALE: &str = "the embedded store handle is unknown or closed";

/// The arguments of a call (up to 6; missing ones are null pointers).
unsafe fn args(env: napi_env, info: napi_callback_info) -> [napi_value; 6] {
    let mut argc = 6usize;
    let mut argv = [std::ptr::null_mut(); 6];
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
            let mut o = std::ptr::null_mut();
            napi_create_object(env, &mut o);
            napi_set_named_property(env, o, c"status".as_ptr(), js_number(env, st as f64));
            napi_set_named_property(env, o, c"body".as_ptr(), js_string(env, &out));
            Ok(o)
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
            registry::close(handle(env, a[0])?);
            Ok(std::ptr::null_mut())
        })
    }
}

/// The module's entry point, found by Node in the loaded file (`napi_register_module_v1`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn napi_register_module_v1(env: napi_env, exports: napi_value) -> napi_value {
    let table: [(&std::ffi::CStr, napi_callback); 6] =
        [(c"abiVersion", abi_version), (c"open", open), (c"freshTenant", fresh_tenant), (c"request", request), (c"loadNdjson", load_ndjson), (c"close", close)];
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
