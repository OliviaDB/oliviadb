// SPDX-License-Identifier: Apache-2.0
//! `oliviadb-dlirun`, see `unix.rs` for what it does. It loads a GnuCOBOL module and libcob with
//! `dlopen` and handles signals, so it exists on Unix only (docs/platforms.md): elsewhere it
//! says so and ends with a nonzero exit code.

#[cfg(unix)]
mod unix;

#[cfg(unix)]
fn main() -> std::process::ExitCode {
    unix::main()
}

#[cfg(not(unix))]
fn main() -> std::process::ExitCode {
    eprintln!("oliviadb-dlirun: runs on Unix only (it loads a GnuCOBOL module with dlopen)");
    std::process::ExitCode::from(2)
}
