// SPDX-License-Identifier: Apache-2.0
//! `oliviadb-cobc`: one command builds a program with EXEC DLI commands, and the compiler's
//! messages carry the lines of the original file. Skipped when `cobc` is not installed.

use std::path::Path;
use std::process::{Command, Output};

fn have_cobc() -> bool {
    let ok = Command::new("cobc").arg("--version").output().is_ok();
    if !ok {
        eprintln!("skipped: cobc is not installed");
    }
    ok
}

fn run(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_oliviadb-cobc")).current_dir(dir).args(args).output().unwrap()
}

const HEAD: &str = "       IDENTIFICATION DIVISION.
       PROGRAM-ID. DLITEST.
       DATA DIVISION.
       WORKING-STORAGE SECTION.
       01 AREAA PIC X(80).
       LINKAGE SECTION.
       01 IOPCB PIC X.
       01 DBPCB PIC X.
       PROCEDURE DIVISION USING IOPCB DBPCB.
       MAIN.
           EXEC DLI GU USING PCB(2)
                SEGMENT (PAUTSUM0)
                INTO (AREAA)
           END-EXEC.
";

#[test]
fn builds_a_program_with_exec_dli_in_one_command() {
    if !have_cobc() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("DLITEST.cbl"), format!("{HEAD}           GOBACK.\n")).unwrap();
    let o = run(d.path(), &["-m", "DLITEST.cbl"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let built = std::fs::read_dir(d.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .any(|e| e.file_name().to_string_lossy().starts_with("DLITEST.") && e.file_name().to_string_lossy() != "DLITEST.cbl");
    assert!(built, "no module was written");
}

#[test]
fn compiler_messages_name_the_original_lines() {
    if !have_cobc() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    // The undefined name is on line 14 of the original, after a command that the translation
    // expands into many lines; the translated file has it much further down.
    let src = format!("{HEAD}           MOVE NOSUCH TO AREAA.\n           GOBACK.\n");
    let bad_line = HEAD.lines().count() + 1;
    std::fs::write(d.path().join("DLITEST.cbl"), src).unwrap();
    let o = run(d.path(), &["-m", "DLITEST.cbl"]);
    assert!(!o.status.success());
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(err.contains(&format!("DLITEST.cbl:{bad_line}: error: 'NOSUCH' is not defined")), "{err}");
    assert!(!err.contains("oliviadb-cobc-"), "the temporary name leaked: {err}");
}

// docs/dli-run.md: "`oliviadb-cobc` without arguments lists the options" (OliviaDB/oliviadb#1118).
#[test]
fn without_arguments_the_options_are_listed() {
    let d = tempfile::tempdir().unwrap();
    let o = run(d.path(), &[]);
    assert_eq!(o.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&o.stderr).contains("usage: oliviadb-cobc"), "{}", String::from_utf8_lossy(&o.stderr));
}

// `--version` names OliviaDB's release before GnuCOBOL's version (OliviaDB/oliviadb#1124).
#[test]
fn the_version_names_the_release() {
    let d = tempfile::tempdir().unwrap();
    let o = run(d.path(), &["--version"]);
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(out.starts_with(&format!("oliviadb-cobc {}", env!("CARGO_PKG_VERSION"))), "{out}");
}

#[test]
fn translation_errors_name_the_original_line() {
    let d = tempfile::tempdir().unwrap();
    let src = format!("{HEAD}           EXEC DLI SCHD PSB(X) END-EXEC.\n           GOBACK.\n");
    std::fs::write(d.path().join("DLITEST.cbl"), src).unwrap();
    let o = run(d.path(), &["-m", "DLITEST.cbl"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stderr).contains("DLITEST.cbl:15: error:"), "{}", String::from_utf8_lossy(&o.stderr));
}

#[test]
fn a_program_without_exec_dli_and_copybooks_are_left_alone() {
    if !have_cobc() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir(d.path().join("cpy")).unwrap();
    std::fs::write(d.path().join("cpy/AREA.cpy"), "       01 AREAA PIC X(80).\n").unwrap();
    std::fs::write(
        d.path().join("PLAIN.cbl"),
        "       IDENTIFICATION DIVISION.\n       PROGRAM-ID. PLAIN.\n       DATA DIVISION.\n       WORKING-STORAGE SECTION.\n       COPY AREA.\n       PROCEDURE DIVISION.\n           GOBACK.\n",
    )
    .unwrap();
    // A program with EXEC DLI that takes a copybook from the directory of the source and from -I.
    std::fs::write(
        d.path().join("DLICPY.cbl"),
        "       IDENTIFICATION DIVISION.\n       PROGRAM-ID. DLICPY.\n       DATA DIVISION.\n       WORKING-STORAGE SECTION.\n       COPY AREA.\n       LINKAGE SECTION.\n       01 IOPCB PIC X.\n       01 DBPCB PIC X.\n       PROCEDURE DIVISION USING IOPCB DBPCB.\n           EXEC DLI GU USING PCB(2)\n                SEGMENT (PAUTSUM0)\n                INTO (AREAA)\n           END-EXEC.\n           GOBACK.\n",
    )
    .unwrap();
    let o = run(d.path(), &["-m", "-I", "cpy", "PLAIN.cbl", "DLICPY.cbl"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
}

// docs/dli-run.md: `-x --psb` needs GnuCOBOL 3.2 or later; an older one is refused with the words of
// `oliviadb-dlirun`, before anything is compiled (OliviaDB/oliviadb#1143).
#[cfg(unix)]
#[test]
fn a_dli_executable_needs_gnucobol_3_2_and_says_so_before_it_compiles() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("P.cbl"), "       IDENTIFICATION DIVISION.\n       PROGRAM-ID. P.\n       PROCEDURE DIVISION.\n           GOBACK.\n")
        .unwrap();
    // The first line of `cobc --version` of GnuCOBOL; every other call leaves a mark.
    let fake = |version: &str| {
        let path = dir.path().join("fake-cobc");
        let script = format!("#!/bin/sh\n[ \"$1\" = --version ] && {{ echo 'cobc (GnuCOBOL) {version}'; exit 0; }}\ntouch compiled\nexit 1\n");
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        path
    };
    let run = |cobc: std::path::PathBuf| {
        Command::new(env!("CARGO_BIN_EXE_oliviadb-cobc"))
            .current_dir(dir.path())
            .env("OLIVIADB_COBC", cobc)
            .args(["-x", "--psb", "APSB", "P.cbl"])
            .output()
            .unwrap()
    };
    for old in ["3.1.2.0", "2.2.0"] {
        let o = run(fake(old));
        let err = String::from_utf8_lossy(&o.stderr);
        assert_eq!(o.status.code(), Some(1), "{old}: {err}");
        assert_eq!(
            err.trim_end(),
            "oliviadb-cobc: libcob has no cob_last_runtime_error: GnuCOBOL 3.2 or later is needed to tell an abnormal end from STOP RUN",
            "{old}"
        );
        assert!(!dir.path().join("compiled").exists(), "{old}: the compiler ran");
    }
    // A newer one is not refused for its version.
    for new in ["3.2.0", "4.0-early-dev.0"] {
        let o = run(fake(new));
        assert!(!String::from_utf8_lossy(&o.stderr).contains("3.2 or later"), "{new}");
    }
}
