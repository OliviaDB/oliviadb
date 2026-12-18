// SPDX-License-Identifier: Apache-2.0
//! JNI binding of the embedded aggregates C ABI for the Java SDK (`com.oliviadb.embedded.Native`).
//! Thin on purpose: each native method is one C ABI call. A store is a number of the registry
//! ([`oliviadb_embedded_ffi::registry`]), never a pointer: a stale or forged number is refused. A
//! failure gives 0, -1 or null and `lastError` (of the calling thread) says why.

use jni::errors::ThrowRuntimeExAndDefault;
use jni::objects::{JClass, JIntArray, JString};
use jni::sys::{jint, jlong};
use jni::{Env, EnvUnowned};
use oliviadb_embedded_ffi::*;
use std::cell::RefCell;

thread_local! {
    static LAST: RefCell<String> = const { RefCell::new(String::new()) };
}

fn fail(m: impl Into<String>) {
    LAST.with(|l| *l.borrow_mut() = m.into());
}

fn with<'l, T: Default>(e: &mut EnvUnowned<'l>, f: impl FnOnce(&mut Env<'l>) -> T) -> T {
    e.with_env(|env| Ok::<T, jni::errors::Error>(f(env))).resolve::<ThrowRuntimeExAndDefault>()
}

fn string(env: &Env, s: &JString) -> Option<String> {
    s.try_to_string(env).ok()
}

/// A buffer of the C ABI as text (freed).
fn take(p: *mut u8, n: usize) -> String {
    if p.is_null() {
        return String::new();
    }
    // SAFETY: the buffer came from the library: `n` bytes.
    let t = String::from_utf8_lossy(unsafe { std::slice::from_raw_parts(p, n) }).into_owned();
    // SAFETY: as above, freed once.
    unsafe { oliviadb_embedded_free(p, n) };
    t
}

const STALE: &str = "the embedded store handle is unknown or closed";

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_embedded_Native_abiVersion(_e: EnvUnowned, _c: JClass) -> jint {
    oliviadb_embedded_abi_version() as jint
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_embedded_Native_lastError<'l>(mut e: EnvUnowned<'l>, _c: JClass<'l>) -> JString<'l> {
    let m = LAST.with(|l| l.borrow().clone());
    with(&mut e, |env| JString::new(env, m).unwrap_or_default())
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_embedded_Native_open<'l>(mut e: EnvUnowned<'l>, _c: JClass<'l>, schema: JString<'l>) -> jlong {
    with(&mut e, |env| {
        let Some(s) = string(env, &schema) else {
            fail("the schema is not readable");
            return 0;
        };
        let (mut err, mut n) = (std::ptr::null_mut(), 0usize);
        // SAFETY: the schema is valid for its length; `err` and `n` are writable.
        let p = unsafe { oliviadb_embedded_open(s.as_ptr(), s.len(), &mut err, &mut n) };
        if p.is_null() {
            fail(take(err, n));
            return 0;
        }
        registry::add(p)
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_embedded_Native_freshTenant<'l>(mut e: EnvUnowned<'l>, _c: JClass<'l>, h: jlong) -> JString<'l> {
    with(&mut e, |env| {
        let r = registry::with(h, |p| {
            let (mut out, mut n) = (std::ptr::null_mut(), 0usize);
            // SAFETY: `p` is open while the registry holds it; `out` and `n` are writable.
            let rc = unsafe { oliviadb_embedded_fresh_tenant(p, &mut out, &mut n) };
            (rc, take(out, n))
        });
        match r {
            Some((0, t)) => JString::new(env, t).unwrap_or_default(),
            Some((_, m)) => {
                fail(m);
                JString::default()
            }
            None => {
                fail(STALE);
                JString::default()
            }
        }
    })
}

#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_com_oliviadb_embedded_Native_request<'l>(
    mut e: EnvUnowned<'l>,
    _c: JClass<'l>,
    h: jlong,
    tenant: JString<'l>,
    principal: JString<'l>,
    method: JString<'l>,
    path: JString<'l>,
    body: JString<'l>,
    status: JIntArray<'l>,
) -> JString<'l> {
    with(&mut e, |env| {
        let (Some(t), Some(pr), Some(m), Some(pa)) = (string(env, &tenant), string(env, &principal), string(env, &method), string(env, &path)) else {
            fail("a request argument is not readable");
            return JString::default();
        };
        let b = if body.is_null() { None } else { string(env, &body) };
        let r = registry::with(h, |p| {
            let (mut st, mut out, mut n) = (0u16, std::ptr::null_mut(), 0usize);
            let (bp, bl) = b.as_ref().map(|s| (s.as_ptr(), s.len())).unwrap_or((std::ptr::null(), 0));
            // SAFETY: every string is valid for its length; the outputs are writable.
            let rc = unsafe {
                oliviadb_embedded_request(
                    p,
                    t.as_ptr(),
                    t.len(),
                    pr.as_ptr(),
                    pr.len(),
                    m.as_ptr(),
                    m.len(),
                    pa.as_ptr(),
                    pa.len(),
                    bp,
                    bl,
                    &mut st,
                    &mut out,
                    &mut n,
                )
            };
            (rc, st, take(out, n))
        });
        match r {
            Some((0, st, text)) => {
                if status.set_region(env, 0, &[st as jint]).is_err() {
                    fail("the status array is too short");
                    return JString::default();
                }
                JString::new(env, text).unwrap_or_default()
            }
            Some((_, _, m)) => {
                fail(m);
                JString::default()
            }
            None => {
                fail(STALE);
                JString::default()
            }
        }
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_embedded_Native_loadNdjson<'l>(
    mut e: EnvUnowned<'l>,
    _c: JClass<'l>,
    h: jlong,
    tenant: JString<'l>,
    principal: JString<'l>,
    text: JString<'l>,
) -> jlong {
    with(&mut e, |env| {
        let (Some(t), Some(pr), Some(x)) = (string(env, &tenant), string(env, &principal), string(env, &text)) else {
            fail("a load argument is not readable");
            return -1;
        };
        let r = registry::with(h, |p| {
            let (mut out, mut n) = (std::ptr::null_mut(), 0usize);
            // SAFETY: as in `request`.
            let c = unsafe { oliviadb_embedded_load_ndjson(p, t.as_ptr(), t.len(), pr.as_ptr(), pr.len(), x.as_ptr(), x.len(), &mut out, &mut n) };
            (c, take(out, n))
        });
        match r {
            Some((c, _)) if c >= 0 => c,
            Some((_, m)) => {
                fail(m);
                -1
            }
            None => {
                fail(STALE);
                -1
            }
        }
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_embedded_Native_close(_e: EnvUnowned, _c: JClass, h: jlong) {
    registry::close(h);
}
