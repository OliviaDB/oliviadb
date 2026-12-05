// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! The JNI binding's handles (security review 2026-12-04, SEC-10): Java holds numbers, not
//! pointers. A forged number, a handle of the other kind, a closed handle and a second close
//! are refused or harmless, with the reason in `oliviadb_last_error`; a close waits for a call
//! that is using the handle, so that call never runs on freed memory. Driven on a real system
//! of the C ABI (no JVM is needed for the registry the native methods go through).

use oliviadb_dli_ffi::*;
use oliviadb_dli_jni::handles::{self, Kind};
use std::ffi::{CStr, CString};
use std::sync::mpsc;
use std::time::Duration;

fn last_error() -> String {
    unsafe { CStr::from_ptr(oliviadb_last_error()) }.to_string_lossy().into_owned()
}

#[test]
fn forged_stale_and_double_closed_handles_are_refused() {
    let d = std::env::temp_dir().join(format!("oliviadb-jni-handles-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let dir = CString::new(d.join("sys").to_str().unwrap()).unwrap();
    let h = handles::add(Kind::System, unsafe { oliviadb_open(dir.as_ptr(), 0) } as usize);
    assert_ne!(h, 0);
    // The number is not the pointer, and a call through it reaches the system.
    let u = handles::get(h, Kind::System).expect("open handle");
    assert_eq!(unsafe { oliviadb_is_remote(u.ptr() as *const OliviaDbSystem) }, 0);
    drop(u);
    // Forged: a number never given out, and an address-like one.
    assert!(handles::get(h + 1_000_000, Kind::System).is_none());
    assert!(last_error().contains("unknown or closed"), "{}", last_error());
    assert!(handles::get(0x7fff_0000_1000, Kind::System).is_none());
    // The other kind.
    assert!(handles::get(h, Kind::Program).is_none());
    assert!(last_error().contains("another kind"), "{}", last_error());
    assert!(handles::close(h, Kind::Program, |_| ()).is_none(), "a system is not closed as a program");
    // A close waits for the call that uses the handle.
    let busy = handles::get(h, Kind::System).unwrap();
    let (tx, rx) = mpsc::channel();
    let closer = std::thread::spawn(move || {
        let r = handles::close(h, Kind::System, |p| unsafe { oliviadb_close(p as *mut OliviaDbSystem) });
        tx.send(r.is_some()).unwrap();
    });
    assert!(rx.recv_timeout(Duration::from_millis(200)).is_err(), "closed while a call used the handle");
    // Meanwhile no new call gets the handle.
    let t = std::time::Instant::now();
    while handles::get(h, Kind::System).is_some() {
        assert!(t.elapsed() < Duration::from_secs(10), "the closing handle is still given out");
        std::thread::yield_now();
    }
    drop(busy);
    assert!(rx.recv_timeout(Duration::from_secs(10)).unwrap(), "closed once the call ended");
    closer.join().unwrap();
    // Stale, and closed twice.
    assert!(handles::get(h, Kind::System).is_none());
    assert!(handles::close(h, Kind::System, |p| unsafe { oliviadb_close(p as *mut OliviaDbSystem) }).is_none(), "a second close does nothing");
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn a_null_pointer_is_not_a_handle() {
    assert_eq!(handles::add(Kind::Program, 0), 0);
}
