// SPDX-License-Identifier: Apache-2.0
//! `oliviadb-sql-server --version` and `-V` print the version and exit 0 (issue 263), instead of
//! asking for `--config`.

use std::process::Command;

#[test]
fn version_flags_print_the_version_and_exit_zero() {
    assert!(oliviadb_core::build_info::LINE.starts_with(concat!(env!("CARGO_PKG_VERSION"), " (commit ")));
    for flag in ["--version", "-V"] {
        let o = Command::new(env!("CARGO_BIN_EXE_oliviadb-sql-server")).arg(flag).output().unwrap();
        assert!(o.status.success(), "{flag}: {:?}", o.status);
        assert_eq!(String::from_utf8_lossy(&o.stdout), format!("oliviadb-sql-server {}\n", oliviadb_core::build_info::LINE));
    }
}

#[test]
fn a_repeated_config_option_is_refused_by_name() {
    let o = Command::new(env!("CARGO_BIN_EXE_oliviadb-sql-server")).args(["--config", "a", "--config", "b"]).output().unwrap();
    assert_eq!(o.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&o.stderr).contains("--config was given twice"));
}
