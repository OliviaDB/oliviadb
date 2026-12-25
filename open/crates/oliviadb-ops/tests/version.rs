// SPDX-License-Identifier: Apache-2.0
//! `oliviadb --version` and `-V` print `oliviadb <version> (commit <id>, <profile> build)` and exit 0 (OliviaDB/oliviadb#238).

use std::process::Command;

#[test]
fn version_flags_print_the_version_and_exit_zero() {
    assert!(oliviadb_core::build_info::LINE.starts_with(concat!(env!("CARGO_PKG_VERSION"), " (commit ")));
    for flag in ["--version", "-V"] {
        let o = Command::new(env!("CARGO_BIN_EXE_oliviadb")).arg(flag).output().unwrap();
        assert!(o.status.success(), "{flag}: {:?}", o.status);
        assert_eq!(String::from_utf8_lossy(&o.stdout), format!("oliviadb {}\n", oliviadb_core::build_info::LINE));
    }
}
