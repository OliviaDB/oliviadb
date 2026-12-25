// SPDX-License-Identifier: Apache-2.0
//! The command line of `oliviadb-dlipp`.

use std::process::Command;

/// An option without its value is named, not only answered with the usage line (exit code 2).
#[test]
fn an_option_without_its_value_names_itself() {
    for option in ["--not-pcb", "--dbd", "-o"] {
        let o = Command::new(env!("CARGO_BIN_EXE_oliviadb-dlipp")).arg(option).output().unwrap();
        let err = String::from_utf8_lossy(&o.stderr);
        assert_eq!(o.status.code(), Some(2), "{option}: {err}");
        assert!(err.contains(&format!("oliviadb-dlipp: {option} needs a value")), "{option}: {err}");
        assert!(err.contains("usage: oliviadb-dlipp"), "{option}: {err}");
    }
}
