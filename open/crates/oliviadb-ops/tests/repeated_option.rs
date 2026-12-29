//! An option that takes one value, given twice, is refused by name (exit 2) and nothing is done:
//! taking the last one silently runs something other than what was asked.

use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Exit code (none: still running after 20 s) and standard error of `oliviadb args`, in an empty directory.
fn oliviadb(args: &[&str]) -> (Option<i32>, String) {
    let dir = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_oliviadb"))
        .args(args)
        .current_dir(dir.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let end = Instant::now() + Duration::from_secs(20);
    let code = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status.code();
        }
        if Instant::now() > end {
            child.kill().unwrap();
            child.wait().unwrap();
            break None;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let mut err = String::new();
    child.stderr.take().unwrap().read_to_string(&mut err).unwrap();
    (code, err)
}

#[test]
fn a_repeated_single_value_option_is_refused_by_name() {
    let cases: &[(&[&str], &str)] = &[
        (&["dev", "--no-start"], "--dir"),
        (&["dev", "--no-start"], "--port"),
        (&["demo"], "--out"),
        (&["demo", "--out", "o"], "--seed"),
        (&["layouts", "list", "--lib", "l"], "--store"),
        (&["serve", "--lib", "l"], "--store"),
        (&["dli", "serve", "--lib", "l"], "--store"),
        (&["serve", "--store", "s", "--lib", "l"], "--listen"),
        (&["check"], "--server-dir"),
        (&["backup", "--server-dir", "d"], "--out"),
        (&["restore", "--verify-only"], "--backup"),
        (&["upgrade", "--no-backup"], "--server-dir"),
        (&["pitr", "begin"], "--out"),
        (&["stats"], "--server"),
        (&["status"], "--server"),
        (&["schema", "plan", "f"], "--against"),
        (&["schema", "apply", "f"], "--store"),
        (&["codegen", "f", "--out", "o"], "--lang"),
        (&["migrate"], "--dir"),
        (&["export"], "--out"),
        (&["import"], "--in"),
        (&["bulk", "export"], "--out"),
        (&["reorg"], "--native-socket"),
        (&["load", "--lib", "l"], "--in"),
        (&["extract", "--lib", "l"], "--dbd"),
        (&["apply", "--lib", "l"], "--in"),
    ];
    let mut wrong = vec![];
    for (command, option) in cases {
        let mut args = command.to_vec();
        args.extend([*option, "1", *option, "2"]);
        let (code, err) = oliviadb(&args);
        if code != Some(2) || !err.contains(&format!("{option} was given twice")) {
            wrong.push(format!("{args:?}: exit {code:?}: {}", err.lines().next().unwrap_or("")));
        }
    }
    assert!(wrong.is_empty(), "{} of {} not refused:\n{}", wrong.len(), cases.len(), wrong.join("\n"));
}

#[test]
fn an_option_the_usage_lets_repeat_is_still_taken_twice() {
    for args in [
        &["check", "--store", "s", "--lib", "a", "--lib", "b"][..],
        &["check", "--store", "s", "--lib", "a", "--map", "A=a", "--map", "B=b"],
        &["codegen", "java", "--dbd", "a", "--dbd", "b", "--psb", "a", "--psb", "b", "--copybooks", "a", "--copybooks", "b"],
        &["codegen", "f", "--lang", "ts", "--profile", "a", "--profile", "b", "--out", "o"],
        &["migrate", "--dir", "d", "--rollback", "a", "--rollback", "b"],
    ] {
        let (_, err) = oliviadb(args);
        assert!(!err.contains("was given twice"), "{args:?}: {err}");
    }
}
