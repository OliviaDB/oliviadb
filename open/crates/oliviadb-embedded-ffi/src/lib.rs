// SPDX-License-Identifier: Apache-2.0
//! The C ABI of the embedded database (header `include/oliviadb_embedded.h`, ABI version 2): one
//! handle is an [`Embedded`], temporary or on disk; a request is a route answered as the server
//! answers it.
//! A panic is caught at the boundary and returned as an error, never unwound into the caller. The
//! library sets no global allocator.

use oliviadb_embedded::{Durability, Embedded, Mode, Problem, Session};
use serde_json::Value;
use std::panic::{AssertUnwindSafe, catch_unwind};

/// The version of this C ABI.
pub const ABI_VERSION: u32 = 2;

#[unsafe(no_mangle)]
pub extern "C" fn oliviadb_embedded_abi_version() -> u32 {
    ABI_VERSION
}

extern "C" fn at_exit() {
    // A store still open when the process ends (a forgotten `close()`, a test that failed before its cleanup) loses its directory.
    let _ = catch_unwind(oliviadb_embedded::remove_open_stores);
}

/// Registers, once, the removal of the open stores' directories when the process exits normally (issue 622). A process that is
/// killed cannot run it; the next `open` removes what it left.
fn exit_cleanup() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        // SAFETY: `at_exit` is an `extern "C" fn()` that does not unwind.
        unsafe { libc::atexit(at_exit) };
    });
}

fn give(bytes: Vec<u8>, out: *mut *mut u8, len: *mut usize) {
    let b = bytes.into_boxed_slice();
    let n = b.len();
    // SAFETY: the caller passes writable pointers (the header says so).
    unsafe {
        *len = n;
        *out = Box::into_raw(b) as *mut u8;
    }
}

/// # Safety
/// `p` is valid for `n` bytes (or `n` is 0).
unsafe fn text<'a>(p: *const u8, n: usize, what: &str) -> Result<&'a str, String> {
    if p.is_null() || n == 0 {
        return Ok("");
    }
    // SAFETY: by the contract above.
    std::str::from_utf8(unsafe { std::slice::from_raw_parts(p, n) }).map_err(|_| format!("{what} is not UTF-8"))
}

fn panic_text(e: Box<dyn std::any::Any + Send>) -> String {
    let m = e.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| e.downcast_ref::<String>().cloned());
    format!("panic in the embedded engine: {}", m.unwrap_or_default())
}

/// # Safety
/// `schema` valid for `schema_len` bytes; `err` and `err_len` writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_embedded_open(schema: *const u8, schema_len: usize, err: *mut *mut u8, err_len: *mut usize) -> *mut Embedded {
    // SAFETY: the header's contract.
    let src = match unsafe { text(schema, schema_len, "the schema") } {
        Ok(t) => t,
        Err(m) => {
            give(m.into_bytes(), err, err_len);
            return std::ptr::null_mut();
        }
    };
    exit_cleanup();
    match catch_unwind(|| Embedded::open(src)) {
        Ok(Ok(e)) => Box::into_raw(Box::new(e)),
        Ok(Err(m)) => {
            give(m.into_bytes(), err, err_len);
            std::ptr::null_mut()
        }
        Err(p) => {
            give(panic_text(p).into_bytes(), err, err_len);
            std::ptr::null_mut()
        }
    }
}

/// # Safety
/// `dir` and `schema` valid for their lengths; `err` and `err_len` writable.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn oliviadb_embedded_open_at(
    dir: *const u8,
    dir_len: usize,
    schema: *const u8,
    schema_len: usize,
    mode: u32,
    durability: u32,
    err: *mut *mut u8,
    err_len: *mut usize,
) -> *mut Embedded {
    exit_cleanup();
    let r = guarded(|| {
        // SAFETY: the header's contract.
        let (dir, schema) = unsafe { (text(dir, dir_len, "the directory")?, text(schema, schema_len, "the schema")?) };
        if dir.is_empty() {
            return Err("the directory is empty text".into());
        }
        let mode = match mode {
            0 => Mode::Create,
            1 => Mode::Open,
            2 => Mode::OpenOrCreate,
            m => return Err(format!("mode {m}: 0 create, 1 open, 2 open or create")),
        };
        let durability = match durability {
            0 => Durability::Synced,
            1 => Durability::MayLoseDataOnPowerFailure,
            d => return Err(format!("durability {d}: 0 synced, 1 may lose data on power failure")),
        };
        Embedded::open_with(dir, schema, mode, durability)
    });
    match r {
        Ok(e) => Box::into_raw(Box::new(e)),
        Err(m) => {
            give(m.into_bytes(), err, err_len);
            std::ptr::null_mut()
        }
    }
}

/// `f` with a panic turned into its message.
fn guarded<T>(f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|p| Err(panic_text(p)))
}

/// 0, or -1 with the message.
fn done(r: Result<(), String>, err: *mut *mut u8, err_len: *mut usize) -> i32 {
    match r {
        Ok(()) => 0,
        Err(m) => {
            give(m.into_bytes(), err, err_len);
            -1
        }
    }
}

/// # Safety
/// `h` from an open, not freed; `err` and `err_len` writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_embedded_shutdown(h: *const Embedded, err: *mut *mut u8, err_len: *mut usize) -> i32 {
    // SAFETY: by the contract.
    let e = unsafe { &*h };
    done(guarded(|| e.close()), err, err_len)
}

/// # Safety
/// `h` as above; `out` valid for `out_len` bytes; `err` and `err_len` writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_embedded_backup(h: *const Embedded, out: *const u8, out_len: usize, err: *mut *mut u8, err_len: *mut usize) -> i32 {
    // SAFETY: by the contract.
    let e = unsafe { &*h };
    let r = guarded(|| {
        // SAFETY: by the contract.
        let out = unsafe { text(out, out_len, "the backup directory")? };
        e.admin().backup(out)
    });
    done(r, err, err_len)
}

/// # Safety
/// `backup` and `dir` valid for their lengths; `err` and `err_len` writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_embedded_restore(
    backup: *const u8,
    backup_len: usize,
    dir: *const u8,
    dir_len: usize,
    err: *mut *mut u8,
    err_len: *mut usize,
) -> i32 {
    let r = guarded(|| {
        // SAFETY: by the contract.
        let (backup, dir) = unsafe { (text(backup, backup_len, "the backup directory")?, text(dir, dir_len, "the directory")?) };
        Embedded::restore_backup(backup, dir)
    });
    done(r, err, err_len)
}

/// Returns 0 when the history was released, 1 when nothing may be released yet (`*out` says
/// why), -1 on a failure (`*out` is the message).
///
/// # Safety
/// `h` as above; `out` and `out_len` writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_embedded_release_history(h: *const Embedded, out: *mut *mut u8, out_len: *mut usize) -> i32 {
    // SAFETY: by the contract.
    let e = unsafe { &*h };
    match guarded(|| e.admin().release_history()) {
        Ok(None) => 0,
        Ok(Some(why)) => {
            give(why.into_bytes(), out, out_len);
            1
        }
        Err(m) => {
            give(m.into_bytes(), out, out_len);
            -1
        }
    }
}

/// # Safety
/// `h` from [`oliviadb_embedded_open`], not closed; `out` and `out_len` writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_embedded_fresh_tenant(h: *const Embedded, out: *mut *mut u8, out_len: *mut usize) -> i32 {
    // SAFETY: by the contract.
    let e = unsafe { &*h };
    match catch_unwind(AssertUnwindSafe(|| e.fresh_tenant_name())) {
        Ok(t) => {
            give(t.into_bytes(), out, out_len);
            0
        }
        Err(p) => {
            give(panic_text(p).into_bytes(), out, out_len);
            -1
        }
    }
}

/// The HTTP status and body of a request; a closed database and a forked child are failures
/// of the call, not answers.
fn answer(r: Result<(u16, Value), Problem>) -> Result<(u16, Value), String> {
    match r {
        Ok(a) => Ok(a),
        Err(p) if matches!(p.kind, "embedded-closed" | "embedded-forked") => Err(p.detail),
        Err(p) => Ok((p.status, p.json())),
    }
}

/// # Safety
/// `h` as above; every pointer valid for its length; `status`, `out`, `out_len` writable.
#[allow(clippy::too_many_arguments)]
unsafe fn request(
    admin: bool,
    h: *const Embedded,
    tenant: *const u8,
    tenant_len: usize,
    principal: *const u8,
    principal_len: usize,
    method: *const u8,
    method_len: usize,
    path: *const u8,
    path_len: usize,
    body: *const u8,
    body_len: usize,
    status: *mut u16,
    out: *mut *mut u8,
    out_len: *mut usize,
) -> i32 {
    // SAFETY: by the contract.
    // Text that is not UTF-8 is refused by name (it used to become an empty string, and a body then
    // answered "unexpected end", OliviaDB/oliviadb#623).
    let args = unsafe {
        (|| {
            Ok::<_, String>((
                text(tenant, tenant_len, "the tenant")?,
                text(principal, principal_len, "the principal")?,
                text(method, method_len, "the method")?,
                text(path, path_len, "the path")?,
                text(body, body_len, "the request body")?,
            ))
        })()
    };
    let (tenant, principal, method, path, body) = match args {
        Ok(a) => a,
        Err(m) => {
            give(m.into_bytes(), out, out_len);
            return -1;
        }
    };
    // SAFETY: by the contract.
    let e = unsafe { &*h };
    let r = catch_unwind(AssertUnwindSafe(|| {
        let v = if body.is_empty() { Ok(Value::Null) } else { serde_json::from_str::<Value>(body) };
        let v = v.map_err(|x| format!("the request body is not JSON: {x}"))?;
        let session: Session<'_> = if admin { e.admin().session(tenant, principal) } else { e.session(tenant, principal) };
        answer(session.request_status(method, path, v))
    }));
    match r {
        Ok(Ok((st, v))) => {
            // SAFETY: writable by the contract.
            unsafe { *status = st };
            give(v.to_string().into_bytes(), out, out_len);
            0
        }
        Ok(Err(m)) => {
            give(m.into_bytes(), out, out_len);
            -1
        }
        Err(p) => {
            give(panic_text(p).into_bytes(), out, out_len);
            -1
        }
    }
}

/// One request as `principal` of `tenant`.
///
/// # Safety
/// `h` as above; every pointer valid for its length; `status`, `out`, `out_len` writable.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn oliviadb_embedded_request(
    h: *const Embedded,
    tenant: *const u8,
    tenant_len: usize,
    principal: *const u8,
    principal_len: usize,
    method: *const u8,
    method_len: usize,
    path: *const u8,
    path_len: usize,
    body: *const u8,
    body_len: usize,
    status: *mut u16,
    out: *mut *mut u8,
    out_len: *mut usize,
) -> i32 {
    // SAFETY: by the contract.
    unsafe { request(false, h, tenant, tenant_len, principal, principal_len, method, method_len, path, path_len, body, body_len, status, out, out_len) }
}

/// [`oliviadb_embedded_request`] as an administrator.
///
/// # Safety
/// `h` as above; every pointer valid for its length; `status`, `out`, `out_len` writable.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn oliviadb_embedded_admin_request(
    h: *const Embedded,
    tenant: *const u8,
    tenant_len: usize,
    principal: *const u8,
    principal_len: usize,
    method: *const u8,
    method_len: usize,
    path: *const u8,
    path_len: usize,
    body: *const u8,
    body_len: usize,
    status: *mut u16,
    out: *mut *mut u8,
    out_len: *mut usize,
) -> i32 {
    // SAFETY: by the contract.
    unsafe { request(true, h, tenant, tenant_len, principal, principal_len, method, method_len, path, path_len, body, body_len, status, out, out_len) }
}

/// # Safety
/// As [`oliviadb_embedded_request`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_embedded_load_ndjson(
    h: *const Embedded,
    tenant: *const u8,
    tenant_len: usize,
    principal: *const u8,
    principal_len: usize,
    body: *const u8,
    body_len: usize,
    out: *mut *mut u8,
    out_len: *mut usize,
) -> i64 {
    // SAFETY: by the contract.
    let args = unsafe {
        (|| {
            Ok::<_, String>((
                text(tenant, tenant_len, "the tenant")?,
                text(principal, principal_len, "the principal")?,
                text(body, body_len, "the NDJSON text")?,
            ))
        })()
    };
    let (tenant, principal, body) = match args {
        Ok(a) => a,
        Err(m) => {
            give(m.into_bytes(), out, out_len);
            return -1;
        }
    };
    // SAFETY: by the contract.
    let e = unsafe { &*h };
    match catch_unwind(AssertUnwindSafe(|| e.session(tenant, principal).load_ndjson(body))) {
        Ok(Ok(n)) => n as i64,
        Ok(Err(m)) => {
            give(m.into_bytes(), out, out_len);
            -1
        }
        Err(p) => {
            give(panic_text(p).into_bytes(), out, out_len);
            -1
        }
    }
}

/// # Safety
/// `buf` and `len` as a returned buffer's.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_embedded_free(buf: *mut u8, len: usize) {
    if !buf.is_null() {
        // SAFETY: the buffer came from `give`: a boxed slice of this length.
        drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(buf, len)) });
    }
}

/// # Safety
/// `h` from [`oliviadb_embedded_open`]; not used afterwards.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_embedded_close(h: *mut Embedded) {
    if !h.is_null() {
        // SAFETY: by the contract.
        drop(unsafe { Box::from_raw(h) });
    }
}

pub mod registry {
    //! Handles for the JNI and N-API bindings: a number for each open store, never reused. A
    //! number that was never given out or is closed is refused (`None`) instead of being used as a
    //! pointer, so a stale or forged handle of a Java or JavaScript program cannot reach freed memory;
    //! a close waits for the calls in progress on the handle (security review 2026-12-04, SEC-10).

    use super::{Embedded, oliviadb_embedded_close};
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicI64, Ordering};
    use std::sync::{Arc, Mutex, OnceLock, RwLock};

    type Slot = Arc<RwLock<Option<usize>>>;

    fn table() -> &'static Mutex<HashMap<i64, Slot>> {
        static T: OnceLock<Mutex<HashMap<i64, Slot>>> = OnceLock::new();
        T.get_or_init(|| Mutex::new(HashMap::new()))
    }

    static NEXT: AtomicI64 = AtomicI64::new(1);

    /// A handle for the store at `ptr` (0 for a null pointer: the C ABI's failure).
    pub fn add(ptr: *mut Embedded) -> i64 {
        if ptr.is_null() {
            return 0;
        }
        let h = NEXT.fetch_add(1, Ordering::Relaxed);
        table().lock().unwrap().insert(h, Arc::new(RwLock::new(Some(ptr as usize))));
        h
    }

    /// Runs `f` on the store of `h`; `None` when `h` is unknown or closed.
    pub fn with<T>(h: i64, f: impl FnOnce(*const Embedded) -> T) -> Option<T> {
        let slot = table().lock().unwrap().get(&h).cloned()?;
        let g = slot.read().unwrap();
        g.map(|p| f(p as *const Embedded))
    }

    /// [`close`] that reports what the close could not do (a database on disk whose files could
    /// not be left in order).
    pub fn shutdown(h: i64) -> Result<(), String> {
        let slot = table().lock().unwrap().get(&h).cloned();
        let Some(slot) = slot else { return Ok(()) };
        let r = {
            let g = slot.read().unwrap();
            // SAFETY: the pointer is open while its slot holds it and this read lock is held.
            g.map_or(Ok(()), |p| super::guarded(|| unsafe { &*(p as *const Embedded) }.close()))
        };
        close(h);
        r
    }

    /// Closes the store of `h` once no call uses it; false when it was not open (closing twice does nothing).
    pub fn close(h: i64) -> bool {
        let Some(slot) = table().lock().unwrap().remove(&h) else { return false };
        let mut g = slot.write().unwrap();
        match g.take() {
            // SAFETY: the pointer came from `oliviadb_embedded_open`, and was taken out of its slot once.
            Some(p) => {
                unsafe { oliviadb_embedded_close(p as *mut Embedded) };
                true
            }
            None => false,
        }
    }
}
