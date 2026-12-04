// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! JNI binding of the DL/I C ABI for the Java DL/I API (`com.oliviadb.dli.jni.Native`). Thin on
//! purpose: each native method is one C ABI call; no DL/I logic lives here. Java byte
//! arrays are copied in and out around a call (the program's storage stays on the Java
//! side, as a COBOL runtime keeps its own). Handles are the C ABI pointers as `long`.

use jni::errors::ThrowRuntimeExAndDefault;
use jni::objects::{JByteArray, JClass, JObjectArray, JString};
use jni::sys::{jboolean, jint, jlong};
use jni::{Env, EnvUnowned};
use oliviadb_dli_ffi::*;
use std::ffi::{CStr, CString, c_char, c_int, c_void};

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
        unsafe { oliviadb_open(d.as_ptr(), sync) as jlong }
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
        unsafe { oliviadb_connect(a.as_ptr(), o.as_ptr()) as jlong }
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_isRemote(_e: EnvUnowned, _c: JClass, sys: jlong) -> jint {
    unsafe { oliviadb_is_remote(sys as *const OliviaDbSystem) }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_outcome(_e: EnvUnowned, _c: JClass, sys: jlong) -> jint {
    unsafe { oliviadb_outcome(sys as *mut OliviaDbSystem) }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_close(_e: EnvUnowned, _c: JClass, sys: jlong) {
    unsafe { oliviadb_close(sys as *mut OliviaDbSystem) }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_define<'l>(mut e: EnvUnowned<'l>, _c: JClass<'l>, sys: jlong, src: JString<'l>) -> jint {
    with(&mut e, |env| {
        let Some(s) = cstr(env, &src) else { return -1 };
        unsafe { oliviadb_define(sys as *mut OliviaDbSystem, s.as_ptr(), s.as_bytes().len()) }
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_loadLibrary<'l>(mut e: EnvUnowned<'l>, _c: JClass<'l>, sys: jlong, dir: JString<'l>) -> jint {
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
    with(&mut e, |env| {
        let (Some(d), Some(p)) = (cstr(env, &dbd), cstr(env, &path)) else { return -1 };
        unsafe { oliviadb_map_database(sys as *mut OliviaDbSystem, d.as_ptr(), p.as_ptr()) }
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
    with(&mut e, |env| {
        let Some(t) = cstr(env, &text) else { return -1 };
        unsafe { oliviadb_define_partitions(sys as *mut OliviaDbSystem, t.as_ptr(), rt) }
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_schedule<'l>(mut e: EnvUnowned<'l>, _c: JClass<'l>, sys: jlong, psb: JString<'l>, rt: jint) -> jlong {
    with(&mut e, |env| {
        let Some(p) = cstr(env, &psb) else { return 0 };
        unsafe { oliviadb_schedule(sys as *mut OliviaDbSystem, p.as_ptr(), rt) as jlong }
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
    with(&mut e, |env| {
        let Some(p) = cstr(env, &psb) else { return 0 };
        unsafe { oliviadb_schedule_batch(sys as *mut OliviaDbSystem, p.as_ptr(), rt, bko as c_int, disk_log as c_int) as jlong }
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
    with(&mut e, |env| {
        let Some(p) = cstr(env, &psb) else { return 0 };
        unsafe { oliviadb_schedule_at(sys as *mut OliviaDbSystem, p.as_ptr(), rt, version as u64) as jlong }
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_pcbCount(_e: EnvUnowned, _c: JClass, prog: jlong) -> jint {
    unsafe { oliviadb_pcb_count(prog as *const OliviaDbProgram) }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_maskLen(_e: EnvUnowned, _c: JClass, prog: jlong, i: jint) -> jint {
    unsafe { oliviadb_mask_len(prog as *const OliviaDbProgram, i) as jint }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_ioSize(_e: EnvUnowned, _c: JClass, prog: jlong, i: jint) -> jint {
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

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_sync(_e: EnvUnowned, _c: JClass, prog: jlong) -> jint {
    unsafe { oliviadb_sync(prog as *mut OliviaDbProgram) }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_backout(_e: EnvUnowned, _c: JClass, prog: jlong) -> jint {
    unsafe { oliviadb_backout(prog as *mut OliviaDbProgram) }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_terminate(_e: EnvUnowned, _c: JClass, prog: jlong) -> jint {
    unsafe { oliviadb_terminate(prog as *mut OliviaDbProgram) }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_abort(_e: EnvUnowned, _c: JClass, prog: jlong) {
    unsafe { oliviadb_abort(prog as *mut OliviaDbProgram) }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_abendCode<'l>(mut e: EnvUnowned<'l>, _c: JClass<'l>, prog: jlong) -> JString<'l> {
    let p = unsafe { oliviadb_abend_code(prog as *const OliviaDbProgram) };
    with(&mut e, |env| jstr(env, p))
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_setOnline(_e: EnvUnowned, _c: JClass, sys: jlong, on: jint) -> jint {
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
    with(&mut e, |env| {
        let Some(t) = cstr(env, &text) else { return -1 };
        unsafe { oliviadb_set_haldb_control(sys as *mut OliviaDbSystem, t.as_ptr()) }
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
    with(&mut e, |env| {
        let p = if program.is_null() { None } else { cstr(env, &program) };
        let (Some(d), Some(g)) = (cstr(env, &dbd), cstr(env, &seg)) else { return -1 };
        unsafe {
            oliviadb_set_segment_layout(sys as *mut OliviaDbSystem, p.as_ref().map_or(std::ptr::null(), |p| p.as_ptr()), d.as_ptr(), g.as_ptr(), number as u32)
        }
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_setLayoutRegistration(_e: EnvUnowned, _c: JClass, sys: jlong, allowed: jint) -> jint {
    unsafe { oliviadb_set_layout_registration(sys as *mut OliviaDbSystem, allowed) }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_oliviadb_dli_jni_Native_setProgramName<'l>(mut e: EnvUnowned<'l>, _c: JClass<'l>, prog: jlong, name: JString<'l>) -> jint {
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
    with(&mut e, |env| {
        let (Some(d), Some(p)) = (cstr(env, &dbd), cstr(env, &path)) else { return -1 };
        unsafe { oliviadb_export_json(sys as *mut OliviaDbSystem, d.as_ptr(), version as u64, p.as_ptr()) }
    })
}
