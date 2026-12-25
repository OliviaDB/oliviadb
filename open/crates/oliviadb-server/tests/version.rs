// SPDX-License-Identifier: Apache-2.0
//! `oliviadb-server --version` and `-V` print `oliviadb-server <version> (commit <id>, <profile> build)` and exit 0
//! (OliviaDB/oliviadb#238).

use std::process::Command;

#[test]
fn version_flags_print_the_version_and_exit_zero() {
    assert!(oliviadb_core::build_info::LINE.starts_with(concat!(env!("CARGO_PKG_VERSION"), " (commit ")));
    for flag in ["--version", "-V"] {
        let o = Command::new(env!("CARGO_BIN_EXE_oliviadb-server")).arg(flag).output().unwrap();
        assert!(o.status.success(), "{flag}: {:?}", o.status);
        assert_eq!(String::from_utf8_lossy(&o.stdout), format!("oliviadb-server {}\n", oliviadb_core::build_info::LINE));
    }
}

/// Given twice, one of the two values would be dropped without a word: refused instead.
#[test]
fn a_repeated_single_value_option_is_refused_by_name() {
    for option in ["--config", "--hash-key", "--tcp"] {
        let o = Command::new(env!("CARGO_BIN_EXE_oliviadb-server")).args([option, "a", option, "b"]).output().unwrap();
        assert_eq!(o.status.code(), Some(2), "{option}");
        assert!(String::from_utf8_lossy(&o.stderr).contains(&format!("{option} was given twice")), "{option}");
    }
}

/// `--hash-key -` hashes the key on standard input, not the text "-".
#[test]
fn a_key_on_standard_input_is_hashed() {
    use std::io::Write;
    use std::process::Stdio;
    let bin = env!("CARGO_BIN_EXE_oliviadb-server");
    let argument = Command::new(bin).args(["--hash-key", "olv_test_key"]).output().unwrap().stdout;
    for input in ["olv_test_key", "olv_test_key\n", "olv_test_key\r\n"] {
        let mut c = Command::new(bin).args(["--hash-key", "-"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        c.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        assert_eq!(c.wait_with_output().unwrap().stdout, argument, "{input:?}");
    }
    let none = Command::new(bin).args(["--hash-key", "-"]).stdin(Stdio::null()).output().unwrap();
    assert_eq!(none.status.code(), Some(2));
}
