// SPDX-License-Identifier: Apache-2.0
//! The translator on programs written for these tests. Where a command is the manual's own
//! example, the comment names the page. `cobc` (GnuCOBOL), when present, must accept the output.

use oliviadb_dlipp::{Options, translate};
use std::process::Command;

fn program(body: &str) -> String {
    let mut s = String::new();
    for l in [
        "       IDENTIFICATION DIVISION.",
        "       PROGRAM-ID. T1.",
        "       DATA DIVISION.",
        "       WORKING-STORAGE SECTION.",
        "       01 AREAA PIC X(80).",
        "       01 AREAB PIC X(40).",
        "       01 SEGKEYA PIC X(4).",
        "       01 KEYBUF PIC X(14).",
        "       01 FB PIC X(20).",
        "       01 PCBNUM PIC S9(4) COMP VALUE 2.",
        "       LINKAGE SECTION.",
        "       01 IOPCB PIC X.",
        "       01 DBPCB PIC X.",
        "       PROCEDURE DIVISION USING IOPCB DBPCB.",
        "       MAIN.",
    ] {
        s.push_str(l);
        s.push('\n');
    }
    for l in body.lines() {
        // Fixed format: columns 8 to 72, so a long line is broken between words.
        let mut cur = String::new();
        for w in l.split(' ') {
            if !cur.is_empty() && cur.len() + 1 + w.len() > 58 {
                s.push_str(&format!("           {cur}\n"));
                cur.clear();
            }
            if !cur.is_empty() {
                cur.push(' ');
            }
            cur.push_str(w);
        }
        s.push_str(&format!("           {cur}\n"));
    }
    s.push_str("           GOBACK.\n");
    s
}

fn dbd() -> Options {
    let src = "         DBD   NAME=PDB,ACCESS=(HIDAM,VSAM)\n\
               \x20        SEGM  NAME=SEGR,PARENT=0,BYTES=20\n\
               \x20        FIELD NAME=(RKEY,SEQ,U),BYTES=6,START=1,TYPE=C\n\
               \x20        SEGM  NAME=SEGC,PARENT=SEGR,BYTES=30\n\
               \x20        FIELD NAME=(CKEY,SEQ,U),BYTES=8,START=1,TYPE=C\n";
    Options { dbds: vec![oliviadb_dli::dbd::Dbd::parse(src).unwrap()], ..Options::default() }
}

fn flat(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Whether the output has `needle`, with runs of blanks and line breaks taken as one blank.
fn has(out: &str, needle: &str) -> bool {
    flat(out).contains(&flat(needle))
}

fn cobc_accepts(text: &str) {
    if Command::new("cobc").arg("--version").output().is_err() {
        eprintln!("skipped: cobc is not installed");
        return;
    }
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("dlipp-test-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("t1.cbl");
    std::fs::write(&f, text).unwrap();
    let o = Command::new("cobc").args(["-fsyntax-only", "-x"]).arg(&f).output().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(o.status.success(), "cobc: {}\n{text}", String::from_utf8_lossy(&o.stderr));
}

#[test]
fn qualified_get_from_the_manual() {
    // IMS Application Programming: EXEC DLI Commands for CICS and IMS, "Coding a Program in
    // COBOL": GU with SEGLENGTH, WHERE and FIELDLENGTH.
    let src = program("EXEC DLI GU USING PCB(2) SEGMENT(SEGA) INTO(AREAA) SEGLENGTH(80)\n  WHERE(KEYA=SEGKEYA) FIELDLENGTH(4)\nEND-EXEC");
    let out = translate(&src, &Options::default()).unwrap();
    assert!(has(&out, "VALUE 'SEGA    '"), "{out}");
    assert!(has(&out, "VALUE 'KEYA    '"));
    assert!(has(&out, "-V1 PIC X(4)."));
    assert!(has(&out, "MOVE SEGKEYA(1:4) TO DLI-S1-1-V1"));
    assert!(has(&out, "SET ADDRESS OF DLI-PCB TO ADDRESS OF DBPCB"));
    assert!(has(&out, "CALL 'CBLTDLI' USING DLI-FUNC DLI-PCB DLI-IO DLI-S1-1 RETURNING DLI-RC"), "{out}");
    // EXEC DLI Get commands hold (see the next test): GU is issued as GHU.
    assert!(has(&out, "MOVE 'GHU ' TO DLI-FUNC"));
    assert!(!out.lines().any(|l| l.trim_start().starts_with("EXEC")));
    cobc_accepts(&out);
}

#[test]
fn path_command_codes_and_areas() {
    // A path retrieval: INTO on the parent level gives it the D command code; FIRST and
    // LOCKED are command codes F and Q (class A) on the segment they follow.
    let src =
        program("EXEC DLI GHU USING PCB(PCBNUM) SEGMENT(SEGR) INTO(AREAA) SEGLENGTH(20) LOCKED\n  SEGMENT(SEGC) FIRST INTO(AREAB) SEGLENGTH(30) END-EXEC.");
    let out = translate(&src, &Options::default()).unwrap();
    assert!(has(&out, "VALUE 'QAD'"), "{out}");
    assert!(has(&out, "VALUE 'F'"));
    assert!(has(&out, "EVALUATE PCBNUM"));
    assert!(has(&out, "MOVE DLI-IO(DLI-OFF:DLI-LEN) TO AREAB(1:DLI-LEN)"));
    assert!(has(&out, "END-IF."), "the period after END-EXEC stays: {out}");
    cobc_accepts(&out);
}

#[test]
fn keys_need_the_dbd_and_expand_to_the_path() {
    let src = program("EXEC DLI GU USING PCB(2) SEGMENT(SEGC) INTO(AREAA) KEYS(KEYBUF) KEYLENGTH(14) END-EXEC");
    let e = translate(&src, &Options::default()).unwrap_err();
    assert!(e.message.contains("KEYS needs the DBD"), "{}", e.message);
    let out = translate(&src, &dbd()).unwrap();
    assert!(has(&out, "MOVE KEYBUF(1:6) TO DLI-S1-1-V1"), "{out}");
    assert!(has(&out, "MOVE KEYBUF(7:8) TO DLI-S1-2-V1"), "{out}");
    assert!(has(&out, "VALUE 'RKEY    '") && has(&out, "VALUE 'CKEY    '"));
    // The call's SSAs are the two levels; only the last has no D (the path has one INTO).
    assert!(has(&out, "DLI-S1-1 DLI-S1-2 RETURNING"));
    cobc_accepts(&out);
    let e = translate(&program("EXEC DLI GU USING PCB(2) SEGMENT(SEGC) INTO(AREAA) KEYS(KEYBUF) KEYLENGTH(9) END-EXEC"), &dbd()).unwrap_err();
    assert!(e.message.contains("KEYLENGTH(9)"), "{}", e.message);
}

#[test]
fn update_commands_and_checkpoint() {
    let src = program(
        "EXEC DLI ISRT USING PCB(2) SEGMENT(SEGR) FROM(AREAA) END-EXEC\nEXEC DLI REPL USING PCB(2) SEGMENT(SEGR) FROM(AREAA) END-EXEC\nEXEC DLI DLET USING PCB(2) SEGMENT(SEGR) FROM(AREAA) END-EXEC\nEXEC DLI CHKP ID(FB) END-EXEC\nIF DIBSTAT = SPACES DISPLAY 'OK' END-IF",
    );
    let out = translate(&src, &Options::default()).unwrap();
    // ISRT has its SSA; REPL and DLET act on the held segment: no SSA.
    assert!(has(&out, "USING DLI-FUNC DLI-PCB AREAA DLI-S1-1 RETURNING"), "{out}");
    assert!(has(&out, "USING DLI-FUNC DLI-PCB AREAA RETURNING"));
    assert!(has(&out, "MOVE 'CHKP' TO DLI-FUNC"));
    assert!(has(&out, "USING DLI-FUNC DLI-PCB FB RETURNING"));
    assert!(has(&out, "DIBSTAT") && has(&out, "01 DLZDIB."));
    cobc_accepts(&out);
}

/// `EXEC DLI DEQ LOCKCLASS(...)` (IMS Application Programming APIs, "DEQ command": "To use
/// this command you must first define an I/O PCB", class B to J, else GL and abend 1041).
#[test]
fn deq_releases_a_lock_class_on_the_io_pcb() {
    let src = program("EXEC DLI DEQ LOCKCLASS('B') END-EXEC\nEXEC DLI DEQUEUE LOCKCLASS(SEGKEYA) END-EXEC");
    let out = translate(&src, &Options::default()).unwrap();
    assert!(has(&out, "MOVE 'B' TO DLI-DEQ-1"), "{out}");
    assert!(has(&out, "IF DLI-DEQ-1 < 'B' OR DLI-DEQ-1 > 'J' MOVE '?' TO DLI-DEQ-1 END-IF"), "{out}");
    assert!(has(&out, "MOVE 'DEQ ' TO DLI-FUNC CALL 'CBLTDLI' USING DLI-FUNC DLI-PCB DLI-DEQ-1 RETURNING DLI-RC"), "{out}");
    assert!(has(&out, "MOVE SEGKEYA TO DLI-DEQ-2"), "{out}");
    cobc_accepts(&out);
    for (cmd, needle) in [("EXEC DLI DEQ END-EXEC", "LOCKCLASS is needed"), ("EXEC DLI DEQ USING PCB(2) END-EXEC", "option PCB")] {
        let e = translate(&program(cmd), &Options::default()).unwrap_err();
        assert!(e.message.contains(needle), "{cmd}: {}", e.message);
    }
}

#[test]
fn what_it_does_not_take_fails_naming_it() {
    for (cmd, needle) in [
        ("EXEC DLI SCHD PSB(PSBA) END-EXEC", "SCHD"),
        ("EXEC DLI TERM END-EXEC", "TERM"),
        ("EXEC DLI ROLB END-EXEC", "ROLB"),
        ("EXEC DLI GU USING PCB(2) SEGMENT(SEGR) INTO(AREAA) MOVENEXT(X) END-EXEC", "MOVENEXT"),
        ("EXEC DLI GU USING PCB(2) SEGMENT(SEGR) INTO(AREAA) OFFSET(3) END-EXEC", "OFFSET"),
        ("EXEC DLI GU USING PCB(2) SEGMENT(SEGR) FROM(AREAA) END-EXEC", "FROM is not for retrieval"),
        ("EXEC DLI GU USING PCB(5) SEGMENT(SEGR) INTO(AREAA) END-EXEC", "PCB(5)"),
        ("EXEC DLI GU USING PCB(2) SEGMENT(SEGR) INTO(AREAA) WHERE(K=SEGKEYA) END-EXEC", "length of field K"),
        ("EXEC DLI CHKP ID(FB) SYSSERVE END-EXEC", "SYSSERVE"),
        ("EXEC DLI ISRT USING PCB(2) SEGMENT(SEGR) FROM(AREAA) SEGMENT(SEGA) SEGMENT(SEGB) FROM(AREAB) END-EXEC", "needs a FROM"),
        ("EXEC DLI ISRT USING PCB(2) SEGMENT(SEGR) FROM(AREAA) SEGMENT(SEGA) END-EXEC", "needs a FROM"),
    ] {
        let e = translate(&program(cmd), &Options::default()).unwrap_err();
        assert!(e.message.contains(needle), "{cmd}: {}", e.message);
        assert!(e.line > 0);
    }
}

#[test]
fn a_program_without_commands_is_unchanged() {
    let src = program("DISPLAY 'X'");
    assert_eq!(translate(&src, &Options::default()).unwrap(), src);
}

#[test]
fn get_commands_are_issued_as_get_hold_calls() {
    // IMS 9 Application Programming: EXEC DLI Commands for CICS and IMS (SC18-7811), "Comparison
    // of EXEC DLI commands and DL/I calls", note 1: "Get commands are just like Get Hold calls";
    // and the DLET and REPL command pages, whose examples issue a plain GU and then DLET or REPL
    // (`EXEC DLI GU SEGMENT(PATIENT) INTO(PATAREA)...; EXEC DLI DLET SEGMENT(PATIENT) FROM(PATAREA)`).
    // A DLET or REPL must follow a Get Hold call (IMS Messages and Codes, status code DJ), so
    // GU, GN and GNP become GHU, GHN and GHNP.
    for (cmd, call) in [("GU", "GHU "), ("GN", "GHN "), ("GNP", "GHNP"), ("GHU", "GHU ")] {
        let src = program(&format!(
            "EXEC DLI {cmd} USING PCB(2) SEGMENT(SEGA) INTO(AREAA) SEGLENGTH(80)\nEND-EXEC\nEXEC DLI DLET USING PCB(2) SEGMENT(SEGA) FROM(AREAA)\nEND-EXEC"
        ));
        let out = translate(&src, &Options::default()).unwrap();
        assert!(has(&out, &format!("MOVE '{call}' TO DLI-FUNC")), "{cmd}: {out}");
        assert!(has(&out, "MOVE 'DLET' TO DLI-FUNC"), "{out}");
    }
    let src =
        program("EXEC DLI GU USING PCB(2) SEGMENT(SEGA) INTO(AREAA) SEGLENGTH(80)\nEND-EXEC\nEXEC DLI REPL USING PCB(2) SEGMENT(SEGA) FROM(AREAA)\nEND-EXEC");
    let out = translate(&src, &Options::default()).unwrap();
    assert!(has(&out, "MOVE 'GHU ' TO DLI-FUNC") && has(&out, "MOVE 'REPL' TO DLI-FUNC"), "{out}");
}

/// Columns 73 to 80 are ignored; a command cut there says so, not only "unbalanced parentheses"
/// (OliviaDB/oliviadb#985). The line is 82 columns wide, as in the issue.
#[test]
fn a_command_line_past_column_72_is_named() {
    let long = "       EXEC DLI GU SEGMENT(ROOT) INTO(ROOT-IO) WHERE(RKEY=ROOT-KEY-VALUE-AREA)";
    assert!(long.len() > 72 && long[..72].matches('(').count() > long[..72].matches(')').count(), "the cut must leave an open parenthesis");
    let src = format!("{}\n{long}\n           END-EXEC.\n           GOBACK.\n", program("").trim_end_matches("           GOBACK.\n"));
    let e = translate(&src, &Options::default()).unwrap_err();
    let line = src.lines().position(|l| l == long).unwrap() + 1;
    assert_eq!(e.line, line, "{e:?}");
    assert!(e.message.contains(&format!("line {line} runs past column 72")) && e.message.contains("columns 73-80 are ignored"), "{e:?}");
    // A mistake on a line that fits is not blamed on the column.
    let e = translate(&program("EXEC DLI GU SEGMENT(ROOT INTO(AREAA) END-EXEC"), &Options::default()).unwrap_err();
    assert!(!e.message.contains("column 72"), "{e:?}");
    // Nor is one on a line with a sequence or identification field in columns 73 to 80, which
    // fixed-form COBOL source may carry on every line.
    for id in ["00001000", "PROG0001"] {
        let line = format!("{:<72}{id}", "           EXEC DLI GU SEGMENT(ROOT INTO(AREAA) END-EXEC");
        let src = program("EXEC DLI GU SEGMENT(ROOT INTO(AREAA) END-EXEC").replace("           EXEC DLI GU SEGMENT(ROOT INTO(AREAA) END-EXEC", &line);
        assert!(src.contains(&line), "{src}");
        let e = translate(&src, &Options::default()).unwrap_err();
        assert!(!e.message.contains("column 72"), "{id}: {e:?}");
    }
    // END-EXEC itself cut at column 72 names that line too (OliviaDB/oliviadb#999).
    let cut_end = "           EXEC DLI GU USING PCB(1) SEGMENT(ROOT) INTO(AREAA)       END-EXEC.";
    assert!(cut_end.len() > 72 && !cut_end[..72].contains("END-EXEC"));
    let src = format!("{}\n{cut_end}\n           GOBACK.\n", program("").trim_end_matches("           GOBACK.\n"));
    let line = src.lines().position(|l| l == cut_end).unwrap() + 1;
    let e = translate(&src, &Options::default()).unwrap_err();
    assert!(e.message.contains("EXEC DLI without END-EXEC"), "{e:?}");
    assert!(e.message.contains(&format!("line {line} runs past column 72")) && e.message.contains("columns 73-80 are ignored"), "{e:?}");
    // A missing END-EXEC with no line cut at column 72 is not blamed on column 72.
    let e = translate(&program("EXEC DLI GU SEGMENT(ROOT) INTO(AREAA)"), &Options::default()).unwrap_err();
    assert!(e.message.contains("EXEC DLI without END-EXEC") && !e.message.contains("column 72"), "{e:?}");
}

#[test]
fn a_repeated_output_option_is_named() {
    let o = std::process::Command::new(env!("CARGO_BIN_EXE_oliviadb-dlipp")).args(["-o", "a", "-o", "b"]).output().unwrap();
    assert_eq!(o.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&o.stderr).contains("-o was given twice"));
}

/// `--pcb-from-library`: only a program without a PCB list asks the library.
#[test]
fn the_library_gives_the_pcbs_only_to_a_program_without_a_pcb_list() {
    let body = "           EXEC DLI GU USING PCB(2) SEGMENT (SEGR)\n                INTO (AREAA) END-EXEC.\n           GOBACK.\n";
    let program = |using: &str| {
        format!(
            "       IDENTIFICATION DIVISION.\n       PROGRAM-ID. T2.\n       DATA DIVISION.\n       WORKING-STORAGE SECTION.\n       01 AREAA PIC X(80).\n       LINKAGE SECTION.\n       01 IOPCB PIC X.\n       01 DBPCB PIC X.\n       01 CBLT-CTX PIC X.\n       01 CBLT-MORE PIC X.\n       PROCEDURE DIVISION{using}.\n{body}"
        )
    };
    let mut o = dbd();
    let off = translate(&program(""), &o).unwrap_err();
    assert!(off.message.contains("no USING list"), "{}", off.message);
    o.pcb_from_library = true;
    let t = flat(&translate(&program(""), &o).unwrap());
    assert!(t.contains("MOVE 2 TO DLI-PCBNO CALL 'oliviadb_program_pcb' USING DLI-PCBNO DLI-PCBPTR RETURNING DLI-RC"), "{t}");
    assert!(t.contains("SET ADDRESS OF DLI-PCB TO DLI-PCBPTR"), "{t}");
    let t = flat(&translate(&program(" USING IOPCB DBPCB"), &o).unwrap());
    assert!(t.contains("SET ADDRESS OF DLI-PCB TO ADDRESS OF DBPCB") && !t.contains("oliviadb_program_pcb"), "{t}");
    // A harness's list is taken for a PCB list unless its names are given.
    let harness = program(" USING CBLT-CTX CBLT-MORE");
    assert!(flat(&translate(&harness, &o).unwrap()).contains("TO ADDRESS OF CBLT-MORE"));
    o.not_pcb = vec!["CBLT-".into()];
    let t = flat(&translate(&harness, &o).unwrap());
    assert!(t.contains("CALL 'oliviadb_program_pcb'") && !t.contains("ADDRESS OF CBLT-"), "{t}");
}
