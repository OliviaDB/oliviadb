// SPDX-License-Identifier: Apache-2.0
//! A process that ends without `oliviadb_embedded_close` leaves no store directory (issue 622). The test runs itself as the
//! child that forgets the close; the directory of the child's pid must be gone after the child exited normally.

use oliviadb_embedded_ffi::*;

const SCHEMA: &str = "schema d version 1\naggregate A {\n  key id: string(4)\n  1 n: string(4)\n}\n";

#[test]
fn a_forgotten_close_does_not_leave_the_directory() {
    if std::env::var("OLIVIADB_EXIT_CHILD").is_ok() {
        let (mut e, mut n) = (std::ptr::null_mut(), 0usize);
        let h = unsafe { oliviadb_embedded_open(SCHEMA.as_ptr(), SCHEMA.len(), &mut e, &mut n) };
        assert!(!h.is_null());
        println!("\nPID {}", std::process::id());
        // The C library's exit, which runs `atexit` handlers, as a C program that returns from `main` does.
        // `std::process::exit` is `ExitProcess` on Windows and skips the handlers of this statically linked test.
        // SAFETY: nothing in this child needs unwinding.
        unsafe { libc::exit(0) };
    }
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["a_forgotten_close_does_not_leave_the_directory", "--exact", "--nocapture", "--test-threads=1"])
        .env("OLIVIADB_EXIT_CHILD", "1")
        .output()
        .unwrap();
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    let pid = text.lines().find_map(|l| l.strip_prefix("PID ")).expect("child pid").trim().to_string();
    let prefix = format!("oliviadb-embedded-{pid}-");
    let left: Vec<_> = std::fs::read_dir(std::env::temp_dir()).unwrap().flatten().filter(|d| d.file_name().to_string_lossy().starts_with(&prefix)).collect();
    assert!(left.is_empty(), "left behind: {left:?}");
}
