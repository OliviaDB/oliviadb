// SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial
//! `oliviadb-sql-server --scram` takes the password on standard input: a password on the command
//! line is refused, since every user of the machine can read the command lines of its processes.

use std::io::Write;
use std::process::{Command, Stdio};

fn scram(args: &[&str], stdin: &str) -> (bool, String, String) {
    let mut c =
        Command::new(env!("CARGO_BIN_EXE_oliviadb-sql-server")).args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    c.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
    let o = c.wait_with_output().unwrap();
    (o.status.success(), String::from_utf8_lossy(&o.stdout).into(), String::from_utf8_lossy(&o.stderr).into())
}

#[test]
fn verifier_from_standard_input() {
    let (ok, out, err) = scram(&["--scram"], "a password\n");
    assert!(ok, "{err}");
    let v = out.trim();
    assert!(v.starts_with("SCRAM-SHA-256$4096:"), "{v}");
    assert!(!v.contains("a password"), "{v}");
    // The verifier of the same password from the library (another salt, the same form).
    let lib = oliviadb_sql::server::scram_verifier("a password");
    assert_eq!(v.split(':').count(), lib.split(':').count(), "{v} / {lib}");
}

#[test]
fn password_on_the_command_line_is_refused() {
    let (ok, out, err) = scram(&["--scram", "secret"], "");
    assert!(!ok && out.is_empty(), "{out}");
    assert!(err.contains("standard input"), "{err}");
    let (ok, _, err) = scram(&["--scram"], "");
    assert!(!ok && err.contains("no password"), "{err}");
}
