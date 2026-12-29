// SPDX-License-Identifier: Apache-2.0
//! The `oliviadb-mcp` command line: usage instead of a panic, an unknown `--profiles` value is an
//! error (issue 261). The binary's own exit codes: 0 for `--help`, 2 for a usage error.

use std::process::Command;

fn run(args: &[&str]) -> (i32, String, String) {
    let o = Command::new(env!("CARGO_BIN_EXE_oliviadb-mcp")).args(args).output().unwrap();
    (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).into(), String::from_utf8_lossy(&o.stderr).into())
}

#[test]
fn help_prints_usage_and_exits_zero() {
    let (code, out, err) = run(&["--help"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("usage: oliviadb-mcp --dir DIR"), "{out}");
    assert!(!err.contains("panicked"), "{err}");
}

#[test]
fn a_missing_argument_is_a_usage_error_not_a_panic() {
    let (code, _, err) = run(&[]);
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("--tenant VALUE is required") && err.contains("usage:"), "{err}");
    assert!(!err.contains("panicked"), "{err}");
}

#[test]
fn an_unknown_profile_is_refused_naming_it() {
    let d = std::env::temp_dir().join(format!("olv-mcp-cli-{}", std::process::id()));
    let (code, _, err) = run(&["--dir", d.to_str().unwrap(), "--tenant", "t", "--principal", "p", "--profiles", "read,memroy"]);
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("\"memroy\""), "{err}");
    assert!(!d.exists(), "nothing is created before the arguments are checked");
}

/// Issue 257: `--scopes` is the name of the key scopes, `--profiles` the deprecated alias.
#[test]
fn scopes_flag_is_accepted_and_names_the_scope_in_errors() {
    let d = std::env::temp_dir().join(format!("olv-mcp-cli-scopes-{}", std::process::id()));
    let a = ["--dir", d.to_str().unwrap(), "--tenant", "t", "--principal", "p"];
    let mut args = a.to_vec();
    args.extend(["--scopes", "read,memroy"]);
    let (code, _, err) = run(&args);
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("--scopes") && err.contains("key scope") && err.contains("\"memroy\""), "{err}");
    let mut both = a.to_vec();
    both.extend(["--scopes", "read", "--profiles", "read"]);
    let (code, _, err) = run(&both);
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("not both"), "{err}");
    assert!(run(&["--help"]).1.contains("--scopes"));
    // `write` is the scope that permits writes (the older name `memory` stays accepted).
    assert!(run(&["--help"]).1.contains("write"));
    let mut bad = a.to_vec();
    bad.extend(["--scopes", "read,nope"]);
    let (code, _, err) = run(&bad);
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("read, write, admin"), "{err}");
}

/// Issue 553: a data directory the process cannot write is an error line and exit 1, not a panic.
#[cfg(unix)]
#[test]
fn an_unwritable_data_directory_is_one_error_line_not_a_panic() {
    use std::os::unix::fs::PermissionsExt;
    let d = std::env::temp_dir().join(format!("olv-mcp-cli-ro-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o555)).unwrap();
    if std::fs::write(d.join("probe"), b"").is_ok() {
        // Running as root: permissions do not refuse anything here.
        std::fs::remove_dir_all(&d).unwrap();
        return;
    }
    let (code, _, err) = run(&["--dir", d.to_str().unwrap(), "--tenant", "t", "--principal", "p"]);
    std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::remove_dir_all(&d).unwrap();
    assert_eq!(code, 1, "{err}");
    assert!(err.starts_with(&format!("oliviadb-mcp: cannot open {}: ", d.display())), "{err}");
    assert!(err.contains("master.key") && err.contains("a directory it can write"), "{err}");
    assert!(!cfg!(target_os = "linux") || err.contains("runs as uid"), "{err}");
    assert!(!err.contains("panicked"), "{err}");
    assert_eq!(err.trim().lines().count(), 1, "{err}");
}

/// Issue 598: an unknown flag, or one quoted argument that holds a flag and its value, is a usage error naming it
/// (it exited 0 and had no effect).
#[test]
fn an_unknown_flag_is_refused_naming_it() {
    let d = std::env::temp_dir().join(format!("olv-mcp-cli-unknown-{}", std::process::id()));
    let a = ["--dir", d.to_str().unwrap(), "--tenant", "t", "--principal", "p"];
    for bad in [vec!["--bogus-flag", "x"], vec!["--scopes read,write"]] {
        let mut args = a.to_vec();
        args.extend(bad.iter().copied());
        let (code, _, err) = run(&args);
        assert_eq!(code, 2, "{bad:?}: {err}");
        assert!(err.contains("unknown argument") && err.contains(bad[0]), "{err}");
    }
    assert!(!d.exists(), "nothing is created before the arguments are checked");
}

#[test]
fn a_repeated_option_with_a_value_is_refused_naming_it() {
    let (code, _, err) = run(&["--dir", "a", "--dir", "b", "--tenant", "t", "--principal", "p"]);
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("--dir was given twice"), "{err}");
}

fn tmp(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("olv-mcp-cli-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

/// One line `oliviadb-mcp: cannot open DIR: MESSAGE`, exit 1, no panic (issue 1051).
fn assert_cannot_open(d: &std::path::Path, code: i32, err: &str) {
    assert_eq!(code, 1, "{err}");
    assert!(err.starts_with(&format!("oliviadb-mcp: cannot open {}: ", d.display())), "{err}");
    assert_eq!(err.trim().lines().count(), 1, "{err}");
    assert!(!err.contains("panicked") && !err.contains("Engine(") && !err.contains("Invalid("), "{err}");
}

/// Issue 1051: a data directory that the open refuses is an error line, not a panic.
#[test]
fn a_data_directory_that_does_not_open_is_one_error_line() {
    let d = tmp("damaged");
    let a = ["--dir", d.to_str().unwrap(), "--tenant", "t", "--principal", "p"];
    let (code, _, err) = run(&a);
    assert_eq!(code, 0, "{err}");
    std::fs::remove_file(d.join("memory/durable/CURRENT")).unwrap();
    let (code, _, err) = run(&a);
    assert_cannot_open(&d, code, &err);
    let durable = std::path::Path::new("memory").join("durable");
    assert!(err.contains(durable.to_str().unwrap()), "{err}");
    std::fs::remove_dir_all(&d).unwrap();
}

/// Issue 1051: an empty key file is named as such, without the advice for a directory the
/// process cannot write.
#[test]
fn an_empty_master_key_is_named_without_advice_about_permissions() {
    let d = tmp("zerokey");
    let a = ["--dir", d.to_str().unwrap(), "--tenant", "t", "--principal", "p"];
    assert_eq!(run(&a).0, 0);
    std::fs::write(d.join("master.key"), b"").unwrap();
    let (code, _, err) = run(&a);
    assert_cannot_open(&d, code, &err);
    assert!(err.contains("master.key") && err.contains("32 bytes"), "{err}");
    assert!(!err.contains("a directory it can write"), "{err}");
    std::fs::remove_dir_all(&d).unwrap();
}

/// Issue 1159: a new data directory is its user's alone, whatever the umask.
#[cfg(unix)]
#[test]
fn a_new_data_directory_is_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let d = tmp("mode");
    let st = Command::new("sh")
        .args(["-c", "umask 022 && exec \"$0\" --dir \"$1\" --tenant t --principal p </dev/null", env!("CARGO_BIN_EXE_oliviadb-mcp")])
        .arg(&d)
        .status()
        .unwrap();
    assert!(st.success());
    assert_eq!(std::fs::metadata(&d).unwrap().permissions().mode() & 0o777, 0o700);
    std::fs::remove_dir_all(&d).unwrap();
}

/// Refs OliviaDB/oliviadb#975: `--profiles` and scope `memory` warn on stderr and are noted in `--help`.
#[test]
fn deprecated_profiles_flag_and_memory_scope_warn_on_stderr() {
    let (code, out, _) = run(&["--help"]);
    assert_eq!(code, 0);
    assert!(out.contains("--profiles") && out.contains("--scopes") && out.contains("memory") && out.contains("write"), "{out}");

    let d1 = tmp("dep-profiles");
    let (code, _, err) = run(&["--dir", d1.to_str().unwrap(), "--tenant", "t", "--principal", "p", "--profiles", "read"]);
    assert_eq!(code, 0, "{err}");
    assert!(err.contains("deprecation:") && err.contains("--profiles") && err.contains("--scopes"), "{err}");
    let _ = std::fs::remove_dir_all(&d1);

    let d2 = tmp("dep-memory-scope");
    let (code, _, err) = run(&["--dir", d2.to_str().unwrap(), "--tenant", "t", "--principal", "p", "--scopes", "read,memory"]);
    assert_eq!(code, 0, "{err}");
    assert!(err.contains("deprecation:") && err.contains("\"memory\"") && err.contains("\"write\""), "{err}");
    let _ = std::fs::remove_dir_all(&d2);
}
