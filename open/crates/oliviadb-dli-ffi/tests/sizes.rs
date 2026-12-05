// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! Lengths a caller gives the C ABI are checked before a slice is made of them (security
//! review 2026-12-04, SEC-10): `from_raw_parts` requires at most `isize::MAX` bytes (Rust
//! standard library, `std::slice::from_raw_parts`, "Safety"). A product that overflows, or a
//! length over that bound, is refused with -1 and an error that says so; nothing is read
//! through the pointer.

use oliviadb_dli_ffi::*;
use std::ffi::{CStr, CString, c_void};

fn last_error() -> String {
    unsafe { CStr::from_ptr(oliviadb_last_error()) }.to_string_lossy().into_owned()
}

#[test]
fn oversized_and_overflowing_lengths_are_refused() {
    let d = std::env::temp_dir().join(format!("oliviadb-ffi-sizes-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let dir = CString::new(d.join("sys").to_str().unwrap()).unwrap();
    let sys = unsafe { oliviadb_open(dir.as_ptr(), 0) };
    assert!(!sys.is_null());
    let name = CString::new("IN.DATA").unwrap();
    // Four bytes are there; the lengths claim far more. Before the check reclen * count
    // wrapped (2^63 * 2 = 0 on 64 bits) or exceeded isize::MAX.
    let data = [1u8, 2, 3, 4];
    let p = data.as_ptr() as *const c_void;
    let half = 1usize << (usize::BITS - 1);
    assert_eq!(unsafe { oliviadb_dataset_write(sys, name.as_ptr(), p, half, 2) }, -1);
    assert!(last_error().contains("more than a buffer can hold"), "{}", last_error());
    assert_eq!(unsafe { oliviadb_dataset_write(sys, name.as_ptr(), p, usize::MAX, 1) }, -1);
    assert_eq!(unsafe { oliviadb_dataset_write_v(sys, name.as_ptr(), p, usize::MAX) }, -1);
    assert!(last_error().contains("isize::MAX"), "{}", last_error());
    let mut out = [0u8; 4];
    assert_eq!(unsafe { oliviadb_dataset_read(sys, name.as_ptr(), out.as_mut_ptr() as *mut c_void, usize::MAX, 4) }, -1);
    // A real write of the same bytes works.
    assert_eq!(unsafe { oliviadb_dataset_write(sys, name.as_ptr(), p, 2, 2) }, 0);
    assert_eq!(unsafe { oliviadb_dataset_read(sys, name.as_ptr(), out.as_mut_ptr() as *mut c_void, 4, 2) }, 2);
    assert_eq!(out, data);
    unsafe { oliviadb_close(sys) };
    let _ = std::fs::remove_dir_all(d);
}
