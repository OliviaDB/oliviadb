// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! C ABI version 10 where the local call path does not exist (hosts without Unix sockets and
//! shared memory mapping of files, Windows): the same functions, each failing (NULL or -1)
//! with an error that says so, so the library exports one set of functions on every platform.

use crate::{OliviaDbArg, set_error};
use std::ffi::{c_char, c_int, c_void};

pub const LOST: c_int = -5;

/// Never made on this platform.
pub struct OliviaDbLocal {
    _none: (),
}

fn none(what: &str) -> c_int {
    set_error(format!("{what}: the local call path needs a Unix host; use client mode (OLIVIADB_DLI_SERVER)"));
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_local_connect(_socket: *const c_char, _mode: c_int) -> *mut OliviaDbLocal {
    none("oliviadb_local_connect");
    std::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_local_schedule(_c: *mut OliviaDbLocal, _psb: *const c_char) -> c_int {
    none("oliviadb_local_schedule")
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_local_mask_len(_c: *const OliviaDbLocal, _i: c_int) -> usize {
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_local_mask_init(_c: *const OliviaDbLocal, _i: c_int, _mask: *mut c_void, _len: usize) -> c_int {
    none("oliviadb_local_mask_init")
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_local_call(
    _c: *mut OliviaDbLocal,
    _pcb: c_int,
    _func: *const c_void,
    _mask: *mut c_void,
    _mask_len: usize,
    _args: *const OliviaDbArg,
    _nargs: c_int,
) -> c_int {
    none("oliviadb_local_call")
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_local_sync(_c: *mut OliviaDbLocal) -> c_int {
    none("oliviadb_local_sync")
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_local_term(_c: *mut OliviaDbLocal) -> c_int {
    none("oliviadb_local_term")
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_local_backout(_c: *mut OliviaDbLocal) -> c_int {
    none("oliviadb_local_backout")
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_local_reconnect(_c: *mut OliviaDbLocal) -> c_int {
    none("oliviadb_local_reconnect")
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_local_outcome(_c: *mut OliviaDbLocal) -> c_int {
    none("oliviadb_local_outcome")
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn oliviadb_local_close(_c: *mut OliviaDbLocal) {}
