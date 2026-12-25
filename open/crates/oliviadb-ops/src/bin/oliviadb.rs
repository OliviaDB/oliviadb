// SPDX-License-Identifier: Apache-2.0
//! `oliviadb`: OliviaDB's operations command (docs/operations.md).

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // What these write is data or a copy of it: closed to others from the first byte, also when
    // the command is stopped half way.
    #[cfg(unix)]
    if matches!(args.first().map(String::as_str), Some("backup" | "restore" | "pitr" | "upgrade" | "demo")) {
        // SAFETY: umask has no preconditions, and no other thread runs yet.
        unsafe {
            libc::umask(0o077);
        }
    }
    let code = oliviadb_ops::cli::run(&args, &mut std::io::stdout());
    std::process::exit(code);
}
