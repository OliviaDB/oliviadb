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
