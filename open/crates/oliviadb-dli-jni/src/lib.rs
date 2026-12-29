// SPDX-License-Identifier: Apache-2.0
//! JNI binding of the DL/I C ABI for the Java DL/I API (`com.oliviadb.dli.jni.Native`). Thin on
//! purpose: each native method is one C ABI call; no DL/I logic lives here. Java byte
//! arrays are copied in and out around a call (the program's storage stays on the Java
//! side, as a COBOL runtime keeps its own).
//!
//! Handles are opaque numbers, not the C ABI's pointers ([`handles`]; security review
//! 2026-12-04, SEC-10): a number that was never given out, one of the other kind (a program
//! for a system), or one already closed is refused with -1 (0 for a new handle, null for a
//! string) and `lastError` says why; closing twice does nothing the second time; a close waits
//! for the calls in progress on that handle, so none of them runs on freed memory.

use jni::errors::ThrowRuntimeExAndDefault;
use jni::objects::{IntoAuto as _, JByteArray, JClass, JIntArray, JLongArray, JObjectArray, JString};
use jni::sys::{jboolean, jint, jlong};
use jni::{Env, EnvUnowned};
use oliviadb_dli_ffi::*;
use std::ffi::{CStr, CString, c_char, c_int, c_void};

pub mod handles {
    //! The registry of the handles given to Java: a number for each system or program, the
    //! C ABI pointer behind it, and how many calls use it now.

    use std::collections::HashMap;
    use std::sync::atomic::{AtomicI64, Ordering};
    use std::sync::{Arc, Condvar, Mutex, OnceLock};

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Kind {
        System,
        Program,
    }

    struct Entry {
        kind: Kind,
        ptr: usize,
        /// Calls in progress, and whether the handle is closed.
        state: Mutex<(usize, bool)>,
        idle: Condvar,
    }

    fn table() -> &'static Mutex<HashMap<i64, Arc<Entry>>> {
        static T: OnceLock<Mutex<HashMap<i64, Arc<Entry>>>> = OnceLock::new();
        T.get_or_init(|| Mutex::new(HashMap::new()))
    }

    /// Numbers are never reused, so a stale one cannot name a newer object.
    static NEXT: AtomicI64 = AtomicI64::new(1);

    /// A handle for `ptr` (0 for a null pointer: the C ABI's failure).
    pub fn add(kind: Kind, ptr: usize) -> i64 {
        if ptr == 0 {
            return 0;
        }
        let h = NEXT.fetch_add(1, Ordering::Relaxed);
        table().lock().unwrap().insert(h, Arc::new(Entry { kind, ptr, state: Mutex::new((0, false)), idle: Condvar::new() }));
        h
    }

    /// The use of one handle by one call: the pointer stays valid while it lives.
    pub struct Use(Arc<Entry>);

    impl Use {
        pub fn ptr(&self) -> usize {
            self.0.ptr
        }
    }

    impl Drop for Use {
        fn drop(&mut self) {
            let mut s = self.0.state.lock().unwrap();
            s.0 -= 1;
            if s.0 == 0 {
                self.0.idle.notify_all();
            }
        }
    }

    fn refuse(h: i64, kind: Kind, why: &str) {
        oliviadb_dli_ffi::set_last_error(&format!("invalid {} handle {h}: {why}", if kind == Kind::System { "system" } else { "program" }));
    }

    /// The pointer behind `h`, for one call, or `None` (and `lastError` set) for a handle
    /// that was never given out, is of the other kind, or is closed.
    pub fn get(h: i64, kind: Kind) -> Option<Use> {
        let e = table().lock().unwrap().get(&h).cloned();
        let Some(e) = e else {
            refuse(h, kind, "unknown or closed");
            return None;
        };
        if e.kind != kind {
            refuse(h, kind, "a handle of another kind");
            return None;
        }
        let mut s = e.state.lock().unwrap();
        if s.1 {
            drop(s);
            refuse(h, kind, "closed");
            return None;
        }
        s.0 += 1;
        drop(s);
        Some(Use(e))
    }

    /// Closes `h` with `free` once no call uses it; `None` when it was not open (closing twice
    /// is harmless).
    pub fn close<T>(h: i64, kind: Kind, free: impl FnOnce(usize) -> T) -> Option<T> {
        let e = {
            let mut t = table().lock().unwrap();
            match t.get(&h) {
                Some(e) if e.kind == kind => t.remove(&h),
                _ => None,
            }
        }?;
        let mut s = e.state.lock().unwrap();
        s.1 = true;
        while s.0 > 0 {
            s = e.idle.wait(s).unwrap();
        }
        drop(s);
        Some(free(e.ptr))
    }
}

use handles::Kind;

/// Runs `f` with the caller's JNI environment (jni's `with_env`). A JNI operation that fails
/// inside `f` gives the method's error value (-1, 0 or null, as before), decided by `f`; a
/// panic becomes a Java `RuntimeException` instead of unwinding into the JVM.
fn with<'l, T: Default>(e: &mut EnvUnowned<'l>, f: impl FnOnce(&mut Env<'l>) -> T) -> T {
    e.with_env(|env| Ok::<T, jni::errors::Error>(f(env))).resolve::<ThrowRuntimeExAndDefault>()
}

fn cstr(env: &Env, s: &JString) -> Option<CString> {
    CString::new(s.try_to_string(env).ok()?).ok()
}

fn jstr<'l>(env: &mut Env<'l>, p: *const c_char) -> JString<'l> {
    if p.is_null() {
        return JString::default();
    }
    let s = unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
    JString::new(env, s).unwrap_or_default()
}

/// A Java byte array's contents (`None` when it cannot be read).
fn bytes(env: &Env, a: &JByteArray) -> Option<Vec<u8>> {
    env.convert_byte_array(a).ok()
}

/// Copies `v` back into the Java byte array `a` (false when that fails).
fn put(env: &Env, a: &JByteArray, v: &[u8]) -> bool {
    let v: Vec<i8> = v.iter().map(|&b| b as i8).collect();
    a.set_region(env, 0, &v).is_ok()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_abiVersion(_e: EnvUnowned, _c: JClass) -> jint {
    oliviadb_abi_version()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_lastError<'l>(mut e: EnvUnowned<'l>, _c: JClass<'l>) -> JString<'l> {
    let p = unsafe { oliviadb_last_error() };
    with(&mut e, |env| jstr(env, p))
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_open<'l>(mut e: EnvUnowned<'l>, _c: JClass<'l>, dir: JString<'l>, sync: jint) -> jlong {
    with(&mut e, |env| {
        let Some(d) = cstr(env, &dir) else { return 0 };
        handles::add(Kind::System, unsafe { oliviadb_open(d.as_ptr(), sync) } as usize)
    })
}

/// C ABI 14: `oliviadb_connect` (client mode).
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_connect<'l>(
    mut e: EnvUnowned<'l>,
    _c: JClass<'l>,
    address: JString<'l>,
    options: JString<'l>,
) -> jlong {
    with(&mut e, |env| {
        let Some(a) = cstr(env, &address) else { return 0 };
        let Some(o) = cstr(env, &options) else { return 0 };
        handles::add(Kind::System, unsafe { oliviadb_connect(a.as_ptr(), o.as_ptr()) } as usize)
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_isRemote(_e: EnvUnowned, _c: JClass, sys: jlong) -> jint {
    let Some(_use) = handles::get(sys, Kind::System) else { return -1 };
    let sys = _use.ptr() as jlong;
    unsafe { oliviadb_is_remote(sys as *const OliviaDbSystem) }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_outcome(_e: EnvUnowned, _c: JClass, sys: jlong) -> jint {
    let Some(_use) = handles::get(sys, Kind::System) else { return -1 };
    let sys = _use.ptr() as jlong;
    unsafe { oliviadb_outcome(sys as *mut OliviaDbSystem) }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_programOutcome(_e: EnvUnowned, _c: JClass, sys: jlong, program: jlong) -> jint {
    let Some(_use) = handles::get(sys, Kind::System) else { return -1 };
    let sys = _use.ptr() as jlong;
    unsafe { oliviadb_program_outcome(sys as *mut OliviaDbSystem, program as u64) }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_close(_e: EnvUnowned, _c: JClass, sys: jlong) {
    handles::close(sys, Kind::System, |p| unsafe { oliviadb_close(p as *mut OliviaDbSystem) });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_define<'l>(mut e: EnvUnowned<'l>, _c: JClass<'l>, sys: jlong, src: JString<'l>) -> jint {
    let Some(_use) = handles::get(sys, Kind::System) else { return -1 };
    let sys = _use.ptr() as jlong;
    with(&mut e, |env| {
        let Some(s) = cstr(env, &src) else { return -1 };
        unsafe { oliviadb_define(sys as *mut OliviaDbSystem, s.as_ptr(), s.as_bytes().len()) }
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_loadLibrary<'l>(mut e: EnvUnowned<'l>, _c: JClass<'l>, sys: jlong, dir: JString<'l>) -> jint {
    let Some(_use) = handles::get(sys, Kind::System) else { return -1 };
    let sys = _use.ptr() as jlong;
    with(&mut e, |env| {
        let Some(d) = cstr(env, &dir) else { return -1 };
        unsafe { oliviadb_load_library(sys as *mut OliviaDbSystem, d.as_ptr()) }
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_mapDatabase<'l>(
    mut e: EnvUnowned<'l>,
    _c: JClass<'l>,
    sys: jlong,
    dbd: JString<'l>,
    path: JString<'l>,
) -> jint {
    let Some(_use) = handles::get(sys, Kind::System) else { return -1 };
    let sys = _use.ptr() as jlong;
    with(&mut e, |env| {
        let (Some(d), Some(p)) = (cstr(env, &dbd), cstr(env, &path)) else { return -1 };
        unsafe { oliviadb_map_database(sys as *mut OliviaDbSystem, d.as_ptr(), p.as_ptr()) }
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_setDd<'l>(
    mut e: EnvUnowned<'l>,
    _c: JClass<'l>,
    sys: jlong,
    dd: JString<'l>,
    dataset: JString<'l>,
) -> jint {
    let Some(_use) = handles::get(sys, Kind::System) else { return -1 };
    let sys = _use.ptr() as jlong;
    with(&mut e, |env| {
        let Some(d) = cstr(env, &dd) else { return -1 };
        // A null data set makes the DD a dummy.
        let ds = if dataset.is_null() {
            None
        } else {
            let Some(v) = cstr(env, &dataset) else { return -1 };
            Some(v)
        };
        unsafe { oliviadb_set_dd(sys as *mut OliviaDbSystem, d.as_ptr(), ds.as_ref().map_or(std::ptr::null(), |v| v.as_ptr())) }
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_datasetWriteV<'l>(
    mut e: EnvUnowned<'l>,
    _c: JClass<'l>,
    sys: jlong,
    name: JString<'l>,
    data: JByteArray<'l>,
) -> jint {
    let Some(_use) = handles::get(sys, Kind::System) else { return -1 };
    let sys = _use.ptr() as jlong;
    with(&mut e, |env| {
        let (Some(n), Some(d)) = (cstr(env, &name), bytes(env, &data)) else { return -1 };
        unsafe { oliviadb_dataset_write_v(sys as *mut OliviaDbSystem, n.as_ptr(), d.as_ptr().cast(), d.len()) }
    })
}

/// The bytes the data set's records take in RDW form, or -1; they are copied into `buf` when
/// it holds them all.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_datasetReadV<'l>(
    mut e: EnvUnowned<'l>,
    _c: JClass<'l>,
    sys: jlong,
    name: JString<'l>,
    buf: JByteArray<'l>,
) -> jlong {
    let Some(_use) = handles::get(sys, Kind::System) else { return -1 };
    let sys = _use.ptr() as jlong;
    with(&mut e, |env| {
        let Some(n) = cstr(env, &name) else { return -1 };
        let Ok(len) = buf.len(env) else { return -1 };
        let mut out = vec![0u8; len];
        let need = unsafe { oliviadb_dataset_read_v(sys as *mut OliviaDbSystem, n.as_ptr(), out.as_mut_ptr().cast(), out.len()) };
        if need >= 0 && need as usize <= len && !put(env, &buf, &out[..need as usize]) {
            return -1;
        }
        need
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_definePartitions<'l>(
    mut e: EnvUnowned<'l>,
    _c: JClass<'l>,
    sys: jlong,
    text: JString<'l>,
    rt: jint,
) -> jint {
    let Some(_use) = handles::get(sys, Kind::System) else { return -1 };
    let sys = _use.ptr() as jlong;
    with(&mut e, |env| {
        let Some(t) = cstr(env, &text) else { return -1 };
        unsafe { oliviadb_define_partitions(sys as *mut OliviaDbSystem, t.as_ptr(), rt) }
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_schedule<'l>(mut e: EnvUnowned<'l>, _c: JClass<'l>, sys: jlong, psb: JString<'l>, rt: jint) -> jlong {
    let Some(_use) = handles::get(sys, Kind::System) else { return 0 };
    let sys = _use.ptr() as jlong;
    with(&mut e, |env| {
        let Some(p) = cstr(env, &psb) else { return 0 };
        handles::add(Kind::Program, unsafe { oliviadb_schedule(sys as *mut OliviaDbSystem, p.as_ptr(), rt) } as usize)
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_scheduleBatch<'l>(
    mut e: EnvUnowned<'l>,
    _c: JClass<'l>,
    sys: jlong,
    psb: JString<'l>,
    rt: jint,
    bko: jboolean,
    disk_log: jboolean,
) -> jlong {
    let Some(_use) = handles::get(sys, Kind::System) else { return 0 };
    let sys = _use.ptr() as jlong;
    with(&mut e, |env| {
        let Some(p) = cstr(env, &psb) else { return 0 };
        handles::add(Kind::Program, unsafe { oliviadb_schedule_batch(sys as *mut OliviaDbSystem, p.as_ptr(), rt, bko as c_int, disk_log as c_int) } as usize)
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_scheduleAt<'l>(
    mut e: EnvUnowned<'l>,
    _c: JClass<'l>,
    sys: jlong,
    psb: JString<'l>,
    rt: jint,
    version: jlong,
) -> jlong {
    let Some(_use) = handles::get(sys, Kind::System) else { return 0 };
    let sys = _use.ptr() as jlong;
    with(&mut e, |env| {
        let Some(p) = cstr(env, &psb) else { return 0 };
        handles::add(Kind::Program, unsafe { oliviadb_schedule_at(sys as *mut OliviaDbSystem, p.as_ptr(), rt, version as u64) } as usize)
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_pcbCount(_e: EnvUnowned, _c: JClass, prog: jlong) -> jint {
    let Some(_use) = handles::get(prog, Kind::Program) else { return -1 };
    let prog = _use.ptr() as jlong;
    unsafe { oliviadb_pcb_count(prog as *const OliviaDbProgram) }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_maskLen(_e: EnvUnowned, _c: JClass, prog: jlong, i: jint) -> jint {
    let Some(_use) = handles::get(prog, Kind::Program) else { return -1 };
    let prog = _use.ptr() as jlong;
    unsafe { oliviadb_mask_len(prog as *const OliviaDbProgram, i) as jint }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_programId(_e: EnvUnowned, _c: JClass, prog: jlong) -> jlong {
    let Some(_use) = handles::get(prog, Kind::Program) else { return 0 };
    let prog = _use.ptr() as jlong;
    unsafe { oliviadb_program_id(prog as *const OliviaDbProgram) as jlong }
}

/// The number of programs that block the program's waiting call, the first of them in `out`;
/// -1 on error.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_waitingFor<'l>(mut e: EnvUnowned<'l>, _c: JClass<'l>, prog: jlong, out: JLongArray<'l>) -> jint {
    let Some(_use) = handles::get(prog, Kind::Program) else { return -1 };
    let prog = _use.ptr() as jlong;
    with(&mut e, |env| {
        let Ok(room) = out.len(env) else { return -1 };
        let mut ids = vec![0u64; room];
        let n = unsafe { oliviadb_waiting_for(prog as *const OliviaDbProgram, ids.as_mut_ptr(), c_int::try_from(room).unwrap_or(c_int::MAX)) };
        let found: Vec<i64> = ids.iter().take(usize::try_from(n).unwrap_or(0)).map(|&i| i as i64).collect();
        if out.set_region(env, 0, &found).is_err() { -1 } else { n }
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_ioSize(_e: EnvUnowned, _c: JClass, prog: jlong, i: jint) -> jint {
    let Some(_use) = handles::get(prog, Kind::Program) else { return -1 };
    let prog = _use.ptr() as jlong;
    unsafe { oliviadb_io_size(prog as *const OliviaDbProgram, i) as jint }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_maskInit<'l>(
    mut e: EnvUnowned<'l>,
    _c: JClass<'l>,
    prog: jlong,
    i: jint,
    mask: JByteArray<'l>,
) -> jint {
    let Some(_use) = handles::get(prog, Kind::Program) else { return -1 };
    let prog = _use.ptr() as jlong;
    with(&mut e, |env| {
        let Some(mut m) = bytes(env, &mask) else { return -1 };
        let rc = unsafe { oliviadb_mask_init(prog as *const OliviaDbProgram, i, m.as_mut_ptr() as *mut c_void, m.len()) };
        if !put(env, &mask, &m) {
            return -1;
        }
        rc
    })
}

/// One DL/I call: the function code, the PCB's mask and the arguments after the PCB are
/// Java byte arrays (copied in, and back after the call: the call may write any of them).
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_call<'l>(
    mut e: EnvUnowned<'l>,
    _c: JClass<'l>,
    prog: jlong,
    pcb: jint,
    func: JByteArray<'l>,
    mask: JByteArray<'l>,
    args: JObjectArray<'l, JByteArray<'l>>,
) -> jint {
    let Some(_use) = handles::get(prog, Kind::Program) else { return -1 };
    let prog = _use.ptr() as jlong;
    with(&mut e, |env| {
        let Some(f) = bytes(env, &func) else { return -1 };
        let Some(mut m) = bytes(env, &mask) else { return -1 };
        let Ok(n) = args.len(env) else { return -1 };
        let mut arrays = vec![];
        let mut bufs: Vec<Vec<u8>> = vec![];
        for k in 0..n {
            let Ok(a) = args.get_element(env, k) else { return -1 };
            let Some(b) = bytes(env, &a) else { return -1 };
            arrays.push(a);
            bufs.push(b);
        }
        let hargs: Vec<OliviaDbArg> = bufs.iter_mut().map(|b| OliviaDbArg { ptr: b.as_mut_ptr() as *mut c_void, len: b.len() }).collect();
        let rc = unsafe {
            oliviadb_call(
                prog as *mut OliviaDbProgram,
                pcb,
                f.as_ptr() as *const c_void,
                m.as_mut_ptr() as *mut c_void,
                m.len(),
                hargs.as_ptr(),
                hargs.len() as i32,
            )
        };
        if !put(env, &mask, &m) {
            return -1;
        }
        for (a, b) in arrays.iter().zip(bufs.iter()) {
            if !put(env, a, b) {
                return -1;
            }
        }
        rc
    })
}

/// One remote group. Validate output buffer sizes before attempting any call.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_callGroup<'l>(
    mut e: EnvUnowned<'l>,
    _c: JClass<'l>,
    prog: jlong,
    pcb: jint,
    funcs: JByteArray<'l>,
    mask: JByteArray<'l>,
    args: JObjectArray<'l, JObjectArray<'l, JByteArray<'l>>>,
    statuses: JIntArray<'l>,
    masks: JObjectArray<'l, JByteArray<'l>>,
) -> jint {
    group(&mut e, prog, pcb, funcs, mask, args, statuses, masks, None)
}

/// One remote group closed by a commit point in the same request (C ABI 18,
/// spec/dli-programs.md 3.7). `committed` has one element: 1 when the commit point was made.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_callGroupSync<'l>(
    mut e: EnvUnowned<'l>,
    _c: JClass<'l>,
    prog: jlong,
    pcb: jint,
    funcs: JByteArray<'l>,
    mask: JByteArray<'l>,
    args: JObjectArray<'l, JObjectArray<'l, JByteArray<'l>>>,
    statuses: JIntArray<'l>,
    masks: JObjectArray<'l, JByteArray<'l>>,
    committed: JIntArray<'l>,
) -> jint {
    group(&mut e, prog, pcb, funcs, mask, args, statuses, masks, Some(committed))
}

#[allow(clippy::too_many_arguments)]
fn group<'l>(
    e: &mut EnvUnowned<'l>,
    prog: jlong,
    pcb: jint,
    funcs: JByteArray<'l>,
    mask: JByteArray<'l>,
    args: JObjectArray<'l, JObjectArray<'l, JByteArray<'l>>>,
    statuses: JIntArray<'l>,
    masks: JObjectArray<'l, JByteArray<'l>>,
    committed: Option<JIntArray<'l>>,
) -> jint {
    let Some(guard) = handles::get(prog, Kind::Program) else { return -1 };
    with(e, |env| {
        let (Ok(n), Some(f), Some(mut m)) = (args.len(env), bytes(env, &funcs), bytes(env, &mask)) else { return -1 };
        let n_call = n;
        if !(1..=4096).contains(&n_call)
            || f.len() != 4 * n_call
            || statuses.len(env).ok() != Some(n)
            || masks.len(env).ok() != Some(n)
            || committed.as_ref().is_some_and(|c| c.len(env).ok() != Some(1))
        {
            set_last_error("callGroup: bad array length");
            return -1;
        }
        let mut calls = Vec::with_capacity(n_call);
        for (i, &code) in f.as_chunks::<4>().0.iter().enumerate() {
            let Ok(a) = args.get_element(env, i) else { return -1 };
            let a = a.auto();
            let Ok(out) = masks.get_element(env, i) else { return -1 };
            let out = out.auto();
            let Ok(k) = a.len(env) else { return -1 };
            if !(1..=64).contains(&k) || out.len(env).ok() != Some(m.len()) {
                set_last_error("callGroup: bad area count or result mask size");
                return -1;
            }
            let mut areas = Vec::with_capacity(k);
            for j in 0..k {
                let Ok(area) = a.get_element(env, j) else { return -1 };
                let area = area.auto();
                let Some(b) = bytes(env, &area) else { return -1 };
                areas.push(b);
            }
            calls.push(GroupCall { func: code, areas });
        }
        let p = unsafe { &mut *(guard.ptr() as *mut OliviaDbProgram) };
        let (results, done) = if committed.is_some() {
            match call_group_sync(p, pcb as usize, &mut m, &mut calls) {
                Ok(r) => r,
                Err(code) => return code,
            }
        } else {
            match call_group(p, pcb as usize, &mut m, &mut calls) {
                Ok(r) => (r, false),
                Err(code) => return code,
            }
        };
        let codes: Vec<_> = results.iter().map(|r| r.rc).collect();
        if !put(env, &mask, &m) || statuses.set_region(env, 0, &codes).is_err() {
            return -1;
        }
        if let Some(c) = &committed
            && c.set_region(env, 0, &[i32::from(done)]).is_err()
        {
            return -1;
        }
        for (i, (res, call)) in results.iter().zip(calls).enumerate() {
            let Ok(a) = args.get_element(env, i) else { return -1 };
            let a = a.auto();
            let Ok(io) = a.get_element(env, 0) else { return -1 };
            let io = io.auto();
            let Ok(out) = masks.get_element(env, i) else { return -1 };
            let out = out.auto();
            if !put(env, &io, &call.areas[0]) || !put(env, &out, &res.mask) {
                return -1;
            }
        }
        results.len() as jint
    })
}

/// Independent reads through distinct database PCBs in one request (C ABI 19,
/// spec/dli-programs.md 3.8). `pcbs[i]`, `funcs[4i..4i+4]`, `masks[i]` (the PCB's mask, updated
/// in place) and `args[i]` (the call's areas, the first the I/O area, updated in place) describe
/// member i; `statuses[i]` gets its return code. Returns the number of members answered (fewer
/// than sent when the request stopped early) or a negative code.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_callReads<'l>(
    mut e: EnvUnowned<'l>,
    _c: JClass<'l>,
    prog: jlong,
    pcbs: JIntArray<'l>,
    funcs: JByteArray<'l>,
    masks: JObjectArray<'l, JByteArray<'l>>,
    args: JObjectArray<'l, JObjectArray<'l, JByteArray<'l>>>,
    statuses: JIntArray<'l>,
) -> jint {
    let Some(guard) = handles::get(prog, Kind::Program) else { return -1 };
    with(&mut e, |env| {
        let (Ok(n), Some(f)) = (pcbs.len(env), bytes(env, &funcs)) else { return -1 };
        if !(2..=64).contains(&n) || f.len() != 4 * n || masks.len(env).ok() != Some(n) || args.len(env).ok() != Some(n) || statuses.len(env).ok() != Some(n) {
            set_last_error("callReads: bad array length");
            return -1;
        }
        let mut ids = vec![0i32; n];
        if pcbs.get_region(env, 0, &mut ids).is_err() {
            return -1;
        }
        let mut calls = Vec::with_capacity(n);
        for (i, &code) in f.as_chunks::<4>().0.iter().enumerate() {
            let Ok(m) = masks.get_element(env, i) else { return -1 };
            let m = m.auto();
            let Some(mask) = bytes(env, &m) else { return -1 };
            let Ok(a) = args.get_element(env, i) else { return -1 };
            let a = a.auto();
            let Ok(k) = a.len(env) else { return -1 };
            if !(1..=64).contains(&k) || ids[i] < 1 {
                set_last_error("callReads: bad area count or PCB number");
                return -1;
            }
            let mut areas = Vec::with_capacity(k);
            for j in 0..k {
                let Ok(area) = a.get_element(env, j) else { return -1 };
                let area = area.auto();
                let Some(b) = bytes(env, &area) else { return -1 };
                areas.push(b);
            }
            calls.push(ReadCall { pcb: ids[i] as usize, func: code, mask, areas });
        }
        let p = unsafe { &mut *(guard.ptr() as *mut OliviaDbProgram) };
        let results = match call_reads(p, &mut calls) {
            Ok(r) => r,
            Err(code) => return code,
        };
        let codes: Vec<_> = results.iter().map(|r| r.rc).collect();
        if statuses.set_region(env, 0, &codes).is_err() {
            return -1;
        }
        for (i, call) in calls.iter().enumerate().take(results.len()) {
            let Ok(m) = masks.get_element(env, i) else { return -1 };
            let m = m.auto();
            let Ok(a) = args.get_element(env, i) else { return -1 };
            let a = a.auto();
            let Ok(io) = a.get_element(env, 0) else { return -1 };
            let io = io.auto();
            if !put(env, &m, &call.mask) || !put(env, &io, &call.areas[0]) {
                return -1;
            }
        }
        results.len() as jint
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_sync(_e: EnvUnowned, _c: JClass, prog: jlong) -> jint {
    let Some(_use) = handles::get(prog, Kind::Program) else { return -1 };
    let prog = _use.ptr() as jlong;
    unsafe { oliviadb_sync(prog as *mut OliviaDbProgram) }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_backout(_e: EnvUnowned, _c: JClass, prog: jlong) -> jint {
    let Some(_use) = handles::get(prog, Kind::Program) else { return -1 };
    let prog = _use.ptr() as jlong;
    unsafe { oliviadb_backout(prog as *mut OliviaDbProgram) }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_terminate(_e: EnvUnowned, _c: JClass, prog: jlong) -> jint {
    handles::close(prog, Kind::Program, |p| unsafe { oliviadb_terminate(p as *mut OliviaDbProgram) }).unwrap_or(-1)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_abort(_e: EnvUnowned, _c: JClass, prog: jlong) {
    handles::close(prog, Kind::Program, |p| unsafe { oliviadb_abort(p as *mut OliviaDbProgram) });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_abendCode<'l>(mut e: EnvUnowned<'l>, _c: JClass<'l>, prog: jlong) -> JString<'l> {
    let Some(_use) = handles::get(prog, Kind::Program) else { return JString::default() };
    let prog = _use.ptr() as jlong;
    let p = unsafe { oliviadb_abend_code(prog as *const OliviaDbProgram) };
    with(&mut e, |env| jstr(env, p))
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_setOnline(_e: EnvUnowned, _c: JClass, sys: jlong, on: jint) -> jint {
    let Some(_use) = handles::get(sys, Kind::System) else { return -1 };
    let sys = _use.ptr() as jlong;
    unsafe { oliviadb_set_online(sys as *mut OliviaDbSystem, on) }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_versionAt<'l>(
    mut e: EnvUnowned<'l>,
    _c: JClass<'l>,
    sys: jlong,
    dbd: JString<'l>,
    time: jlong,
) -> jlong {
    let Some(_use) = handles::get(sys, Kind::System) else { return -1 };
    let sys = _use.ptr() as jlong;
    with(&mut e, |env| {
        let Some(d) = cstr(env, &dbd) else { return -1 };
        let mut v: u64 = 0;
        match unsafe { oliviadb_version_at(sys as *mut OliviaDbSystem, d.as_ptr(), time as u64, &mut v) } {
            1 => v as jlong,
            0 => 0,
            _ => -1,
        }
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_setHaldbControl<'l>(mut e: EnvUnowned<'l>, _c: JClass<'l>, sys: jlong, text: JString<'l>) -> jint {
    let Some(_use) = handles::get(sys, Kind::System) else { return -1 };
    let sys = _use.ptr() as jlong;
    with(&mut e, |env| {
        let Some(t) = cstr(env, &text) else { return -1 };
        unsafe { oliviadb_set_haldb_control(sys as *mut OliviaDbSystem, t.as_ptr()) }
    })
}

/// C ABI 15: `oliviadb_register_olvhash1` (OliviaDB's own randomizing module under `name`).
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_registerOlvhash1<'l>(mut e: EnvUnowned<'l>, _c: JClass<'l>, sys: jlong, name: JString<'l>) -> jint {
    let Some(_use) = handles::get(sys, Kind::System) else { return -1 };
    let sys = _use.ptr() as jlong;
    with(&mut e, |env| {
        let Some(n) = cstr(env, &name) else { return -1 };
        unsafe { oliviadb_register_olvhash1(sys as *mut OliviaDbSystem, n.as_ptr()) }
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_registerLayout<'l>(
    mut e: EnvUnowned<'l>,
    _c: JClass<'l>,
    sys: jlong,
    dbd: JString<'l>,
    json: JString<'l>,
) -> jlong {
    let Some(_use) = handles::get(sys, Kind::System) else { return -1 };
    let sys = _use.ptr() as jlong;
    with(&mut e, |env| {
        let (Some(d), Some(j)) = (cstr(env, &dbd), cstr(env, &json)) else { return -1 };
        unsafe { oliviadb_register_layout(sys as *mut OliviaDbSystem, d.as_ptr(), j.as_ptr(), j.as_bytes().len()) }
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_setSegmentLayout<'l>(
    mut e: EnvUnowned<'l>,
    _c: JClass<'l>,
    sys: jlong,
    program: JString<'l>,
    dbd: JString<'l>,
    seg: JString<'l>,
    number: jint,
) -> jint {
    let Some(_use) = handles::get(sys, Kind::System) else { return -1 };
    let sys = _use.ptr() as jlong;
    with(&mut e, |env| {
        let p = if program.is_null() { None } else { cstr(env, &program) };
        let (Some(d), Some(g)) = (cstr(env, &dbd), cstr(env, &seg)) else { return -1 };
        unsafe {
            oliviadb_set_segment_layout(sys as *mut OliviaDbSystem, p.as_ref().map_or(std::ptr::null(), |p| p.as_ptr()), d.as_ptr(), g.as_ptr(), number as u32)
        }
    })
}

/// C ABI 16: `oliviadb_call_layout`, a call site's layout (spec/dli-programs.md 3.5): the layout
/// of the I/O area of the program's next call through database PCB `pcb` (1: the PSB's first),
/// JSON with its source text; `variant` the REDEFINES variant (-1: none). In process and in
/// client mode alike. Returns the layout's local number, or -1 with `lastError`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_callLayout<'l>(
    mut e: EnvUnowned<'l>,
    _c: JClass<'l>,
    prog: jlong,
    pcb: jint,
    json: JString<'l>,
    variant: jint,
) -> jlong {
    let Some(_use) = handles::get(prog, Kind::Program) else { return -1 };
    let prog = _use.ptr() as jlong;
    with(&mut e, |env| {
        let Some(j) = cstr(env, &json) else { return -1 };
        unsafe { oliviadb_call_layout(prog as *mut OliviaDbProgram, pcb, j.as_ptr(), j.as_bytes().len(), variant) }
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_setLayoutRegistration(_e: EnvUnowned, _c: JClass, sys: jlong, allowed: jint) -> jint {
    let Some(_use) = handles::get(sys, Kind::System) else { return -1 };
    let sys = _use.ptr() as jlong;
    unsafe { oliviadb_set_layout_registration(sys as *mut OliviaDbSystem, allowed) }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_setProgramName<'l>(mut e: EnvUnowned<'l>, _c: JClass<'l>, prog: jlong, name: JString<'l>) -> jint {
    let Some(_use) = handles::get(prog, Kind::Program) else { return -1 };
    let prog = _use.ptr() as jlong;
    with(&mut e, |env| {
        let Some(n) = cstr(env, &name) else { return -1 };
        unsafe { oliviadb_set_program_name(prog as *mut OliviaDbProgram, n.as_ptr()) }
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_setWriteLayout<'l>(
    mut e: EnvUnowned<'l>,
    _c: JClass<'l>,
    prog: jlong,
    seg: JString<'l>,
    layout: jint,
    variant: jint,
) -> jint {
    let Some(_use) = handles::get(prog, Kind::Program) else { return -1 };
    let prog = _use.ptr() as jlong;
    with(&mut e, |env| {
        let Some(g) = cstr(env, &seg) else { return -1 };
        unsafe { oliviadb_set_write_layout(prog as *mut OliviaDbProgram, g.as_ptr(), layout as u32, variant) }
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_exportJson<'l>(
    mut e: EnvUnowned<'l>,
    _c: JClass<'l>,
    sys: jlong,
    dbd: JString<'l>,
    version: jlong,
    path: JString<'l>,
) -> jlong {
    let Some(_use) = handles::get(sys, Kind::System) else { return -1 };
    let sys = _use.ptr() as jlong;
    with(&mut e, |env| {
        let (Some(d), Some(p)) = (cstr(env, &dbd), cstr(env, &path)) else { return -1 };
        unsafe { oliviadb_export_json(sys as *mut OliviaDbSystem, d.as_ptr(), version as u64, p.as_ptr()) }
    })
}

/// C ABI 20, the replace-records call (or, with `checkOnly` non-zero, only the validation of
/// it): set database `dbd` to the segments given in hierarchic sequence, `segments[i]` the
/// segment's name and `images[i]` its image, as one atomic step. Returns the segment count, or
/// -1 with `lastError` (also for arrays of different lengths or a null element). Not in client
/// mode (the C ABI refuses it).
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_replaceRecords<'l>(
    mut e: EnvUnowned<'l>,
    _c: JClass<'l>,
    sys: jlong,
    dbd: JString<'l>,
    segments: JObjectArray<'l, JString<'l>>,
    images: JObjectArray<'l, JByteArray<'l>>,
    runtime: jint,
    check_only: jint,
) -> jlong {
    let Some(_use) = handles::get(sys, Kind::System) else { return -1 };
    let sys = _use.ptr() as jlong;
    with(&mut e, |env| {
        let Some(d) = cstr(env, &dbd) else { return -1 };
        let (Ok(n), Ok(m)) = (segments.len(env), images.len(env)) else { return -1 };
        if n != m {
            set_last_error("replaceRecords: segments and images differ in length");
            return -1;
        }
        let mut names = Vec::with_capacity(n);
        let mut data: Vec<Vec<u8>> = Vec::with_capacity(n);
        for i in 0..n {
            let Ok(s) = segments.get_element(env, i) else { return -1 };
            let s = s.auto();
            let Ok(b) = images.get_element(env, i) else { return -1 };
            let b = b.auto();
            if s.is_null() || b.is_null() {
                set_last_error("replaceRecords: a null segment name or image");
                return -1;
            }
            let (Some(name), Some(image)) = (cstr(env, &s), bytes(env, &b)) else {
                set_last_error("replaceRecords: a segment name with a NUL character, or an unreadable image");
                return -1;
            };
            names.push(name);
            data.push(image);
        }
        let name_ptrs: Vec<*const c_char> = names.iter().map(|s| s.as_ptr()).collect();
        let image_ptrs: Vec<*const u8> = data.iter().map(|v| v.as_ptr()).collect();
        let lens: Vec<usize> = data.iter().map(Vec::len).collect();
        unsafe {
            oliviadb_replace_records(sys as *mut OliviaDbSystem, d.as_ptr(), n, name_ptrs.as_ptr(), image_ptrs.as_ptr(), lens.as_ptr(), runtime, check_only)
        }
    })
}

unsafe extern "C" fn collect_record(ctx: *mut c_void, segment: *const c_char, image: *const u8, len: usize) -> c_int {
    let out = unsafe { &mut *(ctx as *mut Vec<(String, Vec<u8>)>) };
    let name = unsafe { CStr::from_ptr(segment) }.to_string_lossy().into_owned();
    out.push((name, unsafe { std::slice::from_raw_parts(image, len) }.to_vec()));
    0
}

/// C ABI 20, the export-records call: every committed segment of `dbd` in hierarchic sequence,
/// as an `Object[]` of twice the segment count: the segment's name (`String`), then its image
/// (`byte[]`), for each segment. Null with `lastError` on failure. Not in client mode.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_exportRecords<'l>(
    mut e: EnvUnowned<'l>,
    _c: JClass<'l>,
    sys: jlong,
    dbd: JString<'l>,
) -> JObjectArray<'l> {
    let Some(_use) = handles::get(sys, Kind::System) else { return JObjectArray::default() };
    let sys = _use.ptr() as jlong;
    with(&mut e, |env| {
        let Some(d) = cstr(env, &dbd) else { return JObjectArray::default() };
        let mut out: Vec<(String, Vec<u8>)> = vec![];
        let n = unsafe { oliviadb_export_records(sys as *mut OliviaDbSystem, d.as_ptr(), Some(collect_record), &mut out as *mut _ as *mut c_void) };
        if n < 0 {
            return JObjectArray::default();
        }
        let Ok(arr) = JObjectArray::<jni::objects::JObject>::new(env, out.len() * 2, jni::objects::JObject::null()) else { return JObjectArray::default() };
        for (i, (name, image)) in out.iter().enumerate() {
            let (Ok(s), Ok(b)) = (JString::new(env, name), env.byte_array_from_slice(image)) else { return JObjectArray::default() };
            if arr.set_element(env, 2 * i, &s).is_err() || arr.set_element(env, 2 * i + 1, &b).is_err() {
                return JObjectArray::default();
            }
        }
        arr
    })
}

/// `oliviadb_export`: write database `dbd` to the unload file `path`; the segment count, or -1
/// with `lastError`. Not in client mode.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_exportDatabase<'l>(
    mut e: EnvUnowned<'l>,
    _c: JClass<'l>,
    sys: jlong,
    dbd: JString<'l>,
    path: JString<'l>,
) -> jlong {
    let Some(_use) = handles::get(sys, Kind::System) else { return -1 };
    let sys = _use.ptr() as jlong;
    with(&mut e, |env| {
        let (Some(d), Some(p)) = (cstr(env, &dbd), cstr(env, &path)) else { return -1 };
        unsafe { oliviadb_export(sys as *mut OliviaDbSystem, d.as_ptr(), p.as_ptr()) }
    })
}

/// `oliviadb_import`: load the unload file `path` into database `dbd` (`runtime` is the
/// character set of the images); the segment count, or -1 with `lastError`. Not in client mode.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_importDatabase<'l>(
    mut e: EnvUnowned<'l>,
    _c: JClass<'l>,
    sys: jlong,
    dbd: JString<'l>,
    path: JString<'l>,
    runtime: jint,
) -> jlong {
    let Some(_use) = handles::get(sys, Kind::System) else { return -1 };
    let sys = _use.ptr() as jlong;
    with(&mut e, |env| {
        let (Some(d), Some(p)) = (cstr(env, &dbd), cstr(env, &path)) else { return -1 };
        unsafe { oliviadb_import(sys as *mut OliviaDbSystem, d.as_ptr(), p.as_ptr(), runtime) }
    })
}

/// `oliviadb_load_hd_unload`: load database `dbd` from an HD Reorganization Unload data set
/// (records with their RDWs) held in `data`; the segment count, or -1 with `lastError` (also
/// when the library has no extension that loads such data sets). Not in client mode.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_loadHdUnload<'l>(
    mut e: EnvUnowned<'l>,
    _c: JClass<'l>,
    sys: jlong,
    dbd: JString<'l>,
    data: JByteArray<'l>,
    runtime: jint,
) -> jlong {
    let Some(_use) = handles::get(sys, Kind::System) else { return -1 };
    let sys = _use.ptr() as jlong;
    with(&mut e, |env| {
        let (Some(d), Some(b)) = (cstr(env, &dbd), bytes(env, &data)) else { return -1 };
        unsafe { oliviadb_load_hd_unload(sys as *mut OliviaDbSystem, d.as_ptr(), b.as_ptr() as *const c_void, b.len(), runtime) }
    })
}
